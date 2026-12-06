//! Hardware-composited window surfaces (not monitor snapshots), including WPF.
//! If the OS cannot produce window frames, the owner can try source-owned GDI.
use super::{Frame, View};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::{factory, Error, Interface, Result as WinResult};
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{
    E_ACCESSDENIED, E_FAIL, E_POINTER, HMODULE, HWND, RECT, RPC_E_CHANGED_MODE,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetWindowRect(hwnd: isize, rect: *mut RECT) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut isize) -> i32;
}

/// Keeps GraphicsCapture.dll loaded until the process ends. The OS unloaded it
/// while one of its own threads was still running after a capture session
/// closed (access violations in "GraphicsCapture.dll_unloaded" at 10:08,
/// 18:43 and 18:45 on 2026-12-06, after turning modes off and on).
fn pin_capture_library() {
    static PIN: std::sync::Once = std::sync::Once::new();
    PIN.call_once(|| {
        let name: Vec<u16> = "GraphicsCapture.dll".encode_utf16().chain([0]).collect();
        let mut module = 0isize;
        unsafe {
            if LoadLibraryW(name.as_ptr()) != 0 {
                // GET_MODULE_HANDLE_EX_FLAG_PIN: never unloaded, whatever the reference count.
                GetModuleHandleExW(0x1, name.as_ptr(), &mut module);
            }
        }
    });
}

struct Apartment(bool, bool);
impl Apartment {
    fn init() -> Self {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Self(true, true),
            Err(error) if error.code() == RPC_E_CHANGED_MODE => Self(true, false),
            Err(_) => Self(false, false),
        }
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.1 {
            unsafe { RoUninitialize() }
        }
    }
}
thread_local! {static APARTMENT: Apartment = Apartment::init();}

pub(super) struct Source {
    window: (isize, u32, u32, u32),
    mode: Mode,
}
enum Mode {
    Live(Stream),
    SourcePaint(String),
    Denied,
}
impl Source {
    pub(super) fn name(&self) -> &str {
        match &self.mode {
            Mode::Live(_) => "WGC",
            Mode::SourcePaint(reason) => reason,
            Mode::Denied => "denied",
        }
    }
    pub(super) fn start(view: &View) -> Self {
        Self {
            window: (view.hwnd, view.pid, view.width, view.height),
            // Every reader uses WGC: frames arrive only when the page changes,
            // whereas PrintWindow made NeeView and browsers re-render their
            // whole client on every poll (about 18 times a second).
            mode: Self::start_wgc(view),
        }
    }
    fn start_wgc(view: &View) -> Mode {
        match Stream::start(view) {
            Ok(stream) => Mode::Live(stream),
            Err(error) if error.code() == E_ACCESSDENIED => Mode::Denied,
            Err(e) => Mode::SourcePaint(format!("PrintWindow(WGC start: {e})")),
        }
    }
    pub(super) fn matches(&self, view: &View) -> bool {
        self.window == (view.hwnd, view.pid, view.width, view.height)
    }
    pub(super) fn next(&mut self, view: &View) -> Option<Result<Option<Frame>, String>> {
        match &mut self.mode {
            Mode::Denied => Some(Err("対象ウィンドウのキャプチャが許可されていません".into())),
            Mode::SourcePaint(_) => None,
            Mode::Live(stream) => match stream.next(view) {
                Ok(result) => Some(Ok(result)),
                Err(error) if error.code() == E_ACCESSDENIED => {
                    self.mode = Mode::Denied;
                    Some(Err("対象ウィンドウのキャプチャが許可されていません".into()))
                }
                Err(e) => {
                    self.mode = Mode::SourcePaint(format!("PrintWindow(WGC frame: {e})"));
                    None
                }
            },
        }
    }
}

struct Stream {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    staging: Option<ID3D11Texture2D>,
    capture_size: SizeInt32,
    since: Instant,
    delivered: bool,
}
impl Stream {
    fn start(view: &View) -> WinResult<Self> {
        pin_capture_library();
        if !APARTMENT.with(|a| a.0) || !GraphicsCaptureSession::IsSupported()? {
            return Err(Error::new(E_FAIL, "WinRT/WGC unavailable"));
        }
        let hwnd = HWND(view.hwnd as *mut c_void);
        let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
        let capture_size = item.Size()?;
        if capture_size.Width < 1 || capture_size.Height < 1 {
            return Err(Error::from(E_FAIL));
        }
        if let Some((_, adapter)) = crate::gpu::physical_integrated_adapter() {
            match Self::start_on_adapter(&item, capture_size, Some(&adapter)) {
                Ok(stream) => return Ok(stream),
                Err(error) if error.code() == E_ACCESSDENIED => return Err(error),
                Err(_) => {} // Some display/driver pairs need the default adapter.
            }
        }
        Self::start_on_adapter(&item, capture_size, None)
    }

    fn start_on_adapter(
        item: &GraphicsCaptureItem,
        capture_size: SizeInt32,
        adapter: Option<&IDXGIAdapter>,
    ) -> WinResult<Self> {
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.ok_or_else(|| Error::from(E_FAIL))?;
        let context = context.ok_or_else(|| Error::from(E_FAIL))?;
        let dxgi: IDXGIDevice = device.cast()?;
        let winrt: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            capture_size,
        )?;
        let session = pool.CreateCaptureSession(item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIncludeSecondaryWindows(false);
        // Newer Windows can reduce the capture work at the source, too.
        let _ = session.SetMinUpdateInterval(TimeSpan {
            Duration: 1_000_000,
        });
        session.StartCapture()?;
        Ok(Self {
            device,
            context,
            pool,
            session,
            staging: None,
            capture_size,
            since: Instant::now(),
            delivered: false,
        })
    }
    fn next(&mut self, view: &View) -> WinResult<Option<Frame>> {
        let mut frame = match self.pool.TryGetNextFrame() {
            Ok(frame) => frame,
            // windows-core 0.58 maps a successful null interface to
            // Error::empty() (HRESULT 0). An empty pool is normal on a still page.
            Err(error) if error.code().is_ok() || error.code() == E_POINTER => {
                if !self.delivered && self.since.elapsed() > Duration::from_secs(2) {
                    return Err(Error::new(E_FAIL, "No initial WGC frame"));
                }
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        // The reader may have advanced while the UI was busy. Only present
        // the newest frame in the two-buffer pool.
        if let Ok(newest) = self.pool.TryGetNextFrame() {
            let _ = frame.Close();
            frame = newest;
        }
        let result = self.copy_client(&frame, view);
        let _ = frame.Close();
        let pixels = result?;
        self.delivered = true;
        Ok(Some(pixels))
    }
    fn copy_client(&mut self, frame: &Direct3D11CaptureFrame, view: &View) -> WinResult<Frame> {
        let size = frame.ContentSize()?;
        if size != self.capture_size {
            return Err(Error::from(E_FAIL));
        }
        let surface = frame.Surface()?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            texture.GetDesc(&mut desc);
        }
        let (left, top) = client_offset(view, size)?;
        if left + view.width > desc.Width || top + view.height > desc.Height {
            return Err(Error::from(E_FAIL));
        }
        if self.staging.is_none() {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: view.width,
                Height: view.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut self.staging))?;
            }
        }
        let staging = self.staging.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
        let crop = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + view.width,
            bottom: top + view.height,
            back: 1,
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .CopySubresourceRegion(staging, 0, 0, 0, 0, &texture, 0, Some(&crop));
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let stride = mapped.RowPitch as usize;
        let row_len = view.width as usize * 4;
        if mapped.pData.is_null() || stride < row_len {
            unsafe {
                self.context.Unmap(staging, 0);
            }
            return Err(Error::from(E_FAIL));
        }
        let mut rgb = Vec::with_capacity(view.width as usize * view.height as usize * 3);
        for y in 0..view.height as usize {
            let row = unsafe {
                std::slice::from_raw_parts((mapped.pData as *const u8).add(y * stride), row_len)
            };
            for px in row.chunks_exact(4) {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            }
        }
        unsafe {
            self.context.Unmap(staging, 0);
        }
        Ok(Frame {
            width: view.width,
            height: view.height,
            rgb,
        })
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn client_offset(view: &View, size: SizeInt32) -> WinResult<(u32, u32)> {
    if size.Width == view.width as i32 && size.Height == view.height as i32 {
        return Ok((0, 0));
    }
    let hwnd = HWND(view.hwnd as *mut c_void);
    let mut visible = RECT::default();
    let mut native = RECT::default();
    let has_visible = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut visible as *mut _ as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    let has_native = unsafe { GetWindowRect(view.hwnd, &mut native) } != 0;
    // WGC trims invisible DWM frame borders on most Windows 10/11 releases.
    // Choose a geometry that genuinely matches the capture, never an arbitrary crop.
    let mut match_: Option<(i32, u32, u32)> = None;
    for (valid, bounds) in [(has_visible, visible), (has_native, native)] {
        if !valid {
            continue;
        }
        let dx = view.x - bounds.left;
        let dy = view.y - bounds.top;
        if dx < 0
            || dy < 0
            || dx + view.width as i32 > size.Width
            || dy + view.height as i32 > size.Height
        {
            continue;
        }
        let discrepancy = (bounds.right - bounds.left - size.Width).abs()
            + (bounds.bottom - bounds.top - size.Height).abs();
        if discrepancy <= 6 && match_.is_none_or(|old| discrepancy < old.0) {
            match_ = Some((discrepancy, dx as u32, dy as u32));
        }
    }
    match_
        .map(|(_, x, y)| (x, y))
        .ok_or_else(|| Error::new(E_FAIL, format!("client offset: size={size:?} client=({}, {}) {}x{} dwm={visible:?} native={native:?}",view.x,view.y,view.width,view.height)))
}
