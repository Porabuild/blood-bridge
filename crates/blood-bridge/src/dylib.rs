//! Zero-external-dependency dynamic library loader for Blood `blood_bridge_*` cdylibs.
//!
//! Isolates all `unsafe` FFI calls inside this module so the rest of `blood-bridge`,
//! `blood-bridge-rune`, and `blood-bridge-gpui` remain 100% safe Rust.

#![expect(
    unsafe_code,
    reason = "C-ABI dynamic loader for blood_bridge_* exports"
)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::abi::{BRIDGE_ABI_VERSION, HEADER_WORDS};
use crate::session::BridgeTransport;

/// Errors returned while loading or invoking a Blood bridge module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeError {
    LoadFailed {
        path: PathBuf,
        reason: String,
    },
    MissingSymbol {
        symbol: &'static str,
    },
    AbiMismatch {
        expected: u32,
        found: u32,
    },
    CreateFailed,
    BloodTrap {
        code: u32,
        message: String,
    },
    CallFailed(&'static str),
    MalformedReply {
        op: u32,
    },
    ReplyTooLarge {
        op: u32,
        needed: usize,
        capacity: usize,
    },
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoadFailed { path, reason } => {
                write!(
                    f,
                    "failed to load blood-bridge library `{}`: {reason}",
                    path.display()
                )
            }
            Self::MissingSymbol { symbol } => {
                write!(
                    f,
                    "blood-bridge library is missing required export `{symbol}`"
                )
            }
            Self::AbiMismatch { expected, found } => {
                write!(
                    f,
                    "blood-bridge ABI mismatch: expected v{expected}, found v{found}"
                )
            }
            Self::CreateFailed => write!(f, "blood_bridge_create returned null handle 0"),
            Self::BloodTrap { code, message } => {
                write!(f, "Blood runtime trapped (code {code}): {message}")
            }
            Self::CallFailed(op) => write!(f, "blood-bridge FFI call `{op}` returned failure"),
            Self::MalformedReply { op } => {
                write!(
                    f,
                    "blood-bridge RPC op {op} returned malformed binary reply"
                )
            }
            Self::ReplyTooLarge {
                op,
                needed,
                capacity,
            } => {
                write!(
                    f,
                    "blood-bridge RPC op {op} reply requires {needed} bytes (buffer capacity {capacity})"
                )
            }
        }
    }
}

impl std::error::Error for BridgeError {}

// Platform native dynamic loader imports (zero external crates).
#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    /// Process-pinned Blood runtime DLL handle.
    ///
    /// Blood's cdylib runtime registers per-thread exit hooks (FLS on Windows,
    /// pthread keys on Unix) that fire when host threads terminate; keeping the
    /// module pinned for process lifetime guarantees those hooks always remain
    /// mapped even if sessions are created and dropped across worker threads.
    pub(super) struct RawLib(*mut c_void);

    // SAFETY: OS module handles (`HMODULE`) are process-global immutable pointers once loaded.
    unsafe impl Send for RawLib {}
    unsafe impl Sync for RawLib {}

    impl RawLib {
        pub(super) fn open(path: &Path) -> Result<Self, String> {
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            wide.push(0);
            let h = unsafe { LoadLibraryW(wide.as_ptr()) };
            if h.is_null() {
                let err = unsafe { GetLastError() };
                Err(format!("LoadLibraryW failed with Win32 error {err}"))
            } else {
                Ok(Self(h))
            }
        }

        pub(super) fn symbol(&self, name: &std::ffi::CStr) -> *mut c_void {
            unsafe { GetProcAddress(self.0, name.as_ptr().cast::<u8>()) }
        }
    }
}

#[cfg(unix)]
mod os {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const RTLD_NOW: c_int = 2;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const RTLD_LOCAL: c_int = 0x4;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    const RTLD_LOCAL: c_int = 0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlerror() -> *const c_char;
    }

    /// Process-pinned Blood runtime shared object handle (see Windows note above).
    pub(super) struct RawLib(*mut c_void);

    // SAFETY: `dlopen` handles are process-global opaque handles safe to share across threads.
    unsafe impl Send for RawLib {}
    unsafe impl Sync for RawLib {}

    impl RawLib {
        pub(super) fn open(path: &Path) -> Result<Self, String> {
            let cpath = CString::new(path.as_os_str().as_bytes())
                .map_err(|_| "library path contains interior NUL byte".to_owned())?;
            let h = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if h.is_null() {
                let msg = unsafe {
                    let err = dlerror();
                    if err.is_null() {
                        "dlopen returned NULL".to_owned()
                    } else {
                        CStr::from_ptr(err).to_string_lossy().into_owned()
                    }
                };
                Err(msg)
            } else {
                Ok(Self(h))
            }
        }

        pub(super) fn symbol(&self, name: &CStr) -> *mut c_void {
            unsafe { dlsym(self.0, name.as_ptr()) }
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod os {
    use std::ffi::{CStr, c_void};
    use std::path::Path;

    pub(super) struct RawLib;

    impl RawLib {
        pub(super) fn open(_path: &Path) -> Result<Self, String> {
            Err("dynamic library loading is not supported on this target".to_owned())
        }

        pub(super) fn symbol(&self, _name: &CStr) -> *mut c_void {
            std::ptr::null_mut()
        }
    }
}

type FnAbiVersion = unsafe extern "C" fn() -> u32;
type FnCreate = unsafe extern "C" fn(f32, f32, f32, u32, *const u8, usize) -> u64;
type FnDestroy = unsafe extern "C" fn(u64) -> bool;
type FnConfigure = unsafe extern "C" fn(u64, u32, f32, u32, *const u8, usize) -> bool;
type FnResize = unsafe extern "C" fn(u64, f32, f32) -> bool;
type FnStep = unsafe extern "C" fn(u64, u64, u32, u32, i32, i32, *mut u32, usize) -> u32;
type FnEdit = unsafe extern "C" fn(
    u64,
    u64,
    u64,
    u64,
    u32,
    u32,
    u32,
    *const u8,
    usize,
    *mut u32,
    usize,
) -> u32;
type FnSetPreedit = unsafe extern "C" fn(u64, *const u8, usize, u32, u32) -> bool;
type FnClearPreedit = unsafe extern "C" fn(u64) -> bool;
type FnSetClipboard = unsafe extern "C" fn(u64, *const u8, usize) -> bool;
type FnTakeClipboard = unsafe extern "C" fn(u64, *mut u8, usize) -> u32;
type FnDispatchRpc =
    unsafe extern "C" fn(u64, u32, *const u8, usize, *mut u8, usize, *mut u32, usize) -> u32;
type FnReadF32U32 = unsafe extern "C" fn(u64, *mut f32, usize, *mut u32, usize) -> u32;
type FnReadF32 = unsafe extern "C" fn(u64, *mut f32, usize) -> u32;
type FnReadBytes = unsafe extern "C" fn(u64, *mut u8, usize) -> u32;
type FnDrainEvents = unsafe extern "C" fn(u64, *mut u32, usize, *mut u8, usize) -> u32;
type FnCopyPixels = unsafe extern "C" fn(u64, u32, *mut u8, usize) -> u32;
type FnThreadEnter = unsafe extern "C" fn() -> i32;
type FnThreadLeave = unsafe extern "C" fn();
type FnLastTrapCode = unsafe extern "C" fn() -> i32;
type FnLastTrapMsg = unsafe extern "C" fn() -> *const c_char;

struct ThreadExitHooks {
    entered: HashSet<u64>,
    leaves: Vec<FnThreadLeave>,
}

impl Drop for ThreadExitHooks {
    fn drop(&mut self) {
        for leave in self.leaves.drain(..) {
            unsafe { leave() };
        }
    }
}

thread_local! {
    static BLOOD_THREAD_HOOKS: RefCell<ThreadExitHooks> = RefCell::new(ThreadExitHooks {
        entered: HashSet::new(),
        leaves: Vec::new(),
    });
}

static NEXT_LIB_ID: AtomicU64 = AtomicU64::new(1);

fn library_cache() -> &'static Mutex<HashMap<PathBuf, Arc<DynamicBridgeLibrary>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<DynamicBridgeLibrary>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loaded Blood cdylib exporting the `blood_bridge_*` C-ABI.
pub struct DynamicBridgeLibrary {
    lib_id: u64,
    _raw: os::RawLib,
    abi_version: FnAbiVersion,
    create: FnCreate,
    destroy: FnDestroy,
    configure: FnConfigure,
    resize: FnResize,
    step: FnStep,
    edit: Option<FnEdit>,
    set_preedit: Option<FnSetPreedit>,
    clear_preedit: Option<FnClearPreedit>,
    set_clipboard: Option<FnSetClipboard>,
    take_clipboard: Option<FnTakeClipboard>,
    dispatch_rpc: Option<FnDispatchRpc>,
    read_quads: FnReadF32U32,
    read_tris: FnReadF32U32,
    read_strokes: FnReadF32U32,
    read_clips: FnReadF32,
    read_runs: FnReadF32U32,
    read_text: FnReadBytes,
    read_names: FnReadBytes,
    read_a11y: FnReadF32U32,
    read_slots: FnReadF32U32,
    drain_events: FnDrainEvents,
    copy_pixels: Option<FnCopyPixels>,
    thread_enter: Option<FnThreadEnter>,
    thread_leave: Option<FnThreadLeave>,
    last_trap_code: Option<FnLastTrapCode>,
    last_trap_msg: Option<FnLastTrapMsg>,
}

fn load_req<T: Copy>(lib: &os::RawLib, name: &'static str) -> Result<T, BridgeError> {
    let cname = CString::new(name).map_err(|_| BridgeError::MissingSymbol { symbol: name })?;
    let ptr = lib.symbol(&cname);
    if ptr.is_null() {
        return Err(BridgeError::MissingSymbol { symbol: name });
    }
    // SAFETY: Caller specifies the exact C-ABI function signature exported by Blood.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
}

fn load_opt<T: Copy>(lib: &os::RawLib, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let ptr = lib.symbol(&cname);
    if ptr.is_null() {
        None
    } else {
        // SAFETY: Caller specifies the exact C-ABI function signature exported by Blood.
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
    }
}

impl DynamicBridgeLibrary {
    /// Load a Blood bridge dynamic library (`.dll` / `.so` / `.dylib`) and validate ABI version.
    ///
    /// Loaded libraries are cached per canonical path for the lifetime of the process so
    /// Blood's per-thread exit hooks remain safely mapped across all calling threads.
    pub fn load(path: impl AsRef<Path>) -> Result<Arc<Self>, BridgeError> {
        let path_ref = path.as_ref();
        let key = std::fs::canonicalize(path_ref).unwrap_or_else(|_| path_ref.to_path_buf());
        let mut cache = library_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.get(&key).cloned() {
            drop(cache);
            existing.ensure_thread_entered();
            return Ok(existing);
        }

        let raw = os::RawLib::open(path_ref).map_err(|reason| BridgeError::LoadFailed {
            path: path_ref.to_path_buf(),
            reason,
        })?;

        let abi_version: FnAbiVersion = load_req(&raw, "blood_bridge_abi_version")?;
        let found = unsafe { abi_version() };
        if found != BRIDGE_ABI_VERSION {
            return Err(BridgeError::AbiMismatch {
                expected: BRIDGE_ABI_VERSION,
                found,
            });
        }

        let thread_enter = load_opt(&raw, "blood_bridge_thread_enter")
            .or_else(|| load_opt(&raw, "blood_thread_enter"));
        let thread_leave = load_opt(&raw, "blood_bridge_thread_leave")
            .or_else(|| load_opt(&raw, "blood_thread_leave"));
        let last_trap_code = load_opt(&raw, "blood_bridge_last_trap_code")
            .or_else(|| load_opt(&raw, "blood_last_trap_code"));
        let last_trap_msg = load_opt(&raw, "blood_bridge_last_trap_msg")
            .or_else(|| load_opt(&raw, "blood_last_trap_msg"));

        let lib = Arc::new(Self {
            lib_id: NEXT_LIB_ID.fetch_add(1, Ordering::Relaxed),
            abi_version,
            create: load_req(&raw, "blood_bridge_create")?,
            destroy: load_req(&raw, "blood_bridge_destroy")?,
            configure: load_req(&raw, "blood_bridge_configure")?,
            resize: load_req(&raw, "blood_bridge_resize")?,
            step: load_req(&raw, "blood_bridge_step")?,
            edit: load_opt(&raw, "blood_bridge_edit"),
            set_preedit: load_opt(&raw, "blood_bridge_set_preedit"),
            clear_preedit: load_opt(&raw, "blood_bridge_clear_preedit"),
            set_clipboard: load_opt(&raw, "blood_bridge_set_clipboard"),
            take_clipboard: load_opt(&raw, "blood_bridge_take_clipboard"),
            dispatch_rpc: load_opt(&raw, "blood_bridge_dispatch_rpc"),
            read_quads: load_req(&raw, "blood_bridge_read_quads")?,
            read_tris: load_req(&raw, "blood_bridge_read_tris")?,
            read_strokes: load_req(&raw, "blood_bridge_read_strokes")?,
            read_clips: load_req(&raw, "blood_bridge_read_clips")?,
            read_runs: load_req(&raw, "blood_bridge_read_runs")?,
            read_text: load_req(&raw, "blood_bridge_read_text")?,
            read_names: load_req(&raw, "blood_bridge_read_names")?,
            read_a11y: load_req(&raw, "blood_bridge_read_a11y")?,
            read_slots: load_req(&raw, "blood_bridge_read_slots")?,
            drain_events: load_req(&raw, "blood_bridge_drain_events")?,
            copy_pixels: load_opt(&raw, "blood_bridge_copy_pixels"),
            thread_enter,
            thread_leave,
            last_trap_code,
            last_trap_msg,
            _raw: raw,
        });
        cache.insert(key, Arc::clone(&lib));
        drop(cache);
        lib.ensure_thread_entered();
        Ok(lib)
    }

    fn ensure_thread_entered(&self) {
        let Some(enter) = self.thread_enter else {
            return;
        };
        let lib_id = self.lib_id;
        let leave = self.thread_leave;
        BLOOD_THREAD_HOOKS.with(|cell| {
            let mut hooks = cell.borrow_mut();
            if hooks.entered.contains(&lib_id) {
                return;
            }
            let rc = unsafe { enter() };
            if rc == 0 {
                hooks.entered.insert(lib_id);
                if let Some(lv) = leave {
                    hooks.leaves.push(lv);
                }
            }
        });
    }

    fn check_trap(&self) -> Result<(), BridgeError> {
        if let Some(get_code) = self.last_trap_code {
            let code = unsafe { get_code() };
            if code != 0 {
                let message = self
                    .last_trap_msg
                    .map(|f| unsafe {
                        let ptr = f();
                        if ptr.is_null() {
                            String::new()
                        } else {
                            CStr::from_ptr(ptr).to_string_lossy().into_owned()
                        }
                    })
                    .unwrap_or_default();
                return Err(BridgeError::BloodTrap {
                    code: code as u32,
                    message,
                });
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn abi_version(&self) -> u32 {
        unsafe { (self.abi_version)() }
    }
}

/// [`BridgeTransport`] backed by a loaded [`DynamicBridgeLibrary`].
pub struct DynamicTransport {
    lib: Arc<DynamicBridgeLibrary>,
}

impl DynamicTransport {
    #[must_use]
    pub fn new(lib: Arc<DynamicBridgeLibrary>) -> Self {
        Self { lib }
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, BridgeError> {
        Ok(Self::new(DynamicBridgeLibrary::load(path)?))
    }
}

fn slice_ptr(bytes: &[u8]) -> (*const u8, usize) {
    if bytes.is_empty() {
        (std::ptr::null(), 0)
    } else {
        (bytes.as_ptr(), bytes.len())
    }
}

fn mut_slice_ptr<T>(buf: &mut [T]) -> (*mut T, usize) {
    if buf.is_empty() {
        (std::ptr::null_mut(), 0)
    } else {
        (buf.as_mut_ptr(), buf.len())
    }
}

impl BridgeTransport for DynamicTransport {
    fn create(
        &self,
        width: f32,
        height: f32,
        scale: f32,
        flags: u32,
        init_payload: &[u8],
    ) -> Result<u64, BridgeError> {
        self.lib.ensure_thread_entered();
        let (ptr, len) = slice_ptr(init_payload);
        let h = unsafe { (self.lib.create)(width, height, scale, flags, ptr, len) };
        self.lib.check_trap()?;
        if h == 0 {
            Err(BridgeError::CreateFailed)
        } else {
            Ok(h)
        }
    }

    fn destroy(&self, handle: u64) -> bool {
        self.lib.ensure_thread_entered();
        let ok = unsafe { (self.lib.destroy)(handle) };
        let _ = self.lib.check_trap();
        ok
    }

    fn configure(
        &self,
        handle: u64,
        dark: bool,
        scale: f32,
        tier: u32,
        cfg_payload: &[u8],
    ) -> Result<(), BridgeError> {
        self.lib.ensure_thread_entered();
        let (ptr, len) = slice_ptr(cfg_payload);
        let ok = unsafe { (self.lib.configure)(handle, u32::from(dark), scale, tier, ptr, len) };
        self.lib.check_trap()?;
        if ok {
            Ok(())
        } else {
            Err(BridgeError::CallFailed("blood_bridge_configure"))
        }
    }

    fn resize(&self, handle: u64, width: f32, height: f32) -> Result<(), BridgeError> {
        self.lib.ensure_thread_entered();
        let ok = unsafe { (self.lib.resize)(handle, width, height) };
        self.lib.check_trap()?;
        if ok {
            Ok(())
        } else {
            Err(BridgeError::CallFailed("blood_bridge_resize"))
        }
    }

    fn step(
        &self,
        handle: u64,
        now_ns: u64,
        kind: u32,
        mods: u32,
        a: i32,
        b: i32,
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<(), BridgeError> {
        self.lib.ensure_thread_entered();
        let ok = unsafe {
            (self.lib.step)(
                handle,
                now_ns,
                kind,
                mods,
                a,
                b,
                header_out.as_mut_ptr(),
                HEADER_WORDS,
            )
        };
        self.lib.check_trap()?;
        if ok != 0 {
            Ok(())
        } else {
            Err(BridgeError::CallFailed("blood_bridge_step"))
        }
    }

    fn edit(
        &self,
        handle: u64,
        id: u64,
        now_ns: u64,
        basis: u64,
        cmd: u32,
        anchor: u32,
        caret: u32,
        data: &[u8],
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<bool, BridgeError> {
        let Some(edit_fn) = self.lib.edit else {
            return Ok(false);
        };
        self.lib.ensure_thread_entered();
        let (ptr, len) = slice_ptr(data);
        let ok = unsafe {
            edit_fn(
                handle,
                id,
                now_ns,
                basis,
                cmd,
                anchor,
                caret,
                ptr,
                len,
                header_out.as_mut_ptr(),
                HEADER_WORDS,
            )
        };
        self.lib.check_trap()?;
        Ok(ok != 0)
    }

    fn set_preedit(
        &self,
        handle: u64,
        utf8: &[u8],
        cursor_start: u32,
        cursor_end: u32,
    ) -> Result<bool, BridgeError> {
        let Some(f) = self.lib.set_preedit else {
            return Ok(false);
        };
        self.lib.ensure_thread_entered();
        let (ptr, len) = slice_ptr(utf8);
        let ok = unsafe { f(handle, ptr, len, cursor_start, cursor_end) };
        self.lib.check_trap()?;
        Ok(ok)
    }

    fn clear_preedit(&self, handle: u64) -> Result<bool, BridgeError> {
        let Some(f) = self.lib.clear_preedit else {
            return Ok(false);
        };
        self.lib.ensure_thread_entered();
        let ok = unsafe { f(handle) };
        self.lib.check_trap()?;
        Ok(ok)
    }

    fn set_clipboard(&self, handle: u64, text: &[u8]) -> Result<bool, BridgeError> {
        let Some(f) = self.lib.set_clipboard else {
            return Ok(false);
        };
        self.lib.ensure_thread_entered();
        let (ptr, len) = slice_ptr(text);
        let ok = unsafe { f(handle, ptr, len) };
        self.lib.check_trap()?;
        Ok(ok)
    }

    fn take_clipboard(&self, handle: u64, out: &mut [u8]) -> Result<usize, BridgeError> {
        let Some(f) = self.lib.take_clipboard else {
            return Ok(0);
        };
        self.lib.ensure_thread_entered();
        let (ptr, len) = mut_slice_ptr(out);
        let n = unsafe { f(handle, ptr, len) };
        self.lib.check_trap()?;
        Ok(n as usize)
    }

    fn dispatch_rpc(
        &self,
        handle: u64,
        op: u32,
        req: &[u8],
        reply_out: &mut [u8],
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<usize, BridgeError> {
        let Some(f) = self.lib.dispatch_rpc else {
            return Err(BridgeError::MissingSymbol {
                symbol: "blood_bridge_dispatch_rpc",
            });
        };
        self.lib.ensure_thread_entered();
        let (req_ptr, req_len) = slice_ptr(req);
        let (rep_ptr, rep_len) = mut_slice_ptr(reply_out);
        let n = unsafe {
            f(
                handle,
                op,
                req_ptr,
                req_len,
                rep_ptr,
                rep_len,
                header_out.as_mut_ptr(),
                HEADER_WORDS,
            )
        };
        self.lib.check_trap()?;
        Ok(n as usize)
    }

    fn read_quads(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let (up, ul) = mut_slice_ptr(out_u32);
        let n = unsafe { (self.lib.read_quads)(handle, fp, fl, up, ul) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_tris(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let (up, ul) = mut_slice_ptr(out_u32);
        let n = unsafe { (self.lib.read_tris)(handle, fp, fl, up, ul) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_strokes(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let (up, ul) = mut_slice_ptr(out_u32);
        let n = unsafe { (self.lib.read_strokes)(handle, fp, fl, up, ul) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_clips(&self, handle: u64, out_f32: &mut [f32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let n = unsafe { (self.lib.read_clips)(handle, fp, fl) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_runs(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let (up, ul) = mut_slice_ptr(out_u32);
        let n = unsafe { (self.lib.read_runs)(handle, fp, fl, up, ul) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_text(&self, handle: u64, out: &mut [u8]) -> usize {
        self.lib.ensure_thread_entered();
        let (p, l) = mut_slice_ptr(out);
        let n = unsafe { (self.lib.read_text)(handle, p, l) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_names(&self, handle: u64, out: &mut [u8]) -> usize {
        self.lib.ensure_thread_entered();
        let (p, l) = mut_slice_ptr(out);
        let n = unsafe { (self.lib.read_names)(handle, p, l) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_a11y(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let (up, ul) = mut_slice_ptr(out_u32);
        let n = unsafe { (self.lib.read_a11y)(handle, fp, fl, up, ul) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn read_slots(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        self.lib.ensure_thread_entered();
        let (fp, fl) = mut_slice_ptr(out_f32);
        let (up, ul) = mut_slice_ptr(out_u32);
        let n = unsafe { (self.lib.read_slots)(handle, fp, fl, up, ul) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn drain_events(&self, handle: u64, out_u32: &mut [u32], out_payload: &mut [u8]) -> usize {
        self.lib.ensure_thread_entered();
        let (up, ul) = mut_slice_ptr(out_u32);
        let (pp, pl) = mut_slice_ptr(out_payload);
        let n = unsafe { (self.lib.drain_events)(handle, up, ul, pp, pl) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }

    fn copy_pixels(&self, handle: u64, format: u32, out: &mut [u8]) -> usize {
        let Some(f) = self.lib.copy_pixels else {
            return 0;
        };
        self.lib.ensure_thread_entered();
        let (p, l) = mut_slice_ptr(out);
        let n = unsafe { f(handle, format, p, l) as usize };
        if self.lib.check_trap().is_err() { 0 } else { n }
    }
}
