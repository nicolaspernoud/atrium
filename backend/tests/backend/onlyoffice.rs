use std::sync::Arc;

use axum::{
    Router,
    body::Bytes,
    http::StatusCode,
    routing::get,
};
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use atrium::configuration::{Config, OnlyOfficeConfig};

use crate::helpers::TestApp;

const JWT_SECRET: &str = "CHANGE_ME_IN_PRODUCTION";

/// Signs callback parameters the way the document server does in header mode
/// (`services.CoAuthoring.token.outbox.inBody` false), where the parameters are
/// nested under a `payload` claim.
fn sign_callback(parameters: Value) -> String {
    encode(
        &Header::default(),
        &json!({ "payload": parameters, "operation": "callback" }),
        &EncodingKey::from_secret(JWT_SECRET.as_bytes()).expect("test secret"),
    )
    .expect("could not sign the test token")
}

/// Signs callback parameters the way the document server does in body mode
/// (`services.CoAuthoring.token.outbox.inBody` true): the parameters sit at the
/// top level of the claims, and the token travels in the request body.
fn sign_callback_body(parameters: Value) -> String {
    let mut claims = parameters;
    claims["operation"] = json!("callback");
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(JWT_SECRET.as_bytes()).expect("test secret"),
    )
    .expect("could not sign the test token")
}

async fn spawn_mock_server(app: Router) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("tcp listener");
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service())
            .await
            .expect("mock server failed");
    });
    port
}

/// The moving pieces of a save round-trip: an atrium app configured against a
/// mock document server, and the bytes the write-back sink received.
struct SaveSetup {
    app: TestApp,
    saved: Arc<std::sync::Mutex<Vec<u8>>>,
    document_url: String,
    write_back: String,
}

/// Stands up a mock document server (serving the edited document at
/// `/document`) and a sink standing in for the atrium dav the document is
/// written back to. Atrium is configured on `localhost` so both are reachable
/// under a hostname it owns.
async fn spawn_save_setup() -> SaveSetup {
    let saved: Arc<std::sync::Mutex<Vec<u8>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let document_port = spawn_mock_server(
        Router::new().route(
            "/document",
            get(|| async { (StatusCode::OK, "the edited document") }),
        ),
    )
    .await;
    let sink_port = {
        let saved = saved.clone();
        spawn_mock_server(
            Router::new().fallback(move |body: Bytes| {
                let saved = saved.clone();
                async move {
                    *saved.lock().expect("poisoned") = body.to_vec();
                    StatusCode::OK
                }
            }),
        )
        .await
    };

    let config = Config {
        hostname: "localhost".to_owned(),
        onlyoffice_config: Some(OnlyOfficeConfig {
            server: format!("http://localhost:{document_port}"),
            jwt_secret: JWT_SECRET.to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let app = TestApp::spawn(Some(config)).await;

    SaveSetup {
        app,
        saved,
        document_url: format!("http://localhost:{document_port}/document"),
        write_back: format!("http://localhost:{sink_port}/dir/file"),
    }
}

#[tokio::test]
async fn onlyoffice_callback_rejects_a_request_without_a_token() {
    // Arrange
    let app = TestApp::spawn(None).await;

    // Act
    let response = app
        .client
        .post(format!(
            "http://atrium.io:{}/onlyoffice/save?http://files1.atrium.io/dir/file",
            app.port
        ))
        .json(&json!({ "key": "key", "status": 2, "url": "http://onlyoffice.atrium.io/document" }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn onlyoffice_callback_rejects_a_token_signed_with_another_secret() {
    // Arrange
    let app = TestApp::spawn(None).await;
    let token = encode(
        &Header::default(),
        &json!({ "payload": { "key": "key", "status": 2 }, "operation": "callback" }),
        &EncodingKey::from_secret(b"not-the-configured-secret").expect("test secret"),
    )
    .expect("could not sign the test token");

    // Act
    let response = app
        .client
        .post(format!(
            "http://atrium.io:{}/onlyoffice/save?http://files1.atrium.io/dir/file",
            app.port
        ))
        .bearer_auth(token)
        .json(&json!({ "key": "key", "status": 2 }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn onlyoffice_callback_rejects_a_token_that_does_not_describe_the_request() {
    // Arrange: the token is valid, but it signs another document than the one
    // the request announces.
    let app = TestApp::spawn(None).await;
    let token = sign_callback(json!({ "key": "another-key", "status": 2 }));

    // Act
    let response = app
        .client
        .post(format!(
            "http://atrium.io:{}/onlyoffice/save?http://files1.atrium.io/dir/file",
            app.port
        ))
        .bearer_auth(token)
        .json(&json!({ "key": "key", "status": 2 }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn onlyoffice_callback_rejects_a_document_served_by_another_host() {
    // Arrange
    let app = TestApp::spawn(None).await;
    let metadata_url = "http://169.254.169.254/latest/meta-data/";
    let token = sign_callback(json!({ "key": "key", "status": 2, "url": metadata_url }));

    // Act
    let response = app
        .client
        .post(format!(
            "http://atrium.io:{}/onlyoffice/save?http://files1.atrium.io/dir/file",
            app.port
        ))
        .bearer_auth(token)
        .json(&json!({ "key": "key", "status": 2, "url": metadata_url }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn onlyoffice_callback_rejects_writing_back_to_another_host() {
    // Arrange
    let app = TestApp::spawn(None).await;
    let metadata_url = "http://169.254.169.254/latest/meta-data/";
    let token = sign_callback(json!({
        "key": "key",
        "status": 2,
        "url": "http://onlyoffice.atrium.io/document",
    }));

    // Act
    let response = app
        .client
        .post(format!(
            "http://atrium.io:{}/onlyoffice/save?{metadata_url}",
            app.port
        ))
        .bearer_auth(token)
        .json(&json!({
            "key": "key",
            "status": 2,
            "url": "http://onlyoffice.atrium.io/document",
        }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn onlyoffice_callback_is_unavailable_when_onlyoffice_is_not_configured() {
    // Arrange
    let app = TestApp::spawn(Some(Config::default())).await;

    // Act
    let response = app
        .client
        .post(format!(
            "http://atrium.io:{}/onlyoffice/save?http://files1.atrium.io/dir/file",
            app.port
        ))
        .json(&json!({ "key": "key", "status": 2 }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn onlyoffice_callback_saves_the_edited_document() {
    // Arrange
    let setup = spawn_save_setup().await;
    let token = sign_callback(json!({ "key": "key", "status": 2, "url": setup.document_url }));

    // Act
    let response = setup
        .app
        .client
        .post(format!(
            "http://localhost:{}/onlyoffice/save?{}",
            setup.app.port, setup.write_back
        ))
        .bearer_auth(token)
        .json(&json!({ "key": "key", "status": 2, "url": setup.document_url }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.text().await.expect("body"),
        r#"{"error":0}"#.to_owned()
    );
    assert_eq!(
        setup.saved.lock().expect("poisoned").as_slice(),
        b"the edited document".as_slice()
    );
}

#[tokio::test]
async fn onlyoffice_callback_saves_the_edited_document_in_body_mode() {
    // Arrange: the same round-trip, but the document server puts the token in
    // the request body instead of the Authorization header
    // (`services.CoAuthoring.token.outbox.inBody` is true).
    let setup = spawn_save_setup().await;
    let token =
        sign_callback_body(json!({ "key": "key", "status": 2, "url": setup.document_url }));

    // Act
    let response = setup
        .app
        .client
        .post(format!(
            "http://localhost:{}/onlyoffice/save?{}",
            setup.app.port, setup.write_back
        ))
        .json(&json!({
            "token": token,
            "key": "key",
            "status": 2,
            "url": setup.document_url,
        }))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.text().await.expect("body"),
        r#"{"error":0}"#.to_owned()
    );
    assert_eq!(
        setup.saved.lock().expect("poisoned").as_slice(),
        b"the edited document".as_slice()
    );
}

#[tokio::test]
async fn onlyoffice_page_rejects_a_file_hosted_elsewhere() {
    // Arrange
    let app = TestApp::spawn(None).await;

    // Act
    let response = app
        .client
        .get(format!(
            "http://atrium.io:{}/onlyoffice?file=http://evil.example/doc.docx&mtime=01&user=test&share_token=token",
            app.port
        ))
        .send()
        .await
        .expect("failed to execute request");

    // Assert
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}