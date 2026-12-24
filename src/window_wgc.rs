//! Hardware-composited window surfaces (not monitor snapshots), including WPF.
//! If the OS cannot produce window frames, the owner can try source-owned GDI.
use super::{Frame, View};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::{factory, Error, Interface, Result as WinResult, HRESULT};
use windows::Foundation::{EventRegistrationToken, TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{
    ERROR_NOT_SUPPORTED, ERROR_TIMEOUT, ERROR_WRITE_PROTECT, E_ACCESSDENIED, E_BOUNDS, E_FAIL,
    E_NOINTERFACE, E_NOTIMPL, E_POINTER, HMODULE, HWND, RECT, REGDB_E_CLASSNOTREG,
    RPC_E_CHANGED_MODE,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice, DXGI_ERROR_UNSUPPORTED};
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
    SourcePaint {
        reason: String,
        unreported_fault: bool,
    },
    Denied,
}
impl Source {
    pub(super) fn name(&self) -> &str {
        match &self.mode {
            Mode::Live(_) => "WGC",
            Mode::SourcePaint { reason, .. } => reason,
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
            Err(e) => Self::source_paint("start", e),
        }
    }
    fn source_paint(stage: &str, error: Error) -> Mode {
        let code = error.code();
        // Unsupported APIs, expected geometry changes and a still window
        // that did not deliver its initial frame are ordinary fallbacks.
        let expected = matches!(
            code,
            E_NOTIMPL | E_NOINTERFACE | REGDB_E_CLASSNOTREG | DXGI_ERROR_UNSUPPORTED | E_BOUNDS
        ) || code == HRESULT::from_win32(ERROR_NOT_SUPPORTED.0)
            || code == HRESULT::from_win32(ERROR_TIMEOUT.0);
        Mode::SourcePaint {
            reason: format!("PrintWindow(WGC {stage}: {error})"),
            unreported_fault: !expected,
        }
    }
    pub(super) fn take_fault(&mut self) -> Option<String> {
        if let Mode::SourcePaint {
            reason,
            unreported_fault,
        } = &mut self.mode
        {
            if std::mem::take(unreported_fault) {
                return Some(reason.clone());
            }
        }
        None
    }
    pub(super) fn matches(&self, view: &View) -> bool {
        self.window == (view.hwnd, view.pid, view.width, view.height)
    }
    pub(super) fn discard_buffered_page(&mut self) -> bool {
        let Mode::Live(stream) = &mut self.mode else {
            return false;
        };
        // The pool has two slots. A busy producer must not keep us here.
        for _ in 0..2 {
            let Ok(frame) = stream.pool.TryGetNextFrame() else {
                break;
            };
            let _ = frame.Close();
        }
        true
    }
    /// How often Windows hands over a changed window: as fast as it is drawn (`fast`; a
    /// big one less often), otherwise ten times a second at most.
    pub(super) fn set_pacing(&mut self, fast: bool, scrolling: bool) {
        let big = crate::app::big_view(self.window.2, self.window.3);
        if let Mode::Live(stream) = &mut self.mode {
            stream.scrolling = scrolling;
            if stream.fast != fast {
                stream.fast = fast;
                let _ = stream.session.SetMinUpdateInterval(interval(fast, big));
            }
        }
    }
    /// Sleeps until the window changes, for `limit` at most. Nothing is read meanwhile.
    pub(super) fn wait(&self, limit: Duration) {
        if let Mode::Live(stream) = &self.mode {
            let _ = stream.arrived.recv_timeout(limit);
        }
    }
    /// When the frame read last was drawn (100 ns, the clock of `clock_100ns`); 0 if unknown.
    pub(super) fn stamp(&self) -> i64 {
        match &self.mode {
            Mode::Live(stream) => stream.stamp,
            _ => 0,
        }
    }
    pub(super) fn next(&mut self, view: &View) -> Option<Result<Option<Frame>, String>> {
        match &mut self.mode {
            Mode::Denied => Some(Err(crate::i18n::tr("対象ウィンドウのキャプチャが許可されていません").into())),
            Mode::SourcePaint { .. } => None,
            Mode::Live(stream) => match stream.next(view) {
                Ok(result) => Some(Ok(result)),
                Err(error) if error.code() == E_ACCESSDENIED => {
                    self.mode = Mode::Denied;
                    Some(Err(crate::i18n::tr("対象ウィンドウのキャプチャが許可されていません").into()))
                }
                Err(e) => {
                    self.mode = Self::source_paint("frame", e);
                    None
                }
            },
        }
    }
}

#[cfg(test)]
mod fault_tests {
    use super::*;

    #[test]
    fn a_wgc_downgrade_reports_once_even_if_printwindow_keeps_capturing() {
        let view = View {
            hwnd: 0,
            pid: 0,
            width: 1,
            height: 1,
            x: 0,
            y: 0,
            title: String::new(),
            kind: crate::browser::ReaderKind::NeeView,
        };
        for stage in ["start", "frame"] {
            let mut source = Source {
                window: (0, 0, 1, 1),
                mode: Source::source_paint(
                    stage,
                    Error::from(HRESULT::from_win32(ERROR_WRITE_PROTECT.0)),
                ),
            };
            assert!(source.next(&view).is_none());
            let reason = source.take_fault().unwrap();
            assert!(reason.contains(stage));
            for _ in 0..10 {
                assert!(source.next(&view).is_none());
                assert_eq!(source.name(), reason);
                assert!(source.take_fault().is_none());
            }
        }
    }

    #[test]
    fn a_big_window_is_not_handed_over_at_every_refresh() {
        assert_eq!(interval(true, false).Duration, 10_000);
        assert_eq!(interval(true, true).Duration, 240_000);
        assert_eq!((interval(false, false).Duration, interval(false, true).Duration), (1_000_000, 1_000_000));
    }

    #[test]
    fn unavailable_capture_and_normal_window_changes_are_quiet() {
        let mut source = Source {
            window: (0, 0, 1, 1),
            mode: Mode::Denied,
        };
        assert!(source.take_fault().is_none());
        for code in [
            E_NOTIMPL,
            E_NOINTERFACE,
            REGDB_E_CLASSNOTREG,
            DXGI_ERROR_UNSUPPORTED,
            E_BOUNDS,
            HRESULT::from_win32(ERROR_NOT_SUPPORTED.0),
            HRESULT::from_win32(ERROR_TIMEOUT.0),
        ] {
            source.mode = Source::source_paint("start", Error::from(code));
            assert!(source.take_fault().is_none());
        }
    }
}

/// In 100 ns. Every frame of a scroll is read back and drawn again whole, which loads
/// the GPU: a big window keeps to the pace of big moving views (app::motion_period).
fn interval(fast: bool, big: bool) -> TimeSpan {
    TimeSpan { Duration: match (fast, big) {
        (true, false) => 10_000,
        (true, true) => 240_000,
        (false, _) => 1_000_000,
    } }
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
    fast: bool,
    scrolling: bool,
    stamp: i64,
    /// Told by Windows that a frame is ready (at most one message waits).
    arrived: std::sync::mpsc::Receiver<()>,
    arrival: EventRegistrationToken,
}
impl Stream {
    fn start(view: &View) -> WinResult<Self> {
        pin_capture_library();
        if !APARTMENT.with(|a| a.0) || !GraphicsCaptureSession::IsSupported()? {
            return Err(Error::new(E_NOTIMPL, "WinRT/WGC unavailable"));
        }
        let hwnd = HWND(view.hwnd as *mut c_void);
        let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
        let capture_size = item.Size()?;
        if capture_size.Width < 1 || capture_size.Height < 1 {
            return Err(Error::from(E_BOUNDS));
        }
        if let Some((_, adapter)) = crate::gpu::physical_integrated_adapter() {
            match Self::start_on_adapter(&item, capture_size, Some(&adapter)) {
                Ok(stream) => return Ok(stream),
                // No immediate second D3D session on the same window when
                // Windows refuses the capture or reports write protection.
                Err(error)
                    if error.code() == E_ACCESSDENIED
                        || error.code() == HRESULT::from_win32(ERROR_WRITE_PROTECT.0) =>
                {
                    return Err(error)
                }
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
        let session = match pool.CreateCaptureSession(item) {
            Ok(session) => session,
            Err(error) => {
                let _ = pool.Close();
                return Err(error);
            }
        };
        let _ = session.SetIsCursorCaptureEnabled(false);
        let _ = session.SetIncludeSecondaryWindows(false);
        // Newer Windows can reduce the capture work at the source, too.
        let _ = session.SetMinUpdateInterval(interval(false, false));
        let (ready, arrived) = std::sync::mpsc::sync_channel(1);
        let arrival = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = ready.try_send(());
            Ok(())
        }));
        let arrival = match arrival {
            Ok(arrival) => arrival,
            Err(error) => {
                let _ = session.Close();
                let _ = pool.Close();
                return Err(error);
            }
        };
        let stream = Self {
            device,
            context,
            pool,
            session,
            staging: None,
            capture_size,
            since: Instant::now(),
            delivered: false,
            fast: false,
            scrolling: false,
            stamp: 0,
            arrived,
            arrival,
        };
        // StartCapture can fail after creating native resources. Route that
        // path through the same explicit Close calls as a running stream.
        stream.session.StartCapture()?;
        Ok(stream)
    }
    fn next(&mut self, view: &View) -> WinResult<Option<Frame>> {
        let mut frame = match self.pool.TryGetNextFrame() {
            Ok(frame) => frame,
            // windows-core 0.58 maps a successful null interface to
            // Error::empty() (HRESULT 0). An empty pool is normal on a still page.
            Err(error) if error.code().is_ok() || error.code() == E_POINTER => {
                if !self.delivered && self.since.elapsed() > Duration::from_secs(2) {
                    return Err(Error::new(
                        HRESULT::from_win32(ERROR_TIMEOUT.0),
                        "No initial WGC frame",
                    ));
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
        self.stamp = frame.SystemRelativeTime().map_or(0, |t| t.Duration);
        let result = self.copy_client(&frame, view);
        let _ = frame.Close();
        let pixels = result?;
        self.delivered = true;
        Ok(Some(pixels))
    }
    fn copy_client(&mut self, frame: &Direct3D11CaptureFrame, view: &View) -> WinResult<Frame> {
        let size = frame.ContentSize()?;
        if size != self.capture_size {
            return Err(Error::from(E_BOUNDS));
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
            return Err(Error::from(E_BOUNDS));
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
        let (width, height) = (view.width as usize, view.height as usize);
        // The last row may end before its padding does.
        let bgra = unsafe {
            std::slice::from_raw_parts(mapped.pData as *const u8, (height - 1) * stride + row_len)
        };
        let mut rgb = vec![0u8; width * height * 3];
        let convert = |first: usize, part: &mut [u8]| {
            for (k, out) in part.chunks_mut(width * 3).enumerate() {
                let row = &bgra[(first + k) * stride..][..row_len];
                for (o, px) in out.chunks_exact_mut(3).zip(row.chunks_exact(4)) {
                    o.copy_from_slice(&[px[2], px[1], px[0]]);
                }
            }
        };
        // Several threads are done sooner but cost more: only for a page being scrolled.
        if self.scrolling {
            crate::par::rows(&mut rgb, width * 3, convert);
        } else {
            convert(0, &mut rgb);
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
        let _ = self.pool.RemoveFrameArrived(self.arrival);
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
        .ok_or_else(|| Error::new(E_BOUNDS, format!("client offset: size={size:?} client=({}, {}) {}x{} dwm={visible:?} native={native:?}",view.x,view.y,view.width,view.height)))
}
