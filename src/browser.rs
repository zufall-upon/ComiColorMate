use crate::{
    layout::{self, Area},
    window::{Frame, View},
};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReaderKind {
    Other,
    NeeView,
    Chrome,
    Edge,
    Firefox,
}
impl ReaderKind {
    pub fn from_exe(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "neeview.exe" => Self::NeeView,
            "chrome.exe" => Self::Chrome,
            "msedge.exe" => Self::Edge,
            "firefox.exe" => Self::Firefox,
            _ => Self::Other,
        }
    }
    pub fn is_browser(self) -> bool {
        matches!(self, Self::Chrome | Self::Edge | Self::Firefox)
    }
}

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

#[link(name = "user32")]
extern "system" {
    fn FindWindowExW(parent: isize, after: isize, class: *const u16, name: *const u16) -> isize;
    fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn GetDpiForWindow(hwnd: isize) -> u32;
    fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
}
pub fn viewport(v: &View) -> Area {
    if matches!(v.kind, ReaderKind::Chrome | ReaderKind::Edge) {
        let class: Vec<u16> = "Chrome_RenderWidgetHostHWND"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut child = 0;
        let mut largest = None;
        loop {
            child = unsafe { FindWindowExW(v.hwnd, child, class.as_ptr(), std::ptr::null()) };
            if child == 0 {
                break;
            }
            let mut r = Rect::default();
            if unsafe { IsWindowVisible(child) } == 0
                || unsafe { GetWindowRect(child, &mut r) } == 0
            {
                continue;
            }
            let x = (r.left - v.x).max(0);
            let y = (r.top - v.y).max(0);
            let w = (r.right - v.x).min(v.width as i32) - x;
            let h = (r.bottom - v.y).min(v.height as i32) - y;
            if w >= 120
                && h >= 120
                && largest.is_none_or(|a: Area| {
                    i64::from(w) * i64::from(h) > i64::from(a.w) * i64::from(a.h)
                })
            {
                largest = Some(Area {
                    x: x as u32,
                    y: y as u32,
                    w: w as u32,
                    h: h as u32,
                });
            }
        }
        if let Some(area) = largest {
            return area;
        }
    }
    let mut mi = MonitorInfo {
        size: std::mem::size_of::<MonitorInfo>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(MonitorFromWindow(v.hwnd, 2), &mut mi) } != 0;
    let r = mi.monitor;
    let fullscreen = ok
        && v.x <= r.left
        && v.y <= r.top
        && v.x + v.width as i32 >= r.right
        && v.y + v.height as i32 >= r.bottom;
    let dpi = unsafe { GetDpiForWindow(v.hwnd) }.max(96);
    let top = if fullscreen {
        0
    } else {
        (84 * dpi / 96).min(v.height / 3)
    };
    Area {
        x: 0,
        y: top,
        w: v.width,
        h: v.height - top,
    }
}
pub fn paper(v: &View, f: Frame, motion: bool) -> (Area, Frame, bool) {
    let viewport = if v.kind.is_browser() {
        viewport(v)
    } else {
        Area::full(&f)
    };
    let clipped = if viewport == Area::full(&f) {
        f
    } else {
        viewport.extract(&f)
    };
    let illustration = (motion && v.kind.is_browser()).then(|| crate::illustration::locate(&clipped)).flatten();
    let local = if let Some(area) = illustration {
        area
    } else if v.kind.is_browser() {
        layout::embedded_paper(&clipped).unwrap_or_else(|| layout::paper(&clipped, false))
    } else {
        layout::paper(&clipped, v.kind == ReaderKind::NeeView)
    };
    let page = if local == Area::full(&clipped) {
        clipped
    } else {
        local.extract(&clipped)
    };
    (
        Area {
            x: viewport.x + local.x,
            y: viewport.y + local.y,
            ..local
        },
        page,
        illustration.is_some(),
    )
}
pub fn cache_scope(title: &str) -> String {
    let mut hasher = DefaultHasher::new();
    title.hash(&mut hasher);
    format!("web:{:016x}", hasher.finish())
}
