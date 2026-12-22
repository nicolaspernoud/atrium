use super::server::Response;
use super::xml::{decode_uri, status_forbid, status_not_found};
use crate::davs::model::Dav;
use std::{
    marker::PhantomData,
    path::{Path, PathBuf},
};
use tokio::fs;

pub enum RealPathError {
    Forbidden,
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathKind {
    Dir,
    File,
    Other,
    Miss,
}

/// A method's requirement on the dav and on the resource, evaluated by
/// [`gate`].
///
/// Implemented by zero-sized marker types, one per distinct requirement:
/// the dav-side permission check (403) and the resource-state check (404)
/// live together, so each method gates with a single type. Today every
/// permission relies on the same `writable` flag; when the dav model splits
/// it, only these impls change.
pub trait Gate {
    /// Whether the dav grants the permission the method needs. Default:
    /// the method is allowed on any dav.
    fn permission_granted(_dav: &Dav, _real_path: &RealPath) -> bool {
        true
    }
    /// Whether the resource is in the state the method requires.
    fn state_holds(real_path: &RealPath) -> bool;
}

/// PUT and MKCOL: the dav must accept uploads; overwriting a non-empty file
/// additionally requires the delete permission. No state requirement.
pub struct Upload;
impl Gate for Upload {
    fn permission_granted(dav: &Dav, real_path: &RealPath) -> bool {
        // Both permissions currently derive from the same `writable` flag.
        let can_upload = dav.writable;
        let can_delete = dav.writable;
        if real_path.is_file() && real_path.size() > 0 {
            // Overwriting a non-empty file also requires the delete
            // permission.
            can_upload && can_delete
        } else {
            can_upload
        }
    }
    fn state_holds(_real_path: &RealPath) -> bool {
        true
    }
}

/// DELETE: the dav must accept deletions, and the resource must exist.
pub struct Delete;
impl Gate for Delete {
    fn permission_granted(dav: &Dav, _real_path: &RealPath) -> bool {
        dav.writable
    }
    fn state_holds(real_path: &RealPath) -> bool {
        !real_path.is_miss()
    }
}

/// POST `?extract`: the dav must accept uploads, and the resource must be an
/// existing regular file.
pub struct Extract;
impl Gate for Extract {
    fn permission_granted(dav: &Dav, _real_path: &RealPath) -> bool {
        dav.writable
    }
    fn state_holds(real_path: &RealPath) -> bool {
        real_path.is_file()
    }
}

/// COPY: the dav must accept uploads, and the resource must exist.
pub struct Copy;
impl Gate for Copy {
    fn permission_granted(dav: &Dav, _real_path: &RealPath) -> bool {
        dav.writable
    }
    fn state_holds(real_path: &RealPath) -> bool {
        !real_path.is_miss()
    }
}

/// MOVE: the dav must accept both uploads and deletions, and the resource
/// must exist.
pub struct Move;
impl Gate for Move {
    fn permission_granted(dav: &Dav, _real_path: &RealPath) -> bool {
        dav.writable
    }
    fn state_holds(real_path: &RealPath) -> bool {
        !real_path.is_miss()
    }
}

/// GET, HEAD, PROPFIND: the resource must be an existing directory or file.
pub struct Read;
impl Gate for Read {
    fn state_holds(real_path: &RealPath) -> bool {
        real_path.is_dir() || real_path.is_file()
    }
}

/// PROPPATCH: the resource must be an existing file. Changing the mtime is
/// allowed on any dav, regardless of writability (existing behavior).
pub struct Proppatch;
impl Gate for Proppatch {
    fn state_holds(real_path: &RealPath) -> bool {
        real_path.is_file()
    }
}

/// UNLOCK: the resource must exist.
pub struct Unlock;
impl Gate for Unlock {
    fn state_holds(real_path: &RealPath) -> bool {
        !real_path.is_miss()
    }
}

#[derive(Debug, Clone)]
pub struct RealPath {
    path: PathBuf,
    kind: PathKind,
    size: u64,
    base_path: PathBuf,
    allow_symlinks: bool,
}

impl RealPath {
    pub async fn new(
        dav_path: &str,
        url_path: &str,
        allow_symlinks: bool,
    ) -> Result<Self, RealPathError> {
        let path = Self::extract_path(url_path, dav_path).ok_or(RealPathError::Forbidden)?;
        Self::new_from_path(path, dav_path.into(), allow_symlinks).await
    }

    pub async fn new_from_path(
        path: PathBuf,
        base_path: PathBuf,
        allow_symlinks: bool,
    ) -> Result<Self, RealPathError> {
        let (kind, size) = match fs::metadata(&path).await.ok() {
            Some(meta) => {
                let kind = if meta.is_dir() {
                    PathKind::Dir
                } else if meta.is_file() {
                    PathKind::File
                } else {
                    PathKind::Other
                };
                (kind, meta.len())
            }
            None => (PathKind::Miss, 0),
        };

        if !allow_symlinks && kind != PathKind::Miss && !is_root_contained(&path, &base_path).await
        {
            return Err(RealPathError::NotFound);
        }

        Ok(Self {
            path,
            kind,
            size,
            base_path,
            allow_symlinks,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_miss(&self) -> bool {
        self.kind == PathKind::Miss
    }

    pub fn is_dir(&self) -> bool {
        self.kind == PathKind::Dir
    }

    pub fn is_file(&self) -> bool {
        self.kind == PathKind::File
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn base_path(&self) -> &Path {
        &self.base_path
    }

    pub fn allow_symlinks(&self) -> bool {
        self.allow_symlinks
    }

    pub fn extract_path(wanted_path: &str, dav_path: &str) -> Option<PathBuf> {
        let mut decoded_path = decode_uri(wanted_path.get(1..)?)?.into_owned();
        // Prevent double-encoding attacks: decode until stable
        loop {
            let next = decode_uri(&decoded_path).map(|s| s.into_owned());
            match next {
                Some(n) if n != decoded_path => decoded_path = n,
                _ => break,
            }
        }
        let stripped_path = Path::new(&decoded_path).components().collect::<PathBuf>();
        // Reject any '..' components explicitly
        if stripped_path
            .components()
            .any(|c| c == std::path::Component::ParentDir || c == std::path::Component::RootDir)
        {
            return None;
        }
        Some(Path::new(dav_path).join(stripped_path))
    }
}

pub(super) async fn is_root_contained(path: &Path, directory: &Path) -> bool {
    let (path_canon, dir_canon) = tokio::join!(fs::canonicalize(path), fs::canonicalize(directory));
    let dir = match dir_canon {
        Ok(dir) => dir,
        Err(_) => return false,
    };
    path_canon
        .ok()
        .map(|v| v.starts_with(dir))
        .unwrap_or_default()
}

/// The request resource of a method that has passed the [`Gate`] of its
/// requirement type `G`: the dav, the resolved path, and the evidence that
/// the method's permission and state checks hold.
///
/// Handlers that need more than the path-resolution checks of [`RealPath`]
/// receive the resource only through this type, never as a bare `&RealPath`
/// (the exceptions are LOCK and OPTIONS, which have no method-level check).
///
/// Typestate: the type parameter records the requirement the context was
/// gated for. The token can only be produced by [`gate`], and handlers
/// declare their own requirement in their signature, so the compiler
/// rejects a context gated for a different requirement.
pub(super) struct Gated<'a, G: Gate> {
    pub(super) _gate: PhantomData<G>,
    /// The request resource, validated against the dav base.
    pub(super) real_path: &'a RealPath,
    /// The dav the request is served from.
    pub(super) dav: &'a Dav,
}

/// Evaluates the [`Gate`] requirement `G` for a method.
///
/// When a check fails, the rejection (403 or 404) is written to `res` and
/// `None` is returned; when both pass, the returned [`Gated`] token may only
/// be passed to a handler declaring the same requirement.
///
/// The lock gate is a separate server-state concern and stays in
/// [`WebdavServer::check_lock`], evaluated before dispatch.
pub(super) fn gate<'a, G: Gate>(
    real_path: &'a RealPath,
    dav: &'a Dav,
    res: &mut Response,
) -> Option<Gated<'a, G>> {
    if !G::permission_granted(dav, real_path) {
        status_forbid(res);
        return None;
    }
    if !G::state_holds(real_path) {
        status_not_found(res);
        return None;
    }
    Some(Gated {
        _gate: PhantomData,
        real_path,
        dav,
    })
}
