//! Reload a Blood module while the host keeps running, for development.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

use crate::dylib::{BridgeError, DynamicTransport};
use crate::session::BridgeTransport;

/// Size and time of a library file, enough to notice a rebuild.
type Stamp = (u64, SystemTime);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// Loads a library through private copies, so a build can overwrite the file while it is in
/// use, and notices when that happens.
///
/// ```no_run
/// # fn frame(path: &str) -> Result<(), blood_bridge::BridgeError> {
/// use blood_bridge::{BridgeSession, HotReload, RenderTier};
///
/// let (mut reload, transport) = HotReload::load(path)?;
/// let mut session = BridgeSession::open(transport, 640.0, 400.0, 1.0, RenderTier::VectorPod, &[])?;
/// // Then a few times a second:
/// if let Some(next) = reload.poll() {
///     session.reload(next?, &[])?;
/// }
/// # Ok(())
/// # }
/// ```
///
/// Every version stays mapped until the process exits, so leave this out of release builds.
pub struct HotReload {
    path: PathBuf,
    loaded: Option<Stamp>,
    pending: Option<Stamp>,
}

impl HotReload {
    /// Load the library at `path` and start watching it.
    pub fn load(path: impl AsRef<Path>) -> Result<(Self, Arc<dyn BridgeTransport>), BridgeError> {
        let path = path.as_ref().to_path_buf();
        if cfg!(windows) {
            remove_old_copies(&path);
        }
        let loaded = stamp(&path);
        let transport = load_copy(&path)?;
        let watch = Self {
            path,
            loaded,
            pending: None,
        };
        Ok((watch, transport))
    }

    /// The rebuilt library, once after each change. Waits until two calls in a row see the same
    /// file, because a build may still be writing it; call it every 100 ms or more.
    pub fn poll(&mut self) -> Option<Result<Arc<dyn BridgeTransport>, BridgeError>> {
        let now = stamp(&self.path);
        if now.is_none() || now == self.loaded {
            self.pending = None;
            return None;
        }
        if now != self.pending {
            self.pending = now;
            return None;
        }
        self.pending = None;
        self.loaded = now;
        Some(load_copy(&self.path))
    }
}

/// What every copy of `path` is called, up to its number.
fn copy_prefix(path: &Path) -> Option<String> {
    Some(format!("{}.reload-", path.file_stem()?.to_str()?))
}

/// Copies sit beside the original, so libraries it finds through its own folder still resolve.
fn load_copy(path: &Path) -> Result<Arc<dyn BridgeTransport>, BridgeError> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let failed = |reason: String| BridgeError::LoadFailed {
        path: path.to_path_buf(),
        reason,
    };
    let prefix = copy_prefix(path).ok_or_else(|| failed("not a library file name".to_owned()))?;
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut name = OsString::from(format!("{prefix}{}-{n}", std::process::id()));
    // Not `set_extension`, which would replace everything after the first dot of `prefix`.
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    let copy = path.with_file_name(name);
    // Without its own class names a copy still works, but the system complains about it.
    #[cfg(target_os = "macos")]
    let copied = crate::objc::copy_renamed(path, &copy);
    #[cfg(not(target_os = "macos"))]
    let copied = false;
    let loaded = if copied {
        DynamicTransport::load(&copy)
    } else {
        std::fs::copy(path, &copy)
            .map_err(|e| failed(format!("cannot copy it: {e}")))
            .and_then(|_| DynamicTransport::load(&copy))
    };
    // Unix keeps the mapping without the name. Windows refuses; the next run cleans up.
    let _ = std::fs::remove_file(&copy);
    Ok(Arc::new(loaded?))
}

/// Remove copies an earlier run could not delete. Ones still in use refuse to go, and this
/// process may be about to open its own.
fn remove_old_copies(path: &Path) {
    let (Some(prefix), Some(dir)) = (copy_prefix(path), path.parent()) else {
        return;
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let own = format!("{prefix}{}-", std::process::id());
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let old = |n: &str| n.starts_with(&prefix) && !n.starts_with(&own);
        if name.to_str().is_some_and(old) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
