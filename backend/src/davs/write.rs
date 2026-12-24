use super::gates::{Delete, Extract, Gate, Gated, Proppatch, Upload, is_root_contained};
use super::server::{ACCEPTED, BoxResult, Request, Response, WebdavServer};
use super::xml::{
    ensure_path_parent, res_multistatus, status_forbid, status_no_content, status_text,
};
use crate::davs::{
    dav_file::DavFile,
    headers::{Depth, Overwrite},
    zip,
};
use axum::body::Body;
use futures_util::{FutureExt, StreamExt};
use headers::{HeaderMap, HeaderMapExt};
use http_body_util::BodyExt;
use hyper::{StatusCode, header::HeaderValue};
use quick_xml::{
    Reader,
    escape::escape,
    events::{BytesText, Event},
};
use std::{
    fs::{FileTimes, set_times},
    io::Error,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{fs, io::AsyncWriteExt};
use tokio_util::io::StreamReader;
use tracing::{debug, error};

impl WebdavServer {
    pub(super) async fn handle_upload(
        &self,
        ctx: &Gated<'_, Upload>,
        req: Request,
        res: &mut Response,
    ) -> BoxResult<()> {
        let real_path = ctx.real_path;
        let key = ctx.dav.key;
        ensure_path_parent(real_path.path()).await?;

        let mut file = if let Ok(v) = DavFile::create(real_path.path(), key).await {
            v
        } else {
            {
                *res.status_mut() = StatusCode::CONFLICT;
                *res.body_mut() = Body::from("Cannot create file at given path");
            };
            return Ok(());
        };

        let (parts, body) = req.into_parts();
        let body_stream = body.into_data_stream();
        let body_with_io_error = body_stream.map(|result| result.map_err(std::io::Error::other));
        let mut body_reader = StreamReader::new(body_with_io_error);

        if let Err(e) = tokio::io::copy(&mut body_reader, &mut file).await {
            *res.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            *res.body_mut() = Body::from("error writing file");
            error!(
                "WARNING: The file creation on {}{} encountered an error: {}. The file was not created or was deleted !",
                parts
                    .headers
                    .get(http::header::HOST)
                    .unwrap_or(&HeaderValue::from_static("<no host>"))
                    .to_str()
                    .unwrap_or_default(),
                parts.uri,
                e
            );
            if let Err(e) = fs::remove_file(real_path.path()).await {
                error!(
                    "Failed to remove partial file {:?}: {}",
                    real_path.path(),
                    e
                );
            }
            return Ok(());
        };

        file.shutdown().await?;

        if let Some(h) = parts.headers.get("X-OC-Mtime")
            && let Ok(h) = h.to_str()
            && let Ok(t) = h.parse::<u64>()
            && let Some(mtime) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(t))
            && mtime <= SystemTime::now() + Duration::from_secs(86_400)
            && set_times(real_path.path(), FileTimes::new().set_modified(mtime)).is_ok()
        {
            // Respond with the appropriate header on success
            res.headers_mut().insert("X-OC-Mtime", ACCEPTED.clone());
        };

        *res.status_mut() = StatusCode::CREATED;
        Ok(())
    }

    pub(super) async fn handle_delete(
        &self,
        ctx: &Gated<'_, Delete>,
        res: &mut Response,
    ) -> BoxResult<()> {
        let real_path = ctx.real_path;
        let path = real_path.path();
        if real_path.is_dir() {
            fs::remove_dir_all(path).await?;
            self.locks.retain(|p, _| !p.starts_with(path));
        } else {
            fs::remove_file(path).await?;
            self.locks.remove(path);
        }

        status_no_content(res);
        Ok(())
    }

    pub(super) async fn handle_mkcol(
        &self,
        ctx: &Gated<'_, Upload>,
        res: &mut Response,
    ) -> BoxResult<()> {
        let path = ctx.real_path.path();
        if fs::create_dir(path).await.is_ok() {
            *res.status_mut() = StatusCode::CREATED;
            Ok(())
        } else {
            *res.status_mut() = StatusCode::CONFLICT;
            Ok(())
        }
    }

    pub(super) async fn handle_proppatch(
        &self,
        req: Request,
        ctx: &Gated<'_, Proppatch>,
        res: &mut Response,
    ) -> BoxResult<()> {
        let path = ctx.real_path.path();
        let output: String;
        // The request path is echoed back into the xml body, and `&` is a legal
        // uri path character, so it has to be escaped to keep the response
        // well-formed.
        let req_path = escape(req.uri().path()).into_owned();
        if let Ok(modtime) = Self::extract_lastmodified_value(req).await {
            // Validate timestamp is within a reasonable range
            if UNIX_EPOCH + Duration::from_secs(modtime)
                > SystemTime::now() + Duration::from_secs(86_400)
            {
                status_forbid(res);
                return Ok(());
            }
            std::fs::set_times(
                path,
                std::fs::FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(modtime)),
            )?;
            output = format!(
                r#"
                    <D:response>
                      <D:href>{req_path}</D:href>
                      <D:propstat>
                        <D:prop>
                          <D:lastmodified xmlns="DAV:">{modtime}</D:lastmodified>
                        </D:prop>
                        <D:status>HTTP/1.1 200 OK</D:status>
                      </D:propstat>
                    </D:response>
                "#
            );
        } else {
            output = format!(
                r#"
                <D:response>
                    <D:href>{req_path}</D:href>
                    <D:propstat>
                        <D:prop>
                        </D:prop>
                        <D:status>HTTP/1.1 403 Forbidden</D:status>
                    </D:propstat>
                </D:response>
                "#
            );
        }
        res_multistatus(res, &output);
        Ok(())
    }

    async fn extract_lastmodified_value(req: Request) -> BoxResult<u64> {
        let body = req.into_body().collect().await?.to_bytes();
        let xml_body = String::from_utf8(body.to_vec())?;

        let mut in_lastmodified_tag = false;
        let mut lastmodified_value = BytesText::new("");

        let mut reader = Reader::from_str(&xml_body);
        loop {
            match reader.read_event() {
                Err(e) => return Err(Box::new(e)),
                Ok(Event::Eof) => break,
                Ok(Event::Start(e)) => {
                    in_lastmodified_tag = e.name().as_ref() == "lastmodified";
                }
                Ok(Event::End(_)) => {
                    in_lastmodified_tag = false;
                }
                Ok(Event::Text(e)) if in_lastmodified_tag => {
                    lastmodified_value = e;
                    break;
                }
                _ => (),
            }
        }
        Ok(lastmodified_value.parse::<u64>()?)
    }

    // `G` is left generic because COPY and MOVE share this handler but gate
    // with different requirements.
    pub(super) async fn handle_copymove<G: Gate>(
        &self,
        ctx: &Gated<'_, G>,
        req: Request,
        res: &mut Response,
    ) -> BoxResult<()> {
        let real_path = ctx.real_path;
        let dav_path = ctx.dav.directory.as_str();
        let path = real_path.path();
        // get and check headers.
        let overwrite = req.headers().typed_get::<Overwrite>().is_none_or(|o| o.0);
        let depth = match req.headers().typed_get::<Depth>() {
            Some(Depth::Infinity) | None => Depth::Infinity,
            Some(Depth::Zero) if req.method().as_str() == "COPY" => Depth::Zero,
            _ => {
                *res.status_mut() = StatusCode::BAD_REQUEST;
                return Ok(());
            }
        };

        // decode and validate destination.
        let mut dest = if let Some(dest) = self.extract_dest(req.headers(), dav_path).await {
            dest
        } else {
            *res.status_mut() = StatusCode::FORBIDDEN;
            return Ok(());
        };

        // Fails if we try to move a folder in place of the root directory itself
        if real_path.is_dir() && dest.path() == &PathBuf::from(dav_path) {
            *res.status_mut() = StatusCode::FORBIDDEN;
            return Ok(());
        }

        // Fails if collection parent does not exist
        if dest.path().parent().is_none()
            || !dest
                .path()
                .parent()
                .ok_or(Error::other("no parent"))?
                .exists()
        {
            *res.status_mut() = StatusCode::CONFLICT;
            return Ok(());
        }

        // Fails if exists and overwrite is false
        if !overwrite && dest.exists() {
            *res.status_mut() = StatusCode::PRECONDITION_FAILED;
            return Ok(());
        }

        // Fails if source == dest
        if path == dest.path() {
            *res.status_mut() = StatusCode::FORBIDDEN;
            return Ok(());
        }

        // see if we need to delete the destination first
        if real_path.is_dir()
            && dest.exists()
            && dest.is_dir()
            && overwrite
            && depth != Depth::Zero
            && fs::remove_dir_all(dest.path()).await.is_err()
        {
            *res.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            return Ok(());
        }

        // COPY or MOVE
        if req.method().as_str() == "COPY" {
            Self::do_copy(path, dest.path(), dest.path(), dest.is_dir(), depth).await?;
            if overwrite && dest.exists() {
                *res.status_mut() = StatusCode::NO_CONTENT;
            } else {
                *res.status_mut() = StatusCode::CREATED;
            }
        } else {
            // if the source is a file but the destination is a directory, alter the destination
            if real_path.is_file() && dest.is_dir() {
                dest.push(
                    real_path
                        .path()
                        .file_name()
                        .ok_or(Error::other("no path"))?
                        .into(),
                );
            }
            if real_path.is_dir() && dest.is_file() && dest.exists() {
                *res.status_mut() = StatusCode::NO_CONTENT;
            } else {
                fs::rename(path, dest.path()).await?;
                if real_path.is_dir() {
                    self.locks.retain(|p, _| !p.starts_with(path));
                } else {
                    self.locks.remove(path);
                }
                if dest.exists() {
                    *res.status_mut() = StatusCode::NO_CONTENT;
                } else {
                    *res.status_mut() = StatusCode::CREATED;
                }
            }
        }
        Ok(())
    }

    fn do_copy<'a>(
        source: &'a Path,
        topdest: &'a Path,
        dest: &'a Path,
        dest_is_dir_or_to_be: bool,
        depth: Depth,
    ) -> futures_util::future::BoxFuture<'a, Result<(), std::io::Error>> {
        async move {
            // when doing "COPY /a/b /a/b/c make sure we don't recursively
            // copy /a/b/c/ into /a/b/c.
            if source == topdest {
                return Ok(());
            }

            // source must exist.
            let meta = fs::metadata(source).await?;

            // create dest if directory
            if dest_is_dir_or_to_be {
                fs::create_dir(dest).await.ok();
            }

            // if it's a file we can overwrite it.
            if meta.is_file() {
                let destfile = if dest_is_dir_or_to_be {
                    dest.join(
                        source
                            .file_name()
                            .ok_or_else(|| Error::other("could not extract file name"))?,
                    )
                } else {
                    dest.to_path_buf()
                };
                return match fs::copy(source, &destfile).await {
                    Ok(_) => Ok(()),
                    Err(e) => {
                        debug!("do_copy: fs::copy error: {:?}", e);
                        Err(e)
                    }
                };
            }

            // only recurse when Depth > 0.
            if depth == Depth::Zero {
                return Ok(());
            }

            let mut entries = match fs::read_dir(source).await {
                Ok(entries) => entries,
                Err(e) => {
                    debug!("do_copy: fs::read_dir error: {:?}", e);
                    return Err(e);
                }
            };

            while let Some(dirent) = entries.next_entry().await? {
                // NOTE: dirent.metadata() behaves like symlink_metadata()
                let meta = dirent.metadata().await?;
                let name = dirent.file_name();
                let nsrc = source.join(&name);
                let ndest = dest.join(&name);

                // recurse
                Self::do_copy(&nsrc, topdest, &ndest, meta.is_dir(), depth).await?;
            }

            Ok(())
        }
        .boxed()
    }

    /// `POST /path/to/archive.zip?extract`
    ///
    /// Extracts the archive into a sibling folder named after it.
    pub(super) async fn handle_extract_zip(
        &self,
        ctx: &Gated<'_, Extract>,
        headers: &HeaderMap,
        res: &mut Response,
    ) -> BoxResult<()> {
        let real_path = ctx.real_path;
        let key = ctx.dav.key;
        let path = real_path.path();

        // The resource (already gated as an existing file) must be a .zip archive.
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|name| !name.to_lowercase().ends_with(".zip"))
        {
            status_text(res, StatusCode::BAD_REQUEST, "File is not a zip archive");
            return Ok(());
        }

        // The archive is extracted into a sibling folder named after its stem.
        let (parent_dir, folder_name) =
            match (path.parent(), path.file_stem().and_then(|s| s.to_str())) {
                (Some(parent), Some(name)) if !name.is_empty() => (parent, name),
                _ => {
                    status_text(res, StatusCode::BAD_REQUEST, "Invalid archive name");
                    return Ok(());
                }
            };
        let target_dir = parent_dir.join(folder_name);

        // The extraction target (and its ancestors) must not be locked.
        if let Err(status) = self.check_lock(&target_dir, headers) {
            status_text(res, status, "Target directory is locked");
            return Ok(());
        }

        // Create the target directory and enforce the dav symlink policy on it.
        if let Err(e) = prepare_extract_target(
            &target_dir,
            real_path.base_path(),
            real_path.allow_symlinks(),
        )
        .await
        {
            match e {
                TargetError::Conflicts => {
                    status_text(
                        res,
                        StatusCode::CONFLICT,
                        "A file with the target folder name already exists",
                    );
                }
                TargetError::Unsafe | TargetError::PermissionDenied => {
                    status_forbid(res);
                }
                TargetError::Io(msg) => {
                    error!(
                        "Failed to prepare extraction target {}: {msg}",
                        target_dir.display()
                    );
                    status_text(
                        res,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to create directory",
                    );
                }
            }
            return Ok(());
        }

        match zip::extract(path, &target_dir, key).await {
            Ok(()) => status_text(res, StatusCode::OK, "Extraction successful"),
            Err(zip::ExtractError::BadArchive(msg)) => {
                status_text(
                    res,
                    StatusCode::BAD_REQUEST,
                    format!("Invalid zip archive: {msg}"),
                );
            }
            Err(zip::ExtractError::PermissionDenied) => {
                status_forbid(res);
            }
            Err(zip::ExtractError::Io(msg)) => {
                error!(
                    "Failed to extract {} into {}: {msg}",
                    path.display(),
                    target_dir.display()
                );
                status_text(res, StatusCode::INTERNAL_SERVER_ERROR, "Extraction failed");
            }
        }
        Ok(())
    }
}

/// Error returned by [`prepare_extract_target`].
enum TargetError {
    /// A file already occupies the target path.
    Conflicts,
    /// The target escapes the dav base, violating the dav symlink policy.
    Unsafe,
    /// The process lacks the permission to write the target.
    PermissionDenied,
    /// A filesystem error occurred.
    Io(String),
}

/// Creates the directory a zip archive is extracted into, if it does not
/// exist yet.
///
/// A pre-existing target must be a directory that stays within the dav base
/// (e.g. a symlinked directory pointing outside is rejected when the dav
/// does not allow symlinks). A freshly created target is one level under the
/// zip file's parent, which was already validated by [`RealPath`], so it can
/// never escape the base.
async fn prepare_extract_target(
    target: &Path,
    base: &Path,
    allow_symlinks: bool,
) -> Result<(), TargetError> {
    // Classify the target, following symlinks like the rest of the server.
    let existing = match fs::metadata(target).await {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(TargetError::PermissionDenied);
        }
        Err(e) => return Err(TargetError::Io(e.to_string())),
    };

    if let Some(meta) = existing {
        // A file (or a symlink to a file) occupying the target path is a
        // conflict.
        if !meta.is_dir() {
            return Err(TargetError::Conflicts);
        }
        if !allow_symlinks && !is_root_contained(target, base).await {
            return Err(TargetError::Unsafe);
        }
        return Ok(());
    }

    fs::create_dir_all(target).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            TargetError::PermissionDenied
        } else {
            TargetError::Io(e.to_string())
        }
    })
}
