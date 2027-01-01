//! Test build: the page motion drawn on the GPU (Direct3D 11) and shown in a
//! window of its own through DirectComposition, at the screen's refresh rate.
//! Any GPU with Direct3D 11 does it (NVIDIA, Intel, AMD), and the window stays a
//! window (no full screen). The ordinary overlay stays underneath, invisible,
//! and takes over again whenever this one cannot draw: a GPU error, the GPU lent
//! to the AI tool, a scrolled page, the motion-only page, the reference border.
//!
//! What moves on the GPU: the characters' rigs of a scene (head and body), the bars
//! they hold, the shafts that stay put while a face moves along them, the lettering, and the
//! AI parts laid over them (ps_ai: two frames at a time on the GPU, not the whole
//! loop) with the glisten of tears and sweat (ps_fx: a small picture of each face
//! made by the CPU). The rest (the simpler motions of a panel without a scene) is
//! drawn by the CPU as before and only copied to the GPU, at most about every 16 ms.
use super::*;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Instant;
use windows::core::Interface;
use windows::Win32::Foundation::{BOOL, HANDLE, HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

const HLSL: &str = include_str!("window_gpu.hlsl");
const PUPPETS: usize = 8;
const STICKS: usize = 4;
const DECALS: usize = 4;
/// AI parts of a patch the GPU lays (more: the CPU draws the patch).
const AI_PARTS: usize = 4;
/// The CPU's own patches are drawn this often (the GPU frames between reuse them)
/// until the app gives the pace of the CPU's own motion (set_cpu_patch_pace).
const CPU_PATCH_EVERY: Duration = Duration::from_millis(15);

#[link(name = "user32")]
unsafe extern "system" {
    fn GetWindowRect(hwnd: Handle, rect: *mut Rect) -> Bool;
    fn GetWindow(hwnd: Handle, cmd: u32) -> Handle;
    fn GetWindowLongPtrW(hwnd: Handle, index: i32) -> isize;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetProcAddress(module: isize, name: *const std::ffi::c_char) -> *const c_void;
    fn WaitForSingleObjectEx(handle: isize, ms: u32, alertable: Bool) -> u32;
    fn CloseHandle(handle: isize) -> Bool;
}
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmFlush() -> i32;
}

/// On unless `gpu_motion = off` in ccm-test.txt (see test_switches), a file
/// `gpu-motion-off.txt` next to the exe or CCM_GPU_MOTION=0. Looked at again
/// while running. CCM_GPU_MOTION=nolayered tries the window without the layered style.
pub(in crate::window) fn wanted() -> bool {
    crate::test_switches::get().gpu_motion
}
fn layered() -> bool {
    std::env::var("CCM_GPU_MOTION").as_deref() != Ok("nolayered")
}

/// The GPU motion of the Platform: off until a frame is drawn on it.
#[derive(Default)]
pub(in crate::window) struct Slot {
    renderer: Option<Renderer>,
    /// A GPU error: the CPU draws for the rest of the run.
    failed: bool,
    /// The GPU window shows the picture; the overlay underneath is at opacity 0.
    pub active: bool,
    /// The opacity the overlay would have (set_opacity while active).
    pub opacity: std::cell::Cell<u8>,
    /// Hidden from screen capture (as the overlay), unless a GIF is recorded.
    pub exclude: bool,
    /// The last frame drawn: (cues, elapsed, strength), to hand the pose back to the CPU.
    last: Option<(Vec<Cue>, Duration, f32)>,
    /// Lines for the app's log.
    notes: Vec<String>,
    /// CPU time of the last frame, without the wait for the screen.
    pub cpu: Duration,
    /// The time between two drawings of the CPU's own patches (set_cpu_patch_pace).
    cpu_every: Option<Duration>,
    /// The "60 fps" setting is off (set_smooth_motion).
    calm: bool,
    /// Why the CPU drew the last frame (empty: the GPU did).
    pub why: &'static str,
    /// Parts the CPU drew into the GPU's frame (AI parts and others the shader lacks).
    pub cpu_parts: usize,
}

impl Slot {
    pub fn new(exclude: bool) -> Self {
        Self { exclude, ..Default::default() }
    }
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
    fn note(&mut self, text: String) {
        if self.notes.len() < 64 {
            self.notes.push(text);
        }
    }
    pub fn set_exclude(&mut self, on: bool) {
        self.exclude = on;
        if let Some(r) = &self.renderer {
            if let Some(out) = &r.out {
                unsafe { SetWindowDisplayAffinity(out.window, if on { 0x11 } else { 0 }) };
            }
        }
    }
    /// Frees every GPU resource now (the AI tool counts this process's VRAM).
    pub fn release(&mut self) {
        if self.renderer.take().is_some() {
            self.note("GPU motion: GPU resources released".into());
        }
    }
}

impl Platform {
    pub fn gpu_motion_active(&self) -> bool {
        self.gpu.active
    }
    /// How often the CPU draws its own patches: as often as without the GPU. At every
    /// GPU frame a large held bar or AI part took half as much CPU again as in v0.7.1.
    pub fn set_cpu_patch_pace(&mut self, every: Duration) {
        self.gpu.cpu_every = Some(every);
    }
    /// The "60 fps" setting: the GPU's frames with the screen, or about 30 a second.
    pub fn set_smooth_motion(&mut self, on: bool) {
        self.gpu.calm = !on;
    }
    pub fn take_gpu_motion_notes(&mut self) -> Vec<String> {
        self.gpu.take_notes()
    }
    /// Who drew the last motion frame, for the fps line: "GPU", "GPU (2 parts by
    /// the CPU)" or "CPU (switch off)".
    pub fn motion_path(&self) -> String {
        match (self.gpu.active, self.gpu.cpu_parts) {
            (true, 0) => "GPU".into(),
            (true, n) => format!("GPU ({n} parts by the CPU)"),
            (false, _) if self.gpu.why.is_empty() => "CPU".into(),
            (false, _) => format!("CPU ({})", self.gpu.why),
        }
    }
    /// CPU time of the last motion frame and whether the GPU drew it.
    pub fn motion_frame_cost(&self) -> (bool, Duration) {
        (self.gpu.active, self.gpu.cpu)
    }

    /// Before the GPU is lent to the AI tool: back to the CPU, all VRAM freed.
    pub fn release_gpu_motion(&mut self) {
        self.stop_gpu_motion(true);
        self.gpu.release();
    }

    /// Back to the ordinary overlay. `pose`: draw the last GPU frame on the
    /// CPU first, so a motion frozen here (the AI tool generating) stays put.
    pub(in crate::window) fn stop_gpu_motion(&mut self, pose: bool) {
        if !self.gpu.active {
            return;
        }
        self.gpu.active = false;
        if pose {
            if let Some((cues, elapsed, strength)) = self.gpu.last.take() {
                for (p, c) in self.surface.motion.regions.iter_mut().zip(&cues) {
                    if p.gpu_ready() {
                        p.draw_scaled(c, elapsed, strength);
                    }
                }
            }
        }
        self.gpu.last = None;
        // An uncolored page's overlay has the shape of what the CPU drew last.
        let _ = self.update_original_shape();
        let shown = self.compare.shown(self.gpu.opacity.get());
        unsafe {
            InvalidateRect(self.overlay, null(), 0);
            UpdateWindow(self.overlay);
            SetLayeredWindowAttributes(self.overlay, 0, shown, 2);
            DwmFlush();
        }
        if let Some(r) = &mut self.gpu.renderer {
            r.hide();
        }
        self.gpu.note("GPU motion: back to the CPU overlay".into());
    }

    /// Draws a motion frame on the GPU; false: the CPU draws it.
    pub(in crate::window) fn gpu_motion_frame(&mut self, cues: &[Cue], elapsed: Duration, strength: f32) -> bool {
        let entered = Instant::now();
        if !wanted() {
            // Turned off while running: back to the CPU now, the VRAM freed.
            if self.gpu.active || self.gpu.renderer.is_some() {
                self.release_gpu_motion();
            }
            self.gpu.why = "switch off";
            return false;
        }
        if self.gpu.failed {
            self.gpu.why = "GPU error";
            return false;
        }
        if crate::gpu::lent() {
            if self.gpu.active || self.gpu.renderer.is_some() {
                self.release_gpu_motion();
            }
            self.gpu.why = "GPU lent to the AI tool";
            return false;
        }
        if self.surface.reference_border || self.scrolled.is_some()
            || self.surface.bgra.is_empty() || self.surface.info.width <= 0
        {
            self.stop_gpu_motion(false);
            self.gpu.why = "reference, scrolled or empty view";
            return false;
        }
        if self.gpu.renderer.is_none() {
            let started = Instant::now();
            match Renderer::new() {
                Ok(r) => {
                    let line = format!("GPU motion: {} ({} ms to start)", r.adapter, started.elapsed().as_millis());
                    self.gpu.renderer = Some(r);
                    self.gpu.note(line);
                }
                Err(e) => {
                    self.gpu.failed = true;
                    self.gpu.why = "GPU error";
                    self.gpu.note(format!("GPU motion: could not start, the CPU draws ({e})"));
                    return false;
                }
            }
        }
        let exclude = self.gpu.exclude;
        let mut overlay_rect = Rect::default();
        unsafe { GetWindowRect(self.overlay, &mut overlay_rect) };
        let renderer = self.gpu.renderer.as_mut().unwrap();
        renderer.cpu_every = self.gpu.cpu_every.unwrap_or(CPU_PATCH_EVERY);
        renderer.set_smooth(!self.gpu.calm);
        let waited = renderer.wait();
        let elapsed = elapsed + entered.elapsed();
        let busy = Instant::now();
        let result = renderer.frame(&mut self.surface, cues, elapsed, strength, self.compare.shown(self.gpu.opacity.get()));
        let result = result.and_then(|()| renderer.show(self.overlay, &overlay_rect, exclude));
        match result {
            Ok(()) => {
                self.gpu.cpu = busy.elapsed();
                self.gpu.why = "";
                self.gpu.cpu_parts = self.gpu.renderer.as_ref().map_or(0, |r| r.patches.iter().filter(|k| !k.ready).count());
                self.gpu.last = Some((cues.to_vec(), elapsed, strength));
                if !self.gpu.active {
                    // The GPU window shows the frame now; the overlay under it goes.
                    self.gpu.active = true;
                    unsafe {
                        DwmFlush();
                        SetLayeredWindowAttributes(self.overlay, 0, 0, 2);
                    }
                    let r = self.gpu.renderer.as_ref().unwrap();
                    let line = format!("GPU motion: drawing {}x{} (about {} MB on the GPU), waited {:.1} ms",
                        r.width, r.height, r.bytes() / 1_000_000, waited.as_secs_f32() * 1000.);
                    self.gpu.note(line);
                }
                true
            }
            Err(e) => {
                self.gpu.failed = true;
                self.gpu.why = "GPU error";
                self.gpu.note(format!("GPU motion: error, the CPU draws from now on ({e})"));
                self.stop_gpu_motion(true);
                self.gpu.release();
                false
            }
        }
    }
}

impl Patch {
    /// Whether the GPU can draw this patch on its own (see the module notes).
    pub(super) fn gpu_ready(&self) -> bool {
        let Some(scene) = &self.scene else { return false };
        // AI parts by ps_ai, unless `ai_gpu = off` in ccm-test.txt.
        (self.ai.is_empty() || (self.ai.len() <= AI_PARTS && crate::test_switches::get().ai_gpu))
            && scene.puppets.len() <= PUPPETS
            && scene.sticks.len() <= STICKS
            && scene.decals.len() <= DECALS
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Consts {
    area: [i32; 4],
    misc: [f32; 4],
    misc2: [f32; 4],
    prect: [[i32; 4]; PUPPETS],
    pact: [[i32; 4]; PUPPETS],
    pa: [[f32; 4]; PUPPETS],
    pb: [[f32; 4]; PUPPETS],
    ppiv: [[f32; 4]; PUPPETS],
    sma: [[f32; 4]; STICKS],
    slr: [[f32; 4]; STICKS],
    sbd: [[f32; 4]; STICKS],
    drect: [[i32; 4]; DECALS],
    dm: [[f32; 4]; DECALS],
    airect: [i32; 4],
    aim: [f32; 4],
    aif: [f32; 4],
    bma: [[f32; 4]; PUPPETS],
    bgo: [[f32; 4]; PUPPETS],
    bsh: [[f32; 4]; PUPPETS],
}

/// The GPU's copies of one AI part: two of its frames (the pair being mixed; the
/// next frame goes into the slot of the one left behind) and the motion field of
/// that step. Dropped once the part is no longer drawn.
struct AiTex {
    /// The part's frames, held so that no other part's can come to the same address.
    frames: Arc<[Vec<u8>]>,
    slots: [(Option<usize>, Texture); 2],
    /// The motion it is from (held likewise), the step, the picture.
    field: Option<(Arc<[crate::interp::Flow]>, usize, Texture)>,
    used: bool,
}

fn usize4(r: (usize, usize, usize, usize)) -> [i32; 4] {
    [r.0 as i32, r.1 as i32, r.2 as i32, r.3 as i32]
}

struct Texture {
    _texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    bytes: usize,
}

enum PatchGpu {
    /// Drawn by ps_scene: the rigs' weights and the lettering's pictures.
    Scene { weights: Vec<Texture>, decals: Vec<(Texture, Texture, Texture)>, fixed: Consts },
    /// Drawn by the CPU, copied here.
    Cpu { texture: ID3D11Texture2D, view: ID3D11ShaderResourceView, bytes: usize },
}

struct Kept {
    id: u64,
    ready: bool,
    gpu: PatchGpu,
}

/// The window the GPU shows its frames in.
struct Output {
    window: Handle,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
    dcomp: IDCompositionDevice,
}

struct Renderer {
    adapter: String,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    /// None for the self check, which draws off screen.
    out: Option<Output>,
    vs: ID3D11VertexShader,
    ps_copy: ID3D11PixelShader,
    ps_fill: ID3D11PixelShader,
    ps_scene: ID3D11PixelShader,
    ps_ai: ID3D11PixelShader,
    /// ps_ai's: out = ai * a + under * (1 - a), the picture's alpha kept.
    lay: ID3D11BlendState,
    ps_fx: ID3D11PixelShader,
    /// ps_fx's: out = picture * (alpha there) + under * (1 - a), the picture's alpha kept:
    /// the window's opacity, and nothing where an uncolored page shows nothing.
    lay_fx: ID3D11BlendState,
    ai: Vec<AiTex>,
    /// The glistening faces' pictures, in the order they are drawn (width, height).
    fx: Vec<(u32, u32, Texture)>,
    raster: ID3D11RasterizerState,
    consts: ID3D11Buffer,
    swap: Option<(IDXGISwapChain2, ID3D11RenderTargetView, isize)>,
    width: u32,
    height: u32,
    page: Option<(u64, Texture)>,
    patches: Vec<Kept>,
    cpu_next: Option<Instant>,
    cpu_every: Duration,
    shown: bool,
    /// The "60 fps" setting: with the screen, or about 30 fps without it.
    smooth: bool,
    /// Milliseconds between two refreshes of the screen, as last measured (60 Hz until then).
    refresh: f32,
    /// The longest it can be: 60 Hz, or what Windows says of a slower screen.
    slowest: f32,
    waits: Vec<f32>,
    last_wait: Option<Instant>,
}

unsafe extern "system" fn gpu_window_proc(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            0x0084 => -1, // WM_NCHITTEST / HTTRANSPARENT
            0x0021 => 3,  // WM_MOUSEACTIVATE / MA_NOACTIVATE
            0x0014 => 1,  // WM_ERASEBKGND
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

type Compile = unsafe extern "system" fn(*const c_void, usize, *const u8, *const c_void, *const c_void,
    *const u8, *const u8, u32, u32, *mut *mut c_void, *mut *mut c_void) -> i32;

/// Compiled once per run: the device comes back after each lend to the AI tool.
fn compile(entry: &str, target: &str) -> Result<Vec<u8>, String> {
    static DONE: std::sync::Mutex<Vec<(String, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());
    // Held while compiling: a frame that comes during `prepare` waits for it instead of compiling again.
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, code)) = done.iter().find(|(e, _)| e == entry) {
        return Ok(code.clone());
    }
    let code = compile_now(entry, target)?;
    done.push((entry.to_owned(), code.clone()));
    Ok(code)
}

/// The most refreshes one Present call may span.
const MAX_INTERVAL: u32 = 4;

/// Refreshes of the screen from one frame to the next, `refresh` ms each: every one
/// (every second one above about 140 Hz: 120 fps is plenty), or as many as make
/// about 30 fps when the motion is not to be smooth.
fn refreshes(smooth: bool, refresh: f32) -> u32 {
    if smooth {
        if refresh < 7.1 { 2 } else { 1 }
    } else {
        // Halfway (75 Hz) takes the slower one, however the measured rate wavers.
        ((1000. / 30. / refresh + 0.6) as u32).max(1)
    }
}

/// Milliseconds between two refreshes of the window's screen, if it is a slow one
/// (4K at 30 Hz over an older cable) as set in Windows.
fn slow_screen(window: Handle) -> Option<f32> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MonitorFromWindow(hwnd: Handle, flags: u32) -> Handle;
        fn GetMonitorInfoW(monitor: Handle, info: *mut c_void) -> i32;
        fn EnumDisplaySettingsW(device: *const u16, mode: u32, settings: *mut c_void) -> i32;
    }
    // MONITORINFOEXW: size, two rects, flags, then the device's name at byte 40.
    let mut info = [0u32; 26];
    info[0] = 104;
    // DEVMODEW: its size at byte 68, dmDisplayFrequency at byte 184.
    let mut mode = [0u32; 55];
    mode[17] = 220;
    let ok = unsafe {
        GetMonitorInfoW(MonitorFromWindow(window, 2), info.as_mut_ptr().cast()) != 0
            && EnumDisplaySettingsW(info.as_ptr().add(10).cast(), u32::MAX, mode.as_mut_ptr().cast()) != 0 // ENUM_CURRENT_SETTINGS
    };
    let hz = mode[46];
    (ok && (20..=50).contains(&hz)).then(|| 1000. / hz as f32)
}

/// The window the GPU shows its frames in (0: none), for the tray's window procedure.
static WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Hides the GPU's picture at once, as the tray menu does with the overlay before it
/// opens. The page is shown anew when the menu closes (app: menu_closed).
pub(in crate::window) fn hide_window() {
    let window = WINDOW.load(std::sync::atomic::Ordering::Relaxed);
    if window != 0 {
        unsafe { ShowWindow(window, 0) };
    }
}

const SHADERS: [(&str, &str); 6] = [("vs_main", "vs_4_0"), ("ps_copy", "ps_4_0"), ("ps_fill", "ps_4_0"), ("ps_scene", "ps_4_0"), ("ps_ai", "ps_4_0"), ("ps_fx", "ps_4_0")];

/// Compiles the shaders ahead of the first motion, on a thread of its own: done on
/// that frame it held the motion for about 0.25 s. No device, so no VRAM.
pub(in crate::window) fn prepare() {
    if wanted() {
        std::thread::spawn(|| SHADERS.iter().try_for_each(|(entry, target)| compile(entry, target).map(drop)));
    }
}

fn compile_now(entry: &str, target: &str) -> Result<Vec<u8>, String> {
    static COMPILER: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let function = *COMPILER.get_or_init(|| unsafe {
        let module = LoadLibraryW(utf16("d3dcompiler_47.dll").as_ptr());
        if module == 0 { 0 } else { GetProcAddress(module, c"D3DCompile".as_ptr()) as usize }
    });
    if function == 0 {
        return Err("d3dcompiler_47.dll not found".into());
    }
    let compile: Compile = unsafe { std::mem::transmute(function) };
    let entry_c = format!("{entry}\0");
    let target_c = format!("{target}\0");
    let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
    // D3DCOMPILE_OPTIMIZATION_LEVEL3
    let hr = unsafe {
        compile(HLSL.as_ptr().cast(), HLSL.len(), c"window_gpu.hlsl".as_ptr().cast(), std::ptr::null(), std::ptr::null(),
            entry_c.as_ptr(), target_c.as_ptr(), 1 << 15, 0, &mut code, &mut errors)
    };
    let text = |blob: *mut c_void| -> Option<Vec<u8>> {
        if blob.is_null() { return None; }
        let blob = unsafe { ID3DBlob::from_raw(blob) };
        Some(unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }.to_vec())
    };
    let errors = text(errors);
    let code = text(code);
    match code {
        Some(code) if hr >= 0 => Ok(code),
        _ => Err(format!("shader {entry}: {:08x} {}", hr as u32,
            errors.map(|e| String::from_utf8_lossy(&e).trim().to_owned()).unwrap_or_default())),
    }
}

fn err(e: windows::core::Error) -> String {
    format!("{:08x} {}", e.code().0 as u32, e.message())
}

impl Renderer {
    fn new() -> Result<Self, String> {
        let mut r = Self::offscreen()?;
        // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP (+ WS_EX_LAYERED):
        // like the overlay, never an input target and clicks go through.
        let ex = 0x0800_0000 | 0x80 | 0x20 | 0x0020_0000 | if layered() { 0x0008_0000 } else { 0 };
        let window = class_and_window("ComiColorMate.ColorGpu", gpu_window_proc, 0x8000_0000 | 0x0800_0000, ex)?;
        let dxgi: IDXGIDevice = r.device.cast().map_err(err)?;
        let made = (|| -> Result<_, String> {
            if layered() {
                unsafe { SetLayeredWindowAttributes(window, 0, 255, 2) };
            }
            let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi) }.map_err(err)?;
            let target = unsafe { dcomp.CreateTargetForHwnd(HWND(window as *mut c_void), BOOL(1)) }.map_err(err)?;
            let visual = unsafe { dcomp.CreateVisual() }.map_err(err)?;
            unsafe { target.SetRoot(&visual) }.map_err(err)?;
            Ok(Output { window, _target: target, visual, dcomp })
        })();
        match made {
            Ok(out) => {
                WINDOW.store(out.window, std::sync::atomic::Ordering::Relaxed);
                r.out = Some(out);
            }
            Err(e) => {
                unsafe { DestroyWindow(window) };
                return Err(e);
            }
        }
        Ok(r)
    }

    fn offscreen() -> Result<Self, String> {
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).map_err(err)?;
        }
        let device: ID3D11Device = device.ok_or("no device")?;
        let context: ID3D11DeviceContext = context.ok_or("no context")?;
        let dxgi: IDXGIDevice = device.cast().map_err(err)?;
        let adapter = unsafe { dxgi.GetAdapter() }.map_err(err)?;
        let name = unsafe { adapter.GetDesc() }.map(|d| {
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            String::from_utf16_lossy(&d.Description[..end])
        }).unwrap_or_default();
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }.map_err(err)?;
        let vs_code = compile("vs_main", "vs_4_0")?;
        let shader = |entry: &str| -> Result<ID3D11PixelShader, String> {
            let code = compile(entry, "ps_4_0")?;
            let mut ps = None;
            unsafe { device.CreatePixelShader(&code, None, Some(&mut ps)) }.map_err(err)?;
            ps.ok_or_else(|| "no pixel shader".to_owned())
        };
        let mut vs = None;
        unsafe { device.CreateVertexShader(&vs_code, None, Some(&mut vs)) }.map_err(err)?;
        let (ps_copy, ps_fill, ps_scene, ps_ai, ps_fx) = (shader("ps_copy")?, shader("ps_fill")?, shader("ps_scene")?, shader("ps_ai")?, shader("ps_fx")?);
        let mut targets = [D3D11_RENDER_TARGET_BLEND_DESC::default(); 8];
        targets[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: BOOL(1),
            SrcBlend: D3D11_BLEND_SRC_ALPHA, DestBlend: D3D11_BLEND_INV_SRC_ALPHA, BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ZERO, DestBlendAlpha: D3D11_BLEND_ONE, BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let desc = D3D11_BLEND_DESC { AlphaToCoverageEnable: BOOL(0), IndependentBlendEnable: BOOL(0), RenderTarget: targets };
        let mut lay = None;
        unsafe { device.CreateBlendState(&desc, Some(&mut lay)) }.map_err(err)?;
        let mut desc = desc;
        desc.RenderTarget[0].SrcBlend = D3D11_BLEND_DEST_ALPHA;
        let mut lay_fx = None;
        unsafe { device.CreateBlendState(&desc, Some(&mut lay_fx)) }.map_err(err)?;
        let mut raster = None;
        let desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: BOOL(1), ScissorEnable: BOOL(1),
            ..Default::default()
        };
        unsafe { device.CreateRasterizerState(&desc, Some(&mut raster)) }.map_err(err)?;
        let mut consts = None;
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Consts>() as u32, Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        unsafe { device.CreateBuffer(&desc, None, Some(&mut consts)) }.map_err(err)?;
        Ok(Self {
            adapter: name,
            device,
            context,
            factory,
            out: None,
            vs: vs.ok_or("no vertex shader")?,
            ps_copy,
            ps_fill,
            ps_scene,
            ps_ai,
            lay: lay.ok_or("no blend state")?,
            ps_fx,
            lay_fx: lay_fx.ok_or("no blend state")?,
            ai: Vec::new(),
            fx: Vec::new(),
            raster: raster.ok_or("no rasterizer")?,
            consts: consts.ok_or("no buffer")?,
            swap: None,
            width: 0,
            height: 0,
            page: None,
            patches: Vec::new(),
            cpu_next: None,
            cpu_every: CPU_PATCH_EVERY,
            shown: false,
            smooth: true,
            refresh: 1000. / 60.,
            slowest: 1000. / 60.,
            waits: Vec::new(),
            last_wait: None,
        })
    }

    /// VRAM held, roughly: pictures and the two screen buffers.
    fn bytes(&self) -> usize {
        let swap = if self.swap.is_some() { 2 * 4 * self.width as usize * self.height as usize } else { 0 };
        let page = self.page.as_ref().map_or(0, |(_, t)| t.bytes)
            + self.ai.iter().map(|a| a.slots.iter().map(|s| s.1.bytes).sum::<usize>() + a.field.as_ref().map_or(0, |f| f.2.bytes)).sum::<usize>()
            + self.fx.iter().map(|f| f.2.bytes).sum::<usize>();
        let patches: usize = self.patches.iter().map(|k| match &k.gpu {
            PatchGpu::Scene { weights, decals, .. } => weights.iter().map(|t| t.bytes).sum::<usize>()
                + decals.iter().map(|(a, b, c)| a.bytes + b.bytes + c.bytes).sum::<usize>(),
            PatchGpu::Cpu { bytes, .. } => *bytes,
        }).sum();
        swap + page + patches
    }

    fn texture(&self, width: u32, height: u32, format: DXGI_FORMAT, pixel: usize, data: Option<&[u8]>, dynamic: bool)
        -> Result<Texture, String>
    {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width, Height: height, MipLevels: 1, ArraySize: 1, Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: if dynamic { D3D11_USAGE_DEFAULT } else { D3D11_USAGE_IMMUTABLE },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
        };
        let init = data.map(|d| D3D11_SUBRESOURCE_DATA {
            pSysMem: d.as_ptr().cast(), SysMemPitch: width * pixel as u32, SysMemSlicePitch: 0,
        });
        let mut texture = None;
        unsafe { self.device.CreateTexture2D(&desc, init.as_ref().map(|i| i as *const _), Some(&mut texture)) }.map_err(err)?;
        let texture = texture.ok_or("no texture")?;
        let mut view = None;
        unsafe { self.device.CreateShaderResourceView(&texture, None, Some(&mut view)) }.map_err(err)?;
        Ok(Texture { _texture: texture, view: view.ok_or("no view")?, bytes: width as usize * height as usize * pixel })
    }

    fn ensure_swap(&mut self, width: u32, height: u32) -> Result<(), String> {
        if self.swap.is_some() && (self.width, self.height) == (width, height) {
            return Ok(());
        }
        if let Some((_, _, waitable)) = self.swap.take() {
            unsafe { CloseHandle(waitable) };
        }
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width, Height: height, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH, SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            ..Default::default()
        };
        let swap = unsafe { self.factory.CreateSwapChainForComposition(&self.device, &desc, None) }.map_err(err)?;
        let swap: IDXGISwapChain2 = swap.cast().map_err(err)?;
        unsafe { swap.SetMaximumFrameLatency(1) }.map_err(err)?;
        let waitable = unsafe { swap.GetFrameLatencyWaitableObject() }.0 as isize;
        let buffer: ID3D11Texture2D = unsafe { swap.GetBuffer(0) }.map_err(err)?;
        let mut rtv = None;
        unsafe { self.device.CreateRenderTargetView(&buffer, None, Some(&mut rtv)) }.map_err(err)?;
        let out = self.out.as_ref().ok_or("no window")?;
        unsafe {
            out.visual.SetContent(&swap).map_err(err)?;
            out.dcomp.Commit().map_err(err)?;
        }
        self.swap = Some((swap, rtv.ok_or("no render target")?, waitable));
        (self.width, self.height) = (width, height);
        Ok(())
    }

    fn set_smooth(&mut self, on: bool) {
        if self.smooth != on {
            self.smooth = on;
            self.waits.clear();
            self.last_wait = None;
        }
    }

    /// Waits for the screen to take the next frame; the time waited.
    fn wait(&mut self) -> Duration {
        /// Frames looked at for the refresh rate.
        const LOOKED: usize = 24;
        let Some((_, _, waitable)) = &self.swap else { return Duration::ZERO };
        let start = Instant::now();
        unsafe { WaitForSingleObjectEx(*waitable, 50, 0) };
        let every = refreshes(self.smooth, self.refresh);
        if every > MAX_INTERVAL {
            // More refreshes than Present can count: slept through, up to the last one.
            std::thread::sleep(Duration::from_secs_f32((every - 1) as f32 * self.refresh / 1000.));
        }
        let now = Instant::now();
        if let Some(last) = self.last_wait.replace(now) {
            // The first frames tell the refresh rate.
            if self.waits.len() < LOOKED {
                self.waits.push(now.duration_since(last).as_secs_f32() * 1000. / every as f32);
                if self.waits.len() == LOOKED {
                    let mut w = self.waits.clone();
                    w.sort_by(f32::total_cmp);
                    // Frames that took too long look like a slow screen.
                    self.refresh = w[LOOKED / 2].clamp(1., self.slowest);
                }
            }
        }
        now.duration_since(start)
    }

    fn hide(&mut self) {
        if let Some(out) = &self.out {
            unsafe { ShowWindow(out.window, 0) };
        }
        self.shown = false;
        // Pictures go with the motion; the device and window stay for the next page.
        self.page = None;
        self.patches.clear();
        self.ai.clear();
        self.fx.clear();
        if let Some((_, _, waitable)) = self.swap.take() {
            unsafe { CloseHandle(waitable) };
            if let Some(out) = &self.out {
                let _ = unsafe { out.visual.SetContent(None) };
                let _ = unsafe { out.dcomp.Commit() };
            }
        }
        self.waits.clear();
        self.last_wait = None;
    }

    /// Keeps the GPU window over the overlay, the same size, just above it.
    fn show(&mut self, overlay: Handle, rect: &Rect, exclude: bool) -> Result<(), String> {
        let window = self.out.as_ref().ok_or("no window")?.window;
        unsafe {
            let mut now = Rect::default();
            GetWindowRect(window, &mut now);
            let above = GetWindow(overlay, 3); // GW_HWNDPREV
            let placed = self.shown && above == window
                && (now.left, now.top, now.right, now.bottom) == (rect.left, rect.top, rect.right, rect.bottom);
            if !placed {
                let topmost = GetWindowLongPtrW(overlay, -20) & 0x8 != 0; // GWL_EXSTYLE, WS_EX_TOPMOST
                let flags = 0x0010 | 0x0200; // NOACTIVATE | NOOWNERZORDER
                SetWindowPos(window, if topmost { -1 } else { -2 }, rect.left, rect.top,
                    rect.right - rect.left, rect.bottom - rect.top, flags);
                if above != 0 && above != window {
                    SetWindowPos(window, above, 0, 0, 0, 0, flags | 0x0003);
                } else if above == 0 {
                    SetWindowPos(window, 0, 0, 0, 0, 0, flags | 0x0003); // HWND_TOP
                }
            }
            if !self.shown {
                let slow = slow_screen(window);
                self.slowest = slow.unwrap_or(1000. / 60.);
                self.refresh = slow.unwrap_or(self.refresh.min(self.slowest));
                SetWindowDisplayAffinity(window, if exclude { 0x11 } else { 0 });
                ShowWindow(window, 4); // SW_SHOWNOACTIVATE
                self.shown = true;
            }
        }
        Ok(())
    }

    fn set_consts(&self, c: &Consts) -> Result<(), String> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.Map(&self.consts, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).map_err(err)?;
            std::ptr::copy_nonoverlapping(c as *const Consts as *const u8, mapped.pData as *mut u8, size_of::<Consts>());
            self.context.Unmap(&self.consts, 0);
        }
        Ok(())
    }

    fn draw(&self, shader: &ID3D11PixelShader, c: &Consts, scissor: RECT, views: &[Option<ID3D11ShaderResourceView>]) -> Result<(), String> {
        self.set_consts(c)?;
        unsafe {
            self.context.PSSetShader(shader, None);
            if !views.is_empty() {
                self.context.PSSetShaderResources(0, Some(views));
            }
            self.context.RSSetScissorRects(Some(&[scissor]));
            self.context.Draw(3, 0);
        }
        Ok(())
    }

    /// Makes the GPU copies of a patch.
    fn keep(&self, p: &Patch) -> Result<Kept, String> {
        let ready = p.gpu_ready();
        let gpu = if ready {
            let scene = p.scene.as_ref().unwrap();
            let mut fixed = Consts::default();
            let mut weights = Vec::new();
            for (i, puppet) in scene.puppets.iter().enumerate() {
                let (_, _, w, h) = puppet.rect;
                let data: Vec<f32> = puppet.head.iter().zip(&puppet.body).flat_map(|(&a, &b)| [a, b]).collect();
                let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 4) };
                weights.push(self.texture(w as u32, h as u32, DXGI_FORMAT_R32G32_FLOAT, 8, Some(bytes), false)?);
                fixed.prect[i] = usize4(puppet.rect);
                fixed.pact[i] = usize4(puppet.active);
                fixed.ppiv[i] = [puppet.pivot.0, puppet.pivot.1, 0., 0.];
            }
            for (k, s) in scene.sticks.iter().enumerate() {
                fixed.sma[k] = [s.mouth.0, s.mouth.1, s.axis.0, s.axis.1];
                fixed.slr[k] = [s.length, s.radius, 0., 0.];
                fixed.sbd[k] = [s.bounds.0, s.bounds.1, s.bounds.2, s.bounds.3];
            }
            let mut decals = Vec::new();
            for (k, d) in scene.decals.iter().enumerate() {
                let (_, _, w, h) = d.rect;
                let alpha = &d.sticker.alpha;
                let alpha = unsafe { std::slice::from_raw_parts(alpha.as_ptr() as *const u8, alpha.len() * 4) };
                let mut mask = vec![0u8; w * h];
                for &i in &d.fixed_pixels {
                    mask[i] = 255;
                }
                decals.push((
                    self.texture(w as u32, h as u32, DXGI_FORMAT_R32_FLOAT, 4, Some(alpha), false)?,
                    self.texture(w as u32, h as u32, DXGI_FORMAT_B8G8R8A8_UNORM, 4, Some(&d.sticker.base), false)?,
                    self.texture(w as u32, h as u32, DXGI_FORMAT_R8_UNORM, 1, Some(&mask), false)?,
                ));
                fixed.drect[k] = usize4(d.rect);
            }
            fixed.misc = [0., if p.pinned { 1. } else { 0. }, scene.puppets.len() as f32, scene.sticks.len() as f32];
            fixed.misc2 = [scene.decals.len() as f32, 0., 0., 0.];
            PatchGpu::Scene { weights, decals, fixed }
        } else {
            let t = self.texture(p.area.w, p.area.h, DXGI_FORMAT_B8G8R8A8_UNORM, 4, None, true)?;
            unsafe {
                self.context.UpdateSubresource(&t._texture, 0, None, p.pixels.as_ptr().cast(), p.area.w * 4, 0);
            }
            PatchGpu::Cpu { texture: t._texture, view: t.view, bytes: t.bytes }
        };
        Ok(Kept { id: p.id, ready, gpu })
    }

    /// One AI part's frame `i0` and the next on the GPU, and the motion field of
    /// that step: (frame, next frame, field, its cell width, height, cells across, down).
    /// A frame is copied up when the pair first needs it (about 8 times a second).
    fn ai_views(&mut self, part: &crate::ai_loop::Part, i0: usize)
        -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView, Option<ID3D11ShaderResourceView>, [f32; 4]), String>
    {
        let (_, _, w, h) = part.rect;
        let n = part.frames.len();
        if !self.ai.iter().any(|a| Arc::ptr_eq(&a.frames, &part.frames)) {
            let slot = || self.texture(w as u32, h as u32, DXGI_FORMAT_B8G8R8A8_UNORM, 4, None, true).map(|t| (None, t));
            let slots = [slot()?, slot()?];
            self.ai.push(AiTex { frames: part.frames.clone(), slots, field: None, used: false });
        }
        let at = self.ai.iter().position(|a| Arc::ptr_eq(&a.frames, &part.frames)).unwrap();
        let i1 = (i0 + 1) % n;
        for want in [i0, i1] {
            let a = &self.ai[at];
            if a.slots.iter().any(|s| s.0 == Some(want)) {
                continue;
            }
            let free = a.slots.iter().position(|s| s.0 != Some(i0) && s.0 != Some(i1)).unwrap_or(0);
            let frame = &part.frames[want];
            if frame.len() != w * h * 4 {
                return Err("an AI frame of the wrong size".into());
            }
            unsafe {
                self.context.UpdateSubresource(&a.slots[free].1._texture, 0, None, frame.as_ptr().cast(), (w * 4) as u32, 0);
            }
            self.ai[at].slots[free].0 = Some(want);
        }
        let flows = part.flows.get(i0).filter(|_| part.flows.len() == n);
        let mut grid = [1f32, 1., 1., 1.];
        let field = match flows {
            Some(flow) => {
                let (gw, gh, cell, cell_y, v) = flow.raw();
                grid = [cell, cell_y, gw as f32, gh as f32];
                let fresh = self.ai[at].field.as_ref().is_none_or(|(k, s, _)| !Arc::ptr_eq(k, &part.flows) || *s != i0);
                if fresh {
                    let bytes = unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 8) };
                    let t = self.texture(gw as u32, gh as u32, DXGI_FORMAT_R32G32_FLOAT, 8, Some(bytes), false)?;
                    self.ai[at].field = Some((part.flows.clone(), i0, t));
                }
                self.ai[at].field.as_ref().map(|f| f.2.view.clone())
            }
            None => None,
        };
        let a = &mut self.ai[at];
        a.used = true;
        let view = |i: usize| a.slots.iter().find(|s| s.0 == Some(i)).map(|s| s.1.view.clone()).unwrap();
        Ok((view(i0), view(i1), field, grid))
    }

    fn frame(&mut self, surface: &mut Surface, cues: &[Cue], elapsed: Duration, strength: f32, opacity: u8) -> Result<(), String> {
        let (width, height) = (surface.info.width as u32, surface.info.height.unsigned_abs());
        self.ensure_swap(width, height)?;
        let Some((swap, rtv, _)) = &self.swap else { return Err("no swap chain".into()) };
        let (swap, rtv) = (swap.clone(), rtv.clone());
        self.render(surface, cues, elapsed, strength, opacity, &rtv, width, height)?;
        let every = refreshes(self.smooth, self.refresh);
        unsafe { swap.Present(if every > MAX_INTERVAL { 1 } else { every }, DXGI_PRESENT(0)).ok().map_err(err) }
    }

    /// One frame into `rtv` (width x height, the surface's size).
    #[allow(clippy::too_many_arguments)]
    fn render(&mut self, surface: &mut Surface, cues: &[Cue], elapsed: Duration, strength: f32, opacity: u8,
        rtv: &ID3D11RenderTargetView, width: u32, height: u32) -> Result<(), String>
    {
        if self.page.as_ref().is_none_or(|(serial, _)| *serial != surface.serial) {
            let t = self.texture(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, 4, Some(&surface.bgra), false)?;
            self.page = Some((surface.serial, t));
            self.patches.clear();
        }
        let regions = &mut surface.motion.regions;
        // The GPU copies follow the patches (new ones, AI parts arriving).
        self.patches.truncate(regions.len());
        for (i, p) in regions.iter().enumerate() {
            let fresh = self.patches.get(i).is_none_or(|k| k.id != p.id || k.ready != p.gpu_ready());
            if fresh {
                let kept = self.keep(p)?;
                if !kept.ready {
                    // Its pixels may be from before: the CPU draws it on this frame.
                    self.cpu_next = None;
                }
                if i < self.patches.len() { self.patches[i] = kept } else { self.patches.push(kept) }
            }
        }
        // The CPU's patches, every `cpu_every` on average (the screen's frames do not divide it evenly).
        let now = Instant::now();
        let cpu_due = self.cpu_next.is_none_or(|t| now >= t);
        if cpu_due && self.patches.iter().any(|k| !k.ready) {
            self.cpu_next = Some(match self.cpu_next {
                Some(t) if now < t + self.cpu_every => t + self.cpu_every,
                _ => now + self.cpu_every,
            });
            for ((p, c), k) in regions.iter_mut().zip(cues).zip(&self.patches) {
                if k.ready {
                    continue;
                }
                if let (Some(r), PatchGpu::Cpu { texture, .. }) = (p.draw_scaled(c, elapsed, strength), &k.gpu) {
                    let x0 = (r.left - p.area.x as i32).max(0) as u32;
                    let y0 = (r.top - p.area.y as i32).max(0) as u32;
                    let x1 = ((r.right - p.area.x as i32).max(0) as u32).min(p.area.w);
                    let y1 = ((r.bottom - p.area.y as i32).max(0) as u32).min(p.area.h);
                    if x1 > x0 && y1 > y0 {
                        let b = D3D11_BOX { left: x0, top: y0, front: 0, right: x1, bottom: y1, back: 1 };
                        let start = 4 * (y0 as usize * p.area.w as usize + x0 as usize);
                        unsafe {
                            self.context.UpdateSubresource(texture, 0, Some(&b), p.pixels[start..].as_ptr().cast(), p.area.w * 4, 0);
                        }
                    }
                }
            }
        }
        let o = f32::from(opacity) / 255.;
        let full = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        unsafe {
            self.context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0., TopLeftY: 0., Width: width as f32, Height: height as f32, MinDepth: 0., MaxDepth: 1.,
            }]));
            self.context.RSSetState(&self.raster);
            self.context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.IASetInputLayout(None);
            self.context.VSSetShader(&self.vs, None);
            self.context.PSSetConstantBuffers(0, Some(&[Some(self.consts.clone())]));
        }
        let page = self.page.as_ref().unwrap().1.view.clone();
        let mut c = Consts { area: [0, 0, width as i32, height as i32], misc: [o, 0., 0., 0.], ..Default::default() };
        // An uncolored page stays the reader's own: only what moves is drawn, on nothing.
        let bare = surface.original_only;
        if bare {
            unsafe { self.context.ClearRenderTargetView(rtv, &[0.; 4]) };
        } else {
            self.draw(&self.ps_copy, &c, full, &[Some(page.clone())])?;
        }
        for a in &mut self.ai {
            a.used = false;
        }
        let mut glistening = 0;
        for (i, (p, cue)) in regions.iter_mut().zip(cues).enumerate() {
            let area = [p.area.x as i32, p.area.y as i32, p.area.w as i32, p.area.h as i32];
            let scissor = RECT { left: area[0], top: area[1], right: area[0] + area[2], bottom: area[1] + area[3] };
            let scissors: Vec<RECT> = if bare {
                p.moving_rects().iter().map(|r| RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom }).collect()
            } else {
                vec![scissor]
            };
            // The patch's copies, taken out so the AI parts' can be made below.
            let (cpu_view, scene_views, fixed) = match &self.patches[i].gpu {
                PatchGpu::Cpu { view, .. } => (Some(view.clone()), Vec::new(), None),
                PatchGpu::Scene { weights, decals, fixed } => {
                    let mut views: Vec<Option<ID3D11ShaderResourceView>> = vec![None; 21];
                    views[0] = Some(page.clone());
                    for (i, w) in weights.iter().enumerate() {
                        views[1 + i] = Some(w.view.clone());
                    }
                    for (i, (a, b, f)) in decals.iter().enumerate() {
                        views[9 + i] = Some(a.view.clone());
                        views[13 + i] = Some(b.view.clone());
                        views[17 + i] = Some(f.view.clone());
                    }
                    (None, views, Some(*fixed))
                }
            };
            if let Some(view) = cpu_view {
                if !p.animated {
                    continue;
                }
                c = Consts { area, misc: [o, 0., 0., 0.], ..Default::default() };
                for s in &scissors {
                    self.draw(&self.ps_copy, &c, *s, &[Some(view.clone())])?;
                }
                continue;
            }
            let Some(fixed) = fixed else { continue };
            let (since, ramp, time) = cue_timing(cue, elapsed);
            let plan = if p.ai.is_empty() { Vec::new() } else { p.ai_plan(ai_time(cue, since)) };
            if bare {
                // What an AI part fades in over.
                c = Consts { area: [0, 0, width as i32, height as i32], misc: [o, 0., 0., 0.], ..Default::default() };
                for (k, ..) in &plan {
                    let (x, y, w, h) = p.ai[*k].rect;
                    let (left, top) = (area[0] + x as i32, area[1] + y as i32);
                    self.draw(&self.ps_copy, &c, RECT { left, top, right: left + w as i32, bottom: top + h as i32 }, &[Some(page.clone())])?;
                }
            }
            if let Some(time) = time {
                let scene = p.scene.as_ref().unwrap();
                let seconds = time.as_secs_f32();
                let ramp = ramp * strength;
                c = fixed;
                c.area = area;
                c.misc[0] = o;
                c.misc[1] = if p.pinned || p.ai.iter().any(|a| a.pinned) { 1. } else { 0. };
                let mut moving = false;
                for (i, puppet) in scene.puppets.iter().enumerate() {
                    if let Some(f) = puppet.frame(seconds, ramp) {
                        c.pa[i] = [f.sin, f.cos, f.mx, f.my];
                        c.pb[i] = [f.chin_drop, f.head_x, f.head_y, 1.];
                        moving = true;
                    }
                    if let Some((bar, advance)) = puppet.bar_advance(seconds, ramp).filter(|b| b.1 > 0.) {
                        let (ax, ay) = bar.axis;
                        c.bma[i] = [bar.mouth.0, bar.mouth.1, ax, ay];
                        c.bgo[i] = [bar.length, bar.radius, advance, if puppet.empty_body { 2. } else { 1. }];
                        c.bsh[i] = [(advance * ax).round(), (advance * ay).round(), PuppetRender::bar_feather(&bar), 0.];
                        moving = true;
                    }
                }
                for (k, d) in scene.decals.iter().enumerate() {
                    let length = d.kind.length().as_secs_f32();
                    let local = seconds - d.delay;
                    if (0. ..length).contains(&local) {
                        let (s, dx, dy) = sticker_motion(d.kind, local / length, d.unit, d.rect.2, d.rect.3);
                        c.dm[k] = [s, dx, dy, 1.];
                        moving = true;
                    }
                }
                if moving {
                    for s in &scissors {
                        self.draw(&self.ps_scene, &c, *s, &scene_views)?;
                    }
                }
            }
            // The AI parts over the scene (or the page while it rests), as blend_ai lays them.
            for (k, i0, t, env) in plan {
                let part = &p.ai[k];
                let (x, y, w, h) = part.rect;
                let views = self.ai_views(part, i0)?;
                let mut a = Consts { area, misc: [o, 0., 0., 0.], ..Default::default() };
                a.airect = [area[0] + x as i32, area[1] + y as i32, w as i32, h as i32];
                let feather = (w.min(h) / 8).max(4) as f32;
                a.aim = [t, env, feather, if views.2.is_some() { 1. } else { 0. }];
                a.aif = views.3;
                let rect = RECT { left: a.airect[0], top: a.airect[1], right: a.airect[0] + w as i32, bottom: a.airect[1] + h as i32 };
                let mut list: Vec<Option<ID3D11ShaderResourceView>> = vec![None; 24];
                list[21] = Some(views.0);
                list[22] = Some(views.1);
                list[23] = views.2;
                unsafe { self.context.OMSetBlendState(&self.lay, None, 0xffff_ffff) };
                let drawn = self.draw(&self.ps_ai, &a, rect, &list);
                unsafe { self.context.OMSetBlendState(None, None, 0xffff_ffff) };
                drawn?;
            }
            // Tears and sweat over all of it, as draw_fx lays them.
            for ((x0, y0, x1, y1), px) in p.fx_overlays(since, time.map(|t| (t.as_secs_f32(), ramp * strength))) {
                let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
                if self.fx.get(glistening).is_none_or(|f| (f.0, f.1) != (w, h)) {
                    let t = self.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, 4, None, true)?;
                    self.fx.truncate(glistening);
                    self.fx.push((w, h, t));
                }
                let t = &self.fx[glistening].2;
                glistening += 1;
                unsafe { self.context.UpdateSubresource(&t._texture, 0, None, px.as_ptr().cast(), w * 4, 0) };
                let (left, top) = (area[0] + x0 as i32, area[1] + y0 as i32);
                c = Consts { area: [left, top, w as i32, h as i32], ..Default::default() };
                unsafe { self.context.OMSetBlendState(&self.lay_fx, None, 0xffff_ffff) };
                let drawn = self.draw(&self.ps_fx, &c, RECT { left, top, right: left + w as i32, bottom: top + h as i32 }, &[Some(t.view.clone())]);
                unsafe { self.context.OMSetBlendState(None, None, 0xffff_ffff) };
                drawn?;
            }
        }
        self.fx.truncate(glistening);
        // A part no longer drawn gives its pictures back.
        self.ai.retain(|a| a.used);
        if let Some(fraction) = surface.gauge {
            c = Consts { misc: [o, 0., 0., 0.], misc2: [0., 130. / 255., 130. / 255., 130. / 255.], ..Default::default() };
            for r in gauge_rects(surface.info.width, surface.info.height.abs(), fraction) {
                let scissor = RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
                self.draw(&self.ps_fill, &c, scissor, &[])?;
            }
        }
        unsafe {
            // Leave no picture bound: the next frame may replace it.
            self.context.PSSetShaderResources(0, Some(&vec![None; 24]));
        }
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.hide();
        unsafe {
            self.context.ClearState();
            self.context.Flush();
            if let Some(out) = &self.out {
                WINDOW.store(0, std::sync::atomic::Ordering::Relaxed);
                DestroyWindow(out.window);
            }
        }
    }
}

#[allow(dead_code)]
fn _handle(h: HANDLE) -> isize {
    h.0 as isize
}

/// `ComiColorMate.exe --gpu-motion-check`: draws test scenes on this PC's GPU and
/// on the CPU and compares every pixel, then times a large frame. One report.
pub(in crate::window) fn self_check() -> String {
    let mut report = String::new();
    let mut r = match Renderer::offscreen() {
        Ok(r) => r,
        Err(e) => return format!("FAIL: the GPU could not start ({e})\n"),
    };
    report += &format!("GPU: {}\n", r.adapter);
    let (w, h) = (200usize, 150usize);
    let mut surface = Surface::new();
    surface.info = BitmapInfo::rgb32(w as u32, h as u32);
    surface.serial = 1;
    for y in 0..h {
        for x in 0..w {
            // Gradients with dark lines every 7 px, and a red bar for the shaft.
            let line = x % 7 == 0 || y % 9 == 0;
            let (rx, ry) = (x as f32 - 60., y as f32 - 60.);
            let along = (rx * 0.8 + ry * 0.6).clamp(0., 60.);
            let bar = (rx - 0.8 * along).hypot(ry - 0.6 * along) <= 7.;
            let v = |a: usize| if line { (a % 40) as u8 } else { a as u8 };
            surface.bgra.extend_from_slice(&[v(3 * x + y), v(2 * y + x / 2), if bar { 255 } else { v(x * y / 50) }, 255]);
        }
    }
    let rig = |kind: &str, x: u32, y: u32, rw: u32, rh: u32, px: u32, py: u32, delay: u32| {
        let head: String = (0..16).map(|i| if [5, 6, 9, 10].contains(&i) { "ff" } else { "40" }).collect();
        let body: String = (0..16).map(|i| if i >= 8 { "ff" } else { "00" }).collect();
        format!("P {kind} {x} {y} {rw} {rh} 4 4 {head} {body} {px} {py} 200 {delay}")
    };
    let area = Area { x: 30, y: 30, w: 140, h: 110 };
    const TEARS: &str = "tears beside an AI part";
    let scenes = [
        ("head and body", rig("angry", 10, 8, 60, 70, 30, 50, 0), false, false),
        ("two characters, pinned", format!("{} | {}", rig("laugh", 4, 4, 70, 90, 35, 60, 0), rig("shy", 60, 10, 70, 90, 30, 70, 200)), true, false),
        ("held straw", format!("P straw 0 0 140 110 4 4 {} {} 50 60 200 0 30 30 100 90 7", "ff".repeat(12) + "00000000", "ff".repeat(16)), false, false),
        ("lettering", format!("{} | S hop 70 20 40 24 8 4 00030300 0 | S pop 20 70 30 20 8 4 0ff00ff0 300 | S shake 90 70 40 30 8 4 ffff0000 100",
            rig("calm", 0, 0, 140, 110, 70, 80, 0)), false, false),
        ("hips and a sway", format!("{} | P ice_bar 70 10 60 90 4 4 {} {} 30 60 200 0", rig("hip_bob", 0, 20, 70, 90, 35, 45, 0), "ff".repeat(16), "00".repeat(16)), false, false),
        ("held bar", format!("P ice_bar 0 0 140 110 4 4 {} {} 50 60 200 0 40 35 110 85 7", "ff".repeat(6) + &"00".repeat(10), "ff".repeat(16)), false, false),
        ("cut bar and an expression, pinned", format!("{} | P slide_bar+flushed 10 5 120 100 4 4 {} {} 60 80 200 100 70 40 30 95 9", rig("ice_bar", 70, 20, 60, 80, 30, 0, 0), "ff".repeat(8) + &"00".repeat(8), "00".repeat(8) + &"ff".repeat(8)), true, false),
        ("sliding bar", format!("P ice_bar 0 0 140 110 4 4 {} {} 50 60 200 0 20 30 100 60 8", "00ff".repeat(8), "00".repeat(16)), false, false),
        ("AI part with RIFE motion and times", rig("angry", 10, 8, 60, 70, 30, 50, 0), false, true),
        // Last: it draws light skin with specks on the page.
        (TEARS, format!("{} | F 96 40 40 60 tears", rig("sad", 86, 20, 54, 90, 27, 60, 0)), false, true),
    ];
    // The AI part: 6 frames of a striped picture moving right and down in pairs,
    // with the motion field and the times RIFE's motion gives them.
    let ai_part = || {
        let (pw, ph) = (80usize, 60usize);
        let shift = [0f32, 3., 3., 6., 6., 2.];
        let frames: Vec<Vec<u8>> = shift.iter().map(|&s| {
            (0..pw * ph).flat_map(|i| {
                let (x, y) = ((i % pw) as f32 - s, (i / pw) as f32 - s * 0.5);
                let v = ((x * 0.35).sin() * 90. + (y * 0.21).cos() * 60. + 128.).clamp(0., 255.) as u8;
                [v, 255 - v, (x as i32 * 3 & 0xff) as u8, 255]
            }).collect()
        }).collect();
        let (gw, gh) = (20, 15);
        let flows: Vec<crate::interp::Flow> = (0..6).map(|i| {
            let d = shift[(i + 1) % 6] - shift[i];
            let v = (0..gw * gh).map(|c| [d + (c % gw) as f32 * 0.05, d * 0.5 - (c / gw) as f32 * 0.03]).collect();
            crate::interp::Flow::grid(gw, gh, (pw as f32 / gw as f32, ph as f32 / gh as f32), v)
        }).collect();
        let times = crate::interp::retime(&crate::interp::motion(&flows));
        let now = std::time::Instant::now();
        crate::ai_loop::Part {
            cue: 0, area, rect: (20, 15, pw, ph), frame_ms: 80, frames: frames.into(),
            shown: now.checked_sub(Duration::from_secs(1)).unwrap_or(now), eyes: Vec::new(),
            flows: flows.into(), times: times.into(), next: None, last_phase: 0., sent: None, pinned: false,
        }
    };
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
    };
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc
    };
    let made = (|| -> Result<_, String> {
        let (mut target, mut staging, mut rtv) = (None, None, None);
        unsafe {
            r.device.CreateTexture2D(&desc, None, Some(&mut target)).map_err(err)?;
            r.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).map_err(err)?;
            r.device.CreateRenderTargetView(target.as_ref().unwrap(), None, Some(&mut rtv)).map_err(err)?;
        }
        Ok((target.unwrap(), staging.unwrap(), rtv.unwrap()))
    })();
    let (target, staging, rtv) = match made {
        Ok(m) => m,
        Err(e) => return report + &format!("FAIL: {e}\n"),
    };
    let read = |r: &Renderer| -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; 4 * w * h];
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            r.context.CopyResource(&staging, &target);
            r.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(err)?;
            for y in 0..h {
                let src = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(src, out[4 * y * w..].as_mut_ptr(), 4 * w);
            }
            r.context.Unmap(&staging, 0);
        }
        Ok(out)
    };
    let mut worst = 0u8;
    let mut all_ok = true;
    for (name, spec, pinned, with_ai) in &scenes {
        if *name == TEARS {
            for (x, y) in (40..100).flat_map(|y| (96..136).map(move |x| (x, y))) {
                let speck = [(105, 60), (106, 60), (105, 61), (106, 61), (124, 70), (124, 71), (112, 84), (113, 84)].contains(&(x, y));
                let o = 4 * ((area.y as usize + y) * w + area.x as usize + x);
                surface.bgra[o..o + 3].copy_from_slice(if speck { &[255, 255, 255] } else { &[170, 190, 230] });
            }
            surface.serial += 1;
        }
        let Some(scene) = Scene::parse(spec, area.w, area.h).map(Arc::new) else {
            report += &format!("{name}: the test scene did not parse\n");
            all_ok = false;
            continue;
        };
        let Some(cue) = Cue::grounded(area, area, "scene").map(|c| c.with_scene(Some(scene))) else { continue };
        let part = with_ai.then(ai_part);
        let make = || Patch::from_surface(&surface, area).and_then(|p| p.with_scene(cue.effect.scene.as_deref()))
            .map(|mut p| {
                p.pinned = *pinned;
                p.ai.extend(part.clone());
                p
            });
        let (Some(mut cpu), Some(gpu)) = (make(), make()) else {
            report += &format!("{name}: no patch\n");
            all_ok = false;
            continue;
        };
        let on_gpu = gpu.gpu_ready();
        if *name == TEARS && !gpu.fx.iter().any(|f| f.glistens()) {
            report += &format!("{name}: no highlights found\n");
            all_ok = false;
        }
        surface.motion.regions = vec![gpu];
        let (mut frames, mut differing, mut moved, mut max, mut far) = (0, 0usize, 0usize, 0u8, 0usize);
        let (mut drawn, mut lost) = (0usize, 0usize);
        for step in 1..=24u32 {
            let at = cue.end() * step / 25;
            cpu.draw(&cue, at);
            let mut expected = surface.bgra.clone();
            if cpu.animated {
                for y in 0..area.h as usize {
                    let s = 4 * (y * area.w as usize);
                    let d = 4 * ((area.y as usize + y) * w + area.x as usize);
                    expected[d..d + 4 * area.w as usize].copy_from_slice(&cpu.pixels[s..s + 4 * area.w as usize]);
                }
            }
            let cues = [cue.clone()];
            let got = r.render(&mut surface, &cues, at, 1., 255, &rtv, w as u32, h as u32).and_then(|()| read(&r));
            let got = match got {
                Ok(g) => g,
                Err(e) => {
                    report += &format!("{name}: GPU error {e}\n");
                    all_ok = false;
                    break;
                }
            };
            frames += 1;
            for (i, (a, b)) in got.chunks_exact(4).zip(expected.chunks_exact(4)).enumerate() {
                if expected[4 * i..4 * i + 3] != surface.bgra[4 * i..4 * i + 3] {
                    moved += 1;
                }
                let d = a[..3].iter().zip(&b[..3]).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                if d > 0 {
                    differing += 1;
                    max = max.max(d);
                }
                if d > 1 {
                    far += 1;
                }
            }
            // An uncolored page: the same where something is drawn, and nothing missing elsewhere.
            surface.original_only = true;
            let bare = r.render(&mut surface, &cues, at, 1., 255, &rtv, w as u32, h as u32).and_then(|()| read(&r));
            surface.original_only = false;
            match bare {
                Ok(bare) => for ((b, g), page) in bare.chunks_exact(4).zip(got.chunks_exact(4)).zip(surface.bgra.chunks_exact(4)) {
                    let want = if b[3] == 255 { b } else { page };
                    drawn += usize::from(b[3] != 0);
                    lost += usize::from((b[3] != 0 && b[3] != 255) || want[..3] != g[..3]);
                },
                Err(e) => {
                    report += &format!("{name}: GPU error without color {e}\n");
                    all_ok = false;
                    break;
                }
            }
        }
        // Float rounding may differ by one step at a few pixels; more is a fault. An AI
        // part is laid by the GPU's blend unit, which rounds in its own way: one step
        // (not visible) anywhere. Its frames are looked up at the nearest pixel along the
        // motion, which the GPU's float rounding may move by one at a few pixels.
        let ok = if *with_ai { far * 500 <= moved.max(1) } else { max <= 2 && differing * 200 <= moved.max(1) };
        if !*with_ai {
            worst = worst.max(max);
        }
        // The CPU leaves out the same: what a held bar moves outside its character.
        let bare_ok = lost * 100 <= moved.max(1);
        all_ok &= ok && bare_ok;
        report += &format!("{name}, uncolored: {}, {:.0} % of the page drawn, {lost} pixels not as with color\n",
            if bare_ok { "OK" } else { "DIFFERENT" }, 100. * drawn as f32 / (frames.max(1) * w * h) as f32);
        report += &format!("{name}: {} on the {}, {frames} frames, {moved} moved pixels, {differing} differ, {far} by more than one step (largest by {max})\n",
            if ok { "OK" } else { "DIFFERENT" }, if on_gpu { "GPU" } else { "CPU (copied)" });
    }
    // Speed: a 4K-tall page with a large character, 120 frames.
    let (bw, bh) = (1536usize, 2160usize);
    let mut big = Surface::new();
    big.info = BitmapInfo::rgb32(bw as u32, bh as u32);
    big.serial = 2;
    big.bgra = (0..bw * bh).flat_map(|i| [(i % 251) as u8, (i % 241) as u8, (i % 239) as u8, 255]).collect();
    let barea = Area { x: 100, y: 200, w: 1300, h: 1700 };
    let spec = format!("{} | {}", rig("laugh", 0, 0, 700, 1700, 350, 1000, 0), rig("angry", 600, 0, 700, 1700, 350, 1000, 0));
    let speed = (|| -> Result<String, String> {
        let scene = Arc::new(Scene::parse(&spec, barea.w, barea.h).ok_or("no scene")?);
        let cue = Cue::grounded(barea, barea, "scene").ok_or("no cue")?.with_scene(Some(scene));
        big.motion.regions = vec![Patch::from_surface(&big, barea).and_then(|p| p.with_scene(cue.effect.scene.as_deref())).ok_or("no patch")?];
        let desc = D3D11_TEXTURE2D_DESC { Width: bw as u32, Height: bh as u32, ..desc };
        let (mut t, mut v) = (None, None);
        unsafe {
            r.device.CreateTexture2D(&desc, None, Some(&mut t)).map_err(err)?;
            r.device.CreateRenderTargetView(t.as_ref().unwrap(), None, Some(&mut v)).map_err(err)?;
        }
        let v = v.unwrap();
        let cues = [cue.clone()];
        r.render(&mut big, &cues, cue.end() / 3, 1., 255, &v, bw as u32, bh as u32)?;
        unsafe { r.context.Flush() };
        let start = Instant::now();
        for i in 0..120u32 {
            r.render(&mut big, &cues, cue.end() / 3 + Duration::from_millis(u64::from(i) * 8), 1., 255, &v, bw as u32, bh as u32)?;
        }
        // Reading one pixel back waits until the GPU has finished them all.
        let one = D3D11_TEXTURE2D_DESC { Width: 1, Height: 1, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
        let mut s = None;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            r.device.CreateTexture2D(&one, None, Some(&mut s)).map_err(err)?;
            let s = s.unwrap();
            let b = D3D11_BOX { left: 0, top: 0, front: 0, right: 1, bottom: 1, back: 1 };
            r.context.CopySubresourceRegion(&s, 0, 0, 0, 0, t.as_ref().unwrap(), 0, Some(&b));
            r.context.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(err)?;
            r.context.Unmap(&s, 0);
        }
        let ms = start.elapsed().as_secs_f64() * 1000. / 120.;
        Ok(format!("speed: {bw}x{bh} page, two large characters: {ms:.2} ms per frame (CPU and GPU together, {} MB on the GPU)\n",
            r.bytes() / 1_000_000))
    })();
    report += &speed.unwrap_or_else(|e| format!("speed: not measured ({e})\n"));
    // Speed with an AI part of 1200x1000 over the characters: the GPU's frame, and
    // the CPU's blend of the same part for comparison.
    let speed_ai = (|| -> Result<String, String> {
        let scene = Arc::new(Scene::parse(&spec, barea.w, barea.h).ok_or("no scene")?);
        let cue = Cue::grounded(barea, barea, "scene").ok_or("no cue")?.with_scene(Some(scene));
        let (pw, ph) = (1200usize, 1000usize);
        let frames: Vec<Vec<u8>> = (0..28).map(|k| (0..pw * ph).flat_map(|i| [((i + k * 7) % 253) as u8, (i % 247) as u8, ((i / pw + k) % 239) as u8, 255]).collect()).collect();
        let (gw, gh) = (96, 69);
        let flows: Vec<crate::interp::Flow> = (0..28).map(|k| crate::interp::Flow::grid(gw, gh, (pw as f32 / gw as f32, ph as f32 / gh as f32),
            vec![[if k % 2 == 0 { 3. } else { 0.1 }, 1.]; gw * gh])).collect();
        let times = crate::interp::retime(&crate::interp::motion(&flows));
        let now = Instant::now();
        let part = crate::ai_loop::Part {
            cue: 0, area: barea, rect: (50, 300, pw, ph), frame_ms: 80, frames: frames.into(),
            shown: now.checked_sub(Duration::from_secs(1)).unwrap_or(now), eyes: Vec::new(),
            flows: flows.into(), times: times.into(), next: None, last_phase: 0., sent: None, pinned: false,
        };
        let make = || Patch::from_surface(&big, barea).and_then(|p| p.with_scene(cue.effect.scene.as_deref())).map(|mut p| {
            p.ai.push(part.clone());
            p
        });
        let first = make().ok_or("no patch")?;
        let mut cpu = make().ok_or("no patch")?;
        big.motion.regions = vec![first];
        let desc = D3D11_TEXTURE2D_DESC { Width: bw as u32, Height: bh as u32, ..desc };
        let (mut tex, mut v) = (None, None);
        unsafe {
            r.device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(err)?;
            r.device.CreateRenderTargetView(tex.as_ref().unwrap(), None, Some(&mut v)).map_err(err)?;
        }
        let v = v.unwrap();
        let cues = [cue.clone()];
        r.render(&mut big, &cues, cue.end() / 3, 1., 255, &v, bw as u32, bh as u32)?;
        let start = Instant::now();
        let mut cpu_ms = 0f64;
        for i in 0..120u32 {
            let at = cue.end() / 3 + Duration::from_millis(u64::from(i) * 8);
            let busy = Instant::now();
            r.render(&mut big, &cues, at, 1., 255, &v, bw as u32, bh as u32)?;
            cpu_ms += busy.elapsed().as_secs_f64() * 1000.;
        }
        unsafe { r.context.Flush() };
        let gpu_total = start.elapsed().as_secs_f64() * 1000. / 120.;
        let start = Instant::now();
        for i in 0..30u32 {
            cpu.draw(&cue, cue.end() / 3 + Duration::from_millis(u64::from(i) * 8));
        }
        let cpu_draw = start.elapsed().as_secs_f64() * 1000. / 30.;
        Ok(format!("speed with an AI part 1200x1000: GPU {gpu_total:.2} ms per frame ({:.2} ms of it on the CPU, {} MB on the GPU); the CPU's own drawing {cpu_draw:.2} ms per frame\n",
            cpu_ms / 120., r.bytes() / 1_000_000))
    })();
    report += &speed_ai.unwrap_or_else(|e| format!("speed with an AI part: not measured ({e})\n"));
    let verdict = if all_ok { "PASS" } else { "FAIL" };
    format!("{verdict} (largest difference {worst})\n{report}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frames_follow_the_screen_or_stay_at_30_a_second() {
        let fps = |smooth, hz: f32| hz / refreshes(smooth, 1000. / hz) as f32;
        for (hz, on, off) in [(24., 24., 24.), (30., 30., 30.), (50., 50., 25.), (60., 60., 30.), (59.94, 59.94, 29.97), (75., 75., 25.), (120., 120., 30.), (144., 72., 28.8), (165., 82.5, 27.5), (240., 120., 30.)] {
            assert_eq!((fps(true, hz), fps(false, hz)), (on, off), "{hz} Hz");
        }
    }

    /// The real pace on this PC's screen: a small picture at opacity 0 (nothing to see,
    /// no focus, no input), with the setting on, off and on again.
    #[test]
    #[ignore = "needs a screen"]
    fn pace_on_this_screen() {
        let mut r = Renderer::new().unwrap();
        let mut s = Surface::new();
        s.info = BitmapInfo::rgb32(64, 64);
        s.serial = 1;
        s.bgra = vec![255; 64 * 64 * 4];
        // Only an ordinary window to be placed above: the GPU window itself.
        let below = r.out.as_ref().unwrap().window;
        for smooth in [true, false, true] {
            r.set_smooth(smooth);
            let mut start = Instant::now();
            for i in 0..130 {
                if i == 40 {
                    start = Instant::now();
                }
                r.wait();
                r.frame(&mut s, &[], Duration::ZERO, 1., 0).unwrap();
                r.show(below, &Rect { left: 0, top: 0, right: 64, bottom: 64 }, true).unwrap();
            }
            eprintln!("smooth={smooth}: {:.1} fps, refresh {:.2} ms", 90. / start.elapsed().as_secs_f32(), r.refresh);
        }
    }

    /// What tears over the AI parts cost: two large panels with a playing part each, without
    /// and with highlights on the faces. At opacity 0.
    #[test]
    #[ignore = "opens a window"]
    fn cost_of_tears_over_ai_parts() {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetProcessTimes(process: isize, made: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
            fn GetCurrentProcess() -> isize;
        }
        let used = || unsafe {
            let (mut a, mut b, mut k, mut u) = (0, 0, 0, 0);
            GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
            (k + u) as f64 / 1e7
        };
        let (w, h) = (2590usize, 1674usize);
        let mut s = Surface::new();
        s.info = BitmapInfo::rgb32(w as u32, h as u32);
        s.serial = 1;
        s.bgra = (0..w * h).flat_map(|i| {
            let v = if (i % w) % 40 < 3 || (i / w) % 47 < 3 { 30 } else { 190 };
            // Small light spots, as drawn tears have.
            let spot = (i % w) % 61 < 2 && (i / w) % 83 < 2;
            if spot { [255; 4] } else { [v, v, v, 255] }
        }).collect();
        for (name, tears) in [("plain", false), ("tears", true)] {
            s.motion.regions.clear();
            let spec = format!("P laugh 0 0 980 1450 4 4 {} {} 490 900 200 0 | F 300 200 360 400{}", "40ffff40".repeat(4), "00".repeat(8) + &"ff".repeat(8), if tears { " tears" } else { "" });
            let cues: Vec<Cue> = [60u32, 1180].iter().map(|&x| {
                let area = Area { x, y: 100, w: 980, h: 1450 };
                Cue::grounded(area, area, "scene").unwrap().with_scene(Some(Arc::new(Scene::parse(&spec, area.w, area.h).unwrap())))
            }).collect();
            let now = Instant::now();
            for (i, c) in cues.iter().enumerate() {
                let mut p = Patch::from_surface(&s, c.panel).and_then(|p| p.with_scene(c.effect.scene.as_deref())).unwrap();
                let (pw, ph) = (640usize, 800usize);
                let frames: Vec<Vec<u8>> = (0..16).map(|f| (0..pw * ph).flat_map(|o| { let v = ((o % pw + f * 4) % 200) as u8; [v, v, v, 255] }).collect()).collect();
                p.ai.push(crate::ai_loop::Part {
                    cue: i, area: c.panel, rect: (170, 150, pw, ph), frame_ms: 80, frames: frames.into(),
                    shown: now.checked_sub(Duration::from_secs(1)).unwrap_or(now), eyes: Vec::new(),
                    flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false,
                });
                s.motion.regions.push(p);
            }
            eprintln!("{name}: drawn by the GPU {:?}, faces with highlights {}", s.motion.regions.iter().map(Patch::gpu_ready).collect::<Vec<_>>(),
                s.motion.regions.iter().flat_map(|p| &p.fx).filter(|f| f.glistens()).count());
            let mut r = Renderer::new().unwrap();
            let below = r.out.as_ref().unwrap().window;
            let (start, mut n, mut from) = (Instant::now(), 0, (0., Instant::now()));
            while start.elapsed() < Duration::from_secs(9) {
                r.wait();
                r.frame(&mut s, &cues, start.elapsed(), 1., 0).unwrap();
                r.show(below, &Rect { left: 0, top: 0, right: w as i32, bottom: h as i32 }, true).unwrap();
                unsafe {
                    let mut m = std::mem::zeroed();
                    while PeekMessageW(&mut m, 0, 0, 0, 1) != 0 {
                        DispatchMessageW(&m);
                    }
                }
                n += 1;
                if n == 60 {
                    from = (used(), Instant::now());
                }
            }
            let spent = from.1.elapsed().as_secs_f64();
            eprintln!("{name}: {:.1} fps, CPU {:.2} cores", (n - 60) as f64 / spent, (used() - from.0) / spent);
        }
    }

    /// The pace of a page's motion alone and beside each analysis. At opacity 0.
    /// CCM_TEST_DATA: a ComiColorMate-data folder; CCM_TEST_PAGE: a page.rgb ("width height\n", then RGB).
    #[test]
    #[ignore = "needs a screen, a GPU and the GPU pack"]
    fn drawing_beside_an_analysis() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let data = std::path::PathBuf::from(std::env::var("CCM_TEST_DATA").unwrap());
        let bytes = std::fs::read(std::env::var("CCM_TEST_PAGE").unwrap()).unwrap();
        let nl = bytes.iter().position(|b| *b == b'\n').unwrap();
        let head: Vec<u32> = std::str::from_utf8(&bytes[..nl]).unwrap().split_whitespace().map(|v| v.parse().unwrap()).collect();
        let (w, h) = (head[0] as usize, head[1] as usize);
        let rgb = &bytes[nl + 1..];
        let mut s = Surface::new();
        s.info = BitmapInfo::rgb32(w as u32, h as u32);
        s.serial = 1;
        s.bgra = rgb.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let mask = |rows: &str| rows.repeat(4);
        let spec = format!("P laugh 0 0 500 1400 4 4 {} {} 250 800 200 0 | P angry 450 0 500 1400 4 4 {} {} 250 800 200 0",
            mask("40ffff40"), "00".repeat(8) + &"ff".repeat(8), mask("40ffff40"), "00".repeat(8) + &"ff".repeat(8));
        let cues: Vec<Cue> = [60u32, 1180].iter().map(|&x| {
            let area = Area { x, y: 100, w: 980, h: 1450 };
            let scene = Arc::new(Scene::parse(&spec, area.w, area.h).unwrap());
            Cue::grounded(area, area, "scene").unwrap().with_scene(Some(scene))
        }).collect();
        s.motion.regions = cues.iter().map(|c| {
            Patch::from_surface(&s, c.panel).and_then(|p| p.with_scene(c.effect.scene.as_deref())).unwrap()
        }).collect();
        assert!(s.motion.regions.iter().all(Patch::gpu_ready));
        let index = crate::gpu::inference_adapter(crate::gpu::AUTO).map_or(0, |(i, _)| i);
        for engine in ["none", "all on the GPU", "high quality", "light", "RIFE on the GPU", "RIFE on the CPU"] {
            let mut r = Renderer::new().unwrap();
            let below = r.out.as_ref().unwrap().window;
            // When each reading began: the people first, then the rest.
            let phases = std::sync::Mutex::new(Vec::<(Instant, &str)>::new());
            let mut slow = Vec::new();
            let (ready, stop) = (AtomicBool::new(engine == "none"), AtomicBool::new(false));
            std::thread::scope(|scope| {
                let work = (engine != "none").then(|| scope.spawn(|| {
                    if engine.starts_with("RIFE") {
                        // The in-betweens of a 16-frame part, as made when it arrives.
                        crate::rife::set_runtime(&data.join("runtime-0.1"));
                        crate::rife::set_device(if engine == "RIFE on the CPU" { "cpu" } else { crate::gpu::AUTO });
                        let frames: Vec<Vec<u8>> = (0..16).map(|f| (0..640 * 800).flat_map(|o| { let v = ((o % 640 + f * 4) % 200) as u8; [v, v, v, 255] }).collect()).collect();
                        let mut took = Vec::new();
                        while !stop.load(Ordering::Relaxed) {
                            let t = Instant::now();
                            let done = crate::rife::flows(&frames, 640, 800, &|m| eprintln!("    {m}"), &|| stop.load(Ordering::Relaxed)).is_some();
                            if done { took.push(t.elapsed().as_millis()); }
                            assert!(done || stop.load(Ordering::Relaxed), "the RIFE model is not beside the test");
                            ready.store(true, Ordering::Relaxed);
                        }
                        return format!("a part's in-betweens in {took:?} ms, on the CPU: {}", crate::rife::last_on_cpu());
                    }
                    let mut l = if engine == "light" {
                        crate::lite::LiteSession::launch(&data, false, true, Default::default()).unwrap()
                    } else {
                        crate::lite::LiteSession::launch_gpu_with(&data, ccm_motion_ort::Device::Dml(index), engine == "high quality", false, true, Default::default()).unwrap()
                    };
                    let mut frame = crate::window::Frame { width: w as u32, height: h as u32, rgb: rgb.to_vec() };
                    let (mut first, mut full) = (Vec::new(), Vec::new());
                    let mut n = 0usize;
                    while !stop.load(Ordering::Relaxed) {
                        // Another picture each time: the last answers are remembered.
                        frame.rgb[3 * n] ^= 0x7f;
                        let t = Instant::now();
                        phases.lock().unwrap().push((t, "first"));
                        l.page(&frame, &[], false).unwrap();
                        let a = t.elapsed().as_millis();
                        phases.lock().unwrap().push((Instant::now(), "full"));
                        let done = l.letters(&|| stop.load(Ordering::Relaxed)).unwrap();
                        if n > 0 {
                            first.push(a);
                            if done { full.push(t.elapsed().as_millis()); }
                        }
                        n += 1;
                        ready.store(true, Ordering::Relaxed);
                    }
                    format!("{} | first {first:?} full {full:?} fallbacks {:?} | {}", l.describe(), l.take_fallbacks(), l.take_notes().iter().filter(|n| n.starts_with("内訳 ")).last().cloned().unwrap_or_default())
                }));
                while !ready.load(Ordering::Relaxed) {
                    assert!(work.as_ref().is_none_or(|w| !w.is_finished()));
                    std::thread::sleep(Duration::from_millis(20));
                }
                let mut gaps = Vec::new();
                let start = Instant::now();
                let mut last: Option<Instant> = None;
                while start.elapsed() < Duration::from_secs(if engine == "none" { 4 } else { 12 }) {
                    r.wait();
                    r.frame(&mut s, &cues, start.elapsed(), 1., 0).unwrap();
                    r.show(below, &Rect { left: 0, top: 0, right: w as i32, bottom: h as i32 }, true).unwrap();
                    // Windows ends a program whose window does not answer.
                    unsafe {
                        let mut m = std::mem::zeroed();
                        while PeekMessageW(&mut m, 0, 0, 0, 1) != 0 {
                            DispatchMessageW(&m);
                        }
                    }
                    let now = Instant::now();
                    if let Some(l) = last.replace(now) {
                        let gap = now.duration_since(l).as_secs_f32() * 1000.;
                        gaps.push(gap);
                        if gap >= 40. {
                            slow.push(now);
                        }
                    }
                }
                stop.store(true, Ordering::Relaxed);
                let fps = gaps.len() as f32 / (gaps.iter().sum::<f32>() / 1000.);
                gaps.sort_by(f32::total_cmp);
                let at = |p: f32| gaps[((gaps.len() - 1) as f32 * p) as usize];
                eprintln!("analysis {engine}: {fps:.1} fps, gap med {:.1} p95 {:.1} p99 {:.1} max {:.1} ms, 40 ms or more: {}",
                    at(0.5), at(0.95), at(0.99), at(1.), gaps.iter().filter(|g| **g >= 40.).count());
                if let Some(w) = work {
                    let phases = phases.lock().unwrap().clone();
                    let mut counts = std::collections::BTreeMap::new();
                    for at in &slow {
                        if let Some((began, name)) = phases.iter().rev().find(|(t, _)| t <= at) {
                            *counts.entry((*name, at.duration_since(*began).as_millis() / 500)).or_insert(0) += 1;
                        }
                    }
                    eprintln!("    slow frames by reading and half second: {counts:?}");
                    eprintln!("    {}", w.join().unwrap());
                }
            });
        }
    }
}
