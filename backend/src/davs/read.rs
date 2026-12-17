use super::gates::{Gated, Read, RealPath, is_root_contained};
use super::server::{APPLICATION_JSON, BoxResult, Response, WebdavServer};
use super::xml::{
    encode_uri, get_file_name, normalize_path, res_multistatus, status_forbid, status_not_found,
    to_timestamp,
};
use crate::davs::{dav_file::DavFile, dav_file::decrypted_size_from_file, zip};
use async_walkdir::WalkDir;
use axum::body::Body;
use futures_util::{
    FutureExt, StreamExt,
    future::BoxFuture,
    task::{Context, Poll},
};
use headers::{
    AcceptRanges, ContentType, HeaderMap, HeaderMapExt, IfModifiedSince, IfNoneMatch, IfRange,
    Range,
};
use hyper::{
    StatusCode,
    header::{
        CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderValue, RANGE,
    },
};
use quick_xml::escape::escape;
use serde::Serialize;
use std::{
    io::{Error, SeekFrom},
    path::Path,
    pin::Pin,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt},
};
use tokio_util::{io::ReaderStream, sync::CancellationToken};
use tracing::{debug, error};

const BUF_SIZE: usize = 65536;
const MAX_PROP_FIND_ENTRIES: usize = 10000;

impl WebdavServer {
    pub(super) async fn handle_query_dir(
        &self,
        ctx: &Gated<'_, Read>,
        query: &str,
        res: &mut Response,
    ) -> BoxResult<()> {
        let real_path = ctx.real_path;
        let key = ctx.dav.key;
        let mut paths: Vec<PathItem> = vec![];
        let mut walkdir = WalkDir::new(real_path.path());
        const MAX_ENTRIES: usize = 10000;
        while let Some(entry) = walkdir.next().await {
            if paths.len() >= MAX_ENTRIES {
                break;
            }
            if let Ok(entry) = entry {
                if !entry
                    .file_name()
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(&query.to_lowercase())
                {
                    continue;
                }
                if let Ok(child_real_path) = RealPath::new_from_path(
                    entry.path(),
                    real_path.base_path().to_path_buf(),
                    real_path.allow_symlinks(),
                )
                .await
                    && let Ok(Some(item)) = self.to_pathitem(&child_real_path, &key).await
                {
                    paths.push(item);
                }
            }
        }
        let j = serde_json::to_string(&paths)?;
        res.headers_mut()
            .insert(CONTENT_TYPE, APPLICATION_JSON.clone());
        *res.body_mut() = Body::from(j);
        Ok(())
    }

    pub(super) async fn handle_disk_usage(
        &self,
        ctx: &Gated<'_, Read>,
        res: &mut http::Response<Body>,
    ) -> BoxResult<()> {
        let full_path = fs::canonicalize(ctx.real_path.path()).await?;
        let du = crate::sysinfo::disk_info(full_path).await?;
        let j = serde_json::to_string(&du)?;
        res.headers_mut()
            .insert(CONTENT_TYPE, APPLICATION_JSON.clone());
        *res.body_mut() = Body::from(j);
        Ok(())
    }

    pub(super) fn handle_zip_dir(
        ctx: &Gated<'_, Read>,
        head_only: bool,
        res: &mut Response,
    ) -> BoxResult<()> {
        let key = ctx.dav.key;
        let path = ctx.real_path.path();
        let (writer, reader) = tokio::io::duplex(BUF_SIZE);
        let filename = get_file_name(path)?;
        res.headers_mut().insert(
            CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!(
                "attachment; filename=\"{}.zip\"",
                encode_uri(filename),
            ))?,
        );
        res.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
        if head_only {
            return Ok(());
        }
        let token = CancellationToken::new();
        let path = path.to_owned();
        let token_clone = token.clone();
        tokio::spawn(async move {
            if let Err(e) = zip::zip_dir(writer, &path, key, token_clone).await {
                error!("Failed to zip {}, {}", path.display(), e);
            }
        });
        *res.body_mut() = Body::from_stream(CancelOnDrop::new(ReaderStream::new(reader), token));
        Ok(())
    }

    pub(super) async fn handle_send_file(
        &self,
        ctx: &Gated<'_, Read>,
        headers: &HeaderMap<HeaderValue>,
        head_only: bool,
        res: &mut Response,
        inline_file: bool,
    ) -> BoxResult<()> {
        let path = ctx.real_path.path();
        let key = ctx.dav.key;
        let mut file = DavFile::open(path, key).await?;

        let mut use_range = true;
        if let Some((etag, last_modified)) = file.cache_headers().await {
            let cached = {
                if let Some(if_none_match) = headers.typed_get::<IfNoneMatch>() {
                    !if_none_match.precondition_passes(&etag)
                } else if let Some(if_modified_since) = headers.typed_get::<IfModifiedSince>() {
                    !if_modified_since.is_modified(last_modified.into())
                } else {
                    false
                }
            };
            if cached {
                *res.status_mut() = StatusCode::NOT_MODIFIED;
                return Ok(());
            }

            res.headers_mut().typed_insert(last_modified);
            res.headers_mut().typed_insert(etag.clone());

            if headers.typed_get::<Range>().is_some() {
                use_range = headers.typed_get::<IfRange>().is_none_or(|if_range| {
                    !if_range.is_modified(Some(&etag), Some(&last_modified))
                });
            } else {
                use_range = false;
            }
        }

        let range = if use_range {
            parse_range(headers)
        } else {
            None
        };

        if let Some(mime) = mime_guess::from_path(path).first() {
            res.headers_mut().typed_insert(ContentType::from(mime));
        } else {
            res.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
        }

        let filename = get_file_name(path)?;
        if inline_file {
            res.headers_mut()
                .insert(CONTENT_DISPOSITION, HeaderValue::from_str("inline")?);
        } else {
            res.headers_mut().insert(
                CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!(
                    "attachment; filename=\"{}\"",
                    encode_uri(filename),
                ))?,
            );
        }

        res.headers_mut().typed_insert(AcceptRanges::bytes());

        let size = file.len().await;

        if let Some(range) = range {
            debug!("Requesting range: {:?}", range);
            let (start, end) = match range {
                RangeValue::Range(start, end) => (
                    start,
                    end.unwrap_or(size.saturating_sub(1))
                        .min(size.saturating_sub(1)),
                ),
                RangeValue::Suffix(suffix) => {
                    let suffix = suffix.min(size);
                    (size.saturating_sub(suffix), size.saturating_sub(1))
                }
            };

            if start > end || start >= size {
                *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                res.headers_mut()
                    .insert(CONTENT_RANGE, format!("bytes */{size}").parse()?);
                return Ok(());
            }

            let part_size = end - start + 1;
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            let content_range = format!("bytes {}-{}/{}", start, end, size);
            res.headers_mut()
                .insert(CONTENT_RANGE, content_range.parse()?);
            res.headers_mut()
                .insert(CONTENT_LENGTH, format!("{part_size}").parse()?);
            if head_only {
                return Ok(());
            }

            file.seek(SeekFrom::Start(start)).await?;
            let reader = file.take(part_size);
            *res.body_mut() = Body::from_stream(ReaderStream::new(reader));
        } else {
            res.headers_mut()
                .insert(CONTENT_LENGTH, format!("{size}").parse()?);
            if head_only {
                return Ok(());
            }
            // Buffer the file to reduce syscalls and improve throughput
            let reader = tokio::io::BufReader::with_capacity(BUF_SIZE, file);
            *res.body_mut() = Body::from_stream(ReaderStream::new(reader));
        }
        Ok(())
    }

    pub(super) async fn handle_propfind_dir(
        &self,
        ctx: &Gated<'_, Read>,
        headers: &HeaderMap<HeaderValue>,
        res: &mut Response,
    ) -> BoxResult<()> {
        let real_path = ctx.real_path;
        let key = ctx.dav.key;
        let depth: u32 = match headers.get("depth") {
            Some(v) => {
                let v_str = v.to_str().unwrap_or_default();
                if v_str == "infinity" {
                    u32::MAX
                } else if let Ok(v) = v_str.parse::<u32>() {
                    v
                } else {
                    *res.status_mut() = StatusCode::BAD_REQUEST;
                    return Ok(());
                }
            }
            None => 1,
        };
        let mut paths = vec![
            self.to_pathitem(real_path, &key)
                .await?
                .ok_or(Error::other("no paths"))?,
        ];
        if depth != 0 {
            if let Ok(child) = self
                .list_dir_recursive(
                    real_path,
                    &key,
                    depth,
                    MAX_PROP_FIND_ENTRIES.saturating_sub(paths.len()),
                )
                .await
            {
                paths.extend(child);
            } else {
                status_forbid(res);
                return Ok(());
            }
        }
        let output: String = paths.iter().map(|v| v.to_dav_xml("/")).collect();
        res_multistatus(res, &output);
        Ok(())
    }

    pub(super) async fn handle_propfind_file(
        &self,
        ctx: &Gated<'_, Read>,
        res: &mut Response,
    ) -> BoxResult<()> {
        let self_uri_prefix = "/";
        if let Some(pathitem) = self.to_pathitem(ctx.real_path, &ctx.dav.key).await? {
            res_multistatus(res, &pathitem.to_dav_xml(self_uri_prefix));
        } else {
            status_not_found(res);
        }
        Ok(())
    }

    fn list_dir_recursive<'a>(
        &'a self,
        real_path: &'a RealPath,
        key: &'a Option<[u8; 32]>,
        depth: u32,
        max_entries: usize,
    ) -> BoxFuture<'a, BoxResult<Vec<PathItem>>> {
        async move {
            let mut paths: Vec<PathItem> = vec![];
            if max_entries == 0 {
                return Ok(paths);
            }
            let mut rd = fs::read_dir(real_path.path()).await?;
            while let Ok(Some(entry)) = rd.next_entry().await {
                if paths.len() >= max_entries {
                    break;
                }
                let entry_path = entry.path();
                if let Ok(child_real_path) = RealPath::new_from_path(
                    entry_path,
                    real_path.base_path().to_path_buf(),
                    real_path.allow_symlinks(),
                )
                .await
                    && let Ok(Some(item)) = self.to_pathitem(&child_real_path, key).await
                {
                    let is_dir = item.is_dir();
                    paths.push(item);
                    if is_dir
                        && depth > 1
                        && let Ok(child) = self
                            .list_dir_recursive(
                                &child_real_path,
                                key,
                                depth - 1,
                                max_entries.saturating_sub(paths.len()),
                            )
                            .await
                    {
                        paths.extend(child);
                    }
                }
            }
            Ok(paths)
        }
        .boxed()
    }

    async fn to_pathitem(
        &self,
        real_path: &RealPath,
        key: &Option<[u8; 32]>,
    ) -> BoxResult<Option<PathItem>> {
        let rel_path = real_path.path().strip_prefix(real_path.base_path())?;
        let (meta, meta2) = tokio::join!(
            fs::metadata(real_path.path()),
            fs::symlink_metadata(real_path.path())
        );
        let (meta, meta2) = (meta?, meta2?);
        let is_symlink = meta2.is_symlink();
        if !real_path.allow_symlinks()
            && is_symlink
            && !is_root_contained(real_path.path(), real_path.base_path()).await
        {
            return Ok(None);
        }
        let is_dir = meta.is_dir();
        let path_type = match (is_symlink, is_dir) {
            (true, true) => PathType::SymlinkDir,
            (false, true) => PathType::Dir,
            (true, false) => PathType::SymlinkFile,
            (false, false) => PathType::File,
        };
        let mtime = to_timestamp(&meta.modified()?);
        let size = match path_type {
            PathType::Dir | PathType::SymlinkDir => None,
            PathType::File | PathType::SymlinkFile => Some(if key.is_some() {
                decrypted_size_from_file(real_path.path(), meta.len()).await
            } else {
                meta.len()
            }),
        };
        let name = normalize_path(rel_path);
        Ok(Some(PathItem {
            path_type,
            name,
            mtime,
            size,
        }))
    }
}

#[derive(Debug, Serialize, Eq, PartialEq, Ord, PartialOrd)]
struct PathItem {
    path_type: PathType,
    name: String,
    mtime: u64,
    size: Option<u64>,
}

impl PathItem {
    pub fn is_dir(&self) -> bool {
        self.path_type == PathType::Dir || self.path_type == PathType::SymlinkDir
    }

    pub fn to_dav_xml(&self, prefix: &str) -> String {
        let mtime_str = UNIX_EPOCH
            .checked_add(Duration::from_millis(self.mtime))
            .map_or_else(
                || "Thu, 01 Jan 1970 00:00:00 GMT".to_string(),
                httpdate::fmt_http_date,
            );
        let mut href = encode_uri(&format!("{}{}", prefix, self.name));
        if self.is_dir() && !href.ends_with('/') {
            href.push('/');
        }
        let href = escape(&href);
        let displayname = escape(self.base_name());
        match self.path_type {
            PathType::Dir | PathType::SymlinkDir => format!(
                r#"<D:response>
<D:href>{href}</D:href>
<D:propstat>
<D:prop>
<D:displayname>{displayname}</D:displayname>
<D:getlastmodified>{mtime_str}</D:getlastmodified>
<D:resourcetype><D:collection/></D:resourcetype>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>"#
            ),
            PathType::File | PathType::SymlinkFile => format!(
                r#"<D:response>
<D:href>{}</D:href>
<D:propstat>
<D:prop>
<D:displayname>{}</D:displayname>
<D:getcontentlength>{}</D:getcontentlength>
<D:getlastmodified>{}</D:getlastmodified>
<D:resourcetype></D:resourcetype>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>"#,
                href,
                displayname,
                self.size.unwrap_or_default(),
                mtime_str
            ),
        }
    }
    fn base_name(&self) -> &str {
        Path::new(&self.name)
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
    }
}

#[derive(Debug, Serialize, Eq, PartialEq, Ord, PartialOrd)]
enum PathType {
    Dir,
    SymlinkDir,
    File,
    SymlinkFile,
}

#[derive(Debug)]
enum RangeValue {
    Range(u64, Option<u64>),
    Suffix(u64),
}

fn parse_range(headers: &HeaderMap<HeaderValue>) -> Option<RangeValue> {
    let range_hdr = headers.get(RANGE)?;
    let hdr = range_hdr.to_str().ok()?;
    let mut sp = hdr.splitn(2, '=');
    let units = sp.next()?;
    if units == "bytes" {
        let range = sp.next()?;
        let mut sp_range = range.splitn(2, '-');
        let start_str = sp_range.next().unwrap_or("");
        let end_str = sp_range.next().unwrap_or("");

        if start_str.is_empty() {
            // Suffix range: bytes=-N
            let suffix: u64 = end_str.parse().ok()?;
            Some(RangeValue::Suffix(suffix))
        } else {
            let start: u64 = start_str.parse().ok()?;
            let end: Option<u64> = if end_str.is_empty() {
                None
            } else {
                Some(end_str.parse().ok()?)
            };
            Some(RangeValue::Range(start, end))
        }
    } else {
        None
    }
}

pub struct CancelOnDrop<S> {
    inner: S,
    token: CancellationToken,
}

impl<S> CancelOnDrop<S> {
    pub fn new(inner: S, token: CancellationToken) -> Self {
        Self { inner, token }
    }
}

impl<S: futures_util::Stream + Unpin> futures_util::Stream for CancelOnDrop<S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S> Drop for CancelOnDrop<S> {
    fn drop(&mut self) {
        self.token.cancel();
    }
}
