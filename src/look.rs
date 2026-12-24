//! How the settings window looks: colors taken from the app's icon, the tabs, and the
//! few controls drawn by hand. With Windows' high contrast on, nothing here applies.
type Handle = isize;
type Bool = i32;
type Lresult = isize;
type SubclassProc = unsafe extern "system" fn(Handle, u32, usize, isize, usize, usize) -> Lresult;

/// 0xRRGGBB as a COLORREF (0x00BBGGRR).
const fn rgb(c: u32) -> u32 {
    (c & 0xff) << 16 | c & 0xff00 | c >> 16
}
// The icon's own colors.
const NAVY: u32 = rgb(0x263441);
const CREAM: u32 = rgb(0xFFF7E6);
const TEAL: u32 = rgb(0x84BCB5);
const ORANGE: u32 = rgb(0xF0B675);
const SKY: u32 = rgb(0xA6BCD3);
// Made from them, or for text on white.
const BAND: u32 = rgb(0xE8EEF5);
const NOTE: u32 = rgb(0x566573);
const RED: u32 = rgb(0xB3362B);
const OFF: u32 = rgb(0xE6E9EC);
const OFF_TEXT: u32 = rgb(0x858F98);
const WHITE: u32 = 0x00FF_FFFF;

/// Control ids of the parts of a heading, and of explanations.
pub const ID_HEAD: usize = 0x7001;
pub const ID_BAR: usize = 0x7002;
pub const ID_NOTE: usize = 0x7003;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct PaintStruct {
    dc: Handle,
    erase: Bool,
    rect: Rect,
    reserved: [u8; 40],
}
#[repr(C)]
struct TabItem {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    text_max: i32,
    image: i32,
    param: isize,
}
#[repr(C)]
struct CustomDraw {
    from: Handle,
    id: usize,
    code: u32,
    /// The notice's head ends on 8 bytes.
    pad: u32,
    stage: u32,
    dc: Handle,
    rect: Rect,
    item: usize,
    state: u32,
    param: isize,
}
#[repr(C)]
struct HighContrast {
    size: u32,
    flags: u32,
    scheme: *mut u16,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SendMessageW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, ini: u32) -> Bool;
    fn GetSysColorBrush(index: i32) -> Handle;
    fn GetSysColor(index: i32) -> u32;
    fn GetClientRect(hwnd: Handle, rect: *mut Rect) -> Bool;
    fn GetDlgCtrlID(hwnd: Handle) -> i32;
    fn GetWindowTextW(hwnd: Handle, text: *mut u16, max: i32) -> i32;
    fn GetFocus() -> Handle;
    fn IsWindowEnabled(hwnd: Handle) -> Bool;
    fn BeginPaint(hwnd: Handle, paint: *mut PaintStruct) -> Handle;
    fn EndPaint(hwnd: Handle, paint: *const PaintStruct) -> Bool;
    fn InvalidateRect(hwnd: Handle, rect: *const Rect, erase: Bool) -> Bool;
    fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32;
    fn DrawTextW(dc: Handle, text: *const u16, length: i32, rect: *mut Rect, format: u32) -> i32;
    fn DrawFocusRect(dc: Handle, rect: *const Rect) -> Bool;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn SetTextColor(dc: Handle, color: u32) -> u32;
    fn GetStockObject(index: i32) -> Handle;
    fn SetDCBrushColor(dc: Handle, color: u32) -> u32;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn RoundRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32, w: i32, h: i32) -> Bool;
}
#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(hwnd: Handle, proc_: SubclassProc, id: usize, data: usize) -> Bool;
    fn DefSubclassProc(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
}
#[link(name = "uxtheme")]
unsafe extern "system" {
    fn SetWindowTheme(hwnd: Handle, app: *const u16, ids: *const u16) -> i32;
}

/// High contrast is on: Windows' own colors are left alone.
fn plain() -> bool {
    let mut h = HighContrast { size: std::mem::size_of::<HighContrast>() as u32, flags: 0, scheme: std::ptr::null_mut() };
    unsafe { SystemParametersInfoW(0x42, h.size, (&mut h as *mut HighContrast).cast(), 0) != 0 && h.flags & 1 != 0 }
}

/// The device context's own brush in this color: nothing to delete.
unsafe fn brush(dc: Handle, color: u32) -> Handle {
    unsafe {
        SetDCBrushColor(dc, color);
        GetStockObject(18) // DC_BRUSH
    }
}
unsafe fn fill(dc: Handle, rect: Rect, color: u32) {
    unsafe { FillRect(dc, &rect, brush(dc, color)); }
}
unsafe fn round(dc: Handle, r: Rect, corner: i32, color: u32) {
    unsafe {
        let brush = SelectObject(dc, brush(dc, color));
        let pen = SelectObject(dc, GetStockObject(8)); // NULL_PEN
        RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, corner, corner);
        SelectObject(dc, pen);
        SelectObject(dc, brush);
    }
}

/// How a text control looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Text,
    /// An explanation: quieter than what can be set.
    Note,
    Warn,
    /// A heading and the mark before it.
    Band,
    Bar,
    /// On the dark strip at the top.
    Top,
    TopNote,
    TopWarn,
}

/// The tone of the ids above; None: the window's own controls.
pub fn part(id: usize) -> Option<Tone> {
    match id {
        ID_HEAD => Some(Tone::Band),
        ID_BAR => Some(Tone::Bar),
        ID_NOTE => Some(Tone::Note),
        _ => None,
    }
}
pub fn id_of(control: Handle) -> usize {
    unsafe { GetDlgCtrlID(control) as usize }
}

/// The answer to WM_CTLCOLORSTATIC / BTN.
pub fn text_color(dc: Handle, tone: Tone) -> Handle {
    unsafe {
        SetBkMode(dc, 1); // TRANSPARENT
        if plain() {
            SetTextColor(dc, GetSysColor(8)); // COLOR_WINDOWTEXT
            return GetSysColorBrush(5); // COLOR_WINDOW
        }
        let (text, back) = match tone {
            Tone::Text => (NAVY, WHITE),
            Tone::Note => (NOTE, WHITE),
            Tone::Warn => (RED, WHITE),
            Tone::Band => (NAVY, BAND),
            Tone::Bar => (NAVY, TEAL),
            Tone::Top => (CREAM, NAVY),
            Tone::TopNote => (SKY, NAVY),
            Tone::TopWarn => (ORANGE, NAVY),
        };
        SetTextColor(dc, text);
        brush(dc, back)
    }
}

/// WM_ERASEBKGND: the dark strip down to `top`, white below. False: not drawn.
pub fn erase(hwnd: Handle, dc: Handle, top: i32) -> bool {
    if plain() {
        return false;
    }
    let mut r = Rect::default();
    unsafe {
        GetClientRect(hwnd, &mut r);
        fill(dc, Rect { bottom: top, ..r }, NAVY);
        fill(dc, Rect { top, ..r }, WHITE);
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tabs {
    /// The window's tabs, on the dark strip.
    Main = 1,
    /// Two halves of one tab, like a switch.
    Halves = 2,
}

/// Draws a tab control in the app's colors from now on, once its tabs are in it.
/// Returns how high its row of tabs is (pixels).
pub fn tabs(hwnd: Handle, kind: Tabs, bold: Handle) -> i32 {
    let mut r = Rect::default();
    unsafe {
        SendMessageW(hwnd, 0x130A, 0, (&mut r as *mut Rect) as isize); // TCM_GETITEMRECT
        if !plain() {
            SetWindowSubclass(hwnd, tabs_proc, kind as usize, bold as usize);
        }
    }
    r.bottom
}

unsafe extern "system" fn tabs_proc(hwnd: Handle, msg: u32, wp: usize, lp: isize, kind: usize, bold: usize) -> Lresult {
    unsafe {
        match msg {
            0x000F => {
                // WM_PAINT
                let mut ps = PaintStruct { dc: 0, erase: 0, rect: Rect::default(), reserved: [0; 40] };
                let dc = BeginPaint(hwnd, &mut ps);
                draw_tabs(hwnd, dc, kind, bold as Handle);
                EndPaint(hwnd, &ps);
                0
            }
            0x0318 => {
                // WM_PRINTCLIENT
                draw_tabs(hwnd, wp as Handle, kind, bold as Handle);
                0
            }
            0x0014 => 1, // WM_ERASEBKGND: all of it is drawn above
            _ => {
                let r = DefSubclassProc(hwnd, msg, wp, lp);
                // TCM_SETCURSEL, WM_SETFOCUS, WM_KILLFOCUS
                if matches!(msg, 0x130C | 0x0007 | 0x0008) {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                r
            }
        }
    }
}

unsafe fn draw_tabs(hwnd: Handle, dc: Handle, kind: usize, bold: Handle) {
    unsafe {
        let mut all = Rect::default();
        GetClientRect(hwnd, &mut all);
        let count = SendMessageW(hwnd, 0x1304, 0, 0).max(0) as usize; // TCM_GETITEMCOUNT
        let chosen = SendMessageW(hwnd, 0x130B, 0, 0); // TCM_GETCURSEL
        let place = |i: usize| {
            let mut r = Rect::default();
            SendMessageW(hwnd, 0x130A, i, (&mut r as *mut Rect) as isize);
            r
        };
        let row = place(0).bottom;
        let main = kind == Tabs::Main as usize;
        // Nothing is painted twice: it would flicker while the tab scrolls.
        fill(dc, Rect { top: if main { row } else { 0 }, ..all }, WHITE);
        if main {
            fill(dc, Rect { bottom: row, ..all }, NAVY);
        }
        SetBkMode(dc, 1);
        let font = SendMessageW(hwnd, 0x0031, 0, 0); // WM_GETFONT
        let before = SelectObject(dc, font);
        for i in 0..count {
            let on = i as isize == chosen;
            let mut r = place(i);
            if main {
                r.top = 0;
                if on {
                    fill(dc, r, WHITE);
                    fill(dc, Rect { bottom: (row / 7).max(2), ..r }, ORANGE);
                }
            } else {
                fill(dc, r, if on { TEAL } else { BAND });
            }
            let mut text = [0u16; 64];
            let mut item = TabItem { mask: 1, state: 0, state_mask: 0, text: text.as_mut_ptr(), text_max: 64, image: 0, param: 0 };
            SendMessageW(hwnd, 0x133C, i, (&mut item as *mut TabItem) as isize); // TCM_GETITEMW
            SelectObject(dc, if on { bold } else { font });
            SetTextColor(dc, if main && !on { CREAM } else { NAVY });
            let mut inside = Rect { top: r.top + if main { row / 9 } else { 0 }, ..r };
            DrawTextW(dc, item.text, -1, &mut inside, 0x1 | 0x4 | 0x20 | 0x800); // CENTER | VCENTER | SINGLELINE | NOPREFIX
            // UISF_HIDEFOCUS: only once the keyboard is used.
            if on && GetFocus() == hwnd && SendMessageW(hwnd, 0x0129, 0, 0) & 1 == 0 {
                DrawFocusRect(dc, &Rect { left: r.left + 3, top: r.top + 3, right: r.right - 3, bottom: r.bottom - 3 });
            }
        }
        SelectObject(dc, before);
    }
}

/// A progress bar in the app's color.
pub fn progress(hwnd: Handle) {
    if plain() {
        return;
    }
    let none = [0u16];
    unsafe {
        SetWindowTheme(hwnd, none.as_ptr(), none.as_ptr()); // a themed bar ignores its color
        SendMessageW(hwnd, 0x0409, 0, TEAL as isize); // PBM_SETBARCOLOR
        SendMessageW(hwnd, 0x2001, 0, BAND as isize); // PBM_SETBKCOLOR
    }
}

/// The controls drawn by hand.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Plain,
    /// What a page is for: one button in the accent color.
    Main,
    /// The same on the dark strip.
    MainOnTop,
    /// Cannot be taken back.
    Danger,
    Slider,
}

/// Answers NM_CUSTOMDRAW of buttons and sliders; None: another notice.
///
/// # Safety
/// `lp` is WM_NOTIFY's.
pub unsafe fn custom_draw(lp: isize, role: impl Fn(usize) -> Role) -> Option<Lresult> {
    unsafe {
        let d = lp as *const CustomDraw;
        // Other notices are shorter: only their head is read.
        if d.is_null() || std::ptr::addr_of!((*d).code).read() != (-12i32) as u32 {
            return None;
        }
        let d = &*d;
        let role = role(d.id);
        if role == Role::Plain || plain() {
            return Some(0);
        }
        let on = IsWindowEnabled(d.from) != 0;
        if role == Role::Slider {
            return Some(match (d.stage, d.item) {
                (0x1, _) => 0x20, // CDDS_PREPAINT: its parts too, please
                (0x10001, 3) => {
                    fill(d.dc, d.rect, if on { SKY } else { OFF }); // TBCD_CHANNEL
                    4
                }
                (0x10001, 2) => {
                    let w = d.rect.right - d.rect.left;
                    round(d.dc, d.rect, w / 2, if on { NAVY } else { OFF_TEXT }); // TBCD_THUMB
                    4
                }
                _ => 0,
            });
        }
        if d.stage != 0x1 {
            return Some(0);
        }
        let (mut face, ink) = match role {
            _ if !on => (OFF, OFF_TEXT),
            Role::Danger => (RED, WHITE),
            _ => (ORANGE, NAVY),
        };
        if on && d.state & 0x1 != 0 {
            face = mix(face, NAVY, 25); // held down
        } else if on && d.state & 0x40 != 0 {
            face = mix(face, WHITE, 25); // under the pointer
        }
        let mut r = d.rect;
        fill(d.dc, r, if role == Role::MainOnTop { NAVY } else { WHITE });
        round(d.dc, r, (r.bottom - r.top) / 4, face);
        let mut text = [0u16; 128];
        GetWindowTextW(d.from, text.as_mut_ptr(), 128);
        let before = SelectObject(d.dc, SendMessageW(d.from, 0x0031, 0, 0));
        SetBkMode(d.dc, 1);
        SetTextColor(d.dc, ink);
        DrawTextW(d.dc, text.as_ptr(), -1, &mut r, 0x1 | 0x4 | 0x20); // "&&" is a "&"
        if d.state & 0x10 != 0 && SendMessageW(d.from, 0x0129, 0, 0) & 1 == 0 {
            DrawFocusRect(d.dc, &Rect { left: r.left + 3, top: r.top + 3, right: r.right - 3, bottom: r.bottom - 3 });
        }
        SelectObject(d.dc, before);
        Some(4) // CDRF_SKIPDEFAULT
    }
}

/// `percent` of `b` in `a`.
fn mix(a: u32, b: u32, percent: u32) -> u32 {
    [0, 8, 16].iter().map(|s| ((a >> s & 0xff) * (100 - percent) + (b >> s & 0xff) * percent) / 100 << s).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG's contrast of two COLORREFs.
    fn contrast(a: u32, b: u32) -> f64 {
        let light = |c: u32| {
            [(0, 0.2126), (8, 0.7152), (16, 0.0722)].iter().map(|(s, part)| {
                let v = f64::from(c >> s & 0xff) / 255.;
                part * if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            }).sum::<f64>() + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn texts_are_readable_on_their_colors() {
        for (text, back) in [(NAVY, WHITE), (NOTE, WHITE), (RED, WHITE), (NAVY, BAND), (NAVY, TEAL), (NAVY, ORANGE), (CREAM, NAVY), (SKY, NAVY), (ORANGE, NAVY)] {
            assert!(contrast(text, back) >= 4.5, "{text:06x} on {back:06x}: {:.1}", contrast(text, back));
        }
        assert_eq!(rgb(0x123456), 0x563412);
        assert_eq!(mix(0x0000_0000, 0x00FF_FF64, 50), 0x007F_7F32);
    }
}