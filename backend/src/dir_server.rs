use crate::configuration::HostType;
use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::IntoResponse,
};
use tower::util::ServiceExt;
use tower_http::services::ServeDir;

pub async fn dir_handler(
    app: HostType,
    req: Request<Body>,
) -> Result<impl IntoResponse, (StatusCode, &'static str)> {
    let app = match app {
        HostType::StaticApp(app) => app,
        _ => panic!("Service is not a static app !"),
    };

    ServeDir::new(app.target)
        .oneshot(req)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "could not serve dir"))
}
