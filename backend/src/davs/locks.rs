use super::gates::{Gated, RealPath, Unlock};
use super::server::{BoxResult, Request, Response, WebdavServer};
use axum::body::Body;
use dashmap::{DashMap, Entry};
use headers::HeaderMap;
use hyper::{
    StatusCode,
    header::{CONTENT_TYPE, HeaderValue},
};
use std::{
    ops::Add,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tracing::debug;
use uuid::Uuid;

const LOCK_TIMEOUT: u64 = 24 * 60 * 60; // 24 hours in seconds

#[derive(Debug)]
pub struct LockInfo {
    token: String,
    expires_at: Instant,
}

pub type LockMap = Arc<DashMap<PathBuf, LockInfo>>;

impl WebdavServer {
    pub(super) fn check_lock(&self, path: &Path, headers: &HeaderMap) -> Result<(), StatusCode> {
        clean_expired_locks(&self.locks);

        // Extract all submitted lock tokens from the If header
        let tokens = Self::extract_if_lock_tokens(headers);

        // Check if the path itself or any of its parent directories are locked
        let mut current = Some(path);
        while let Some(p) = current {
            if let Some(lock) = self.locks.get(p) {
                // If a lock is found on the path or any parent directory,
                // the lock's token MUST be present in the If header
                if !tokens.contains(&lock.token) {
                    return Err(StatusCode::LOCKED);
                }
            }
            current = p.parent();
        }

        Ok(())
    }

    fn extract_if_lock_tokens(headers: &HeaderMap) -> Vec<String> {
        let mut tokens = Vec::new();
        let Some(value) = headers.get("If").and_then(|v| v.to_str().ok()) else {
            return tokens;
        };

        let mut in_parenthesis = false;
        let mut chars = value.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '(' => in_parenthesis = true,
                ')' => in_parenthesis = false,
                '<' if in_parenthesis => {
                    // Extract token until '>'
                    let mut token = String::new();
                    for next_c in chars.by_ref() {
                        if next_c == '>' {
                            break;
                        }
                        token.push(next_c);
                    }
                    tokens.push(token);
                }
                _ => {}
            }
        }
        tokens
    }

    pub(super) fn handle_lock(
        &self,
        real_path: &RealPath,
        req: Request,
        res: &mut Response,
    ) -> BoxResult<()> {
        let path = real_path.path();
        debug!("LockMap on lock: {:?}", self.locks);
        clean_expired_locks(&self.locks);

        let timeout_secs = parse_timeout_header(req.headers());
        let token = format!("opaquelocktoken:{}", Uuid::new_v4());

        match self.locks.entry(path.to_path_buf()) {
            Entry::Occupied(_) => {
                *res.status_mut() = StatusCode::LOCKED;
                *res.body_mut() = Body::from("Resource is already locked");
                return Ok(());
            }
            Entry::Vacant(v) => {
                v.insert(LockInfo {
                    token: token.clone(),
                    expires_at: Instant::now().add(Duration::from_secs(timeout_secs)),
                });
            }
        }

        // Timeout header in response
        let timeout_resp = if timeout_secs == u64::MAX {
            "Infinite".to_string()
        } else {
            format!("Second-{timeout_secs}")
        };
        res.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/xml; charset=utf-8"),
        );
        res.headers_mut()
            .insert("lock-token", format!("<{token}>").parse()?);
        res.headers_mut()
            .insert("Timeout", HeaderValue::from_str(&timeout_resp)?);

        *res.body_mut() = Body::from(format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<D:prop xmlns:D="DAV:"><D:lockdiscovery><D:activelock>
<D:locktoken><D:href>{}</D:href></D:locktoken>
<D:lockroot><D:href>{}</D:href></D:lockroot>
<D:timeout>{}</D:timeout>
</D:activelock></D:lockdiscovery></D:prop>"#,
            token,
            req.uri().path(),
            timeout_resp
        ));
        if real_path.is_miss() {
            *res.status_mut() = StatusCode::CREATED;
        }
        Ok(())
    }

    pub(super) fn handle_unlock(
        &self,
        ctx: &Gated<'_, Unlock>,
        req: Request,
        res: &mut Response,
    ) -> BoxResult<()> {
        let path = ctx.real_path.path();
        clean_expired_locks(&self.locks);

        debug!("LockMap on lock: {:?}", self.locks);

        // Extract Lock-Token header
        let token_header = req
            .headers()
            .get("Lock-Token")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim_matches(['<', '>'].as_ref()));
        let token_header = if let Some(t) = token_header {
            t
        } else {
            *res.status_mut() = StatusCode::BAD_REQUEST;
            *res.body_mut() = Body::from("Missing Lock-Token header");
            return Ok(());
        };

        // Check if lock exists and token matches
        match self.locks.entry(path.to_path_buf()) {
            Entry::Occupied(entry) => {
                if entry.get().token == token_header {
                    entry.remove();
                    *res.status_mut() = StatusCode::NO_CONTENT;
                } else {
                    *res.status_mut() = StatusCode::FORBIDDEN;
                    *res.body_mut() = Body::from("Lock-Token does not match");
                }
            }
            Entry::Vacant(_) => {
                *res.status_mut() = StatusCode::NOT_FOUND;
                *res.body_mut() = Body::from("No lock found on resource");
            }
        }
        Ok(())
    }
}

fn clean_expired_locks(locks: &DashMap<PathBuf, LockInfo>) {
    let now = Instant::now();
    locks.retain(|_, info| now < info.expires_at);
}

fn parse_timeout_header(headers: &HeaderMap<HeaderValue>) -> u64 {
    if let Some(timeout_header) = headers.get("Timeout")
        && let Ok(header_val) = timeout_header.to_str()
    {
        // Support comma-separated list, take the first understood
        for val in header_val.split(',') {
            let val = val.trim();
            if let Some(secs) = val.strip_prefix("Second-")
                && let Ok(secs) = secs.parse::<u64>()
                && secs > 0
            {
                return secs.min(LOCK_TIMEOUT);
            }
        }
    }
    LOCK_TIMEOUT
}
