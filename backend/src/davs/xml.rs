use super::server::{BoxResult, Response};
use axum::body::Body;
use hyper::{
    StatusCode,
    header::{CONTENT_TYPE, HeaderValue},
};
use std::{borrow::Cow, path::Path, time::SystemTime};
use tokio::fs;

pub(super) async fn ensure_path_parent(path: &Path) -> BoxResult<()> {
    if let Some(parent) = path.parent()
        && fs::symlink_metadata(parent).await.is_err()
    {
        fs::create_dir_all(&parent).await?;
    }

    Ok(())
}

pub(super) fn res_multistatus(res: &mut Response, content: &str) {
    *res.status_mut() = StatusCode::MULTI_STATUS;
    res.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    *res.body_mut() = Body::from(format!(
        r#"<?xml version="1.0" encoding="utf-8" ?>
<D:multistatus xmlns:D="DAV:">
{content}
</D:multistatus>"#,
    ));
}

/// Sets `status` and a plain-text `body` on the response.
pub(super) fn status_text(res: &mut Response, status: StatusCode, body: impl Into<Body>) {
    *res.status_mut() = status;
    *res.body_mut() = body.into();
}

pub(super) fn status_forbid(res: &mut Response) {
    status_text(res, StatusCode::FORBIDDEN, "Forbidden");
}

pub(super) fn status_not_found(res: &mut Response) {
    status_text(res, StatusCode::NOT_FOUND, "Not Found");
}

pub(super) fn status_no_content(res: &mut Response) {
    *res.status_mut() = StatusCode::NO_CONTENT;
}

pub(super) fn status_method_not_allowed(res: &mut Response) {
    *res.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
    *res.body_mut() = Body::from("Method not allowed");
}

pub(super) fn get_file_name(path: &Path) -> BoxResult<&str> {
    path.file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| format!("Failed to get file name of `{}`", path.display()).into())
}

pub(super) fn set_webdav_headers(res: &mut Response) {
    res.headers_mut().insert(
        "Allow",
        HeaderValue::from_static("GET,HEAD,PUT,OPTIONS,DELETE,PROPFIND,COPY,MOVE"),
    );
    res.headers_mut()
        .insert("DAV", HeaderValue::from_static("1,2"));
}

pub(super) fn to_timestamp(time: &SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis()) as u64
}

pub(super) fn normalize_path<P: AsRef<Path>>(path: P) -> String {
    let path = path.as_ref().to_str().unwrap_or_default();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    }
}

pub fn encode_uri(v: &str) -> String {
    let parts: Vec<_> = v.split('/').map(urlencoding::encode).collect();
    parts.join("/")
}

pub fn decode_uri(v: &str) -> Option<Cow<'_, str>> {
    percent_encoding::percent_decode(v.as_bytes())
        .decode_utf8()
        .ok()
}
