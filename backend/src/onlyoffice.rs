use crate::{
    appstate::{ConfigState, get_default_crypto_provider},
    configuration::Config,
    errors::{ErrResponse, Error},
    utils::{is_default, query_pairs_or_error},
    web::Assets,
};
use axum::{
    Json,
    body::Body,
    extract::{RawQuery, State},
    response::{Html, IntoResponse},
};
use http::{HeaderMap, Method, Request, StatusCode, header, header::CONTENT_TYPE};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlyOfficeConfiguration<'a> {
    pub document: Document<'a>,
    pub editor_config: EditorConfig<'a>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub token: &'a str,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document<'a> {
    pub file_type: &'a str,
    pub key: &'a str,
    pub title: &'a str,
    pub url: &'a str,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorConfig<'a> {
    pub lang: &'a str,
    pub callback_url: &'a str,
    pub customization: Customization,
    pub user: OOUser<'a>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Customization {
    pub autosave: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OOUser<'a> {
    pub id: &'a str,
    pub name: &'a str,
}

const QUERY_ERROR: (http::StatusCode, &str) =
    (StatusCode::INTERNAL_SERVER_ERROR, "query is malformed");

const ONLYOFFICE_DISABLED: (StatusCode, &str) =
    (StatusCode::NOT_FOUND, "OnlyOffice is not configured");

/// The parameters `OnlyOffice` signs into the callback token.
#[derive(Debug, Clone, Deserialize)]
struct SignedCallback {
    key: String,
    status: i64,
    #[serde(default)]
    url: Option<String>,
}

/// The claims of the JWT `OnlyOffice` sends along with a callback.
///
/// Two shapes exist, depending on `services.CoAuthoring.token.outbox.inBody`
/// (default `false`):
/// - header mode: the token travels in the `Authorization: Bearer` header and the
///   request body parameters are nested under a `payload` claim;
/// - body mode: the token travels in the request body and the parameters sit at the
///   top level of the claims.
#[derive(Debug, Deserialize)]
struct CallbackClaims {
    #[serde(default)]
    payload: Option<SignedCallback>,
    /// `OnlyOffice` >= 10 tags the token with the service it was issued for.
    #[serde(default)]
    operation: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    status: Option<i64>,
    #[serde(default)]
    url: Option<String>,
}

impl CallbackClaims {
    /// Unwraps the signed request parameters, rejecting tokens that were not
    /// issued for a callback.
    fn signed(self) -> Result<SignedCallback, (StatusCode, &'static str)> {
        if let Some(operation) = self.operation.as_deref()
            && operation != "callback" {
                return Err((
                    StatusCode::UNAUTHORIZED,
                    "onlyoffice token was not issued for a callback",
                ));
            }
        if let Some(payload) = self.payload {
            return Ok(payload);
        }
        let key = self.key.ok_or((
            StatusCode::UNAUTHORIZED,
            "malformed onlyoffice callback token",
        ))?;
        let status = self.status.ok_or((
            StatusCode::UNAUTHORIZED,
            "malformed onlyoffice callback token",
        ))?;
        Ok(SignedCallback {
            key,
            status,
            url: self.url,
        })
    }
}

/// Verifies the JWT `OnlyOffice` signs its callbacks with.
///
/// `OnlyOffice` callback tokens carry no `exp` claim, while `Validation::new`
/// requires one by default, so required spec claims are cleared here. The
/// signature and the algorithm stay strictly checked.
fn verify_callback_token(
    token: &str,
    jwt_secret: &str,
) -> Result<CallbackClaims, (StatusCode, &'static str)> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.required_spec_claims = HashSet::new();

    let key = DecodingKey::from_secret(jwt_secret.as_bytes())
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "invalid onlyoffice jwt secret"))?;

    Ok(decode::<CallbackClaims>(token, &key, &validation)
        .map_err(|e| {
            tracing::warn!("rejected onlyoffice callback token: {e}");
            (
                StatusCode::UNAUTHORIZED,
                "invalid onlyoffice callback token",
            )
        })?
        .claims)
}

/// Picks the callback token out of a callback request.
///
/// `OnlyOffice` sends it in the `Authorization` header by default, and in the
/// `token` field of the body when `services.CoAuthoring.token.outbox.inBody`
/// is enabled.
fn extract_callback_token<'a>(
    headers: &'a HeaderMap,
    body_token: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        && let Some(token) = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
        {
            return Some(token.trim());
        }
    body_token
}

/// Checks that a signed token describes the request it is sent with, so that a
/// token captured for one document cannot be replayed against another.
///
/// The document server sends the parameters inside the token instead of the body
/// when `services.CoAuthoring.token.outbox.inBody` is enabled, in which case
/// there is nothing in the body to contradict.
fn claims_match_body(signed: &SignedCallback, body: &OnlyOfficeCallback) -> bool {
    body.key
        .as_deref()
        .is_none_or(|key| key == signed.key)
        && body.status.is_none_or(|status| status == signed.status)
        && body
            .url
            .as_deref()
            .is_none_or(|url| Some(url) == signed.url.as_deref())
}

/// Parses an outbound target, rejecting anything but a plain http(s) URL.
fn parse_target(target: &str) -> Result<http::Uri, (StatusCode, &'static str)> {
    let uri = http::Uri::try_from(target)
        .map_err(|_| (StatusCode::BAD_REQUEST, "malformed target url"))?;
    match uri.scheme_str() {
        Some("http" | "https") => Ok(uri),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "unsupported target url scheme, only http and https are allowed",
        )),
    }
}

/// The host of an absolute http(s) url, or `None` when the url is not one.
///
/// Extracted by hand rather than with `http::Uri`, because the url points at a
/// document and may legitimately contain characters (spaces, non ascii) that a
/// strict uri parser rejects.
fn url_host(target: &str) -> Option<&str> {
    let (scheme, rest) = target.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    // The authority runs up to the first path, query or fragment delimiter.
    let authority = rest.split(['/', '?', '#']).next()?;
    // Userinfo must not be taken for the host.
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = match authority.strip_prefix('[') {
        // An ipv6 literal keeps its brackets.
        Some(rest) => rest.split(']').next()?,
        // Otherwise the last `:` segment is the port, when it is one.
        None => match authority.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            _ => authority,
        },
    };
    (!host.is_empty()).then_some(host)
}

/// Whether `host` is one of the hostnames atrium serves itself.
fn is_atrium_host(config: &Config, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    config
        .domains()
        .into_iter()
        .chain([config.hostname.clone(), config.domain.clone()])
        .any(|allowed| allowed.to_ascii_lowercase() == host)
}

/// The hostname of the configured `OnlyOffice` server.
fn onlyoffice_host(config: &Config) -> Option<String> {
    config
        .onlyoffice_config
        .as_ref()
        .and_then(|o| o.server.parse::<http::Uri>().ok())
        .and_then(|uri| uri.host().map(str::to_owned))
}

// onlyoffice_page opens the main onlyoffice  window
pub async fn onlyoffice_page(
    State(config): State<ConfigState>,
    RawQuery(query): RawQuery,
) -> Result<Html<String>, (StatusCode, &'static str)> {
    let ooq = query_pairs_or_error(query.as_deref())?;
    let file = ooq.get("file").ok_or(QUERY_ERROR)?;
    let share_token = ooq.get("share_token").ok_or(QUERY_ERROR)?;
    let mtime = ooq.get("mtime").ok_or(QUERY_ERROR)?;
    let oo_user = ooq.get("user").ok_or(QUERY_ERROR)?;

    let Some(onlyoffice_config) = &config.onlyoffice_config else {
        return Err(ONLYOFFICE_DISABLED);
    };

    // The document server fetches `file` itself, so it must point back at atrium:
    // without this check any caller could turn the document server into an open
    // fetcher for arbitrary urls.
    if !url_host(file).is_some_and(|host| is_atrium_host(&config, host)) {
        return Err((
            StatusCode::BAD_REQUEST,
            "the file to open must be hosted by atrium",
        ));
    }

    let template_asset = Assets::get("onlyoffice/index.tmpl")
        .ok_or(ErrResponse::S500("couldn't read onlyoffice template file"))?;
    let template = std::str::from_utf8(template_asset.data.as_ref())
        .map_err(|_| ErrResponse::S500("onlyoffice template is not valid utf8"))?;
    let title = onlyoffice_config
        .title
        .as_deref()
        .unwrap_or("AtriumOffice")
        .to_owned();
    let path = std::path::Path::new(file);
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_str()
        .unwrap_or_default();
    let filename = urlencoding::decode(
        path.file_stem()
            .unwrap_or_default()
            .to_str()
            .unwrap_or_default(),
    )
    .map_err(|_| QUERY_ERROR)?;
    let url = format!("{file}?token={share_token}");

    let key = Sha256::digest(format!("{file}{mtime}"))
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<String>();

    let mut ooconf = OnlyOfficeConfiguration {
        document: Document {
            file_type: extension,
            key: &key,
            title: &filename,
            url: &url,
        },
        editor_config: EditorConfig {
            lang: "fr-FR",
            callback_url: &format!("{}/onlyoffice/save?{}", config.full_domain(), url),
            customization: Customization { autosave: false },
            user: OOUser {
                id: oo_user,
                name: oo_user,
            },
        },
        token: "",
    };

    let j = serde_json::to_string(&ooconf).map_err(ooconf_to_json_error)?;

    let token = encode(
        &Header::default(),
        &j,
        &EncodingKey::from_secret(onlyoffice_config.jwt_secret.as_bytes()).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "couldn't get encoding key from secret",
            )
        })?,
    )
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "couldn't sign JWT"))?;

    ooconf.token = &token;
    let j = serde_json::to_string(&ooconf).map_err(ooconf_to_json_error)?;

    let response = template
        .replace("{{.Title}}", &title)
        .replace("{{.OnlyOfficeServer}}", &onlyoffice_config.server)
        .replace("{{.OnlyOfficeConfiguration}}", &j);
    Ok(Html(response))
}

fn ooconf_to_json_error(_: serde_json::Error) -> ErrResponse {
    ErrResponse::S500("couldn't create OnlyOffice configuration json")
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct OnlyOfficeCallback {
    /// Absent when the document server sends the parameters inside the token
    /// instead of the body (`services.CoAuthoring.token.outbox.inBody`).
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub status: Option<i64>,
    #[serde(default)]
    pub url: Option<String>,
    /// The signed token, when the document server sends it in the body.
    #[serde(default)]
    pub token: Option<String>,
}

// onlyoffice_callback is the callback function wanted by onlyoffice to allow saving a document
// the body provides information on where to get the altered document, and the query provides information on where to put it
pub async fn onlyoffice_callback(
    State(config): State<ConfigState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    Json(payload): Json<OnlyOfficeCallback>,
) -> Result<impl IntoResponse, (StatusCode, &'static str)> {
    let onlyoffice_config = config
        .onlyoffice_config
        .as_ref()
        .ok_or(ONLYOFFICE_DISABLED)?;

    // The callback drives two outbound requests, so it must be authenticated:
    // without this check anyone reaching atrium could make it fetch and overwrite
    // arbitrary urls.
    let token = extract_callback_token(&headers, payload.token.as_deref()).ok_or((
        StatusCode::UNAUTHORIZED,
        "missing onlyoffice callback token",
    ))?;
    let signed = verify_callback_token(token, &onlyoffice_config.jwt_secret)?.signed()?;

    if !claims_match_body(&signed, &payload) {
        return Err((
            StatusCode::UNAUTHORIZED,
            "onlyoffice callback token does not match the request",
        ));
    }

    // Case of document closed after editing
    if signed.status == 2 {
        let source = signed.url.as_deref().ok_or((
            StatusCode::BAD_REQUEST,
            "missing document url in onlyoffice callback",
        ))?;
        let write_back = query.as_deref().ok_or((
            StatusCode::BAD_REQUEST,
            "missing write back url in onlyoffice callback",
        ))?;

        let https = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(get_default_crypto_provider()?)
            .map_err(Error::from)?
            .https_or_http()
            .enable_http1()
            .build();

        let client: Client<_, Body> = Client::builder(TokioExecutor::new()).build(https);

        // The edited document is only ever served by the document server we
        // configured, so refuse to fetch it from anywhere else.
        let source = parse_target(source)?;
        if source.host() != onlyoffice_host(&config).as_deref() {
            tracing::warn!(
                "refusing to fetch an onlyoffice document from an unexpected host ({:?})",
                source.host()
            );
            return Err((
                StatusCode::BAD_REQUEST,
                "the document must be served by the configured onlyoffice server",
            ));
        }

        // Likewise, the document is only ever written back to atrium itself.
        let write_back = parse_target(write_back)?;
        if !write_back
            .host()
            .is_some_and(|host| is_atrium_host(&config, host))
        {
            tracing::warn!(
                "refusing to write an onlyoffice document back to an unexpected host ({:?})",
                write_back.host()
            );
            return Err((
                StatusCode::BAD_REQUEST,
                "the document can only be written back to atrium",
            ));
        }

        // GET the binary content from url
        let request = Request::get(source)
            .body(Body::empty())
            .map_err(|_| ErrResponse::S500("could not create GET request to OnlyOffice server"))?;
        let response = client
            .request(request)
            .await
            .map_err(|_| ErrResponse::S500("could not send GET request to OnlyOffice server"))?;
        if !response.status().is_success() {
            return Err((
                response.status(),
                "could not get document from OnlyOffice server",
            ));
        }

        // PUT the content on the ressource gotten from the query
        let request = Request::builder()
            .method(Method::PUT)
            .uri(write_back)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(Body::new(response.into_body()))
            .map_err(|_| ErrResponse::S500("could not create PUT request to atrium file server"))?;
        let response = client
            .request(request)
            .await
            .map_err(|_| ErrResponse::S500("could not send PUT request to atrium file server"))?;
        if !response.status().is_success() {
            return Err((
                response.status(),
                "could not push the document to atrium file server",
            ));
        }
    }
    Ok((
        [(header::CONTENT_TYPE, "application/json")],
        "{\"error\":0}",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SECRET: &str = "CHANGE_ME_IN_PRODUCTION";

    fn sign(claims: &serde_json::Value, secret: &str) -> String {
        encode(
            &Header::default(),
            claims,
            &EncodingKey::from_secret(secret.as_bytes()).expect("test secret"),
        )
        .expect("could not sign the test token")
    }

    /// Header mode: `services.CoAuthoring.token.outbox.inBody` is false, so the
    /// parameters are nested under a `payload` claim.
    fn header_mode(parameters: serde_json::Value) -> serde_json::Value {
        json!({ "payload": parameters, "operation": "callback" })
    }

    /// Body mode: `services.CoAuthoring.token.outbox.inBody` is true, so the
    /// parameters sit at the top level of the claims.
    fn body_mode(mut parameters: serde_json::Value) -> serde_json::Value {
        parameters["operation"] = json!("callback");
        parameters
    }

    #[test]
    fn verifies_a_header_mode_token() {
        let token = sign(
            &header_mode(json!({ "key": "key", "status": 2, "url": "http://server/document" })),
            SECRET,
        );
        let signed = verify_callback_token(&token, SECRET)
            .expect("the token should be verified")
            .signed()
            .expect("the claims should be usable");
        assert_eq!(signed.key, "key");
        assert_eq!(signed.status, 2);
        assert_eq!(signed.url.as_deref(), Some("http://server/document"));
    }

    #[test]
    fn verifies_a_body_mode_token() {
        let token = sign(
            &body_mode(json!({ "key": "key", "status": 4 })),
            SECRET,
        );
        let signed = verify_callback_token(&token, SECRET)
            .expect("the token should be verified")
            .signed()
            .expect("the claims should be usable");
        assert_eq!(signed.key, "key");
        assert_eq!(signed.status, 4);
        assert_eq!(signed.url, None);
    }

    #[test]
    fn rejects_a_token_signed_with_another_secret() {
        let token = sign(&header_mode(json!({ "key": "key", "status": 2 })), "not-the-secret");
        assert!(verify_callback_token(&token, SECRET).is_err());
    }

    #[test]
    fn rejects_a_token_issued_for_another_service() {
        let claims = json!({ "payload": { "key": "key", "status": 2 }, "operation": "command" });
        let token = sign(&claims, SECRET);
        assert!(verify_callback_token(&token, SECRET)
            .expect("the token should be verified")
            .signed()
            .is_err());
    }

    #[test]
    fn rejects_a_token_without_the_signed_parameters() {
        let token = sign(&json!({ "operation": "callback" }), SECRET);
        assert!(verify_callback_token(&token, SECRET)
            .expect("the token should be verified")
            .signed()
            .is_err());
    }

    #[test]
    fn a_token_must_describe_the_request_it_accompanies() {
        let signed = SignedCallback {
            key: "key".to_owned(),
            status: 2,
            url: Some("http://server/document".to_owned()),
        };
        let matching = OnlyOfficeCallback {
            key: Some("key".to_owned()),
            status: Some(2),
            url: Some("http://server/document".to_owned()),
            token: None,
        };
        assert!(claims_match_body(&signed, &matching));

        // The document server sends the parameters inside the token instead of the
        // body, so there is nothing to contradict.
        let token_only = OnlyOfficeCallback::default();
        assert!(claims_match_body(&signed, &token_only));

        // A token captured for another document must not be replayed.
        for (key, status, url) in [
            (Some("another".to_owned()), None, None),
            (None, Some(6), None),
            (None, None, Some("http://server/other".to_owned())),
        ] {
            let body = OnlyOfficeCallback {
                key,
                status,
                url,
                token: None,
            };
            assert!(!claims_match_body(&signed, &body));
        }
    }

    #[test]
    fn only_plain_http_urls_are_accepted_as_targets() {
        assert!(parse_target("http://atrium.io/file").is_ok());
        assert!(parse_target("https://atrium.io/file").is_ok());
        for target in [
            "file:///etc/passwd",
            "gopher://atrium.io/",
            "//atrium.io/file",
            "atrium.io/file",
        ] {
            assert!(
                parse_target(target).is_err(),
                "{target} should have been rejected"
            );
        }
    }

    #[test]
    fn only_atrium_hosts_are_accepted() {
        let config = Config {
            hostname: "atrium.io".to_owned(),
            ..Default::default()
        };
        assert!(is_atrium_host(&config, "atrium.io"));
        // The match is exact, so a suffix of the atrium hostname is not enough.
        for host in ["evil.example", "atrium.io.evil.example", "notatrium.io"] {
            assert!(!is_atrium_host(&config, host), "{host} should have been rejected");
        }
    }

    #[test]
    fn the_host_of_a_url_is_read_leniently() {
        // Document names may carry characters a strict uri parser rejects, and the
        // file to open is checked with this.
        assert_eq!(
            url_host("http://files1.atrium.io/dir/my doc.docx"),
            Some("files1.atrium.io")
        );
        assert_eq!(url_host("http://atrium.io:8080/dir/file"), Some("atrium.io"));
        assert_eq!(url_host("https://atrium.io/dir/file"), Some("atrium.io"));
        assert_eq!(url_host("http://[::1]:8080/dir/file"), Some("::1"));
        assert_eq!(
            url_host("http://user:pass@atrium.io/file"),
            Some("atrium.io")
        );
        for target in [
            "//atrium.io/file",
            "file:///etc/passwd",
            "atrium.io/file",
            "http:///file",
            "",
        ] {
            assert_eq!(url_host(target), None, "{target} should have no host");
        }
    }

    #[test]
    fn the_callback_token_is_read_from_the_header_first() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            "Bearer header-token".parse().expect("valid header value"),
        );
        assert_eq!(
            extract_callback_token(&headers, Some("body-token")),
            Some("header-token")
        );
    }

    #[test]
    fn the_callback_token_falls_back_to_the_body() {
        // Body mode (`services.CoAuthoring.token.outbox.inBody` is true): there
        // is no Authorization header, the token travels in the request body.
        assert_eq!(
            extract_callback_token(&HeaderMap::new(), Some("body-token")),
            Some("body-token")
        );

        // A header that is not a bearer token must not shadow the body token.
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            "Basic xyz".parse().expect("valid header value"),
        );
        assert_eq!(
            extract_callback_token(&headers, Some("body-token")),
            Some("body-token")
        );

        // No token in either place.
        assert_eq!(extract_callback_token(&headers, None), None);
        assert_eq!(extract_callback_token(&HeaderMap::new(), None), None);
    }
}