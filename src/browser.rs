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
/// Height of a usual title bar drawn by the program itself, in this window's pixels.
pub fn usual_bar(hwnd: isize) -> u32 {
    32 * unsafe { GetDpiForWindow(hwnd) }.max(96) / 96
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
    let (local, illustration) = if v.kind.is_browser() {
        shown(&clipped, motion)
    } else {
        (layout::paper(&clipped, v.kind == ReaderKind::NeeView), false)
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
        illustration,
    )
}
/// What a browser page is there for: the larger of its white sheet and its colour
/// picture, and whether it is the picture.
fn shown(f: &Frame, motion: bool) -> (Area, bool) {
    let size = |a: &Area| u64::from(a.w) * u64::from(a.h);
    let sheet = layout::embedded_paper(f);
    let picture = if motion { crate::illustration::locate(f) } else { None };
    match picture {
        Some(a) if sheet.is_none_or(|s| size(&s) < size(&a)) => (a, true),
        _ => (sheet.unwrap_or_else(|| layout::paper(f, false)), false),
    }
}
pub fn cache_scope(title: &str) -> String {
    let mut hasher = DefaultHasher::new();
    title.hash(&mut hasher);
    format!("web:{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_page_is_there_for_its_largest_sheet_or_picture() {
        let paint = |f: &mut Frame, a: Area, color: &dyn Fn(u32, u32) -> [u8; 3]| {
            for y in 0..a.h {
                for x in 0..a.w {
                    let i = 3 * ((a.y + y) * f.width + a.x + x) as usize;
                    f.rgb[i..i + 3].copy_from_slice(&color(x, y));
                }
            }
        };
        // Text in white boxes of a picture looks like paper, a colour picture below a comic does not.
        let comic = |x: u32, y: u32| -> [u8; 3] { if x % 47 / 3 == 7 || y % 95 / 3 == 12 { [25; 3] } else { [246; 3] } };
        let art = |x: u32, y: u32| -> [u8; 3] { match (x / 50 + y / 70) % 4 {
            0 => [84, 184, 40 + (y % 200) as u8],
            1 => [240, 146, 112],
            2 => [250; 3],
            _ => [70, 40, 150],
        } };
        let large = Area { x: 40, y: 60, w: 420, h: 560 };
        let small = Area { x: 60, y: 680, w: 380, h: 290 };
        let empty = |_: u32, _: u32| -> [u8; 3] { [12, 14, 16] };
        for (top, below, picture) in [(&comic as &dyn Fn(u32, u32) -> [u8; 3], &art as &dyn Fn(u32, u32) -> [u8; 3], false), (&art, &empty, true)] {
            let mut f = Frame { width: 500, height: 1000, rgb: [38, 27, 12].repeat(500 * 1000) };
            paint(&mut f, large, top);
            paint(&mut f, small, below);
            assert_eq!(shown(&f, true), (large, picture));
        }
    }
}
