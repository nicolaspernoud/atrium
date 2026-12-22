// Some of this code is loosely inspired from https://github.com/sigoden/dufs
/*
The MIT License (MIT)

Copyright (c) sigoden(2022)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
*/
use super::model::Dav;
use super::{
    gates::{
        Copy, Delete, Extract, Move, Proppatch, Read, RealPath, RealPathError, Unlock, Upload, gate,
    },
    locks::LockMap,
    xml::{
        decode_uri, set_webdav_headers, status_forbid, status_method_not_allowed, status_not_found,
    },
};
use crate::{configuration::HostType, utils::extract_query_pairs};
use axum::{body::Body, extract::ConnectInfo};
use dashmap::DashMap;
use headers::HeaderMap;
use http_body_util::BodyExt;
use hyper::{Method, StatusCode, Uri, header::HeaderValue};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, LazyLock},
};
use tokio::fs;
use tracing::{debug, error};

pub type Request = hyper::Request<Body>;
pub type Response = hyper::Response<Body>;

pub type BoxResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(super) static APPLICATION_JSON: HeaderValue = HeaderValue::from_static("application/json");
pub(super) static ACCEPTED: HeaderValue = HeaderValue::from_static("accepted");

static WEBDAV_SERVER: LazyLock<WebdavServer> = LazyLock::new(WebdavServer::new);

pub async fn webdav_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    host_type: HostType,
    mut req: Request,
) -> Response {
    // If the middleware modified the HostType, it's in the extensions
    let dav = if let Some(HostType::Dav(dav)) = req.extensions_mut().remove::<HostType>() {
        dav
    } else {
        match host_type {
            HostType::Dav(app) => app,
            _ => panic!("Service is not a dav !"),
        }
    };

    WEBDAV_SERVER.call(req, addr, &dav).await
}

pub struct WebdavServer {
    pub(super) locks: LockMap,
}

impl WebdavServer {
    pub fn new() -> Self {
        Self {
            locks: Arc::new(DashMap::new()),
        }
    }

    pub async fn call(&self, req: Request, addr: SocketAddr, dav: &Dav) -> Response {
        let method = req.method().clone();
        let uri = req.uri().clone();

        match self.handle(req, dav).await {
            Ok(res) => {
                debug!(r#"{} "{} {}" - {}"#, addr.ip(), method, uri, res.status());
                res
            }
            Err(err) => {
                let mut res = Response::default();
                let status = StatusCode::INTERNAL_SERVER_ERROR;
                *res.status_mut() = status;
                error!(
                    r#"{} "{} {}" - {} {}"#,
                    addr.ip(),
                    method,
                    uri,
                    res.status(),
                    err
                );
                res
            }
        }
    }

    pub async fn handle(&self, req: Request, dav: &Dav) -> BoxResult<Response> {
        let mut res = Response::default();
        let head_only = req.method() == Method::HEAD;

        let real_path =
            match RealPath::new(&dav.directory, req.uri().path(), dav.allow_symlinks).await {
                Ok(v) => v,
                Err(RealPathError::Forbidden) => {
                    status_forbid(&mut res);
                    return Ok(res);
                }
                Err(RealPathError::NotFound) => {
                    status_not_found(&mut res);
                    return Ok(res);
                }
            };

        let query = extract_query_pairs(req.uri().query().unwrap_or_default());

        // Perform WebDAV lock checking before dispatching
        let lock_check_result = match req.method() {
            &Method::PUT | &Method::DELETE | &Method::POST => {
                self.check_lock(real_path.path(), req.headers())
            }
            m => match m.as_str() {
                "PROPPATCH" | "MKCOL" => self.check_lock(real_path.path(), req.headers()),
                "COPY" => {
                    if let Some(dest) = self.extract_dest(req.headers(), &dav.directory).await {
                        self.check_lock(dest.path(), req.headers())
                    } else {
                        Ok(())
                    }
                }
                "MOVE" => {
                    if let Err(status) = self.check_lock(real_path.path(), req.headers()) {
                        Err(status)
                    } else if let Some(dest) =
                        self.extract_dest(req.headers(), &dav.directory).await
                    {
                        self.check_lock(dest.path(), req.headers())
                    } else {
                        Ok(())
                    }
                }
                _ => Ok(()),
            },
        };

        if let Err(status) = lock_check_result {
            *res.status_mut() = status;
            *res.body_mut() = Body::from("Resource is locked");
            return Ok(res);
        }

        match req.method() {
            &Method::GET | &Method::HEAD => {
                let Some(ctx) = gate::<Read>(&real_path, dav, &mut res) else {
                    return Ok(res);
                };
                if ctx.real_path.is_dir() {
                    if let Some(search_str) = query.get("q") {
                        let q = decode_uri(search_str).unwrap_or_default();
                        self.handle_query_dir(&ctx, &q, &mut res).await?;
                    } else if query.contains_key("diskusage") {
                        self.handle_disk_usage(&ctx, &mut res).await?;
                    } else {
                        Self::handle_zip_dir(&ctx, head_only, &mut res)?;
                    }
                } else {
                    let inline = query.contains_key("inline");
                    self.handle_send_file(&ctx, req.headers(), head_only, &mut res, inline)
                        .await?;
                }
            }
            &Method::OPTIONS => {
                set_webdav_headers(&mut res);
            }
            &Method::PUT => {
                let Some(ctx) = gate::<Upload>(&real_path, dav, &mut res) else {
                    return Ok(res);
                };
                self.handle_upload(&ctx, req, &mut res).await?;
            }
            &Method::DELETE => {
                let Some(ctx) = gate::<Delete>(&real_path, dav, &mut res) else {
                    return Ok(res);
                };
                self.handle_delete(&ctx, &mut res).await?;
            }
            &Method::POST => {
                if query.contains_key("extract") {
                    let Some(ctx) = gate::<Extract>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    self.handle_extract_zip(&ctx, req.headers(), &mut res)
                        .await?;
                } else {
                    status_method_not_allowed(&mut res);
                }
            }
            method => match method.as_str() {
                "PROPFIND" => {
                    let Some(ctx) = gate::<Read>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    if ctx.real_path.is_dir() {
                        self.handle_propfind_dir(&ctx, req.headers(), &mut res)
                            .await?;
                    } else {
                        self.handle_propfind_file(&ctx, &mut res).await?;
                    }
                }
                "PROPPATCH" => {
                    let Some(ctx) = gate::<Proppatch>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    self.handle_proppatch(req, &ctx, &mut res).await?;
                }
                "MKCOL" => {
                    let Some(ctx) = gate::<Upload>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    // An existing resource is a 405 for MKCOL, not a 404, so
                    // the state check stays out of the gate.
                    if !ctx.real_path.is_miss() {
                        status_method_not_allowed(&mut res);
                    } else if !req.into_body().collect().await?.to_bytes().is_empty() {
                        *res.status_mut() = StatusCode::UNSUPPORTED_MEDIA_TYPE;
                        *res.body_mut() = Body::from("Unsupported Media Type");
                    } else {
                        self.handle_mkcol(&ctx, &mut res).await?;
                    }
                }
                "COPY" => {
                    let Some(ctx) = gate::<Copy>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    self.handle_copymove(&ctx, req, &mut res).await?;
                }
                "MOVE" => {
                    let Some(ctx) = gate::<Move>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    self.handle_copymove(&ctx, req, &mut res).await?;
                }
                "LOCK" => {
                    self.handle_lock(&real_path, req, &mut res)?;
                }
                "UNLOCK" => {
                    let Some(ctx) = gate::<Unlock>(&real_path, dav, &mut res) else {
                        return Ok(res);
                    };
                    self.handle_unlock(&ctx, req, &mut res)?;
                }
                _ => {
                    status_method_not_allowed(&mut res);
                }
            },
        }
        Ok(res)
    }

    pub(super) async fn extract_dest(
        &self,
        headers: &HeaderMap<HeaderValue>,
        dav_path: &str,
    ) -> Option<Destination> {
        let dest = headers.get("Destination")?.to_str().ok()?;
        let uri: Uri = dest.parse().ok()?;
        let dest = RealPath::extract_path(uri.path(), dav_path)?;
        Some(Destination::new(dest, uri.to_string().ends_with('/')).await)
    }
}

pub(super) enum Destination {
    ExistingDir(PathBuf),
    DirToBe(PathBuf),
    ExistingFile(PathBuf),
    FileToBe(PathBuf),
}

impl Destination {
    async fn new(dest: PathBuf, is_new_dir: bool) -> Destination {
        let Ok(meta) = fs::symlink_metadata(&dest).await else {
            return if is_new_dir {
                Destination::DirToBe(dest)
            } else {
                Destination::FileToBe(dest)
            };
        };

        if meta.is_symlink() {
            // Resolve the link target; a broken symlink is treated as an existing file entry
            return match fs::metadata(&dest).await {
                Ok(m) if m.is_file() => Destination::ExistingFile(dest),
                Ok(m) if m.is_dir() => Destination::ExistingDir(dest),
                _ => Destination::ExistingFile(dest),
            };
        }

        if meta.is_file() {
            Destination::ExistingFile(dest)
        } else {
            Destination::ExistingDir(dest)
        }
    }

    pub(super) fn exists(&self) -> bool {
        match self {
            Destination::ExistingDir(_) | Destination::ExistingFile(_) => true,
            Destination::DirToBe(_) | Destination::FileToBe(_) => false,
        }
    }

    pub(super) fn is_dir(&self) -> bool {
        match self {
            Destination::ExistingDir(_) | Destination::DirToBe(_) => true,
            Destination::ExistingFile(_) | Destination::FileToBe(_) => false,
        }
    }

    pub(super) fn is_file(&self) -> bool {
        !self.is_dir()
    }

    pub(super) fn path(&self) -> &PathBuf {
        match self {
            Destination::ExistingDir(p)
            | Destination::DirToBe(p)
            | Destination::ExistingFile(p)
            | Destination::FileToBe(p) => p,
        }
    }

    pub(super) fn push(&mut self, path: PathBuf) {
        match self {
            Destination::ExistingDir(p)
            | Destination::DirToBe(p)
            | Destination::ExistingFile(p)
            | Destination::FileToBe(p) => p.push(path),
        }
    }
}
