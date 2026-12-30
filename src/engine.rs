//! Local ColorUNet inference. Tensor I/O follows the publisher's training/export/to_web.py.
use crate::window::Frame;
use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr};
use std::path::Path;
use std::{mem, ptr};

const REF_LEN: usize = 64 * 256;
const MAX_PIXELS: usize = 32_000_000;
pub const MODEL_ID: &str = "ColorUNet-d817d90/768-v1";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    ColorUnet,
    Int8,
    Sana,
    LightV6,
}
impl Model {
    pub const ALL: [Self; 4] = [Self::ColorUnet, Self::Int8, Self::Sana, Self::LightV6];
    pub fn id(self) -> &'static str {
        match self {
            Self::ColorUnet => MODEL_ID,
            Self::Int8 => "lookx2-cbf5f19/576-v1",
            Self::Sana => "sana-4ce79a1/512-v1",
            Self::LightV6 => V6Plan::current().id,
        }
    }
    /// The value kept in the "model" setting. Unlike `id`, it does not change with the V6
    /// plan, so a saved V6 choice keeps working when the plan changes.
    pub fn setting_id(self) -> &'static str {
        match self {
            Self::LightV6 => V6Plan::ALL[0].id,
            _ => self.id(),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::ColorUnet => crate::i18n::tr("ColorUNet-Manga-61M（FP16・表紙参照）"),
            Self::Int8 => "lookx2/manga-colorization（INT8）",
            Self::Sana => "Sana Manga Coloring",
            Self::LightV6 => crate::i18n::tr("Manga Light Colorizer V6（非商用）"),
        }
    }
    /// The folder a reader drops added models into: `ComiColorMate-data/models`.
    pub fn added_dir(runtime: &Path) -> std::path::PathBuf {
        runtime.with_file_name("models")
    }
    /// Optional CC BY-NC-SA model folder (sharky172/manga-light-colorizer). Not bundled.
    /// The folder that holds `v6_generator.onnx`: `models` itself, the older
    /// `models/manga-light-colorizer-v6`, or any other folder inside `models`.
    pub fn light_dir(runtime: &Path) -> std::path::PathBuf {
        let models = Self::added_dir(runtime);
        find_added(&models, "v6_generator.onnx", "manga-light-colorizer-v6")
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| models.join("manga-light-colorizer-v6"))
    }
    pub fn light_installed(runtime: &Path) -> bool {
        let dir = Self::light_dir(runtime);
        // v0.4.1 runs without SAM, so the encoder file is optional.
        dir.join("v6_generator.onnx").is_file()
            && (!V6Plan::current().sam || dir.join("v6_sam_encoder.onnx").is_file())
    }
    /// lookx2/manga-colorization's file under its published name, in `models` or any
    /// folder inside it.
    pub fn int8_file(runtime: &Path) -> std::path::PathBuf {
        let models = Self::added_dir(runtime);
        find_added(&models, "manga-colorizer-int8.onnx", "lookx2-manga-colorization")
            .unwrap_or_else(|| models.join("manga-colorizer-int8.onnx"))
    }
}

/// Finds an added model by file name so every model goes in the same way: straight
/// into `models`, or into a folder of the reader's choice inside it (one level). The
/// usual folder name is tried first, then the others in name order.
fn find_added(models: &Path, file: &str, usual: &str) -> Option<std::path::PathBuf> {
    let direct = models.join(file);
    if direct.is_file() {
        return Some(direct);
    }
    let usual = models.join(usual).join(file);
    if usual.is_file() {
        return Some(usual);
    }
    let mut dirs: Vec<_> = std::fs::read_dir(models)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().map(|d| d.join(file)).find(|p| p.is_file())
}
/// How Manga Light Colorizer V6 runs one page. The publisher's inference.py runs the
/// generator at --infer-size (default 768, trained at 512) and calls SAM 2.1 only when the
/// encoder file exists; otherwise it passes zeros of size infer/16 and infer/32.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct V6Plan {
    pub key: &'static str,
    pub side: usize,
    pub sam: bool,
    /// Cache id: each plan gives different colors, so cached pages must not mix.
    pub id: &'static str,
}
impl V6Plan {
    pub const ALL: [Self; 4] = [
        Self { key: "a", side: 768, sam: true, id: "light-v6-a7f6e8c/768-v1" },
        Self { key: "b", side: 768, sam: false, id: "light-v6-a7f6e8c/768-nosam-v1" },
        Self { key: "c", side: 512, sam: true, id: "light-v6-a7f6e8c/512-v1" },
        Self { key: "d", side: 512, sam: false, id: "light-v6-a7f6e8c/512-nosam-v1" },
    ];
    /// v0.4.1: 512 input (the training size) with SAM replaced by zeros. On a CPU this is
    /// about 3.9x faster than the publisher's default (768 + SAM) with similar colors; see
    /// v0.4.1-v6-speed/README.md. The other plans stay for the comparison test below.
    pub fn current() -> Self {
        Self::ALL[3]
    }
}
type Handle = *mut c_void;
type Status = Handle;
type Release = unsafe extern "system" fn(Handle);

/// Loads the bundled DirectML.dll once and keeps it, so a DirectML session
/// opened elsewhere (the motion analysis) never resolves the system copy.
#[cfg(windows)]
pub fn pin_directml(dir: &Path) -> Result<(), String> {
    loader::open_named(&dir.join("DirectML.dll")).map(|_| ())
}

#[cfg(windows)]
mod loader {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(path: *const u16, file: Handle, flags: u32) -> Handle;
        fn GetProcAddress(module: Handle, name: *const c_char) -> *const c_void;
        fn FreeLibrary(module: Handle) -> i32;
    }
    pub type PathChar = u16;
    pub fn path_buf(path: &Path) -> Result<Vec<u16>, String> {
        Ok(path.as_os_str().encode_wide().chain(Some(0)).collect())
    }
    pub fn open(dir: &Path) -> Result<Handle, String> {
        open_named(&dir.join("onnxruntime.dll"))
    }
    pub fn open_named(file: &Path) -> Result<Handle, String> {
        let path = std::fs::canonicalize(file).map_err(|e| e.to_string())?;
        let name = path_buf(&path)?;
        // Search only the DLL's own directory and system32 for its dependencies.
        let lib = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), 0x100 | 0x800) };
        if lib.is_null() {
            Err(crate::i18n::trf("ONNX Runtime を読み込めません: {}", &[&std::io::Error::last_os_error()]))
        } else {
            Ok(lib)
        }
    }
    pub unsafe fn symbol(lib: Handle, name: &CStr) -> *const c_void {
        GetProcAddress(lib, name.as_ptr())
    }
    pub unsafe fn close(lib: Handle) {
        FreeLibrary(lib);
    }
}

#[cfg(unix)]
mod loader {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    #[link(name = "dl")]
    extern "C" {
        fn dlopen(file: *const c_char, flags: i32) -> Handle;
        fn dlsym(module: Handle, name: *const c_char) -> *const c_void;
        fn dlclose(module: Handle) -> i32;
    }
    pub type PathChar = u8;
    pub fn path_buf(path: &Path) -> Result<Vec<u8>, String> {
        CString::new(path.as_os_str().as_bytes())
            .map(|s| s.into_bytes_with_nul())
            .map_err(|e| e.to_string())
    }
    pub fn open(dir: &Path) -> Result<Handle, String> {
        let p = path_buf(&dir.join("libonnxruntime.so"))?;
        let lib = unsafe { dlopen(p.as_ptr().cast(), 2) };
        if lib.is_null() {
            Err("Cannot open local libonnxruntime.so".to_string())
        } else {
            Ok(lib)
        }
    }
    pub unsafe fn symbol(lib: Handle, name: &CStr) -> *const c_void {
        dlsym(lib, name.as_ptr())
    }
    pub unsafe fn close(lib: Handle) {
        dlclose(lib);
    }
}

struct Library(Handle);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe { loader::close(self.0) }
    }
}
struct Owned(Handle, Release);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}

#[repr(C)]
struct ApiBase {
    get_api: unsafe extern "system" fn(u32) -> *const *const c_void,
    version: unsafe extern "system" fn() -> *const c_char,
}
struct Api {
    slots: *const *const c_void,
    library: Library,
}

// OrtApi is an append-only function-pointer table. Indices below are offsetof(field)/sizeof(void*)
// from the official v1.22.1 header; GetApi(22) rejects an incompatible library.
macro_rules! ort {
    ($api:expr, $n:expr, $ty:ty) => {{
        mem::transmute::<*const c_void, $ty>(*$api.slots.add($n))
    }};
}
#[path = "sana.rs"]
pub mod sana;
type OutHandle = *mut Handle;
type SetInt = unsafe extern "system" fn(Handle, i32) -> Status;
type SetEntry = unsafe extern "system" fn(Handle, *const c_char, *const c_char) -> Status;
type MakeTensor =
    unsafe extern "system" fn(Handle, Handle, usize, *const i64, usize, i32, OutHandle) -> Status;
type Run = unsafe extern "system" fn(
    Handle,
    Handle,
    *const *const c_char,
    *const Handle,
    usize,
    *const *const c_char,
    usize,
    *mut Handle,
) -> Status;

impl Api {
    fn load(dir: &Path) -> Result<Self, String> {
        let library = Library(loader::open(dir)?);
        unsafe {
            let symbol = loader::symbol(library.0, c"OrtGetApiBase");
            if symbol.is_null() {
                return Err("OrtGetApiBase is missing".into());
            }
            let get_base =
                mem::transmute::<_, unsafe extern "system" fn() -> *const ApiBase>(symbol);
            let base = get_base().as_ref().ok_or("Invalid ORT API base")?;
            let slots = (base.get_api)(22);
            if slots.is_null() {
                return Err(crate::i18n::tr("ONNX Runtime 1.22 以降が必要です").into());
            }
            Ok(Self { slots, library })
        }
    }
    unsafe fn check(&self, status: Status) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        let get = ort!(self, 2, unsafe extern "system" fn(Handle) -> *const c_char);
        let s = get(status);
        let message = if s.is_null() {
            "ONNX Runtime error".into()
        } else {
            CStr::from_ptr(s).to_string_lossy().into_owned()
        };
        ort!(self, 93, Release)(status);
        Err(message)
    }
    fn env(&self) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(
                self,
                3,
                unsafe extern "system" fn(i32, *const c_char, OutHandle) -> Status
            )(3, c"ComiColorMate".as_ptr(), &mut raw))?;
            let env = Owned(raw, ort!(self, 92, Release));
            self.check(ort!(self, 6, unsafe extern "system" fn(Handle) -> Status)(
                env.0,
            ))?;
            Ok(env)
        }
    }
    fn memory(&self) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(
                self,
                69,
                unsafe extern "system" fn(i32, i32, OutHandle) -> Status
            )(1, 0, &mut raw))?;
            Ok(Owned(raw, ort!(self, 94, Release)))
        }
    }
    /// On a GPU that also draws the screen: beside the drawing (ccm_motion_ort's
    /// Device::DmlAside), so a page colored ahead does not hold up the motion.
    #[cfg(windows)]
    fn on_compute_queue(&self, options: &Owned, index: i32) -> bool {
        type Append = unsafe extern "system" fn(Handle, Handle, Handle) -> Status;
        if !crate::gpu::built_in_at(index) {
            return false;
        }
        let append = unsafe { loader::symbol(self.library.0, c"OrtSessionOptionsAppendExecutionProviderEx_DML") };
        if append.is_null() {
            return false;
        }
        let Some((device, queue)) = ccm_motion_ort::ort::compute::queue(index) else { return false };
        // The provider holds its own references to both.
        unsafe { self.check(mem::transmute::<_, Append>(append)(options.0, device.0, queue.0)).is_ok() }
    }
    #[cfg(not(windows))]
    fn on_compute_queue(&self, _: &Owned, _: i32) -> bool {
        false
    }
    fn session(
        &self,
        env: &Owned,
        path: &Path,
        gpu: Option<i32>,
        model: Model,
    ) -> Result<Owned, String> {
        self.session_for_shape(env, path, gpu, model, &[])
    }
    fn session_for_shape(
        &self,
        env: &Owned,
        path: &Path,
        gpu: Option<i32>,
        model: Model,
        shape: &[(&CStr, i64)],
    ) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(
                self,
                10,
                unsafe extern "system" fn(OutHandle) -> Status
            )(&mut raw))?;
            let options = Owned(raw, ort!(self, 100, Release));
            for (name, extent) in shape {
                self.check(ort!(
                    self,
                    124,
                    unsafe extern "system" fn(Handle, *const c_char, i64) -> Status
                )(options.0, name.as_ptr(), *extent))?;
            }
            self.check(ort!(self, 24, SetInt)(options.0, 4))?;
            self.check(ort!(self, 25, SetInt)(options.0, 1))?;
            // ORT 1.22's extended graph optimizations crash during DirectML session
            // creation with the lookx2 quantized graph. Its basic pass works on the same GPU.
            let optimization = if matches!(model, Model::Int8 | Model::Sana) && gpu.is_some() {
                1
            } else {
                2
            };
            self.check(ort!(self, 23, SetInt)(options.0, optimization))?;
            if model == Model::Sana {
                self.check(ort!(self, 19, unsafe extern "system" fn(Handle) -> Status)(
                    options.0,
                ))?;
                self.check(ort!(self, 17, unsafe extern "system" fn(Handle) -> Status)(
                    options.0,
                ))?;
            }
            self.check(ort!(self, 130, SetEntry)(
                options.0,
                c"session.intra_op.allow_spinning".as_ptr(),
                c"0".as_ptr(),
            ))?;
            if let Some(index) = gpu {
                self.check(ort!(self, 17, unsafe extern "system" fn(Handle) -> Status)(
                    options.0,
                ))?;
                if !self.on_compute_queue(&options, index) {
                    let ptr = loader::symbol(
                        self.library.0,
                        c"OrtSessionOptionsAppendExecutionProvider_DML",
                    );
                    if ptr.is_null() {
                        return Err("DirectML provider is unavailable".into());
                    }
                    self.check(mem::transmute::<_, SetInt>(ptr)(options.0, index))?;
                }
            }
            let model = loader::path_buf(path)?;
            let mut session = ptr::null_mut();
            self.check(ort!(
                self,
                7,
                unsafe extern "system" fn(
                    Handle,
                    *const loader::PathChar,
                    Handle,
                    OutHandle,
                ) -> Status
            )(env.0, model.as_ptr(), options.0, &mut session))?;
            Ok(Owned(session, ort!(self, 95, Release)))
        }
    }
    fn tensor(
        &self,
        memory: &Owned,
        data: *mut f32,
        len: usize,
        shape: &[i64],
    ) -> Result<Owned, String> {
        unsafe {
            let mut raw = ptr::null_mut();
            self.check(ort!(self, 49, MakeTensor)(
                memory.0,
                data.cast(),
                len * 4,
                shape.as_ptr(),
                shape.len(),
                1,
                &mut raw,
            ))?;
            Ok(Owned(raw, ort!(self, 96, Release)))
        }
    }
    fn run(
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
            // ONNX Run treats its input OrtValues as const. Caller-owned slices outlive the call.
            let tensor = self.tensor(memory, data.as_ptr().cast_mut(), data.len(), shape)?;
            in_names.push(name.as_ptr());
            in_values.push(tensor.0);
            keep.push(tensor);
        }
        for (name, shape, data) in outputs {
            let tensor = self.tensor(memory, data.as_mut_ptr(), data.len(), shape)?;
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
}

thread_local! {
    /// [preprocess, SAM, generator, compose] ms of V6 calls on this thread since
    /// the last v6_take_ms(); a wide page painted as two halves adds both.
    static V6_MS: std::cell::Cell<[f64; 4]> = const { std::cell::Cell::new([0.; 4]) };
}

/// Returns and resets the V6 stage times of this thread.
pub fn v6_take_ms() -> [f64; 4] {
    V6_MS.with(|t| t.replace([0.; 4]))
}

fn v6_add_ms(stages: [f64; 4]) {
    V6_MS.with(|t| {
        let mut sum = t.get();
        for (a, b) in sum.iter_mut().zip(stages) {
            *a += b;
        }
        t.set(sum);
    });
}

struct Sessions {
    page: Owned,
    encoder: Option<Owned>,
    sam: Option<Owned>,
    sana: Option<sana::Stages>,
    gpu: bool,
    sana_size: (usize, usize),
}
impl Sessions {
    fn load(
        api: &Api,
        env: &Owned,
        dir: &Path,
        model: Model,
        index: Option<i32>,
        sana_size: (usize, usize),
        v6: V6Plan,
    ) -> Result<Self, String> {
        let models = dir.join("models");
        let mut sana = None;
        let mut sam = None;
        let (page, encoder) = match model {
            Model::ColorUnet => (
                api.session(env, &models.join("colorizer-ref-fp16.onnx"), index, model)?,
                Some(api.session(env, &models.join("ref-encoder-fp16.onnx"), index, model)?),
            ),
            Model::Int8 => (
                api.session(env, &Model::int8_file(dir), index, model)?,
                None,
            ),
            Model::LightV6 => {
                let root = Model::light_dir(dir);
                if v6.sam {
                    sam = Some(api.session(env, &root.join("v6_sam_encoder.onnx"), index, model)?);
                }
                (
                    api.session(env, &root.join("v6_generator.onnx"), index, model)?,
                    None,
                )
            }
            Model::Sana => {
                let root = sana::directory(dir);
                let (w, h) = (sana_size.0 as i64, sana_size.1 as i64);
                let (lh, lw) = (h / 32, w / 32);
                let session = |name: &str, shape: &[(&CStr, i64)]| {
                    api.session_for_shape(
                        env,
                        &root.join(name),
                        index,
                        model,
                        if index.is_some() { shape } else { &[] },
                    )
                };
                sana = Some(sana::Stages {
                    encode: session("encode.onnx", &[(c"s4", h), (c"s22", w)])?,
                    blocks: session(
                        "blocks.onnx",
                        &[
                            (c"s30", 2),
                            (c"s49", lh * lw),
                            (c"s31", lh),
                            (c"s44", lw),
                            (c"s62", 2),
                        ],
                    )?,
                    out: session(
                        "out.onnx",
                        &[
                            (c"s17", 2),
                            (c"s49", lh * lw),
                            (c"s64", 2),
                            (c"s31", lh),
                            (c"s44", lw),
                        ],
                    )?,
                    decode: session(
                        "decode.onnx",
                        &[(c"s59", lh), (c"s38", lw), (c"32*s59", h), (c"32*s38", w)],
                    )?,
                });
                (
                    session(
                        "head.onnx",
                        &[
                            (c"s64", 2),
                            (c"s22", lh),
                            (c"s44", lw),
                            (c"s13", 2),
                            (c"s73", 2),
                        ],
                    )?,
                    None,
                )
            }
        };
        Ok(Self {
            page,
            encoder,
            sam,
            sana,
            gpu: index.is_some(),
            sana_size,
        })
    }
}

/// Create and use an Engine on one worker thread. Fields drop in declaration order; native
/// sessions must be released before the environment and before unloading the DLL.
pub struct Engine {
    gpu_index: Option<i32>,
    model: Model,
    gpu_name: String,
    fallback: RefCell<Option<String>>,
    sessions: RefCell<Option<Sessions>>,
    memory: Owned,
    env: Owned,
    api: Api,
    #[cfg(windows)]
    _directml: Option<Library>,
    dir: std::path::PathBuf,
    null: Vec<f32>,
    v6: V6Plan,
}
impl Engine {
    pub fn load(dir: &Path) -> Result<Self, String> {
        Self::load_for(dir, "auto", Model::ColorUnet)
    }
    pub fn load_for(dir: &Path, device_key: &str, model: Model) -> Result<Self, String> {
        Self::load_with(dir, device_key, model, V6Plan::current())
    }
    pub fn load_with(
        dir: &Path,
        device_key: &str,
        model: Model,
        v6: V6Plan,
    ) -> Result<Self, String> {
        let api = Api::load(dir)?;
        let models = dir.join("models");
        let file = std::fs::read(models.join("null-tokens.bin")).map_err(|e| e.to_string())?;
        let null = read_floats(&file, REF_LEN)?;
        let env = api.env()?;
        let memory = api.memory()?;
        #[cfg(windows)]
        let adapter = crate::gpu::inference_adapter(device_key);
        #[cfg(not(windows))]
        let adapter: Option<(i32, String)> = {
            let _ = device_key;
            None
        };
        let mut fallback = None;
        // DML is loaded on first use by ORT. Pin the verified portable DLL instead of
        // letting a deferred load resolve the system copy or the working directory.
        #[cfg(windows)]
        let directml =
            adapter
                .as_ref()
                .and_then(|_| match loader::open_named(&dir.join("DirectML.dll")) {
                    Ok(lib) => Some(Library(lib)),
                    Err(e) => {
                        fallback = Some(e);
                        None
                    }
                });
        #[cfg(windows)]
        let index = adapter.as_ref().filter(|_| directml.is_some()).map(|a| a.0);
        #[cfg(not(windows))]
        let index = None;
        let load = |i| Sessions::load(&api, &env, dir, model, i, (512, 768), v6);
        let sessions = match (model, index) {
            (Model::Sana, _) => None, // DirectML compiles Sana for the first actual page size.
            (_, Some(i)) => Some(load(Some(i)).or_else(|error| {
                fallback = Some(error);
                load(None)
            })?),
            (_, None) => Some(load(None)?),
        };
        Ok(Self {
            model,
            gpu_index: index,
            gpu_name: adapter.map(|(_, name)| name).unwrap_or_default(),
            fallback: RefCell::new(fallback),
            sessions: RefCell::new(sessions),
            env,
            memory,
            api,
            #[cfg(windows)]
            _directml: directml,
            dir: dir.to_owned(),
            null,
            v6,
        })
    }
    pub fn device(&self) -> &str {
        if self
            .sessions
            .borrow()
            .as_ref()
            .map_or(self.gpu_index.is_some(), |s| s.gpu)
        {
            &self.gpu_name
        } else {
            "CPU"
        }
    }
    pub fn take_fallback(&self) -> Option<String> {
        self.fallback.take()
    }
    fn with_sessions<T>(
        &self,
        mut operation: impl FnMut(&Sessions) -> Result<T, String>,
    ) -> Result<T, String> {
        let run = |op: &mut dyn FnMut(&Sessions) -> Result<T, String>| {
            let sessions = self.sessions.borrow();
            let session = sessions.as_ref().ok_or(crate::i18n::tr("推論セッションが未準備です"))?;
            op(session)
        };
        let result = run(&mut operation);
        if let Err(error) = &result {
            if self.sessions.borrow().as_ref().is_some_and(|s| s.gpu) && error != sana::CANCELLED {
                let size = self.sessions.borrow().as_ref().unwrap().sana_size;
                self.sessions.take();
                // A reset GPU (driver timeout, sleep) usually comes back: build the
                // sessions on it again before settling for the CPU.
                if ccm_motion_ort::device_lost(error) {
                    if let Ok(gpu) = Sessions::load(&self.api, &self.env, &self.dir, self.model, self.gpu_index, size, self.v6) {
                        self.sessions.replace(Some(gpu));
                        match run(&mut operation) {
                            Err(e) if ccm_motion_ort::device_lost(&e) => {
                                self.sessions.take();
                            }
                            done => {
                                self.fallback.replace(Some(format!("GPU reset, sessions rebuilt on the GPU: {error}")));
                                return done;
                            }
                        }
                    }
                }
                self.fallback.replace(Some(error.clone()));
                let cpu =
                    Sessions::load(&self.api, &self.env, &self.dir, self.model, None, size, self.v6)?;
                self.sessions.replace(Some(cpu));
                return run(&mut operation);
            }
        }
        result
    }
    pub fn reference(&self, frame: &Frame) -> Result<Vec<u8>, String> {
        let (w, h) = validate_frame(frame)?;
        let side = 256usize;
        let pixels = side * side;
        let mut image = vec![0f32; 3 * pixels];
        let xs = axis(w, side);
        let ys = axis(h, side);
        for y in 0..side {
            for x in 0..side {
                for c in 0..3 {
                    image[c * pixels + y * side + x] = bilinear(xs[x], ys[y], |i, j| {
                        f32::from(frame.rgb[(j * w + i) * 3 + c]) / 255.
                    });
                }
            }
        }
        let mut tokens = vec![0f32; REF_LEN];
        let mut brake = [0f32];
        self.with_sessions(|s| {
            self.api.run(
                s.encoder.as_ref().ok_or(crate::i18n::tr("表紙参照に未対応のモデルです"))?,
                &self.memory,
                &[(c"ref", &[1, 3, 256, 256], &image)],
                &mut [
                    (c"tokens", &[1, 64, 256], &mut tokens),
                    (c"brake", &[1], &mut brake),
                ],
            )
        })?;
        if tokens.iter().chain(&brake).any(|v| !v.is_finite()) {
            return Err("Model produced invalid cover features".into());
        }
        let mut blob = Vec::with_capacity(4 * (REF_LEN + 1));
        for v in tokens.into_iter().chain(brake) {
            blob.extend_from_slice(&v.to_le_bytes());
        }
        Ok(blob)
    }
    fn int8(&self, frame: &Frame, w: usize, h: usize) -> Result<Frame, String> {
        use image::imageops::{resize, FilterType};
        let (cw, ch) = fit(w, h, 576, 1);
        let (pw, ph) = (cw.next_multiple_of(32), ch.next_multiple_of(32));
        let gray: Vec<u8> = frame
            .rgb
            .chunks_exact(3)
            .map(|p| {
                ((299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]) + 500)
                    / 1000) as u8
            })
            .collect();
        let src = image::GrayImage::from_raw(frame.width, frame.height, gray)
            .ok_or("Invalid grayscale frame")?;
        let small = resize(&src, cw as u32, ch as u32, FilterType::Triangle);
        let plane = pw * ph;
        let mut input = vec![0.; 5 * plane];
        input[..plane].fill(1.);
        for (y, row) in small.chunks_exact(cw).enumerate() {
            for (x, p) in row.iter().enumerate() {
                input[y * pw + x] = f32::from(*p) / 255.;
            }
        }
        let mut pred = vec![0.; 3 * plane];
        self.with_sessions(|s| {
            self.api.run(
                &s.page,
                &self.memory,
                &[(c"sketch_and_hints", &[1, 5, ph as i64, pw as i64], &input)],
                &mut [(c"rgb", &[1, 3, ph as i64, pw as i64], &mut pred)],
            )
        })?;
        if pred.iter().any(|p| !p.is_finite()) {
            return Err(crate::i18n::tr("INT8モデルが無効な色を返しました").into());
        }
        let xs = axis(cw, w);
        let ys = axis(ch, h);
        let mut rgb = Vec::with_capacity(frame.rgb.len());
        for (y, &sy) in ys.iter().enumerate() {
            for (x, &sx) in xs.iter().enumerate() {
                let ink = src.as_raw()[y * w + x];
                if ink < 18 {
                    rgb.extend_from_slice(&[ink; 3]);
                    continue;
                }
                let low = bilinear(sx, sy, |i, j| input[j * pw + i]);
                let ratio = ((f32::from(ink) / 255. + 0.02) / (low + 0.02)).min(2.);
                for c in 0..3 {
                    let guess = bilinear(sx, sy, |i, j| pred[c * plane + j * pw + i]);
                    rgb.push(((guess * 0.5 + 0.5) * ratio * 255.).clamp(0., 255.).round() as u8);
                }
            }
        }
        Ok(Frame {
            width: frame.width,
            height: frame.height,
            rgb,
        })
    }
    /// Follows the publisher's inference.py: BT.601 gray stretched to a square (768 there by
    /// default, 512 in training), SAM 2.1 features from a 1024x1024 copy or, as inference.py
    /// does without the encoder, zeros; WD14 disabled (zeros), RGB in [-1, 1].
    fn light_v6(&self, frame: &Frame, w: usize, h: usize) -> Result<Frame, String> {
        use image::imageops::{resize as resize_gray, FilterType};
        let plan = self.v6;
        let side = plan.side;
        const SAM: usize = 1024;
        let pre = std::time::Instant::now();
        let gray: Vec<u8> = frame
            .rgb
            .chunks_exact(3)
            .map(|p| {
                ((299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]) + 500)
                    / 1000) as u8
            })
            .collect();
        let src = image::GrayImage::from_raw(frame.width, frame.height, gray)
            .ok_or("Invalid grayscale frame")?;
        let small = resize_gray(&src, side as u32, side as u32, FilterType::Triangle);
        let plane = side * side;
        let unit: Vec<f32> = small.as_raw().iter().map(|p| f32::from(*p) / 255.).collect();
        let input: Vec<f32> = unit.iter().map(|v| v * 2. - 1.).collect();
        // SAM gives 64x64 and 32x32 for any page; the zero inputs follow the generator size.
        let (s0, s1) = if plan.sam { (64, 32) } else { (side / 16, side / 32) };
        let mut level0 = vec![0f32; 256 * s0 * s0];
        let mut level1 = vec![0f32; 256 * s1 * s1];
        let wd14 = [0f32; 1024];
        let mut pred = vec![0f32; 3 * plane];
        let (s0, s1, n) = (s0 as i64, s1 as i64, side as i64);
        let pre_ms = pre.elapsed().as_secs_f64() * 1000.;
        let started = std::time::Instant::now();
        let mut sam_ms = 0.;
        self.with_sessions(|s| {
            if plan.sam {
                let big = resize(&unit, side, side, SAM, SAM);
                let mut rgb_sam = Vec::with_capacity(3 * SAM * SAM);
                for _ in 0..3 {
                    rgb_sam.extend_from_slice(&big);
                }
                self.api.run(
                    s.sam.as_ref().ok_or("SAM encoder is not loaded")?,
                    &self.memory,
                    &[(c"rgb_input", &[1, 3, SAM as i64, SAM as i64], &rgb_sam)],
                    &mut [
                        (c"sam_level0", &[1, 256, s0, s0], &mut level0),
                        (c"sam_level1", &[1, 256, s1, s1], &mut level1),
                    ],
                )?;
                sam_ms = started.elapsed().as_secs_f64() * 1000.;
            }
            self.api.run(
                &s.page,
                &self.memory,
                &[
                    (c"L_bw", &[1, 1, n, n], &input),
                    (c"sam_level0", &[1, 256, s0, s0], &level0),
                    (c"sam_level1", &[1, 256, s1, s1], &level1),
                    (c"wd14_embedding", &[1, 1024], &wd14),
                ],
                &mut [(c"rgb_pred", &[1, 3, n, n], &mut pred)],
            )
        })?;
        let generator_ms = started.elapsed().as_secs_f64() * 1000. - sam_ms;
        if pred.iter().any(|v| !v.is_finite()) {
            return Err(crate::i18n::tr("V6モデルが無効な色を返しました").into());
        }
        // Keep the page's full-resolution line art: add the predicted color offset to the
        // source luminance instead of upscaling the 768-pixel prediction itself.
        let post = std::time::Instant::now();
        let rgb = v6_compose(src.as_raw(), w, h, &pred, &unit, side);
        v6_add_ms([pre_ms, sam_ms, generator_ms, post.elapsed().as_secs_f64() * 1000.]);
        Ok(Frame {
            width: frame.width,
            height: frame.height,
            rgb,
        })
    }
    pub fn colorize(&self, frame: &Frame, reference: Option<&[u8]>) -> Result<Frame, String> {
        if self.model == Model::Sana {
            return self.sana_colorize(frame, sana::Options::default(), &|| false);
        }
        let (w, h) = validate_frame(frame)?;
        if self.model == Model::Int8 {
            return self.int8(frame, w, h);
        }
        if self.model == Model::LightV6 {
            return self.light_v6(frame, w, h);
        }
        let source_gray: Vec<f32> = frame
            .rgb
            .chunks_exact(3)
            .map(|rgb| {
                (0.2126 * f32::from(rgb[0])
                    + 0.7152 * f32::from(rgb[1])
                    + 0.0722 * f32::from(rgb[2]))
                    / 255.
            })
            .collect();
        // The graph's guided full-resolution merge is costly at 4K. Predict on a bounded
        // page, then add the source's high-frequency luminance back during compositing.
        let (gw, gh) = fit(w, h, 1152, 1);
        let (sw, sh) = fit(w, h, 768, 32);
        let gray = resize(&source_gray, w, h, gw, gh);
        let small = resize(&source_gray, w, h, sw, sh);
        let features = reference.map(|r| read_floats(r, REF_LEN + 1)).transpose()?;
        let (tokens, brake) = match features.as_deref() {
            Some(v) => v.split_at(REF_LEN),
            None => (self.null.as_slice(), &[1f32][..]),
        };
        let mut rgb = vec![0f32; 3 * gw * gh];
        self.with_sessions(|s| {
            self.api.run(
                &s.page,
                &self.memory,
                &[
                    (c"gray", &[1, 1, gh as i64, gw as i64], &gray),
                    (c"small", &[1, 1, sh as i64, sw as i64], &small),
                    (c"tokens", &[1, 64, 256], tokens),
                    (c"brake", &[1], brake),
                ],
                &mut [(c"rgb", &[1, 3, gh as i64, gw as i64], &mut rgb)],
            )
        })?;
        if rgb.iter().any(|v| !v.is_finite()) {
            return Err("Model produced invalid colors".into());
        }
        let mut result = Vec::with_capacity(w * h * 3);
        let xs = axis(gw, w);
        let ys = axis(gh, h);
        for y in 0..h {
            for x in 0..w {
                let l = source_gray[y * w + x];
                for c in 0..3 {
                    let delta = bilinear(xs[x], ys[y], |i, j| {
                        rgb[c * gw * gh + j * gw + i] - gray[j * gw + i]
                    });
                    result.push(((l + delta).clamp(0., 1.) * 255.).round() as u8);
                }
            }
        }
        Ok(Frame {
            width: frame.width,
            height: frame.height,
            rgb: result,
        })
    }
}

fn validate_frame(frame: &Frame) -> Result<(usize, usize), String> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let count = w.checked_mul(h).ok_or("Image dimensions overflow")?;
    if count == 0 || count > MAX_PIXELS || frame.rgb.len() != count * 3 {
        return Err("Invalid RGB frame dimensions".into());
    }
    Ok((w, h))
}
fn read_floats(bytes: &[u8], count: usize) -> Result<Vec<f32>, String> {
    if bytes.len() != count * 4 {
        return Err("Color reference size mismatch".into());
    }
    let v: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .collect();
    if v.iter().any(|f| !f.is_finite()) {
        return Err("Color reference contains invalid values".into());
    }
    Ok(v)
}
fn fit(w: usize, h: usize, long: usize, unit: usize) -> (usize, usize) {
    let scale = (long as f64 / (w.max(h) as f64)).min(1.);
    let dim = |n| ((n as f64 * scale / unit as f64).round() as usize).max(1) * unit;
    (dim(w), dim(h))
}
#[derive(Copy, Clone)]
struct Sample {
    a: usize,
    b: usize,
    t: f32,
}
/// V6 output at page size: the source luminance plus the bilinearly upscaled
/// color offset (prediction minus the model's own gray input). The offset is
/// interpolated along x once per prediction row, then along y per page row, in
/// the same order as the per-pixel bilinear() so the bytes do not change.
fn v6_compose(src: &[u8], w: usize, h: usize, pred: &[f32], unit: &[f32], side: usize) -> Vec<u8> {
    let plane = side * side;
    let xs = axis(side, w);
    let ys = axis(side, h);
    let mut across = vec![0f32; 3 * side * w];
    crate::par::rows(&mut across, 3 * w, |first, rows| {
        for (k, row) in rows.chunks_exact_mut(3 * w).enumerate() {
            let j = first + k;
            let d = |c: usize, i: usize| pred[c * plane + j * side + i] * 0.5 + 0.5 - unit[j * side + i];
            for (x, s) in xs.iter().enumerate() {
                for c in 0..3 {
                    row[x * 3 + c] = d(c, s.a) * (1. - s.t) + d(c, s.b) * s.t;
                }
            }
        }
    });
    let mut rgb = vec![0u8; 3 * w * h];
    crate::par::rows(&mut rgb, 3 * w, |first, rows| {
        for (k, out) in rows.chunks_exact_mut(3 * w).enumerate() {
            let y = first + k;
            let sy = ys[y];
            let (top, bottom) = (&across[sy.a * 3 * w..][..3 * w], &across[sy.b * 3 * w..][..3 * w]);
            for x in 0..w {
                let l = f32::from(src[y * w + x]) / 255.;
                for c in 0..3 {
                    let i = x * 3 + c;
                    let delta = top[i] * (1. - sy.t) + bottom[i] * sy.t;
                    out[i] = ((l + delta).clamp(0., 1.) * 255.).round() as u8;
                }
            }
        }
    });
    rgb
}
fn axis(source: usize, target: usize) -> Vec<Sample> {
    (0..target)
        .map(|p| {
            let at = (((p as f64 + 0.5) * source as f64 / target as f64) - 0.5)
                .clamp(0., (source - 1) as f64);
            let a = at as usize;
            Sample {
                a,
                b: (a + 1).min(source - 1),
                t: (at - a as f64) as f32,
            }
        })
        .collect()
}
#[inline]
fn bilinear(x: Sample, y: Sample, get: impl Fn(usize, usize) -> f32) -> f32 {
    let row = |j| get(x.a, j) * (1. - x.t) + get(x.b, j) * x.t;
    row(y.a) * (1. - y.t) + row(y.b) * y.t
}
fn resize(src: &[f32], w: usize, h: usize, new_w: usize, new_h: usize) -> Vec<f32> {
    if w == new_w && h == new_h {
        return src.to_vec();
    }
    let xs = axis(w, new_w);
    let ys = axis(h, new_h);
    let mut v = Vec::with_capacity(new_w * new_h);
    for &y in &ys {
        for &x in &xs {
            v.push(bilinear(x, y, |i, j| src[j * w + i]));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Added models are found straight in `models`, in the older folders, or in any
    /// folder inside `models`; straight in `models` wins.
    #[test]
    fn added_models_are_found_in_models_or_a_folder_inside() {
        let root = std::env::temp_dir().join(format!("ccm-added-{}", std::process::id()));
        let runtime = root.join("runtime-0.1");
        let models = root.join("models");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::create_dir_all(&models).unwrap();
        // Nothing yet: the usual paths, which do not exist.
        assert!(!Model::int8_file(&runtime).is_file());
        assert_eq!(Model::light_dir(&runtime), models.join("manga-light-colorizer-v6"));
        assert!(!Model::light_installed(&runtime));
        // The older places still work.
        std::fs::write(models.join("manga-colorizer-int8.onnx"), b"").unwrap();
        std::fs::create_dir_all(models.join("manga-light-colorizer-v6")).unwrap();
        std::fs::write(models.join("manga-light-colorizer-v6/v6_generator.onnx"), b"").unwrap();
        assert_eq!(Model::int8_file(&runtime), models.join("manga-colorizer-int8.onnx"));
        assert!(Model::light_installed(&runtime));
        // A folder of the reader's choice.
        std::fs::remove_file(models.join("manga-colorizer-int8.onnx")).unwrap();
        std::fs::remove_dir_all(models.join("manga-light-colorizer-v6")).unwrap();
        std::fs::create_dir_all(models.join("lookx2")).unwrap();
        std::fs::write(models.join("lookx2/manga-colorizer-int8.onnx"), b"").unwrap();
        std::fs::create_dir_all(models.join("V6")).unwrap();
        std::fs::write(models.join("V6/v6_generator.onnx"), b"").unwrap();
        assert_eq!(Model::int8_file(&runtime), models.join("lookx2/manga-colorizer-int8.onnx"));
        assert_eq!(Model::light_dir(&runtime), models.join("V6"));
        // Straight in models.
        std::fs::write(models.join("v6_generator.onnx"), b"").unwrap();
        assert_eq!(Model::light_dir(&runtime), models);
        assert!(Model::light_installed(&runtime));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// v6_compose must give exactly the bytes of the earlier per-pixel loop.
    #[test]
    fn v6_compose_matches_per_pixel_bilinear() {
        let (side, w, h) = (64usize, 203usize, 131usize);
        let mut seed = 12345u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let src: Vec<u8> = (0..w * h).map(|_| (next() * 255.) as u8).collect();
        let unit: Vec<f32> = (0..side * side).map(|_| next()).collect();
        let pred: Vec<f32> = (0..3 * side * side).map(|_| next() * 2. - 1.).collect();
        let plane = side * side;
        let (xs, ys) = (axis(side, w), axis(side, h));
        let mut old = Vec::new();
        for (y, &sy) in ys.iter().enumerate() {
            for (x, &sx) in xs.iter().enumerate() {
                let l = f32::from(src[y * w + x]) / 255.;
                for c in 0..3 {
                    let delta = bilinear(sx, sy, |i, j| {
                        pred[c * plane + j * side + i] * 0.5 + 0.5 - unit[j * side + i]
                    });
                    old.push(((l + delta).clamp(0., 1.) * 255.).round() as u8);
                }
            }
        }
        assert_eq!(v6_compose(&src, w, h, &pred, &unit, side), old);
    }

    /// Manual check and plan comparison with the optional local model:
    /// cargo test --release light_v6_page -- --ignored --nocapture
    /// COMICOLORMATE_V6_DEVICE=cpu forces the CPU path. COMICOLORMATE_V6_PAGES takes
    /// page paths separated by ';' (default docs/flower-shop-page.png), COMICOLORMATE_V6_PLANS
    /// picks plans (default abcd). Writes target/v6-bench/<page>-<plan>.png and prints timings.
    #[test]
    #[ignore]
    fn light_v6_page() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let runtime = root.join("ComiColorMate-data").join("runtime-0.1");
        let device = std::env::var("COMICOLORMATE_V6_DEVICE").unwrap_or_else(|_| "auto".into());
        if device == "cpu" {
            std::env::set_var("COMICOLORMATE_CPU_ONLY", "1");
        }
        #[cfg(windows)]
        for c in crate::gpu::choices() {
            eprintln!("device {} = {}", c.key, c.name);
        }
        let pages = std::env::var("COMICOLORMATE_V6_PAGES").unwrap_or_else(|_| {
            root.join("docs").join("flower-shop-page.png").display().to_string()
        });
        let wanted = std::env::var("COMICOLORMATE_V6_PLANS").unwrap_or_else(|_| "abcd".into());
        let out_dir = root.join("target").join("v6-bench");
        std::fs::create_dir_all(&out_dir).unwrap();
        eprintln!("plan,page,size,device,load_s,page_ms,sam_ms,generator_ms,pre_ms,compose_ms");
        for plan in V6Plan::ALL.into_iter().filter(|p| wanted.contains(p.key)) {
            let start = std::time::Instant::now();
            let engine = Engine::load_with(&runtime, &device, Model::LightV6, plan).unwrap();
            let load = start.elapsed().as_secs_f64();
            if let Some(error) = engine.take_fallback() {
                eprintln!("fallback: {error}");
            }
            for path in pages.split(';').filter(|p| !p.is_empty()) {
                let page = image::open(path).unwrap().to_rgb8();
                let frame = Frame {
                    width: page.width(),
                    height: page.height(),
                    rgb: page.as_raw().clone(),
                };
                let name = Path::new(path).file_stem().unwrap().to_string_lossy().to_string();
                // One warm-up page, then the average of three.
                let mut out = engine.colorize(&frame, None).unwrap();
                v6_take_ms();
                let mut total = 0.;
                for _ in 0..3 {
                    let start = std::time::Instant::now();
                    out = engine.colorize(&frame, None).unwrap();
                    total += start.elapsed().as_secs_f64() * 1000. / 3.;
                }
                let [pre, sam, generator, post] = v6_take_ms().map(|v| v / 3.);
                eprintln!(
                    "{},{name},{}x{},{},{load:.2},{total:.0},{sam:.0},{generator:.0},{pre:.0},{post:.0}",
                    plan.key,
                    frame.width,
                    frame.height,
                    engine.device()
                );
                let chromatic = out
                    .rgb
                    .chunks_exact(3)
                    .filter(|p| p[0].abs_diff(p[1]).max(p[1].abs_diff(p[2])) > 12)
                    .count();
                assert!(chromatic > out.rgb.len() / 300, "too few colored pixels: {chromatic}");
                image::RgbImage::from_raw(out.width, out.height, out.rgb)
                    .unwrap()
                    .save(out_dir.join(format!("{name}-{}.png", plan.key)))
                    .unwrap();
            }
        }
    }
}
