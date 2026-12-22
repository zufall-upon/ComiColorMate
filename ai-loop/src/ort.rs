//! Minimal ONNX Runtime C API binding (runtime-loaded onnxruntime.dll 1.22 + DirectML.dll),
//! in the style of the app's engine.rs. Slot numbers = offsetof(OrtApi, field)/sizeof(void*) in the
//! official v1.22.0 header; GetApi(22) rejects an incompatible library.
use std::ffi::{c_char, c_void, CStr};
use std::path::Path;
use std::{mem, ptr};

pub type Handle = *mut c_void;
type Status = Handle;
type Release = unsafe extern "system" fn(Handle);

const GET_ERROR_MESSAGE: usize = 2;
const CREATE_ENV: usize = 3;
const CREATE_SESSION: usize = 7;
const CREATE_SESSION_FROM_ARRAY: usize = 8;
const RUN: usize = 9;
const CREATE_SESSION_OPTIONS: usize = 10;
const DISABLE_MEM_PATTERN: usize = 17;
const SET_GRAPH_OPT_LEVEL: usize = 23;
const SET_INTRA_OP_THREADS: usize = 24;
const SET_INTER_OP_THREADS: usize = 25;
const CREATE_TENSOR_WITH_DATA: usize = 49;
const GET_TENSOR_MUTABLE_DATA: usize = 51;
const CREATE_MEMORY_INFO: usize = 68;
const CREATE_CPU_MEMORY_INFO: usize = 69;
const MEMORY_INFO_GET_NAME: usize = 71;
const ALLOCATOR_FREE: usize = 76;
const GET_DEFAULT_ALLOCATOR: usize = 78;
const RELEASE_ENV: usize = 92;
const RELEASE_STATUS: usize = 93;
const RELEASE_MEMORY_INFO: usize = 94;
const RELEASE_SESSION: usize = 95;
const RELEASE_VALUE: usize = 96;
const RELEASE_SESSION_OPTIONS: usize = 100;
const ADD_SESSION_CONFIG_ENTRY: usize = 130;
const RUN_WITH_BINDING: usize = 133;
const CREATE_IO_BINDING: usize = 134;
const RELEASE_IO_BINDING: usize = 135;
const BIND_INPUT: usize = 136;
const BIND_OUTPUT: usize = 137;
const BIND_OUTPUT_TO_DEVICE: usize = 138;
const GET_BOUND_OUTPUT_VALUES: usize = 140;
const GET_TENSOR_MEMORY_INFO: usize = 194;
const SYNCHRONIZE_BOUND_OUTPUTS: usize = 203;

pub const F32: i32 = 1;
pub const I64: i32 = 7;
pub const F16: i32 = 10;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(path: *const u16, file: Handle, flags: u32) -> Handle;
    fn GetProcAddress(module: Handle, name: *const c_char) -> *const c_void;
}

fn load_dll(file: &Path) -> Result<Handle, String> {
    use std::os::windows::ffi::OsStrExt;
    let path = std::fs::canonicalize(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32
    let lib = unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), 0x100 | 0x800) };
    if lib.is_null() {
        Err(format!("cannot load {}: {}", file.display(), std::io::Error::last_os_error()))
    } else {
        Ok(lib)
    }
}

/// An ORT object released with its matching Release function.
pub struct Owned {
    pub h: Handle,
    rel: Release,
}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.h.is_null() {
            unsafe { (self.rel)(self.h) }
        }
    }
}
// ORT objects are used from the loader thread and the main thread; the C API is thread-safe for
// distinct objects and for session creation against a shared env.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

#[repr(C)]
struct ApiBase {
    get_api: unsafe extern "system" fn(u32) -> *const *const c_void,
    version: unsafe extern "system" fn() -> *const c_char,
}

pub struct Api {
    slots: *const *const c_void,
    lib: Handle,
    pub version: String,
}
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

impl Api {
    /// Loads DirectML.dll (pinned, so ORT uses this copy) and onnxruntime.dll from `dir`.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let dml = dir.join("DirectML.dll");
        if dml.is_file() {
            load_dll(&dml)?;
        }
        let lib = load_dll(&dir.join("onnxruntime.dll"))?;
        unsafe {
            let sym = GetProcAddress(lib, c"OrtGetApiBase".as_ptr());
            if sym.is_null() {
                return Err("OrtGetApiBase is missing".into());
            }
            let get_base: unsafe extern "system" fn() -> *const ApiBase = mem::transmute(sym);
            let base = get_base().as_ref().ok_or("invalid ORT API base")?;
            let version = CStr::from_ptr((base.version)()).to_string_lossy().into_owned();
            let slots = (base.get_api)(22);
            if slots.is_null() {
                return Err(format!("ONNX Runtime 1.22 or later is required (found {version})"));
            }
            Ok(Self { slots, lib, version })
        }
    }

    unsafe fn f<T: Copy>(&self, i: usize) -> T {
        let p = *self.slots.add(i);
        mem::transmute_copy(&p)
    }

    fn rel(&self, i: usize) -> Release {
        unsafe { self.f::<Release>(i) }
    }

    fn check(&self, s: Status) -> Result<(), String> {
        if s.is_null() {
            return Ok(());
        }
        unsafe {
            let get: unsafe extern "system" fn(Handle) -> *const c_char = self.f(GET_ERROR_MESSAGE);
            let m = get(s);
            let msg = if m.is_null() { "ONNX Runtime error".into() } else { CStr::from_ptr(m).to_string_lossy().into_owned() };
            self.rel(RELEASE_STATUS)(s);
            Err(msg)
        }
    }

    pub fn env(&self) -> Result<Owned, String> {
        let mut h = ptr::null_mut();
        unsafe {
            let f: unsafe extern "system" fn(i32, *const c_char, *mut Handle) -> Status = self.f(CREATE_ENV);
            self.check(f(3, c"ComiColorMate-AiLoop".as_ptr(), &mut h))?; // 3 = ORT_LOGGING_LEVEL_ERROR
        }
        Ok(Owned { h, rel: self.rel(RELEASE_ENV) })
    }

    /// `dml`: DirectML device index (None = CPU). `fusion`: DML graph fusion (off saves VRAM on the core).
    pub fn session(&self, env: &Owned, path: &Path, dml: Option<i32>, fusion: bool, threads: i32) -> Result<Owned, String> {
        use std::os::windows::ffi::OsStrExt;
        let opts = self.options(dml, fusion, threads)?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut s = ptr::null_mut();
        unsafe {
            let create: unsafe extern "system" fn(Handle, *const u16, Handle, *mut Handle) -> Status = self.f(CREATE_SESSION);
            self.check(create(env.h, wide.as_ptr(), opts.h, &mut s)).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(Owned { h: s, rel: self.rel(RELEASE_SESSION) })
    }

    /// The same, for a model in memory; ORT keeps nothing of `model`.
    pub fn session_of(&self, env: &Owned, name: &str, model: &[u8], dml: Option<i32>, fusion: bool, threads: i32) -> Result<Owned, String> {
        let opts = self.options(dml, fusion, threads)?;
        let mut s = ptr::null_mut();
        unsafe {
            let create: unsafe extern "system" fn(Handle, *const c_void, usize, Handle, *mut Handle) -> Status = self.f(CREATE_SESSION_FROM_ARRAY);
            self.check(create(env.h, model.as_ptr().cast(), model.len(), opts.h, &mut s)).map_err(|e| format!("{name} (fast): {e}"))?;
        }
        Ok(Owned { h: s, rel: self.rel(RELEASE_SESSION) })
    }

    fn options(&self, dml: Option<i32>, fusion: bool, threads: i32) -> Result<Owned, String> {
        unsafe {
            let mut o = ptr::null_mut();
            let f: unsafe extern "system" fn(*mut Handle) -> Status = self.f(CREATE_SESSION_OPTIONS);
            self.check(f(&mut o))?;
            let opts = Owned { h: o, rel: self.rel(RELEASE_SESSION_OPTIONS) };
            let set_int: unsafe extern "system" fn(Handle, i32) -> Status = self.f(SET_INTRA_OP_THREADS);
            self.check(set_int(opts.h, threads))?;
            let set_inter: unsafe extern "system" fn(Handle, i32) -> Status = self.f(SET_INTER_OP_THREADS);
            self.check(set_inter(opts.h, 1))?;
            let set_opt: unsafe extern "system" fn(Handle, i32) -> Status = self.f(SET_GRAPH_OPT_LEVEL);
            self.check(set_opt(opts.h, 99))?;
            self.entry(&opts, c"session.intra_op.allow_spinning", c"0")?;
            if let Some(dev) = dml {
                let no_pattern: unsafe extern "system" fn(Handle) -> Status = self.f(DISABLE_MEM_PATTERN);
                self.check(no_pattern(opts.h))?;
                if !fusion {
                    self.entry(&opts, c"ep.dml.disable_graph_fusion", c"1")?;
                }
                let sym = GetProcAddress(self.lib, c"OrtSessionOptionsAppendExecutionProvider_DML".as_ptr());
                if sym.is_null() {
                    return Err("DirectML provider is unavailable".into());
                }
                let append: unsafe extern "system" fn(Handle, i32) -> Status = mem::transmute(sym);
                self.check(append(opts.h, dev))?;
            }
            Ok(opts)
        }
    }

    fn entry(&self, opts: &Owned, k: &CStr, v: &CStr) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(Handle, *const c_char, *const c_char) -> Status = self.f(ADD_SESSION_CONFIG_ENTRY);
            self.check(f(opts.h, k.as_ptr(), v.as_ptr()))
        }
    }

    pub fn cpu_memory(&self) -> Result<Owned, String> {
        let mut h = ptr::null_mut();
        unsafe {
            let f: unsafe extern "system" fn(i32, i32, *mut Handle) -> Status = self.f(CREATE_CPU_MEMORY_INFO);
            self.check(f(0, 0, &mut h))?; // OrtDeviceAllocator, OrtMemTypeDefault
        }
        Ok(Owned { h, rel: self.rel(RELEASE_MEMORY_INFO) })
    }

    pub fn dml_memory(&self, dev: i32) -> Result<Owned, String> {
        let mut h = ptr::null_mut();
        unsafe {
            let f: unsafe extern "system" fn(*const c_char, i32, i32, i32, *mut Handle) -> Status = self.f(CREATE_MEMORY_INFO);
            self.check(f(c"DML".as_ptr(), 0, dev, 0, &mut h))?;
        }
        Ok(Owned { h, rel: self.rel(RELEASE_MEMORY_INFO) })
    }

    /// Tensor over caller memory; the caller keeps `data` alive and unmoved while the value is used.
    pub fn tensor(&self, mem: &Owned, data: *const c_void, bytes: usize, shape: &[i64], ty: i32) -> Result<Owned, String> {
        let mut h = ptr::null_mut();
        unsafe {
            let f: unsafe extern "system" fn(Handle, *mut c_void, usize, *const i64, usize, i32, *mut Handle) -> Status =
                self.f(CREATE_TENSOR_WITH_DATA);
            self.check(f(mem.h, data as *mut c_void, bytes, shape.as_ptr(), shape.len(), ty, &mut h))?;
        }
        Ok(Owned { h, rel: self.rel(RELEASE_VALUE) })
    }

    /// Plain Run with caller-allocated outputs.
    pub fn run(&self, s: &Owned, inputs: &[(&CStr, &Owned)], outputs: &[(&CStr, &Owned)]) -> Result<(), String> {
        let in_n: Vec<*const c_char> = inputs.iter().map(|x| x.0.as_ptr()).collect();
        let in_v: Vec<Handle> = inputs.iter().map(|x| x.1.h).collect();
        let out_n: Vec<*const c_char> = outputs.iter().map(|x| x.0.as_ptr()).collect();
        let mut out_v: Vec<Handle> = outputs.iter().map(|x| x.1.h).collect();
        unsafe {
            let f: unsafe extern "system" fn(Handle, Handle, *const *const c_char, *const Handle, usize, *const *const c_char, usize, *mut Handle) -> Status =
                self.f(RUN);
            self.check(f(s.h, ptr::null_mut(), in_n.as_ptr(), in_v.as_ptr(), in_v.len(), out_n.as_ptr(), out_n.len(), out_v.as_mut_ptr()))
        }
    }

    pub fn binding(&self, s: &Owned) -> Result<Owned, String> {
        let mut h = ptr::null_mut();
        unsafe {
            let f: unsafe extern "system" fn(Handle, *mut Handle) -> Status = self.f(CREATE_IO_BINDING);
            self.check(f(s.h, &mut h))?;
        }
        Ok(Owned { h, rel: self.rel(RELEASE_IO_BINDING) })
    }

    pub fn bind_input(&self, b: &Owned, name: &CStr, v: &Owned) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(Handle, *const c_char, Handle) -> Status = self.f(BIND_INPUT);
            self.check(f(b.h, name.as_ptr(), v.h))
        }
    }

    pub fn bind_output(&self, b: &Owned, name: &CStr, v: &Owned) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(Handle, *const c_char, Handle) -> Status = self.f(BIND_OUTPUT);
            self.check(f(b.h, name.as_ptr(), v.h))
        }
    }

    pub fn bind_output_device(&self, b: &Owned, name: &CStr, mem: &Owned) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(Handle, *const c_char, Handle) -> Status = self.f(BIND_OUTPUT_TO_DEVICE);
            self.check(f(b.h, name.as_ptr(), mem.h))
        }
    }

    pub fn run_binding(&self, s: &Owned, b: &Owned) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(Handle, Handle, Handle) -> Status = self.f(RUN_WITH_BINDING);
            self.check(f(s.h, ptr::null_mut(), b.h))
        }
    }

    pub fn sync_outputs(&self, b: &Owned) -> Result<(), String> {
        unsafe {
            let f: unsafe extern "system" fn(Handle) -> Status = self.f(SYNCHRONIZE_BOUND_OUTPUTS);
            self.check(f(b.h))
        }
    }

    /// Output values (owned) of the last RunWithBinding, in binding order.
    pub fn bound_outputs(&self, b: &Owned) -> Result<Vec<Owned>, String> {
        unsafe {
            let mut alloc = ptr::null_mut();
            let ga: unsafe extern "system" fn(*mut Handle) -> Status = self.f(GET_DEFAULT_ALLOCATOR);
            self.check(ga(&mut alloc))?;
            let mut arr: *mut Handle = ptr::null_mut();
            let mut n = 0usize;
            let f: unsafe extern "system" fn(Handle, Handle, *mut *mut Handle, *mut usize) -> Status = self.f(GET_BOUND_OUTPUT_VALUES);
            self.check(f(b.h, alloc, &mut arr, &mut n))?;
            let out = (0..n).map(|i| Owned { h: *arr.add(i), rel: self.rel(RELEASE_VALUE) }).collect();
            if !arr.is_null() {
                let free: unsafe extern "system" fn(Handle, *mut c_void) -> Status = self.f(ALLOCATOR_FREE);
                self.check(free(alloc, arr.cast()))?;
            }
            Ok(out)
        }
    }

    /// Memory location name of a tensor ("Cpu", "DML", ...).
    pub fn location(&self, v: &Owned) -> Result<String, String> {
        unsafe {
            let mut mi: Handle = ptr::null_mut();
            let f: unsafe extern "system" fn(Handle, *mut Handle) -> Status = self.f(GET_TENSOR_MEMORY_INFO);
            self.check(f(v.h, &mut mi))?;
            let mut name: *const c_char = ptr::null();
            let g: unsafe extern "system" fn(Handle, *mut *const c_char) -> Status = self.f(MEMORY_INFO_GET_NAME);
            self.check(g(mi, &mut name))?;
            Ok(CStr::from_ptr(name).to_string_lossy().into_owned())
        }
    }

    #[allow(dead_code)]
    pub fn data_ptr(&self, v: &Owned) -> Result<*mut c_void, String> {
        unsafe {
            let mut p = ptr::null_mut();
            let f: unsafe extern "system" fn(Handle, *mut *mut c_void) -> Status = self.f(GET_TENSOR_MUTABLE_DATA);
            self.check(f(v.h, &mut p))?;
            Ok(p)
        }
    }
}


/// `ccm_ffn_clear_cache` of the loaded bridge.
static CLEAR_FFN_CACHE: std::sync::OnceLock<unsafe extern "C" fn()> = std::sync::OnceLock::new();

/// Frees the FFN weights (about 3.2 GB of VRAM) the bridge keeps for a while after a
/// `Hybrid` that opened with `cache_weights` is dropped.
pub fn clear_ffn_cache() {
    if let Some(clear) = CLEAR_FFN_CACHE.get() {
        unsafe { clear() }
    }
}

/// `ccm_ffn_cancel_open` of the loaded bridge, and what was asked of it last.
static CANCEL_OPEN: std::sync::OnceLock<unsafe extern "C" fn(i32)> = std::sync::OnceLock::new();
static CANCELLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `true` makes a `Hybrid::open` on another thread end early, with an error; `false` allows them again.
pub fn cancel_open(on: bool) {
    CANCELLED.store(on, std::sync::atomic::Ordering::SeqCst);
    if let Some(cancel) = CANCEL_OPEN.get() {
        unsafe { cancel(on.into()) }
    }
}

pub struct Hybrid {
    handle: Handle,
    call: unsafe extern "C" fn(Handle, i32, Handle, Handle, Handle, Handle, Handle, Handle, Handle) -> i32,
    close: unsafe extern "C" fn(Handle),
    times: Option<unsafe extern "C" fn(Handle, *mut f64) -> i32>,
    /// ccm_ffn_grid, when ggml runs whole blocks: such a stack serves any number of tokens.
    regrid: Option<unsafe extern "C" fn(Handle, i32) -> i32>,
}
// Opened on a loader thread, then used by one thread at a time.
unsafe impl Send for Hybrid {}
impl Hybrid {
    /// Blocks run since the last call and the seconds in their five parts (None: an older bridge).
    pub fn times(&self) -> Option<(i32, [f64; 5])> {
        let mut five = [0.; 5];
        let blocks = unsafe { self.times?(self.handle, five.as_mut_ptr()) };
        (blocks > 0).then_some((blocks, five))
    }
    /// ggml runs the whole blocks (else the FFN alone, between DirectML stages for one number of tokens).
    pub fn whole(&self) -> bool {
        self.regrid.is_some()
    }
    /// Before a part with `l` tokens. A stack that is not `whole` stays with those it was opened for.
    pub fn grid(&self, l: usize) -> Result<(), String> {
        match self.regrid {
            Some(f) if unsafe { f(self.handle, l as i32) } == 0 => Err(format!("fast stack: not ready for {l} tokens")),
            _ => Ok(()),
        }
    }
    /// Closes it to make room: its weights leave the GPU too (a plain drop keeps them cached).
    pub fn free(self) {
        drop(self);
        clear_ffn_cache();
    }
    /// `text`: the first part's 769 context tokens (the picture's are not read); its attention keys are
    /// made here then. `picture`: also load the graph (1.1 GB) for the pictures' keys.
    pub fn open(pack: &Path, l: usize, cache_weights: bool, text: Option<&[u16]>, picture: bool) -> Result<Self, String> {
        if text.is_some_and(|t| t.len() != 769 * 5120) {
            return Err("attention context size".into());
        }
        use std::os::windows::ffi::OsStrExt;
        let dir = std::env::current_exe().map_err(|e| e.to_string())?;
        let path = dir.parent().ok_or("worker directory")?.join("ccm-ffn.dll");
        let dll = load_dll(&path)?;
        let wide: Vec<u16> = pack.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            let cached = GetProcAddress(dll, c"ccm_ffn_open_cached".as_ptr());
            let clear = GetProcAddress(dll, c"ccm_ffn_clear_cache".as_ptr());
            if !clear.is_null() {
                let clear: unsafe extern "C" fn() = mem::transmute(clear);
                let _ = CLEAR_FFN_CACHE.set(clear);
            }
            let cancel = GetProcAddress(dll, c"ccm_ffn_cancel_open".as_ptr());
            if !cancel.is_null() {
                let cancel: unsafe extern "C" fn(i32) = mem::transmute(cancel);
                let _ = CANCEL_OPEN.set(cancel);
            }
            if CANCELLED.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no longer wanted".into());
            }
            if !cache_weights {
                clear_ffn_cache();
            }
            let op = if cache_weights && !cached.is_null() { cached }
                else { GetProcAddress(dll, c"ccm_ffn_open".as_ptr()) };
            let run = GetProcAddress(dll, c"ccm_ffn_run".as_ptr());
            let end = GetProcAddress(dll, c"ccm_ffn_close".as_ptr());
            let times = GetProcAddress(dll, c"ccm_ffn_times".as_ptr());
            if op.is_null() || run.is_null() || end.is_null() { return Err("FFN bridge entry points missing".into()); }
            let open_for = GetProcAddress(dll, c"ccm_ffn_open_for".as_ptr());
            let handle = if open_for.is_null() {
                let open: unsafe extern "C" fn(*const u16, i32) -> Handle = mem::transmute(op);
                open(wide.as_ptr(), l as i32)
            } else {
                let open: unsafe extern "C" fn(*const u16, i32, i32, *const u16, i32) -> Handle = mem::transmute(open_for);
                open(wide.as_ptr(), l as i32, cache_weights.into(), text.map_or(std::ptr::null(), |t| t.as_ptr()), picture.into())
            };
            if handle.is_null() { return Err("FFN bridge initialization failed".into()); }
            let (whole, grid) = (GetProcAddress(dll, c"ccm_ffn_whole".as_ptr()), GetProcAddress(dll, c"ccm_ffn_grid".as_ptr()));
            let whole = !whole.is_null() && !grid.is_null() && {
                let whole: unsafe extern "C" fn(Handle) -> i32 = mem::transmute(whole);
                whole(handle) != 0
            };
            Ok(Self { handle, call: mem::transmute(run), close: mem::transmute(end),
                times: (!times.is_null()).then(|| mem::transmute(times)), regrid: whole.then(|| mem::transmute(grid)) })
        }
    }
    pub fn run(&self, i: usize, x: &Owned, aux: [(&CStr, &Owned);5], y: &Owned) -> Result<(), String> {
        let code = unsafe { (self.call)(self.handle, i as i32, x.h, aux[0].1.h,
            aux[1].1.h, aux[2].1.h, aux[3].1.h, aux[4].1.h, y.h) };
        if code != 0 { Err(format!("FFN block {i} failed")) } else { Ok(()) }
    }
}
impl Drop for Hybrid {
    fn drop(&mut self) { unsafe { (self.close)(self.handle) } }
}
