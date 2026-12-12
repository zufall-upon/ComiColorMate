//! Windows shell, source-window capture, and click-through color presentation.
//! The source is painted by its own process. No desktop fallback is used: a
//! composite that includes this window must never be used as a color reference.
#[path = "window_motion.rs"]
mod animation;
#[path = "window_reference.rs"]
mod reference;
#[path = "window_capture.rs"]
mod capture;
#[path = "window_wgc.rs"]
mod wgc;

use crate::{app::FadeTime, browser::ReaderKind, engine::Model};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

type Handle = isize;
pub(crate) const REFERENCE_ALPHA: u8 = 160;
type Bool = i32;
type Lresult = isize;
type WndProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> Lresult;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct WinClass {
    style: u32,
    proc_: Option<WndProc>,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    brush: Handle,
    menu: *const u16,
    name: *const u16,
}
#[repr(C)]
struct Message {
    hwnd: Handle,
    msg: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    position: Point,
    private: u32,
}
#[repr(C)]
struct Paint {
    dc: Handle,
    erase: Bool,
    rect: Rect,
    restore: Bool,
    update: Bool,
    reserved: [u8; 32],
}
#[repr(C)]
struct GuiThreadInfo {
    size: u32,
    flags: u32,
    active: Handle,
    focus: Handle,
    capture: Handle,
    menu_owner: Handle,
    move_size: Handle,
    caret: Handle,
    caret_rect: Rect,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    compression: u32,
    image_size: u32,
    x_ppm: i32,
    y_ppm: i32,
    color_used: u32,
    important_colors: u32,
    color_table: u32,
}
impl BitmapInfo {
    fn rgb32(width: u32, height: u32) -> Self {
        Self {
            size: 40,
            width: width as i32,
            height: -(height as i32),
            planes: 1,
            bits: 32,
            ..Self::default()
        }
    }
}
#[repr(C)]
struct NotifyIcon {
    size: u32,
    hwnd: Handle,
    id: u32,
    flags: u32,
    callback: u32,
    icon: Handle,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    timeout: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon_icon: Handle,
}
#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(context: isize) -> Bool;
    fn RegisterClassW(class: *const WinClass) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: *mut c_void,
    ) -> Handle;
    fn DefWindowProcW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn DestroyWindow(hwnd: Handle) -> Bool;
    fn PeekMessageW(msg: *mut Message, hwnd: Handle, min: u32, max: u32, remove: u32) -> Bool;
    fn TranslateMessage(msg: *const Message) -> Bool;
    fn DispatchMessageW(msg: *const Message) -> Lresult;
    fn PostMessageW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Bool;
    fn SendMessageTimeoutW(
        hwnd: Handle,
        msg: u32,
        wp: usize,
        lp: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
    fn FindWindowW(class: *const u16, name: *const u16) -> Handle;
    fn RegisterHotKey(hwnd: Handle, id: i32, modifiers: u32, key: u32) -> Bool;
    fn UnregisterHotKey(hwnd: Handle, id: i32) -> Bool;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn GetForegroundWindow() -> Handle;
    fn GetWindowThreadProcessId(hwnd: Handle, pid: *mut u32) -> u32;
    fn GetGUIThreadInfo(thread: u32, info: *mut GuiThreadInfo) -> Bool;
    fn IsWindowVisible(hwnd: Handle) -> Bool;
    fn IsIconic(hwnd: Handle) -> Bool;
    fn IsHungAppWindow(hwnd: Handle) -> Bool;
    fn GetWindow(hwnd: Handle, command: u32) -> Handle;
    fn GetClassNameW(hwnd: Handle, name: *mut u16, count: i32) -> i32;
    fn GetWindowTextW(hwnd: Handle, text: *mut u16, count: i32) -> i32;
    fn GetClientRect(hwnd: Handle, rect: *mut Rect) -> Bool;
    fn ClientToScreen(hwnd: Handle, pt: *mut Point) -> Bool;
    fn GetCursorPos(pt: *mut Point) -> Bool;
    fn GetDC(hwnd: Handle) -> Handle;
    fn ReleaseDC(hwnd: Handle, dc: Handle) -> i32;
    fn PrintWindow(hwnd: Handle, dc: Handle, flags: u32) -> Bool;
    fn GetWindowDisplayAffinity(hwnd: Handle, affinity: *mut u32) -> Bool;
    fn SetWindowDisplayAffinity(hwnd: Handle, affinity: u32) -> Bool;
    fn ShowWindow(hwnd: Handle, how: i32) -> Bool;
    fn SetLayeredWindowAttributes(hwnd: Handle, key: u32, alpha: u8, flags: u32) -> Bool;
    fn SetWindowPos(
        hwnd: Handle,
        after: Handle,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        flags: u32,
    ) -> Bool;
    fn SetWindowLongPtrW(hwnd: Handle, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: Handle, index: i32) -> isize;
    fn BeginPaint(hwnd: Handle, paint: *mut Paint) -> Handle;
    fn EndPaint(hwnd: Handle, paint: *const Paint) -> Bool;
    fn InvalidateRect(hwnd: Handle, rect: *const Rect, erase: Bool) -> Bool;
    fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32;
    fn UpdateWindow(hwnd: Handle) -> Bool;
    fn LoadImageW(
        instance: Handle,
        name: *const u16,
        kind: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> Handle;
    fn GetSystemMetrics(index: i32) -> i32;
    fn LoadIconW(instance: Handle, name: *const u16) -> Handle;
    fn CreatePopupMenu() -> Handle;
    fn AppendMenuW(menu: Handle, flags: u32, id: usize, text: *const u16) -> Bool;
    fn TrackPopupMenu(
        menu: Handle,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: Handle,
        rect: *const Rect,
    ) -> i32;
    fn DestroyMenu(menu: Handle) -> Bool;
    fn MessageBoxW(hwnd: Handle, text: *const u16, title: *const u16, flags: u32) -> i32;
    fn SetForegroundWindow(hwnd: Handle) -> Bool;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn GetStockObject(index: i32) -> Handle;
    fn SetDCBrushColor(dc: Handle, color: u32) -> u32;
    fn SaveDC(dc: Handle) -> i32;
    fn RestoreDC(dc: Handle, saved: i32) -> Bool;
    fn ExcludeClipRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn DeleteDC(dc: Handle) -> Bool;
    fn CreateDIBSection(
        dc: Handle,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut u8,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> Bool;
    fn GdiFlush() -> Bool;
    fn SetDIBitsToDevice(
        dc: Handle,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        source_x: i32,
        source_y: i32,
        start: u32,
        lines: u32,
        bits: *const u8,
        info: *const BitmapInfo,
        usage: u32,
    ) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> Handle;
    fn QueryFullProcessImageNameW(
        process: Handle,
        flags: u32,
        path: *mut u16,
        size: *mut u32,
    ) -> Bool;
    fn CloseHandle(h: Handle) -> Bool;
    fn GetCurrentProcessId() -> u32;
    fn SetLastError(code: u32);
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(message: u32, data: *mut NotifyIcon) -> Bool;
}

const WM_TRAY: u32 = 0x8001;
const WM_USER_ACTION: u32 = 0x8002;
const TOGGLE: usize = 1;
const GENERIC: usize = 2;
const QUIT: usize = 3;
const MENU_CLOSED: usize = 4;
const WEB: usize = 5;
const MOTION: usize = 6;
const MOTION_REPEAT: usize = 7;
const INSTALL_MOTION: usize = 8;
const INSTALL_SANA: usize = 9;
const PACE_FIRST: usize = 60;
const SIZE_FIRST: usize = 70;
// Commands from `ComiColorMate.exe --command=...` (see send_command). ALL_*
// pause or resume the whole app; each book keeps its own color and motion.
const COLOR_ON: usize = 10;
const COLOR_OFF: usize = 11;
const MOTION_ON: usize = 12;
const MOTION_OFF: usize = 13;
const ALL_ON: usize = 14;
const ALL_OFF: usize = 15;
const ALL_TOGGLE: usize = 16;
const HEAD_BOB: usize = 17;
const SHAFT_BOB: usize = 18;
const HIP_BOB: usize = 19;
const TRAY_CLASS: &str = "ComiColorMate.Tray";
const HOTKEY_MODIFIERS: u32 = 0x4000 | 0x0001 | 0x0002;
const GWLP_USERDATA: i32 = -21;
const MF_CHECKED: u32 = 0x0008;
const COLOR_ENABLED: isize = 1;
const TARGET_SELECTED: isize = 2;
const MODEL_FIRST: usize = 20;
const FADE_FIRST: usize = 30;
const STRENGTH_FIRST: usize = 40;
const CLEAR_TITLE_CACHE: usize = 50;
const CLEAR_ALL_CACHE: usize = 51;
const SANA_FIRST: usize = 1000;
const OPTION_STRIDE: usize = 32;
const DEVICE_FIRST: usize = 100;
const HWND_TOPMOST: Handle = -1;
const HWND_NOTOPMOST: Handle = -2;

/// The calling program's window that the caller's mode (`--only`) keeps
/// following after it loses the focus; 0 otherwise.
static FOLLOWED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The window is in front for capture, presentation and motion: the
/// foreground window, or in the caller's mode its followed window while it is
/// visible and not minimized. Other windows may then cover it; the overlay
/// stays directly above it in the z-order (Platform::place_above).
fn is_front(hwnd: Handle) -> bool {
    unsafe {
        GetForegroundWindow() == hwnd
            || (hwnd != 0
                && FOLLOWED.load(std::sync::atomic::Ordering::Relaxed) == hwnd
                && IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0)
    }
}

/// Comic and image viewers followed automatically, like NeeView. Untested
/// individually; the user can turn any of them off from the tray.
const KNOWN_VIEWERS: &[&str] = &[
    "honeyview.exe", "mangameeya.exe", "mangameeyace.exe", "leeyes.exe", "massigra.exe",
    "cdisplayex.exe", "bandiview.exe", "hamana.exe", "imageglass.exe", "jpegview.exe",
    "quickviewer.exe", "yacreader.exe", "comicrack.exe", "i_view64.exe", "i_view32.exe",
    "xnview.exe", "xnviewmp.exe", "picview.exe", "nomacs.exe",
];

/// A window without manga is checked again after this long.
const PROBE_RETRY: std::time::Duration = std::time::Duration::from_secs(30);
/// An unanswered check (for example while the worker starts) is asked again.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Whether the user turned this program off from the tray.
fn viewer_turned_off(choices: &[String], exe: &str) -> bool {
    choices.iter().rev().find(|c| c[1..] == *exe).is_some_and(|c| c.starts_with('-'))
}

/// Whether windows of this executable are followed: a known viewer unless
/// turned off, or any program the user turned on.
fn viewer_followed(choices: &[String], exe: &str) -> bool {
    if exe.is_empty() {
        return false;
    }
    match choices.iter().rev().find(|c| c[1..] == *exe) {
        Some(choice) => choice.starts_with('+'),
        None => KNOWN_VIEWERS.contains(&exe),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub hwnd: isize,
    pub pid: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub kind: ReaderKind,
}
#[derive(Clone, Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> Bool;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> Bool;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}
#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

/// The program that started this process: its process id and lowercase file
/// name, unless it is a shell or the desktop (a command typed by hand follows
/// every reader).
pub fn caller() -> Option<(u32, String)> {
    let entries = unsafe {
        let snapshot = CreateToolhelp32Snapshot(0x2, 0); // TH32CS_SNAPPROCESS
        if snapshot == -1 {
            return None;
        }
        let mut list = Vec::new();
        let mut entry: ProcessEntry = zeroed();
        entry.size = size_of::<ProcessEntry>() as u32;
        let mut ok = Process32FirstW(snapshot, &mut entry);
        while ok != 0 {
            let len = entry.exe.iter().position(|&c| c == 0).unwrap_or(entry.exe.len());
            list.push((entry.pid, entry.parent, String::from_utf16_lossy(&entry.exe[..len]).to_ascii_lowercase()));
            ok = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        list
    };
    let own = std::process::id();
    let parent = entries.iter().find(|(pid, ..)| *pid == own)?.1;
    let exe = entries.iter().find(|(pid, ..)| *pid == parent)?.2.clone();
    let parent_pid = parent;
    const SHELLS: [&str; 9] = ["cmd.exe", "powershell.exe", "pwsh.exe", "explorer.exe", "windowsterminal.exe",
                               "wt.exe", "conhost.exe", "openconsole.exe", "bash.exe"];
    (!exe.is_empty() && !SHELLS.contains(&exe.as_str())).then_some((parent_pid, exe))
}

#[repr(C)]
struct CopyData {
    tag: usize,
    size: u32,
    data: *const c_void,
}
/// The latest page list from `--command=pages`, taken by the next poll.
static PAGES: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// `ComiColorMate.exe --command=pages ...`: hands NeeView's page list to the running
/// instance (WM_COPYDATA). Ok(false) when none is running; it is never started for this.
pub fn send_pages(payload: &str) -> Result<bool, String> {
    if payload.len() > crate::prefetch::MAX_PAYLOAD {
        return Err("page list too long".into());
    }
    let class = utf16(TRAY_CLASS);
    let data = CopyData {
        tag: crate::prefetch::COPYDATA_TAG,
        size: payload.len() as u32,
        data: payload.as_ptr().cast(),
    };
    unsafe {
        let tray = FindWindowW(class.as_ptr(), class.as_ptr());
        if tray == 0 {
            return Ok(false);
        }
        let mut result = 0usize;
        // SMTO_ABORTIFHUNG: a page turn must never wait on a stuck instance.
        let sent = SendMessageTimeoutW(
            tray,
            0x004A,
            0,
            &data as *const CopyData as isize,
            0x0002,
            1000,
            &mut result,
        );
        Ok(sent != 0 && result == 1)
    }
}

/// Whether an instance's tray window exists.
pub fn instance_running() -> bool {
    let class = utf16(TRAY_CLASS);
    unsafe { FindWindowW(class.as_ptr(), class.as_ptr()) != 0 }
}

/// `ComiColorMate.exe --command=NAME`: passes NAME to the running instance
/// as a tray action, like its menu and hotkey. Ok(false) when none is running.
/// NeeView scripts call this (neeview-scripts/), so it never shows a dialog.
pub fn send_command(name: &str) -> Result<bool, String> {
    let action = match name {
        "on" => ALL_ON,
        "off" => ALL_OFF,
        "toggle" => ALL_TOGGLE,
        "color-on" => COLOR_ON,
        "color-off" => COLOR_OFF,
        "color-toggle" => TOGGLE,
        "motion-on" => MOTION_ON,
        "motion-off" => MOTION_OFF,
        "motion-toggle" => MOTION,
        "quit" => QUIT,
        _ => return Err(format!("unknown command: {name}")),
    };
    let class = utf16(TRAY_CLASS);
    unsafe {
        let tray = FindWindowW(class.as_ptr(), class.as_ptr());
        Ok(tray != 0 && PostMessageW(tray, WM_USER_ACTION, action, 0) != 0)
    }
}

#[derive(Default)]
pub struct Events {
    pub install: Option<crate::installer::Pack>,
    /// A tray request awaiting confirmation. False means the selected title only.
    pub clear_cache: Option<bool>,
    pub strength: Option<u8>,
    pub sana_option: Option<(usize, u8)>,
    pub menu_closed: bool,
    pub toggle_web: bool,
    pub toggle_motion: bool,
    pub toggle_motion_repeat: bool,
    pub toggle_head_bob: bool,
    pub toggle_shaft_bob: bool,
    pub(crate) toggle_hip_bob: bool,
    pub pace: Option<u8>,
    pub size: Option<u8>,
    pub model: Option<Model>,
    pub fade: Option<FadeTime>,
    pub device: Option<crate::gpu::Choice>,
    pub quit: bool,
    pub toggle: bool,
    pub generic: bool,
    /// Absolute settings from the command line; None leaves the mode as is.
    pub set_color: Option<bool>,
    pub set_motion: Option<bool>,
    /// Pause (true) or resume the whole app without touching any book's modes.
    pub set_paused: Option<bool>,
    pub toggle_paused: bool,
    /// A page list from NeeView's OnPageChanged script (see crate::prefetch).
    pub pages: Option<String>,
}

enum PageLayer<'a> {
    Color(Option<&'a Frame>),
    Original,
}

struct Surface {
    info: BitmapInfo,
    bgra: Vec<u8>,
    motion: animation::Patches,
    reference_border: bool,
    original_only: bool,
    precomposed: bool,
    /// Share of the page's motion prepared so far, drawn along the edge.
    gauge: Option<f32>,
}
impl Surface {
    fn new() -> Self {
        Self {
            info: BitmapInfo::default(),
            bgra: Vec::new(),
            motion: Default::default(),
            reference_border: false,
            original_only: false,
            precomposed: false,
            gauge: None,
        }
    }

    fn load_color(&mut self, color: &Frame, paper: Option<&Frame>, alpha: u8) {
        self.info = BitmapInfo::rgb32(color.width, color.height);
        self.motion = Default::default();
        self.bgra.clear();
        self.bgra
            .reserve(color.width as usize * color.height as usize * 4);
        let paper = paper.filter(|p| {
            alpha < 255
                && p.width == color.width
                && p.height == color.height
                && p.rgb.len() == color.rgb.len()
        });
        self.precomposed = paper.is_some();
        if let Some(original) = paper {
            // Stable surface pixels already include the user's color strength.
            // A moving ink line can then entirely replace its resting position.
            let opacity = u16::from(alpha);
            let mix = |c: u8, p: u8| {
                ((u16::from(c) * opacity + u16::from(p) * (255 - opacity) + 127) / 255) as u8
            };
            for (c, p) in color.rgb.chunks_exact(3).zip(original.rgb.chunks_exact(3)) {
                self.bgra.extend_from_slice(&[
                    mix(c[2], p[2]),
                    mix(c[1], p[1]),
                    mix(c[0], p[0]),
                    255,
                ]);
            }
        } else {
            for rgb in color.rgb.chunks_exact(3) {
                self.bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
        }
    }
}

fn strength_alpha(strength: u8) -> u8 {
    ((u16::from(strength) * 255 + 50) / 100) as u8
}
struct CaptureBitmap {
    dc: Handle,
    bitmap: Handle,
    previous: Handle,
    bits: *mut u8,
    w: u32,
    h: u32,
    last_paint: Vec<u8>,
}
impl CaptureBitmap {
    // Only a paint that has touched the DIB may be treated as a fresh frame.
    const PROBE: [u8; 4] = [0x62, 0xA4, 0x91, 0xD7];

    fn prepare_paint(&mut self) {
        let count = self.w as usize * self.h as usize;
        let raw = unsafe { std::slice::from_raw_parts_mut(self.bits, count * 4) };
        raw.fill(0);
        raw[count / 2 * 4..][..4].copy_from_slice(&Self::PROBE);
    }

    fn painted_frame(&mut self, need_frame: bool) -> std::io::Result<Option<Frame>> {
        let count = self.w as usize * self.h as usize;
        let raw = unsafe { std::slice::from_raw_parts_mut(self.bits, count * 4) };
        let probe = &mut raw[count / 2 * 4..][..4];
        if *probe == Self::PROBE {
            probe.fill(0);
            if raw.iter().all(|&byte| byte == 0) {
                return Err(std::io::Error::other("ウィンドウから空の画像が返りました"));
            }
        }
        // A stable page is polled several times a second. Keep one source
        // buffer and skip RGB conversion, page detection and hashing on a hit.
        if !need_frame && raw == self.last_paint {
            return Ok(None);
        }
        self.last_paint.clear();
        self.last_paint.extend_from_slice(raw);
        let mut rgb = Vec::with_capacity(count * 3);
        for p in raw.chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        Ok(Some(Frame { width: self.w, height: self.h, rgb }))
    }

    unsafe fn new(hwnd: Handle, w: u32, h: u32) -> Option<Self> {
        let target = unsafe { GetDC(hwnd) };
        if target == 0 {
            return None;
        }
        let dc = unsafe { CreateCompatibleDC(target) };
        let mut bits = null_mut();
        let bitmap =
            unsafe { CreateDIBSection(target, &BitmapInfo::rgb32(w, h), 0, &mut bits, 0, 0) };
        unsafe {
            ReleaseDC(hwnd, target);
        }
        if dc == 0 || bitmap == 0 || bits.is_null() {
            if dc != 0 {
                unsafe {
                    DeleteDC(dc);
                }
            }
            if bitmap != 0 {
                unsafe {
                    DeleteObject(bitmap);
                }
            }
            return None;
        }
        let previous = unsafe { SelectObject(dc, bitmap) };
        if previous == 0 || previous == -1 {
            unsafe {
                DeleteDC(dc);
                DeleteObject(bitmap);
            }
            return None;
        }
        Some(Self {
            dc,
            bitmap,
            previous,
            bits,
            w,
            h,
            last_paint: Vec::new(),
        })
    }
}
impl Drop for CaptureBitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn write_wide(buffer: &mut [u16], text: &str) {
    let available = buffer.len().saturating_sub(1);
    for (slot, ch) in buffer.iter_mut().take(available).zip(text.encode_utf16()) {
        *slot = ch;
    }
}

unsafe extern "system" fn overlay_proc(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            0x0084 => -1, // WM_NCHITTEST / HTTRANSPARENT
            0x0021 => 3,  // WM_MOUSEACTIVATE / MA_NOACTIVATE
            0x0014 => 1,  // WM_ERASEBKGND: the presented bitmap covers the client
            0x000f => {
                let mut paint: Paint = zeroed();
                let dc = BeginPaint(hwnd, &mut paint);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Surface;
                if let Some(surface) = ptr.as_ref() {
                    if surface.reference_border {
                        reference::paint(hwnd, dc);
                    } else {
                        surface.paint(dc, &paint.rect);
                    }
                }
                EndPaint(hwnd, &paint);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
struct TrayState {
    has_motion: bool,
    can_clear_title: bool,
    installing: Option<crate::installer::Pack>,
    strength: u8,
    has_sana: bool,
    sana: crate::engine::sana::Options,
    fade: FadeTime,
    web: bool,
    motion_enabled: bool,
    motion_repeat: bool,
    motion_pace: u8,
    motion_size: u8,
    /// Slide the head along anything held at the lips more readily (motion-v30 reading).
    head_bob_aggressive: bool,
    shaft_bob_aggressive: bool,
    hip_bob_aggressive: bool,
    model: Model,
    has_int8: bool,
    has_light: bool,
    overlay: Handle,
    flags: isize,
    devices: Vec<crate::gpu::Choice>,
    selected: usize,
    status: String,
}

impl TrayState {
    fn motion_gpu_selected(&self) -> bool {
        self.devices
            .get(self.selected)
            .is_some_and(|device| match device.key.as_str() {
                crate::gpu::CPU => false,
                crate::gpu::AUTO => crate::gpu::inference_adapter(crate::gpu::AUTO).is_some(),
                _ => true,
            })
    }
}

fn tray_menu(state: &TrayState) -> Handle {
    unsafe {
        let menu = CreatePopupMenu();
        if menu != 0 {
            let checked = |bit| {
                if state.flags & bit != 0 {
                    MF_CHECKED
                } else {
                    0
                }
            };
            AppendMenuW(
                menu,
                checked(COLOR_ENABLED),
                TOGGLE,
                utf16("自動着色 / Auto color\tCtrl+Alt+C").as_ptr(),
            );
            let gpu_selected = state.motion_gpu_selected();
            let motion_flags = if !gpu_selected {
                1 // MF_GRAYED
            } else if state.motion_enabled {
                MF_CHECKED
            } else {
                0
            };
            if state.has_motion {
                AppendMenuW(menu, motion_flags, MOTION, utf16(if gpu_selected {
                    "アニメーション / Animation（選択したGPU / selected GPU）"
                } else {
                    "アニメーション / Animation（GPUを選択 / choose a GPU）"
                }).as_ptr());
            } else {
                let label = if state.installing == Some(crate::installer::Pack::Motion) {
                    "アニメーション用モデルを導入中… / Installing the animation model…"
                } else {
                    "アニメーション用モデルをダウンロード / Download the animation model（1.12 GB・GPU）"
                };
                AppendMenuW(menu, u32::from(state.installing.is_some()), INSTALL_MOTION, utf16(label).as_ptr());
            }
            AppendMenuW(menu, 0x800, 0, null());
            AppendMenuW(menu, 1, 0, utf16(&state.status).as_ptr());
            AppendMenuW(
                menu,
                checked(TARGET_SELECTED),
                GENERIC,
                utf16("直前のウィンドウのアプリを対象にする / Follow the previous window's app").as_ptr(),
            );
            AppendMenuW(menu, 0x800, 0, null());
            let devices = CreatePopupMenu();
            if devices != 0 {
                for (i, device) in state.devices.iter().enumerate() {
                    let check = if i == state.selected { MF_CHECKED } else { 0 };
                    AppendMenuW(
                        devices,
                        check,
                        DEVICE_FIRST + i,
                        utf16(&device.name.replace('&', "&&")).as_ptr(),
                    );
                }
                AppendMenuW(menu, 0x10, devices as usize, utf16("推論デバイス / Inference device").as_ptr());
            }
            let models = CreatePopupMenu();
            if models != 0 {
                for (i, m) in Model::ALL.iter().enumerate() {
                    if *m == Model::Sana {
                        if !state.has_sana {
                            AppendMenuW(
                                models,
                                u32::from(state.installing.is_some()),
                                INSTALL_SANA,
                                utf16(if state.installing == Some(crate::installer::Pack::Sana) {
                                    "Sana Manga Coloring を導入中… / Installing…"
                                } else {
                                    "Sana Manga Coloring をダウンロード / Download（2.7 GB）"
                                }).as_ptr(),
                            );
                            continue;
                        }
                        let sana = CreatePopupMenu();
                        if sana == 0 {
                            continue;
                        }
                        let checked = if state.model == *m { MF_CHECKED } else { 0 };
                        AppendMenuW(
                            sana,
                            checked,
                            MODEL_FIRST + i,
                            utf16("このモデルを使う / Use this model").as_ptr(),
                        );
                        AppendMenuW(sana, 0x800, 0, null());
                        for (field, (name, options)) in
                            crate::engine::sana::FIELDS.iter().enumerate()
                        {
                            let list = CreatePopupMenu();
                            if list == 0 {
                                continue;
                            }
                            let selected = usize::from(state.sana.0[field]);
                            for (id, label) in options.iter().enumerate() {
                                AppendMenuW(
                                    list,
                                    if id == selected { MF_CHECKED } else { 0 },
                                    SANA_FIRST + field * OPTION_STRIDE + id,
                                    utf16(label).as_ptr(),
                                );
                            }
                            AppendMenuW(
                                sana,
                                0x10,
                                list as usize,
                                utf16(&format!("{name}（{}）", options[selected])).as_ptr(),
                            );
                        }
                        AppendMenuW(
                            models,
                            0x10 | checked,
                            sana as usize,
                            utf16(m.name()).as_ptr(),
                        );
                        continue;
                    }
                    if *m == Model::LightV6 && !state.has_light {
                        continue;
                    }
                    let missing = *m == Model::Int8 && !state.has_int8;
                    let name = if missing {
                        format!("{}（未導入 / not installed）", m.name())
                    } else {
                        m.name().into()
                    };
                    let flags = if missing {
                        1
                    } else if *m == state.model {
                        MF_CHECKED
                    } else {
                        0
                    };
                    AppendMenuW(models, flags, MODEL_FIRST + i, utf16(&name).as_ptr());
                }
                AppendMenuW(menu, 0x10, models as usize, utf16("着色モデル / Coloring model").as_ptr());
            }
            let fades = CreatePopupMenu();
            if fades != 0 {
                for (i, fade) in FadeTime::ALL.into_iter().enumerate() {
                    let flags = if state.fade == fade { MF_CHECKED } else { 0 };
                    AppendMenuW(fades, flags, FADE_FIRST + i, utf16(&fade.label()).as_ptr());
                }
                AppendMenuW(menu, 0x10, fades as usize, utf16("フェード時間 / Fade time").as_ptr());
            }
            let strengths = CreatePopupMenu();
            if strengths != 0 {
                for (i, v) in crate::app::STRENGTHS.into_iter().enumerate() {
                    AppendMenuW(
                        strengths,
                        if v == state.strength { MF_CHECKED } else { 0 },
                        STRENGTH_FIRST + i,
                        utf16(&format!("{v}%")).as_ptr(),
                    );
                }
                AppendMenuW(menu, 0x10, strengths as usize, utf16("着色の濃さ / Color strength").as_ptr());
            }
            AppendMenuW(
                menu,
                if state.web { MF_CHECKED } else { 0 },
                WEB,
                utf16("ブラウザでも着色・アニメーション / Also color and animate browsers").as_ptr(),
            );
            AppendMenuW(
                menu,
                (if state.motion_repeat { MF_CHECKED } else { 0 })
                    | (if gpu_selected && state.motion_enabled {
                        0
                    } else {
                        1
                    }),
                MOTION_REPEAT,
                utf16("Qwenの動きをリピート / Repeat Qwen motion").as_ptr(),
            );
            let paces = CreatePopupMenu();
            for (i, (label, ..)) in crate::panel_motion::PACES.iter().enumerate() {
                let flags = if usize::from(state.motion_pace) == i { MF_CHECKED } else { 0 };
                AppendMenuW(paces, flags, PACE_FIRST + i, utf16(label).as_ptr());
            }
            AppendMenuW(
                menu,
                0x10 | (if gpu_selected && state.motion_enabled && state.motion_repeat {
                    0
                } else {
                    1
                }),
                paces as usize,
                utf16("繰り返し頻度 / Repeat pace").as_ptr(),
            );
            let sizes = CreatePopupMenu();
            for (i, (label, _)) in crate::panel_motion::SIZES.iter().enumerate() {
                let flags = if usize::from(state.motion_size) == i { MF_CHECKED } else { 0 };
                AppendMenuW(sizes, flags, SIZE_FIRST + i, utf16(label).as_ptr());
            }
            AppendMenuW(sizes, 0x800, 0, std::ptr::null()); // MF_SEPARATOR
            AppendMenuW(
                sizes,
                if state.head_bob_aggressive { MF_CHECKED } else { 0 },
                HEAD_BOB,
                utf16("head_slide_aggressive mode").as_ptr(),
            );
            AppendMenuW(
                sizes,
                if state.shaft_bob_aggressive { MF_CHECKED } else { 0 },
                SHAFT_BOB,
                utf16("shaft_bob_aggressive").as_ptr(),
            );
            AppendMenuW(
                sizes,
                if state.hip_bob_aggressive { MF_CHECKED } else { 0 },
                HIP_BOB,
                utf16("hip_bob_aggressive").as_ptr(),
            );
            AppendMenuW(
                menu,
                0x10 | (if gpu_selected && state.motion_enabled { 0 } else { 1 }),
                sizes as usize,
                utf16("動きの大きさ / Motion size").as_ptr(),
            );
            AppendMenuW(menu, 0x800, 0, null());
            let data = CreatePopupMenu();
            if data != 0 {
                let clear = CreatePopupMenu();
                if clear != 0 {
                    AppendMenuW(
                        clear,
                        u32::from(!state.can_clear_title),
                        CLEAR_TITLE_CACHE,
                        utf16("個別（作品・ページタイトル） / This title…").as_ptr(),
                    );
                    AppendMenuW(clear, 0, CLEAR_ALL_CACHE, utf16("全体（すべての作品） / All titles…").as_ptr());
                    if AppendMenuW(data, 0x10, clear as usize, utf16("キャッシュ削除 / Clear cache").as_ptr()) == 0 {
                        DestroyMenu(clear);
                        DestroyMenu(data);
                    } else if AppendMenuW(menu, 0x10, data as usize, utf16("データ管理 / Data management").as_ptr()) == 0 {
                        DestroyMenu(data);
                    }
                } else {
                    DestroyMenu(data);
                }
            }
            AppendMenuW(menu, 0, QUIT, utf16("終了 / Exit").as_ptr());
        }
        menu
    }
}
unsafe extern "system" fn tray_proc(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            WM_TRAY if lp as u32 == 0x0202 => {
                // WM_LBUTTONUP
                PostMessageW(hwnd, WM_USER_ACTION, TOGGLE, 0);
                0
            }
            WM_TRAY if lp as u32 == 0x0205 => {
                // WM_RBUTTONUP
                let mut pt = Point::default();
                GetCursorPos(&mut pt);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState;
                let Some(state) = ptr.as_ref() else { return 0 };
                let menu = tray_menu(state);
                if menu != 0 {
                    // TrackPopupMenu runs a nested message loop. Hide the topmost
                    // layer now, before tracking of the foreground reader pauses.
                    ShowWindow(state.overlay, 0);
                    SetForegroundWindow(hwnd);
                    let command =
                        TrackPopupMenu(menu, 0x0100 | 0x0002, pt.x, pt.y, 0, hwnd, null());
                    DestroyMenu(menu);
                    PostMessageW(hwnd, WM_USER_ACTION, MENU_CLOSED, 0);
                    PostMessageW(hwnd, 0, 0, 0);
                    if command > 0 {
                        PostMessageW(hwnd, WM_USER_ACTION, command as usize, 0);
                    }
                }
                0
            }
            0x0010 => {
                PostMessageW(hwnd, WM_USER_ACTION, QUIT, 0);
                0
            }
            0x004A => {
                // WM_COPYDATA: the payload is only valid during this call.
                let Some(data) = (lp as *const CopyData).as_ref() else { return 0 };
                let size = data.size as usize;
                if data.tag != crate::prefetch::COPYDATA_TAG
                    || size > crate::prefetch::MAX_PAYLOAD
                    || data.data.is_null()
                {
                    return 0;
                }
                let bytes = std::slice::from_raw_parts(data.data.cast::<u8>(), size);
                match std::str::from_utf8(bytes) {
                    Ok(text) => {
                        if let Ok(mut slot) = PAGES.lock() {
                            *slot = Some(text.to_owned());
                        }
                        1
                    }
                    Err(_) => 0,
                }
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
fn class_and_window(
    name: &str,
    proc_: WndProc,
    style: u32,
    ex_style: u32,
) -> Result<Handle, String> {
    let name = utf16(name);
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WinClass {
            style: 0,
            proc_: Some(proc_),
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: 0,
            cursor: 0,
            brush: 0,
            menu: null(),
            name: name.as_ptr(),
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            ex_style,
            name.as_ptr(),
            name.as_ptr(),
            style,
            0,
            0,
            0,
            0,
            0,
            0,
            instance,
            null_mut(),
        );
        if hwnd == 0 {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(hwnd)
        }
    }
}

pub struct Platform {
    menu: Box<TrayState>,
    tray: Handle,
    overlay: Handle,
    color_owner: Handle,
    surface: Box<Surface>,
    taskbar_created: u32,
    capture: RefCell<capture::Capture>,
    generic: Option<(Handle, u32)>,
    last_external: Handle,
    identity: RefCell<Option<(u32, ReaderKind, String)>>,
    /// Viewer programs turned on ("+name.exe") or off ("-name.exe") by the user.
    viewer_choices: Vec<String>,
    /// Started by another program's script (`--only=name.exe`): only that
    /// program's windows are followed; browsers, other viewers and the manga
    /// detector's guesses are left alone.
    only_exe: Option<String>,
    /// The calling program's process (SYNCHRONIZE handle) in that mode; the
    /// app ends when it ends. 0 when not watched.
    caller: Handle,
    /// Unknown programs' windows being checked by the manga detector:
    /// None while asked, then the verdict, with the time it was set.
    probes: RefCell<Vec<(Handle, Option<bool>, std::time::Instant)>>,

}
impl Platform {
    pub fn new(
        compare_display: bool,
        saved: &str,
        model: Model,
        has_int8: bool,
        has_light: bool,
        web: bool,
        fade: FadeTime,
        strength: u8,
        has_sana: bool,
        sana: crate::engine::sana::Options,
        motion_enabled: bool,
        motion_repeat: bool,
    ) -> Result<Self, String> {
        unsafe {
            SetProcessDpiAwarenessContext(-4);
        } // per-monitor aware v2
        let capture = capture::Capture::new()?;
        let tray = class_and_window(TRAY_CLASS, tray_proc, 0x80000000, 0x80)?;
        let overlay = match class_and_window(
            "ComiColorMate.Color",
            overlay_proc,
            0x80000000 | 0x08000000, // WS_POPUP | WS_DISABLED: never an input target
            0x08000000 | 0x00080000 | 0x80 | 0x20,
        ) {
            Ok(hwnd) => hwnd,
            Err(error) => {
                unsafe {
                    DestroyWindow(tray);
                }
                return Err(error);
            }
        };
        let devices = crate::gpu::choices();
        let selected = devices.iter().position(|d| d.key == saved).unwrap_or(0);
        let mut platform = Self {
            menu: Box::new(TrayState {
                has_motion: true,
                can_clear_title: false,
                installing: None,
                strength,
                has_sana,
                sana,
                fade,
                model,
                has_int8,
                has_light,
                web,
                motion_enabled,
                motion_repeat,
                motion_pace: crate::panel_motion::DEFAULT_PACE,
                motion_size: crate::panel_motion::DEFAULT_SIZE,
                head_bob_aggressive: false,
                shaft_bob_aggressive: false,
                hip_bob_aggressive: false,
                overlay,
                flags: COLOR_ENABLED,
                devices,
                selected,
                status: "待機中 / Waiting（リーダーを前面に / bring a reader to the front）".into(),
            }),
            tray,
            overlay,
            color_owner: 0,
            surface: Box::new(Surface::new()),
            taskbar_created: unsafe { RegisterWindowMessageW(utf16("TaskbarCreated").as_ptr()) },
            capture: RefCell::new(capture),
            generic: None,
            last_external: 0,
            identity: RefCell::new(None),
            viewer_choices: Vec::new(),
            only_exe: None,
            caller: 0,
            probes: RefCell::new(Vec::new()),

        };
        unsafe {
            SetWindowLongPtrW(
                tray,
                GWLP_USERDATA,
                (&*platform.menu as *const TrayState) as isize,
            );
            SetWindowLongPtrW(
                overlay,
                GWLP_USERDATA,
                (&mut *platform.surface as *mut Surface) as isize,
            );
            if !compare_display {
                SetWindowDisplayAffinity(overlay, 0x11);
            }
            SetLayeredWindowAttributes(overlay, 0, 0, 2);
            RegisterHotKey(tray, TOGGLE as i32, HOTKEY_MODIFIERS, 'C' as u32);
            RegisterHotKey(tray, GENERIC as i32, HOTKEY_MODIFIERS | 0x0004, 'C' as u32);
        }
        platform.add_icon();
        Ok(platform)
    }
    fn icon(&self) -> NotifyIcon {
        let mut data: NotifyIcon = unsafe { zeroed() };
        data.size = size_of::<NotifyIcon>() as u32;
        data.hwnd = self.tray;
        data.id = 1;
        data
    }
    pub fn color_allowed(&self, view: &View) -> bool {
        !view.kind.is_browser() || self.menu.web || self.generic == Some((view.hwnd,view.pid))
    }
    pub fn web(&self) -> bool {
        self.menu.web
    }
    pub fn set_web(&mut self, on: bool) {
        self.menu.web = on;
    }
    pub fn set_can_clear_title(&mut self, available: bool) {
        self.menu.can_clear_title = available;
    }
    /// These dialogs are explicitly requested from the tray, even in caller mode.
    fn cache_dialog(&self, message: &str, flags: u32) -> i32 {
        const MB_SETFOREGROUND: u32 = 0x10000;
        unsafe {
            MessageBoxW(
                self.tray,
                utf16(message).as_ptr(),
                utf16("ComiColorMate — キャッシュ削除 / Clear cache").as_ptr(),
                flags | MB_SETFOREGROUND,
            )
        }
    }
    pub fn confirm_cache_clear(&self, title: Option<&str>) -> bool {
        const MB_YESNO: u32 = 0x04;
        const MB_ICONWARNING: u32 = 0x30;
        const MB_DEFBUTTON2: u32 = 0x100;
        const IDYES: i32 = 6;
        let question = if let Some(title) = title {
            if !self.menu.can_clear_title || title.trim().is_empty() {
                return false;
            }
            let name = title.replace(char::is_control, " ");
            format!(
                "「{name}」\n\nこの作品で記録した着色・アニメのキャッシュを削除しますか？\n\
                 旧版で作品情報がないアニメのキャッシュは「全体」でのみ削除できます。\n\n\
                 Clear the coloring and animation caches for this title?\n\
                 Older animations without title information can only be cleared with “All titles”."
            )
        } else {
            String::from(
                "すべての作品の着色・アニメのキャッシュを削除しますか？\n\
                 旧版で作品情報がないアニメのキャッシュも削除します。\n\n\
                 Clear all coloring and animation caches, including older animations without title information?"
            )
        };
        let message = format!(
            "{question}\n\n原稿、設定、表紙から記憶した配色、モデルは残ります。再表示すると再解析します。\n\
             Originals, settings, cover palettes and models are kept. Cleared pages will be processed again."
        );
        self.cache_dialog(&message, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
    }
    pub fn cache_notice(&self, message: &str) {
        self.cache_dialog(message, 0x40); // MB_OK | MB_ICONINFORMATION
    }
    pub fn set_installing(&mut self, pack: Option<crate::installer::Pack>) {
        self.menu.installing = pack;
    }
    pub fn set_packs(&mut self, motion: bool, sana: bool) {
        self.menu.has_motion = motion;
        self.menu.has_sana = sana;
    }
    pub fn motion_enabled(&self) -> bool {
        self.menu.has_motion && self.menu.motion_enabled
    }
    pub fn motion_repeat(&self) -> bool {
        self.menu.motion_repeat
    }
    pub fn set_motion_repeat(&mut self, on: bool) {
        self.menu.motion_repeat = on;
    }
    pub fn head_bob_aggressive(&self) -> bool {
        self.menu.head_bob_aggressive
    }
    pub fn set_head_bob_aggressive(&mut self, on: bool) {
        self.menu.head_bob_aggressive = on;
    }
    pub fn shaft_bob_aggressive(&self) -> bool {
        self.menu.shaft_bob_aggressive
    }
    pub fn set_shaft_bob_aggressive(&mut self, on: bool) {
        self.menu.shaft_bob_aggressive = on;
    }
    pub(crate) fn hip_bob_aggressive(&self) -> bool {
        self.menu.hip_bob_aggressive
    }
    pub(crate) fn set_hip_bob_aggressive(&mut self, on: bool) {
        self.menu.hip_bob_aggressive = on;
    }
    pub fn motion_pace(&self) -> u8 {
        self.menu.motion_pace
    }
    pub fn set_motion_pace(&mut self, pace: u8) {
        self.menu.motion_pace = pace.min(crate::panel_motion::PACES.len() as u8 - 1);
    }
    /// The calling program's mode: only its windows, no notifications, the
    /// application icon in the tray instead of the dog, and its name in the tip.
    pub fn set_only_exe(&mut self, exe: Option<String>) {
        self.only_exe = exe.map(|e| e.to_ascii_lowercase());
        let mut data = self.icon();
        data.flags = 2 | 4; // NIF_ICON | NIF_TIP
        data.icon = self.tray_image();
        write_wide(&mut data.tip, &format!("{} ｜ 左クリック：着色切替 / Left-click: color on/off　右クリック：設定 / Right-click: settings", self.tray_name()));
        unsafe {
            Shell_NotifyIconW(1, &mut data);
        }
    }
    /// Ends the app together with this process (see caller_exited).
    pub fn watch_caller(&mut self, pid: u32) {
        self.caller = unsafe { OpenProcess(0x0010_0000, 0, pid) }; // SYNCHRONIZE
    }
    pub fn caller_exited(&self) -> bool {
        self.caller != 0 && unsafe { WaitForSingleObject(self.caller, 0) } == 0
    }
    fn tray_name(&self) -> String {
        match &self.only_exe {
            Some(exe) => format!("ComiColorMate（{exe} 専用 / only）"),
            None => "ComiColorMate".into(),
        }
    }
    fn tray_image(&self) -> Handle {
        // 102 is the tray dog; the caller's mode shows the application icon (101).
        let id = if self.only_exe.is_some() { 101usize } else { 102 };
        unsafe {
            // Choose the small icon at the shell's size. LR_SHARED keeps it available
            // when Explorer restarts and asks applications to register again.
            let bundled = LoadImageW(
                GetModuleHandleW(null()),
                id as *const u16,
                1,
                GetSystemMetrics(49),
                GetSystemMetrics(50),
                0x8000,
            );
            if bundled != 0 {
                bundled
            } else {
                LoadIconW(0, 32512usize as *const u16)
            }
        }
    }
    pub fn motion_size(&self) -> u8 {
        self.menu.motion_size
    }
    pub fn set_motion_size(&mut self, size: u8) {
        self.menu.motion_size = size.min(crate::panel_motion::SIZES.len() as u8 - 1);
        crate::panel_motion::set_size(self.menu.motion_size);
    }
    pub fn set_motion_enabled(&mut self, on: bool) {
        self.menu.motion_enabled = on;
        if !on {
            self.finish_motion();
        }
    }
    pub fn fade_time(&self) -> FadeTime {
        self.menu.fade
    }
    pub fn strength(&self) -> u8 {
        self.menu.strength
    }
    pub fn color_fade_target(&self) -> u8 {
        if self.surface.precomposed && !self.surface.reference_border {
            255
        } else {
            strength_alpha(self.strength())
        }
    }
    pub fn set_strength(&mut self, v: u8) {
        self.menu.strength = v;
    }
    pub fn sana_options(&self) -> crate::engine::sana::Options {
        self.menu.sana
    }
    pub fn set_sana_options(&mut self, v: crate::engine::sana::Options) {
        self.menu.sana = v;
    }
    pub fn set_fade_time(&mut self, fade: FadeTime) {
        self.menu.fade = fade;
    }
    pub fn model(&self) -> Model {
        self.menu.model
    }
    pub fn select_model(&mut self, model: Model) {
        self.menu.model = model;
    }
    pub fn device(&self) -> &crate::gpu::Choice {
        &self.menu.devices[self.menu.selected]
    }
    pub fn select_device(&mut self, key: &str) {
        if let Some(index) = self.menu.devices.iter().position(|d| d.key == key) {
            self.menu.selected = index;
        }
    }
    pub fn status(&mut self, text: &str) {
        if self.menu.status == text {
            return;
        }
        self.menu.status = text.into();
        let mut icon = self.icon();
        icon.flags = 4;
        write_wide(&mut icon.tip, &format!("{} ｜ {text}", self.tray_name()));
        unsafe {
            Shell_NotifyIconW(1, &mut icon);
        }
    }
    fn add_icon(&self) {
        let mut data = self.icon();
        data.flags = 1 | 2 | 4;
        data.callback = WM_TRAY;
        data.icon = self.tray_image();
        write_wide(&mut data.tip, &format!("{} ｜ 左クリック：着色切替 / Left-click: color on/off　右クリック：設定 / Right-click: settings", self.tray_name()));
        unsafe {
            Shell_NotifyIconW(0, &mut data);
        }
    }
    pub fn notify(&self, message: &str) {
        if self.only_exe.is_some() {
            return; // The caller's mode works in the background (the log keeps the text).
        }
        let mut data = self.icon();
        data.flags = 0x10;
        data.info_flags = 1;
        write_wide(&mut data.info_title, "ComiColorMate");
        write_wide(&mut data.info, message);
        unsafe {
            Shell_NotifyIconW(1, &mut data);
        }
    }
    pub fn poll(&mut self, enabled: bool) -> Events {
        let foreground = unsafe { GetForegroundWindow() };
        if foreground != 0 && foreground != self.tray && foreground != self.overlay {
            let mut class = [0u16; 64];
            let len = unsafe { GetClassNameW(foreground, class.as_mut_ptr(), class.len() as i32) };
            let class = String::from_utf16_lossy(&class[..len.max(0) as usize]);
            if !matches!(
                class.as_str(),
                "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "TopLevelWindowForOverflowXamlIsland"
                    | "#32768"
            ) {
                self.last_external = foreground;
            }
        }
        let selected = self.generic.is_some_and(|(hwnd, pid)| {
            let mut current_pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, &mut current_pid) };
            hwnd == self.last_external && current_pid == pid
        }) || {
            // A followed viewer program shows as selected for any of its windows.
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(self.last_external, &mut pid) };
            let (kind, exe) = if pid == 0 { (ReaderKind::Other, String::new()) } else { self.reader_identity(pid) };
            kind == ReaderKind::Other && viewer_followed(&self.viewer_choices, &exe)
        };
        let flags = isize::from(enabled) * COLOR_ENABLED | isize::from(selected) * TARGET_SELECTED;
        self.menu.flags = flags;
        let mut events = Events::default();
        let mut msg: Message = unsafe { zeroed() };
        while unsafe { PeekMessageW(&mut msg, 0, 0, 0, 1) } != 0 {
            if msg.msg == 0x0012 {
                events.quit = true;
                continue;
            }
            if msg.hwnd == self.tray && (msg.msg == WM_USER_ACTION || msg.msg == 0x0312) {
                match msg.wparam {
                    QUIT => events.quit = true,
                    CLEAR_TITLE_CACHE if self.menu.can_clear_title => events.clear_cache = Some(false),
                    CLEAR_ALL_CACHE => events.clear_cache = Some(true),
                    WEB => events.toggle_web = !events.toggle_web,
                    MOTION => events.toggle_motion = !events.toggle_motion,
                    COLOR_ON | COLOR_OFF => events.set_color = Some(msg.wparam == COLOR_ON),
                    MOTION_ON | MOTION_OFF => events.set_motion = Some(msg.wparam == MOTION_ON),
                    ALL_ON | ALL_OFF => events.set_paused = Some(msg.wparam == ALL_OFF),
                    ALL_TOGGLE => events.toggle_paused = !events.toggle_paused,
                    MOTION_REPEAT => events.toggle_motion_repeat = !events.toggle_motion_repeat,
                    HEAD_BOB => events.toggle_head_bob = !events.toggle_head_bob,
                    SHAFT_BOB => events.toggle_shaft_bob = !events.toggle_shaft_bob,
                    HIP_BOB => events.toggle_hip_bob = !events.toggle_hip_bob,
                    id if (PACE_FIRST..PACE_FIRST + crate::panel_motion::PACES.len()).contains(&id) => {
                        events.pace = Some((id - PACE_FIRST) as u8);
                    }
                    id if (SIZE_FIRST..SIZE_FIRST + crate::panel_motion::SIZES.len()).contains(&id) => {
                        events.size = Some((id - SIZE_FIRST) as u8);
                    }
                    INSTALL_MOTION => events.install = Some(crate::installer::Pack::Motion),
                    INSTALL_SANA => events.install = Some(crate::installer::Pack::Sana),
                    MENU_CLOSED => events.menu_closed = true,
                    id if (STRENGTH_FIRST..STRENGTH_FIRST + crate::app::STRENGTHS.len())
                        .contains(&id) =>
                    {
                        events.strength = Some(crate::app::STRENGTHS[id - STRENGTH_FIRST]);
                    }
                    id if id >= SANA_FIRST => {
                        let field = (id - SANA_FIRST) / OPTION_STRIDE;
                        let option = (id - SANA_FIRST) % OPTION_STRIDE;
                        if self.menu.has_sana
                            && crate::engine::sana::FIELDS
                                .get(field)
                                .is_some_and(|(_, v)| option < v.len())
                        {
                            events.sana_option = Some((field, option as u8));
                        }
                    }
                    id if (FADE_FIRST..FADE_FIRST + FadeTime::ALL.len()).contains(&id) => {
                        events.fade = Some(FadeTime::ALL[id - FADE_FIRST]);
                    }
                    TOGGLE => events.toggle = !events.toggle,
                    GENERIC => events.generic = !events.generic,
                    id if (MODEL_FIRST..MODEL_FIRST + Model::ALL.len()).contains(&id) => {
                        let m = Model::ALL[id - MODEL_FIRST];
                        if (m != Model::Int8 || self.menu.has_int8)
                            && (m != Model::Sana || self.menu.has_sana)
                            && (m != Model::LightV6 || self.menu.has_light)
                        {
                            events.model = Some(m);
                        }
                    }
                    id if id >= DEVICE_FIRST => {
                        events.device = self.menu.devices.get(id - DEVICE_FIRST).cloned()
                    }
                    _ => {}
                }
            } else if self.taskbar_created != 0 && msg.msg == self.taskbar_created {
                self.add_icon();
            } else {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        events.pages = PAGES.lock().ok().and_then(|mut slot| slot.take());
        events
    }
    /// Toggles the last reader window. A viewer program (anything but NeeView
    /// and browsers) is remembered by its executable and then followed
    /// automatically; selecting it again stops that. Returns true when the
    /// remembered programs changed and should be saved.
    pub fn select_foreground(&mut self) -> bool {
        let hwnd = self.last_external;
        if hwnd == 0 {
            return false;
        }
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
            return false;
        }
        let target = (hwnd, pid);
        let (kind, exe) = self.reader_identity(pid);
        if kind == ReaderKind::Other && !exe.is_empty() {
            let on = !viewer_followed(&self.viewer_choices, &exe);
            self.viewer_choices.retain(|c| c[1..] != *exe);
            self.viewer_choices.push(format!("{}{exe}", if on { '+' } else { '-' }));
            self.generic = on.then_some(target);
            return true;
        }
        self.generic = if self.generic == Some(target) {
            None
        } else {
            Some(target)
        };
        false
    }
    /// An unknown program's window that the manga detector has not confirmed.
    pub fn probing(&self, view: &View) -> bool {
        view.kind == ReaderKind::Other
            && self.generic != Some((view.hwnd, view.pid))
            && !viewer_followed(&self.viewer_choices, &self.reader_identity(view.pid).1)
            && self.probe_verdict(view.hwnd) != Some(true)
    }
    /// A window followed only because the manga detector confirmed an earlier
    /// frame; its next page is checked again (see App).
    pub fn followed_by_probe(&self, view: &View) -> bool {
        view.kind == ReaderKind::Other
            && self.generic != Some((view.hwnd, view.pid))
            && !viewer_followed(&self.viewer_choices, &self.reader_identity(view.pid).1)
            && self.probe_verdict(view.hwnd) == Some(true)
    }
    pub fn forget_probe(&self, hwnd: Handle) {
        self.probes.borrow_mut().retain(|(h, _, _)| *h != hwnd);
    }
    pub fn probe_pending(&self, hwnd: Handle) -> bool {
        self.probe_state(hwnd).is_some_and(|v| v.is_none())
    }
    pub fn start_probe(&self, hwnd: Handle) {
        self.set_probe(hwnd, None);
    }
    pub fn finish_probe(&self, hwnd: Handle, manga: bool) {
        self.set_probe(hwnd, Some(manga));
    }
    fn set_probe(&self, hwnd: Handle, verdict: Option<bool>) {
        let mut probes = self.probes.borrow_mut();
        probes.retain(|(h, _, _)| *h != hwnd);
        probes.push((hwnd, verdict, std::time::Instant::now()));
    }
    /// Confirmed windows stay followed; a rejection or an unanswered
    /// question expires so the window can be checked again.
    fn probe_state(&self, hwnd: Handle) -> Option<Option<bool>> {
        let mut probes = self.probes.borrow_mut();
        probes.retain(|(_, verdict, at)| match verdict {
            Some(true) => true,
            Some(false) => at.elapsed() < PROBE_RETRY,
            None => at.elapsed() < PROBE_TIMEOUT,
        });
        probes.iter().find(|(h, _, _)| *h == hwnd).map(|(_, v, _)| *v)
    }
    fn probe_verdict(&self, hwnd: Handle) -> Option<bool> {
        self.probe_state(hwnd).flatten()
    }
    pub fn viewer_setting(&self) -> String {
        self.viewer_choices.join("\n")
    }
    pub fn load_viewer_setting(&mut self, value: &str) {
        self.viewer_choices = value
            .lines()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| l.len() > 1 && (l.starts_with('+') || l.starts_with('-')))
            .collect();
    }
    /// The reader kind and lower-case executable name of a process.
    fn reader_identity(&self, pid: u32) -> (ReaderKind, String) {
        if let Some((previous, kind, exe)) = &*self.identity.borrow() {
            if *previous == pid {
                return (*kind, exe.clone());
            }
        }
        let process = unsafe { OpenProcess(0x1000, 0, pid) };
        if process == 0 {
            return (ReaderKind::Other, String::new());
        }
        let mut path = [0u16; 1024];
        let mut count = path.len() as u32;
        let success =
            unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut count) };
        unsafe {
            CloseHandle(process);
        }
        let exe = if success == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&path[..count.min(path.len() as u32) as usize])
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
        };
        let kind = ReaderKind::from_exe(&exe);
        *self.identity.borrow_mut() = Some((pid, kind, exe.clone()));
        (kind, exe)
    }
    pub fn view(&self) -> Option<View> {
        let view = self.front_view();
        if self.only_exe.is_some() {
            FOLLOWED.store(view.as_ref().map_or(0, |v| v.hwnd), std::sync::atomic::Ordering::Relaxed);
        }
        view
    }
    fn front_view(&self) -> Option<View> {
        unsafe {
            let mut hwnd = GetForegroundWindow();
            if let Some(only) = &self.only_exe {
                // The caller's mode keeps its window after the focus moves elsewhere.
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                let followed = FOLLOWED.load(std::sync::atomic::Ordering::Relaxed);
                if self.reader_identity(pid).1 != *only && followed != 0 {
                    hwnd = followed;
                }
            }
            if hwnd == 0
                || hwnd == self.tray
                || hwnd == self.overlay
                || IsWindowVisible(hwnd) == 0
                || IsIconic(hwnd) != 0
                || IsHungAppWindow(hwnd) != 0
                || GetWindow(hwnd, 4) != 0
            {
                return None;
            }
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, &mut pid);
            let (kind, exe) = self.reader_identity(pid);
            if self.only_exe.as_ref().is_some_and(|only| *only != exe) {
                return None;
            }
            // Other programs: known viewers, the user's choices, and windows the
            // manga detector confirmed (see probing). Pixels alone mistook dark
            // editors for pages.
            if kind == ReaderKind::Other
                && self.generic != Some((hwnd, pid))
                && !viewer_followed(&self.viewer_choices, &exe)
                && (viewer_turned_off(&self.viewer_choices, &exe) || self.probe_verdict(hwnd) == Some(false))
            {
                return None;
            }
            let mut gui: GuiThreadInfo = zeroed();
            gui.size = size_of::<GuiThreadInfo>() as u32;
            if GetGUIThreadInfo(thread, &mut gui) != 0 && gui.flags & 0x1e != 0 {
                return None;
            }
            let mut rect = Rect::default();
            let mut origin = Point::default();
            if GetClientRect(hwnd, &mut rect) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
                return None;
            }
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            if w < 96 || h < 96 || w as i64 * h as i64 > 34_000_000 {
                return None;
            }
            let mut title = [0u16; 1024];
            let len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
            Some(View {
                hwnd,
                pid,
                x: origin.x,
                y: origin.y,
                width: w as u32,
                height: h as u32,
                title: String::from_utf16_lossy(&title[..len.max(0) as usize]),
                kind,
            })
        }
    }
    pub fn tracking_stop_reason(&self, previous: &View) -> String {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, &mut pid);
            if hwnd != previous.hwnd {
                return format!("foreground changed hwnd={hwnd:#x} pid={pid}");
            }
            let mut gui: GuiThreadInfo = zeroed();
            gui.size = size_of::<GuiThreadInfo>() as u32;
            GetGUIThreadInfo(thread, &mut gui);
            format!(
                "reader unavailable visible={} minimized={} hung={} gui={:#x}",
                IsWindowVisible(hwnd),
                IsIconic(hwnd),
                IsHungAppWindow(hwnd),
                gui.flags
            )
        }
    }
    pub fn suspend_capture(&self) {
        self.capture.borrow_mut().reset();
    }
    pub fn capture_name(&self) -> String {
        self.capture.borrow().name.clone()
    }
    pub fn capture_pending(&self) -> bool {
        self.capture.borrow().pending()
    }
    pub fn take_capture_fault(&self) -> Option<String> {
        self.capture.borrow().take_fault()
    }
    pub fn restart_page_capture(&self) {
        self.capture.borrow_mut().page_changed();
    }
    pub fn poll_frame(&self, view: &View, need_frame: bool) -> Result<Option<Frame>, String> {
        self.capture.borrow_mut().poll(view, need_frame)
    }
    pub fn present_region(
        &mut self,
        view: &View,
        left: u32,
        top: u32,
        frame: &Frame,
        paper: Option<&Frame>,
    ) -> Result<(), String> {
        self.present_page(view, left, top, frame, PageLayer::Color(paper))
    }
    pub fn present_original_region(
        &mut self, view: &View, left: u32, top: u32, frame: &Frame,
    ) -> Result<(), String> {
        self.present_page(view, left, top, frame, PageLayer::Original)
    }
    fn present_page(
        &mut self, view: &View, left: u32, top: u32, frame: &Frame, layer: PageLayer<'_>,
    ) -> Result<(), String> {
        if frame.width == 0
            || frame.height == 0
            || left.saturating_add(frame.width) > view.width
            || top.saturating_add(frame.height) > view.height
            || frame.rgb.len() != frame.width as usize * frame.height as usize * 3
        {
            return Err("着色画像と表示範囲のサイズが一致しません".into());
        }
        if self.view().as_ref() != Some(view) {
            self.hide();
            return Err("対象画面が変わりました".into());
        }
        self.clear_reference_shape()?;
        // Never show the whole window before its new content is painted: a
        // cleared shape exposed the unpainted area outside the old patches as
        // black for a moment (or for good if a step failed) on every page.
        let initial_opacity = match layer {
            PageLayer::Color(paper) => {
                self.set_opacity(0)?;
                self.clear_original_shape()?;
                let alpha = strength_alpha(self.strength());
                self.surface.load_color(frame, paper.filter(|_| self.menu.motion_enabled), alpha);
                0
            }
            PageLayer::Original => {
                // Straight to the new (empty) shape; no full-window moment.
                self.surface.load_color(frame, None, 255);
                self.surface.original_only = true;
                self.update_original_shape()?;
                255
            }
        };
        unsafe {
            // The foreground check above prevents drawing atop an unrelated app.
            self.set_opacity(initial_opacity)?;
            if !is_front(view.hwnd) {
                self.hide();
                return Err("対象画面が変わりました".into());
            }
            let caller_mode = self.only_exe.is_some();
            if SetWindowPos(
                self.overlay,
                HWND_TOPMOST,
                view.x + left as i32,
                view.y + top as i32,
                frame.width as i32,
                frame.height as i32,
                // The caller's mode places it in the z-order below (place_above).
                0x0010 | 0x0040 | 0x0200 | if caller_mode { 0x0004 } else { 0 },
            ) == 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            if caller_mode {
                self.place_above(view.hwnd);
            }
            InvalidateRect(self.overlay, null(), 0);
            UpdateWindow(self.overlay);
        }
        self.color_owner = view.hwnd;
        Ok(())
    }
    pub fn set_opacity(&self, alpha: u8) -> Result<(), String> {
        if unsafe { SetLayeredWindowAttributes(self.overlay, 0, alpha, 2) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }
    /// The caller's mode: the overlay directly above the followed window, not
    /// topmost, so windows moved over the reader also cover the overlay.
    fn place_above(&self, target: Handle) {
        unsafe {
            let mut after = GetWindow(target, 3); // GW_HWNDPREV
            if after == self.overlay {
                after = GetWindow(after, 3);
            }
            let flags = 0x0010 | 0x0003 | 0x0200; // NOACTIVATE | NOSIZE | NOMOVE | NOOWNERZORDER
            SetWindowPos(self.overlay, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            SetWindowPos(self.overlay, after, 0, 0, 0, 0, flags); // 0 is HWND_TOP
        }
    }
    pub fn keep_above(&self, view: &View) {
        unsafe {
            if IsWindowVisible(self.overlay) == 0 || !is_front(view.hwnd) {
                return;
            }
            if self.only_exe.is_some() {
                if GetWindow(view.hwnd, 3) != self.overlay {
                    self.place_above(view.hwnd);
                }
                return;
            }
            let mut prev = GetWindow(view.hwnd, 3); // GW_HWNDPREV
            for _ in 0..256 {
                if prev == 0 { break; }
                if prev == self.overlay {
                    return;
                }
                prev = GetWindow(prev, 3);
            }
            SetWindowPos(
                self.overlay,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                0x0200 | 0x0010 | 0x0003,
            );
        }
    }
    pub fn hide(&mut self) {
        unsafe {
            ShowWindow(self.overlay, 0);
        }
        let _ = self.clear_original_shape();
        self.surface.motion = Default::default();
        self.surface.gauge = None;
        self.color_owner = 0;
        self.surface.precomposed = false;
    }
}
impl Drop for Platform {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(2, &mut self.icon());
            UnregisterHotKey(self.tray, TOGGLE as i32);
            UnregisterHotKey(self.tray, GENERIC as i32);
            SetWindowLongPtrW(self.overlay, GWLP_USERDATA, 0);
            DestroyWindow(self.overlay);
            SetWindowLongPtrW(self.tray, GWLP_USERDATA, 0);
            DestroyWindow(self.tray);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_paint_distinguishes_unchanged_blank_and_unavailable_pages() {
        let mut bitmap = unsafe { CaptureBitmap::new(0, 4, 4) }.unwrap();
        bitmap.prepare_paint();
        assert!(bitmap.painted_frame(false).is_err());
        for shade in [0, 255] {
            bitmap.prepare_paint();
            unsafe { std::ptr::write_bytes(bitmap.bits, shade, 64) };
            let frame = bitmap.painted_frame(false).unwrap().unwrap();
            assert_eq!(frame.rgb, vec![shade; 48]);
            assert!(bitmap.painted_frame(false).unwrap().is_none());
            assert!(bitmap.painted_frame(true).unwrap().is_some());
        }
        bitmap.prepare_paint();
        assert!(bitmap.painted_frame(true).is_err());
    }

    #[test]
    fn motion_surface_contains_the_finished_color_and_original_ink() {
        let paper = Frame {
            width: 3,
            height: 1,
            rgb: vec![0, 0, 0, 255, 255, 255, 210, 180, 160],
        };
        let color = Frame {
            width: 3,
            height: 1,
            rgb: vec![0, 0, 0, 255, 255, 255, 30, 70, 200],
        };
        let mut surface = Surface::new();
        for (strength, expected) in [(45, [178, 130, 129]), (80, [192, 92, 66])] {
            surface.load_color(&color, Some(&paper), strength_alpha(strength));
            assert!(surface.precomposed);
            // At full window opacity the resting ink can change from black to
            // the complete neighboring white pixel without leaving a ghost.
            assert_eq!(&surface.bgra[..8], &[0, 0, 0, 255, 255, 255, 255, 255]);
            assert_eq!(&surface.bgra[8..11], &expected);
        }
        assert_eq!(paper.rgb, [0, 0, 0, 255, 255, 255, 210, 180, 160]);
        assert_eq!(color.rgb, [0, 0, 0, 255, 255, 255, 30, 70, 200]);
        let wrong_shape = Frame {
            width: 1,
            height: 3,
            rgb: paper.rgb.clone(),
        };
        let truncated = Frame {
            width: 3,
            height: 1,
            rgb: vec![0; 6],
        };
        for (input, strength) in [
            (None, 45),
            (Some(&wrong_shape), 80),
            (Some(&truncated), 80),
            (Some(&paper), 100),
        ] {
            surface.load_color(&color, input, strength_alpha(strength));
            assert!(!surface.precomposed);
            assert_eq!(&surface.bgra[8..12], &[200, 70, 30, 255]);
        }
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetMenuState(menu: Handle, id: u32, flags: u32) -> u32;
        fn GetMenuItemCount(menu: Handle) -> i32;
        fn GetSubMenu(menu: Handle, pos: i32) -> Handle;
        fn GetMenuItemID(menu: Handle, pos: i32) -> u32;
    }

    #[test]
    fn menu_shows_current_settings_independently() {
        for state in 0..128 {
            let menu = tray_menu(&TrayState {
                has_motion: true,
                can_clear_title: state & 1 != 0,
                installing: None,
                strength: 45,
                has_sana: true,
                sana: Default::default(),
                fade: FadeTime::Standard,
                model: Model::ColorUnet,
                has_int8: true,
                has_light: true,
                web: true,
                motion_enabled: state & 4 != 0,
                motion_repeat: state & 8 != 0,
                motion_pace: 1,
                motion_size: crate::panel_motion::DEFAULT_SIZE,
                head_bob_aggressive: state & 16 != 0,
                shaft_bob_aggressive: state & 32 != 0,
                hip_bob_aggressive: state & 64 != 0,
                overlay: 0,
                flags: state,
                devices: vec![crate::gpu::Choice {
                    key: "gpu1".into(),
                    name: "GPU".into(),
                }],
                selected: 0,
                status: String::new(),
            });
            assert_ne!(menu, 0);
            assert_eq!(unsafe { GetMenuItemID(menu, 0) }, TOGGLE as u32);
            assert_eq!(unsafe { GetMenuItemID(menu, 1) }, MOTION as u32);
            let data = unsafe { GetSubMenu(menu, GetMenuItemCount(menu) - 2) };
            assert_ne!(data, 0);
            let clear = unsafe { GetSubMenu(data, 0) };
            assert_eq!(unsafe { GetMenuItemCount(clear) }, 2);
            assert_eq!(unsafe { GetMenuItemID(clear, 0) }, CLEAR_TITLE_CACHE as u32);
            assert_eq!(unsafe { GetMenuItemID(clear, 1) }, CLEAR_ALL_CACHE as u32);
            let flags = unsafe { GetMenuState(clear, CLEAR_TITLE_CACHE as u32, 0) };
            assert_eq!(flags & 1 != 0, state & 1 == 0);
            assert_eq!(unsafe { GetMenuState(clear, CLEAR_ALL_CACHE as u32, 0) } & 1, 0);
            for (item, bit) in [
                (TOGGLE, COLOR_ENABLED),
                (GENERIC, TARGET_SELECTED),
                (MOTION, 4),
                (MOTION_REPEAT, 8),
                (HEAD_BOB, 16),
                (SHAFT_BOB, 32),
                (HIP_BOB, 64),
                (QUIT, 0),
            ] {
                let flags = unsafe { GetMenuState(menu, item as u32, 0) };
                assert_ne!(flags, u32::MAX);
                assert_eq!(flags & MF_CHECKED != 0, state & bit != 0);
            }
            unsafe {
                DestroyMenu(menu);
            }
        }
    }
    #[test]
    fn viewers_follow_known_programs_and_the_users_choices() {
        let choices = vec!["+myviewer.exe".to_string(), "-honeyview.exe".to_string()];
        assert!(viewer_followed(&[], "mangameeya.exe"));
        assert!(!viewer_followed(&[], "notepad.exe"));
        assert!(viewer_followed(&choices, "myviewer.exe"));
        assert!(!viewer_followed(&choices, "honeyview.exe"));
        assert!(!viewer_followed(&choices, ""));
        assert!(viewer_turned_off(&choices, "honeyview.exe"));
        assert!(!viewer_turned_off(&choices, "photoshop.exe"));
    }

    #[test]
    fn native_menu_checks_only_the_selected_device() {
        let keys = ["auto", "cpu", "first-gpu", "second-gpu"];
        let mut state = TrayState {
            has_motion: true,
            can_clear_title: false,
            installing: None,
            strength: 80,
            has_sana: true,
            sana: Default::default(),
            fade: FadeTime::Standard,
            model: Model::Int8,
            has_int8: true,
            has_light: true,
            web: true,
            motion_enabled: false,
            motion_repeat: true,
            motion_pace: 2,
            motion_size: crate::panel_motion::DEFAULT_SIZE,
            head_bob_aggressive: false,
            shaft_bob_aggressive: false,
            hip_bob_aggressive: false,
            overlay: 0,
            flags: COLOR_ENABLED,
            devices: keys
                .iter()
                .map(|k| crate::gpu::Choice {
                    key: k.to_string(),
                    name: k.to_string(),
                })
                .collect(),
            selected: 0,
            status: "待機".into(),
        };
        for i in 0..keys.len() {
            state.selected = i;
            state.fade = FadeTime::ALL[i % FadeTime::ALL.len()];
            let menu = tray_menu(&state);
            let sub = unsafe { GetSubMenu(menu, 6) };
            assert_ne!(sub, 0);
            let fades = unsafe { GetSubMenu(menu, 8) };
            assert_ne!(fades, 0);
            for (j, fade) in FadeTime::ALL.into_iter().enumerate() {
                let flags = unsafe { GetMenuState(fades, (FADE_FIRST + j) as u32, 0) };
                assert_ne!(flags, u32::MAX);
                assert_eq!(flags & MF_CHECKED != 0, fade == state.fade);
            }
            let models = unsafe { GetSubMenu(menu, 7) };
            let strengths = unsafe { GetSubMenu(menu, 9) };
            for (j, v) in crate::app::STRENGTHS.iter().enumerate() {
                let flags = unsafe { GetMenuState(strengths, (STRENGTH_FIRST + j) as u32, 0) };
                assert_ne!(flags, u32::MAX);
                assert_eq!(flags & MF_CHECKED != 0, *v == state.strength);
            }
            let sana = unsafe { GetSubMenu(models, 2) };
            assert_ne!(sana, 0);
            for (field, (_, opts)) in crate::engine::sana::FIELDS.iter().enumerate() {
                let sub = unsafe { GetSubMenu(sana, (field + 2) as i32) };
                for id in 0..opts.len() {
                    let flags = unsafe {
                        GetMenuState(sub, (SANA_FIRST + field * OPTION_STRIDE + id) as u32, 0)
                    };
                    assert_ne!(flags, u32::MAX);
                    assert_eq!(
                        flags & MF_CHECKED != 0,
                        id == usize::from(state.sana.0[field])
                    );
                }
            }
            for (j, m) in Model::ALL.iter().enumerate() {
                let flags = unsafe {
                    GetMenuState(
                        if *m == Model::Sana { sana } else { models },
                        (MODEL_FIRST + j) as u32,
                        0,
                    )
                };
                assert_ne!(flags, u32::MAX);
                assert_eq!(flags & MF_CHECKED != 0, *m == state.model);
            }
            for j in 0..keys.len() {
                let flags = unsafe { GetMenuState(sub, (DEVICE_FIRST + j) as u32, 0) };
                assert_ne!(flags, u32::MAX);
                assert_eq!(flags & MF_CHECKED != 0, i == j);
            }
            unsafe {
                DestroyMenu(menu);
            }
        }
    }
}
