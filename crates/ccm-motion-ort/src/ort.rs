//! Minimal ONNX Runtime C API binding, loaded at run time with dlopen.
//! Copied from the Android skeleton (ccm-core/src/ort.rs) and extended with
//! int64 tensors for RT-DETR. On Windows the app keeps engine.rs's own loader
//! (LoadLibrary + DirectML); only the table indices below are shared.
//! Ported from ComiColorMate src/engine.rs (MIT) and cut down to CPU inference.
//! On Android, libonnxruntime.so comes from the onnxruntime-android AAR and sits next
//! to libccm_core.so in the APK, so it is opened by its bare file name.
use std::ffi::{c_char, c_void, CStr};
#[cfg(not(windows))]
use std::ffi::CString;
use std::path::Path;
use std::{mem, ptr};

pub type Handle = *mut c_void;
type Status = Handle;
type Release = unsafe extern "C" fn(Handle);
type OutHandle = *mut Handle;
type SetInt = unsafe extern "C" fn(Handle, i32) -> Status;
type SetEntry = unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> Status;
type MakeTensor =
    unsafe extern "C" fn(Handle, Handle, usize, *const i64, usize, i32, OutHandle) -> Status;
type Run = unsafe extern "C" fn(
    Handle,
    Handle,
    *const *const c_char,
    *const Handle,
    usize,
    *const *const c_char,
    usize,
    *mut Handle,
) -> Status;

#[cfg(not(windows))]
extern "C" {
    fn dlopen(file: *const c_char, flags: i32) -> Handle;
    fn dlsym(module: Handle, name: *const c_char) -> *const c_void;
}
#[cfg(not(windows))]
const RTLD_NOW: i32 = 2;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(file: *const u16, reserved: Handle, flags: u32) -> Handle;
    fn GetProcAddress(module: Handle, name: *const c_char) -> *const c_void;
}

/// Wide, NUL-terminated path for the Windows API (ORTCHAR_T is wchar_t there).
#[cfg(windows)]
fn wide(path: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.encode_wide().chain(std::iter::once(0)).collect()
}

struct Library(Handle);
impl Library {
    #[cfg(not(windows))]
    fn open(lib: &str) -> Option<Self> {
        let name = CString::new(lib).ok()?;
        let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
        (!handle.is_null()).then_some(Self(handle))
    }
    /// Windows ships an older onnxruntime.dll in System32, so callers pass a
    /// full path; LOAD_WITH_ALTERED_SEARCH_PATH resolves its own
    /// dependencies (onnxruntime_providers_shared.dll) from the same folder.
    #[cfg(windows)]
    fn open(lib: &str) -> Option<Self> {
        let name = wide(std::ffi::OsStr::new(lib));
        let handle = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), 0x8) };
        (!handle.is_null()).then_some(Self(handle))
    }
    fn symbol(&self, name: &CStr) -> *const c_void {
        #[cfg(not(windows))]
        unsafe { dlsym(self.0, name.as_ptr()) }
        #[cfg(windows)]
        unsafe { GetProcAddress(self.0, name.as_ptr()) }
    }
}
// ONNX Runtime stays loaded until the process ends. Unloading it while its
// thread pools or another session still use it crashed on Windows
// (0xC0000005 after stage 2 with three models open); the OS frees it at exit.
impl Drop for Library {
    fn drop(&mut self) {}
}

/// An ORT object released with its own release function when dropped.
pub struct Owned(pub Handle, Release);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}

#[repr(C)]
struct ApiBase {
    get_api: unsafe extern "C" fn(u32) -> *const *const c_void,
    version: unsafe extern "C" fn() -> *const c_char,
}

/// Where a session runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Cpu,
    /// DirectML on this DXGI adapter index.
    Dml(i32),
}

pub struct Api {
    slots: *const *const c_void,
    _library: Library,
}

// OrtApi is an append-only function-pointer table. Indices are offsetof(field)/sizeof(void*)
// from the official v1.22.1 header; GetApi(22) rejects an incompatible library.
macro_rules! ort {
    ($api:expr, $n:expr, $ty:ty) => {{
        mem::transmute::<*const c_void, $ty>(*$api.slots.add($n))
    }};
}

impl Api {
    /// `lib` is a bare file name ("libonnxruntime.so") or an absolute path.
    pub fn load(lib: &str) -> Result<Self, String> {
        let library = Library::open(lib).ok_or_else(|| format!("{lib} を読み込めません"))?;
        unsafe {
            let symbol = library.symbol(c"OrtGetApiBase");
            if symbol.is_null() {
                return Err("OrtGetApiBase is missing".into());
            }
            let get_base = mem::transmute::<*const c_void, unsafe extern "C" fn() -> *const ApiBase>(
                symbol,
            );
            let base = get_base().as_ref().ok_or("Invalid ORT API base")?;
            let slots = (base.get_api)(22);
            if slots.is_null() {
                let v = CStr::from_ptr((base.version)()).to_string_lossy().into_owned();
                return Err(format!("ONNX Runtime 1.22 以降が必要です（読み込んだのは {v}）"));
            }
            Ok(Self {
                slots,
                _library: library,
            })
        }
    }
    unsafe fn check(&self, status: Status) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        let get = ort!(self, 2, unsafe extern "C" fn(Handle) -> *const c_char);
        let s = get(status);
        let message = if s.is_null() {
            "ONNX Runtime error".into()
        } else {
            CStr::from_ptr(s).to_string_lossy().into_owned()
        };
        ort!(self, 93, Release)(status);
        Err(message)
    }
    pub fn env(&self) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(
                self,
                3,
                unsafe extern "C" fn(i32, *const c_char, OutHandle) -> Status
            )(3, c"ComiColorMate".as_ptr(), &mut raw))?;
            let env = Owned(raw, ort!(self, 92, Release));
            // DisableTelemetryEvents
            self.check(ort!(self, 6, unsafe extern "C" fn(Handle) -> Status)(env.0))?;
            Ok(env)
        }
    }
    pub fn memory(&self) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(
                self,
                69,
                unsafe extern "C" fn(i32, i32, OutHandle) -> Status
            )(1, 0, &mut raw))?;
            Ok(Owned(raw, ort!(self, 94, Release)))
        }
    }
    /// CPU session. `threads` is the intra-op thread count (4 suits Snapdragon 662's big cores).
    pub fn session(&self, env: &Owned, path: &Path, threads: i32) -> Result<Owned, String> {
        self.session_with(env, path, threads, false)
    }
    /// `lean` turns off the CPU arena and memory patterns (less peak memory,
    /// a little slower) and enables all graph optimizations.
    pub fn session_with(&self, env: &Owned, path: &Path, threads: i32, lean: bool) -> Result<Owned, String> {
        self.session_on(env, path, threads, lean, Device::Cpu, false, &[])
    }
    /// As `session_with`, on the CPU or a DirectML adapter (DXGI enumeration
    /// index, as the GPU pack's Python worker used). `disable_fusion` keeps
    /// DirectML from fusing a graph whose fused partition grows too large;
    /// `dims` pins free dimensions so DirectML compiles the whole graph.
    #[allow(clippy::too_many_arguments)]
    pub fn session_on(&self, env: &Owned, path: &Path, threads: i32, lean: bool, device: Device,
                      disable_fusion: bool, dims: &[(&CStr, i64)]) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(self, 10, unsafe extern "C" fn(OutHandle) -> Status)(&mut raw))?;
            let options = Owned(raw, ort!(self, 100, Release));
            self.check(ort!(self, 24, SetInt)(options.0, threads))?; // SetIntraOpNumThreads
            self.check(ort!(self, 25, SetInt)(options.0, 1))?; // SetInterOpNumThreads
            self.check(ort!(self, 23, SetInt)(options.0, if lean { 99 } else { 2 }))?; // ORT_ENABLE_ALL / EXTENDED
            if lean {
                self.check(ort!(self, 19, unsafe extern "C" fn(Handle) -> Status)(options.0))?; // DisableCpuMemArena
                self.check(ort!(self, 17, unsafe extern "C" fn(Handle) -> Status)(options.0))?; // DisableMemPattern
            }
            self.check(ort!(self, 130, SetEntry)(
                options.0,
                c"session.intra_op.allow_spinning".as_ptr(),
                c"0".as_ptr(),
            ))?;
            for (name, extent) in dims {
                // AddFreeDimensionOverrideByName
                self.check(ort!(self, 124, unsafe extern "C" fn(Handle, *const c_char, i64) -> Status)(
                    options.0,
                    name.as_ptr(),
                    *extent,
                ))?;
            }
            if let Device::Dml(index) = device {
                // DirectML needs memory patterns off and one operator at a time.
                if !lean {
                    self.check(ort!(self, 17, unsafe extern "C" fn(Handle) -> Status)(options.0))?;
                }
                self.check(ort!(self, 23, SetInt)(options.0, 2))?; // ORT_ENABLE_EXTENDED
                if disable_fusion {
                    self.check(ort!(self, 130, SetEntry)(
                        options.0,
                        c"ep.dml.disable_graph_fusion".as_ptr(),
                        c"1".as_ptr(),
                    ))?;
                }
                let append = self._library.symbol(c"OrtSessionOptionsAppendExecutionProvider_DML");
                if append.is_null() {
                    return Err("DirectML provider is unavailable".into());
                }
                self.check(mem::transmute::<*const c_void, SetInt>(append)(options.0, index))?;
            }
            #[cfg(not(windows))]
            let model = CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
            #[cfg(not(windows))]
            let model_ptr = model.as_ptr() as *const c_void;
            #[cfg(windows)]
            let model = wide(path.as_os_str());
            #[cfg(windows)]
            let model_ptr = model.as_ptr() as *const c_void;
            let mut session = ptr::null_mut();
            self.check(ort!(
                self,
                7,
                unsafe extern "C" fn(Handle, *const c_void, Handle, OutHandle) -> Status
            )(env.0, model_ptr, options.0, &mut session))?;
            Ok(Owned(session, ort!(self, 95, Release)))
        }
    }
    fn tensor(&self, memory: &Owned, data: *mut c_void, bytes: usize, shape: &[i64], element: i32) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(self, 49, MakeTensor)(
                memory.0,
                data,
                bytes,
                shape.as_ptr(),
                shape.len(),
                element, // 1 = float, 7 = int64
                &mut raw,
            ))?;
            Ok(Owned(raw, ort!(self, 96, Release)))
        }
    }
    pub fn run(
        &self,
        session: &Owned,
        memory: &Owned,
        inputs: &[(&CStr, &[i64], &[f32])],
        outputs: &mut [(&CStr, &[i64], &mut [f32])],
    ) -> Result<(), String> {
        let mut keep = Vec::with_capacity(inputs.len() + outputs.len());
        let mut in_names = Vec::new();
        let mut out_names = Vec::new();
        let mut in_values = Vec::new();
        let mut out_values = Vec::new();
        for (name, shape, data) in inputs {
            // Run treats input OrtValues as const; the caller's slices outlive the call.
            let tensor = self.tensor(memory, data.as_ptr().cast_mut().cast(), data.len() * 4, shape, 1)?;
            in_names.push(name.as_ptr());
            in_values.push(tensor.0);
            keep.push(tensor);
        }
        for (name, shape, data) in outputs.iter_mut() {
            let tensor = self.tensor(memory, data.as_mut_ptr().cast(), data.len() * 4, shape, 1)?;
            out_names.push(name.as_ptr());
            out_values.push(tensor.0);
            keep.push(tensor);
        }
        unsafe {
            self.check(ort!(self, 9, Run)(
                session.0,
                ptr::null_mut(),
                in_names.as_ptr(),
                in_values.as_ptr(),
                in_values.len(),
                out_names.as_ptr(),
                out_names.len(),
                out_values.as_mut_ptr(),
            ))
        }
    }

    /// Like `run`, for graphs that mix float and int64 tensors.
    pub fn run_typed(&self, session: &Owned, memory: &Owned, inputs: &mut [(&CStr, &[i64], Data)], outputs: &mut [(&CStr, &[i64], Data)]) -> Result<(), String> {
        let mut keep = Vec::new();
        let (mut in_names, mut in_values, mut out_names, mut out_values) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (name, shape, data) in inputs.iter_mut() {
            let (p, b, e) = data.raw();
            let t = self.tensor(memory, p, b, shape, e)?;
            in_names.push(name.as_ptr());
            in_values.push(t.0);
            keep.push(t);
        }
        for (name, shape, data) in outputs.iter_mut() {
            let (p, b, e) = data.raw();
            let t = self.tensor(memory, p, b, shape, e)?;
            out_names.push(name.as_ptr());
            out_values.push(t.0);
            keep.push(t);
        }
        unsafe {
            self.check(ort!(self, 9, Run)(session.0, ptr::null_mut(), in_names.as_ptr(), in_values.as_ptr(), in_values.len(), out_names.as_ptr(), out_names.len(), out_values.as_mut_ptr()))
        }
    }
}

pub enum Data<'a> {
    F32(&'a mut [f32]),
    I64(&'a mut [i64]),
}

impl Data<'_> {
    fn raw(&mut self) -> (*mut c_void, usize, i32) {
        match self {
            Data::F32(v) => (v.as_mut_ptr().cast(), v.len() * 4, 1),
            Data::I64(v) => (v.as_mut_ptr().cast(), v.len() * 8, 7),
        }
    }
}
