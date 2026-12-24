//! How the settings window looks: colors taken from the app's icon, the tabs, and the
//! few controls drawn by hand, light or dark as Windows shows apps. With Windows' high
//! contrast on, nothing here applies.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
const WHITE: u32 = 0x00FF_FFFF;

/// The colors that depend on Windows' light or dark mode. The strip at the top, the
/// inner switch and the main buttons are the same in both.
struct Colors {
    back: u32,
    text: u32,
    note: u32,
    warn: u32,
    band: u32,
    /// Behind a danger button's white text.
    danger: u32,
    /// A main button that cannot be pressed.
    off: u32,
    off_text: u32,
    slot: u32,
    thumb: u32,
    /// Fields and plain buttons, and the line around them: drawn in dark mode only.
    field: u32,
    edge: u32,
}
const LIGHT: Colors = Colors {
    back: WHITE,
    text: NAVY,
    note: rgb(0x566573),
    warn: rgb(0xB3362B),
    band: rgb(0xE8EEF5),
    danger: rgb(0xB3362B),
    off: rgb(0xE6E9EC),
    off_text: rgb(0x858F98),
    slot: SKY,
    thumb: NAVY,
    field: WHITE,
    edge: SKY,
};
const DARK: Colors = Colors {
    back: rgb(0x192128),
    text: rgb(0xEDE8DC),
    note: rgb(0xA3B0BC),
    warn: rgb(0xFF9C8F),
    band: rgb(0x2D3C4A),
    danger: rgb(0xB3362B),
    off: rgb(0x262F37),
    off_text: rgb(0x74808B),
    slot: rgb(0x4B5D6D),
    thumb: TEAL,
    field: rgb(0x2B353E),
    edge: rgb(0x4B5D6D),
};
/// The settings window is dark now (follow).
static IS_DARK: AtomicBool = AtomicBool::new(false);
/// The user's choice (index in THEMES).
static THEME: AtomicUsize = AtomicUsize::new(0);
/// As kept in the settings: like Windows, light, dark.
pub const THEMES: [&str; 3] = ["", "light", "dark"];
pub fn set_theme(i: usize) {
    THEME.store(i, Ordering::Relaxed);
}
#[cfg(test)]
pub fn theme() -> usize {
    THEME.load(Ordering::Relaxed)
}
fn colors() -> &'static Colors {
    if IS_DARK.load(Ordering::Relaxed) { &DARK } else { &LIGHT }
}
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
/// COMBOBOXINFO
#[repr(C)]
struct ComboInfo {
    size: u32,
    rects: [Rect; 2],
    state: u32,
    combo: Handle,
    item: Handle,
    list: Handle,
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
    fn GetClassNameW(hwnd: Handle, name: *mut u16, max: i32) -> i32;
    fn GetWindowLongW(hwnd: Handle, index: i32) -> i32;
    fn GetComboBoxInfo(combo: Handle, info: *mut ComboInfo) -> Bool;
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
    fn SetBkColor(dc: Handle, color: u32) -> u32;
    fn CreatePen(style: i32, width: i32, color: u32) -> Handle;
    fn DeleteObject(object: Handle) -> Bool;
    fn MoveToEx(dc: Handle, x: i32, y: i32, before: *mut [i32; 2]) -> Bool;
    fn LineTo(dc: Handle, x: i32, y: i32) -> Bool;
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
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: Handle, attribute: u32, value: *const std::ffi::c_void, bytes: u32) -> i32;
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(key: Handle, sub: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: *mut std::ffi::c_void, size: *mut u32) -> i32;
}

/// High contrast is on: Windows' own colors are left alone.
fn plain() -> bool {
    let mut h = HighContrast { size: std::mem::size_of::<HighContrast>() as u32, flags: 0, scheme: std::ptr::null_mut() };
    unsafe { SystemParametersInfoW(0x42, h.size, (&mut h as *mut HighContrast).cast(), 0) != 0 && h.flags & 1 != 0 }
}

/// Takes over the choice of light or dark, or Windows' for apps. True when it changed.
pub fn follow() -> bool {
    let (key, name): (Vec<u16>, Vec<u16>) = (
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect(),
        "AppsUseLightTheme\0".encode_utf16().collect(),
    );
    let (mut light, mut size) = (1u32, 4u32);
    // HKEY_CURRENT_USER, RRF_RT_REG_DWORD; an older Windows without it is light.
    let found = unsafe { RegGetValueW(0x8000_0001u32 as i32 as isize, key.as_ptr(), name.as_ptr(), 0x10, std::ptr::null_mut(), (&mut light as *mut u32).cast(), &mut size) } == 0;
    let dark = match THEME.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => found && light == 0,
    };
    IS_DARK.swap(dark && !plain(), Ordering::Relaxed) != (dark && !plain())
}

/// The title bar in the same mode.
pub fn frame(hwnd: Handle) {
    let dark = Bool::from(IS_DARK.load(Ordering::Relaxed));
    unsafe { DwmSetWindowAttribute(hwnd, 20, (&dark as *const Bool).cast(), 4); } // DWMWA_USE_IMMERSIVE_DARK_MODE
}

/// Windows' own part of a control (arrows, borders, scroll bars) in the same mode.
/// Where a Windows has no such theme the control stays light, with dark text.
pub fn dress(hwnd: Handle) {
    let theme = |h: Handle, name: &str| {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let dark = IS_DARK.load(Ordering::Relaxed);
        unsafe { SetWindowTheme(h, if dark { name.as_ptr() } else { std::ptr::null() }, std::ptr::null()); }
    };
    match class_of(hwnd).as_str() {
        "ComboBox" => {
            theme(hwnd, "DarkMode_CFD");
            let mut info = ComboInfo { size: std::mem::size_of::<ComboInfo>() as u32, rects: [Rect::default(); 2], state: 0, combo: 0, item: 0, list: 0 };
            if unsafe { GetComboBoxInfo(hwnd, &mut info) } != 0 {
                theme(info.list, "DarkMode_Explorer");
            }
        }
        "Edit" => theme(hwnd, "DarkMode_CFD"),
        "ListBox" | "ScrollBar" | "tooltips_class32" => theme(hwnd, "DarkMode_Explorer"),
        "msctls_progress32" => progress(hwnd),
        // It keeps a picture of what is behind it until its theme is set again.
        "msctls_trackbar32" => unsafe { SetWindowTheme(hwnd, std::ptr::null(), std::ptr::null()); },
        _ => {}
    }
}
fn class_of(hwnd: Handle) -> String {
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), 32) };
    String::from_utf16_lossy(&name[..n.max(0) as usize])
}

/// The answer to WM_CTLCOLOREDIT / LISTBOX; None: Windows' own colors.
pub fn field_color(dc: Handle) -> Option<Handle> {
    if !IS_DARK.load(Ordering::Relaxed) {
        return None;
    }
    let c = colors();
    unsafe {
        SetTextColor(dc, c.text);
        SetBkColor(dc, c.field);
        Some(brush(dc, c.field))
    }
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
        let c = colors();
        let (text, back) = match tone {
            Tone::Text => (c.text, c.back),
            Tone::Note => (c.note, c.back),
            Tone::Warn => (c.warn, c.back),
            Tone::Band => (c.text, c.band),
            Tone::Bar => (NAVY, TEAL),
            Tone::Top => (CREAM, NAVY),
            Tone::TopNote => (SKY, NAVY),
            Tone::TopWarn => (ORANGE, NAVY),
        };
        SetTextColor(dc, text);
        brush(dc, back)
    }
}

/// WM_ERASEBKGND: the dark strip down to `top`, the page's color below. False: not drawn.
pub fn erase(hwnd: Handle, dc: Handle, top: i32) -> bool {
    if plain() {
        return false;
    }
    let mut r = Rect::default();
    unsafe {
        GetClientRect(hwnd, &mut r);
        fill(dc, Rect { bottom: top, ..r }, NAVY);
        fill(dc, Rect { top, ..r }, colors().back);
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
        let c = colors();
        fill(dc, Rect { top: if main { row } else { 0 }, ..all }, c.back);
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
                    fill(dc, r, c.back);
                    fill(dc, Rect { bottom: (row / 7).max(2), ..r }, ORANGE);
                }
            } else {
                fill(dc, r, if on { TEAL } else { c.band });
            }
            let mut text = [0u16; 64];
            let mut item = TabItem { mask: 1, state: 0, state_mask: 0, text: text.as_mut_ptr(), text_max: 64, image: 0, param: 0 };
            SendMessageW(hwnd, 0x133C, i, (&mut item as *mut TabItem) as isize); // TCM_GETITEMW
            SelectObject(dc, if on { bold } else { font });
            SetTextColor(dc, match (main, on) {
                (true, false) => CREAM,
                (false, true) => NAVY,
                _ => c.text,
            });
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
        SendMessageW(hwnd, 0x2001, 0, colors().band as isize); // PBM_SETBKCOLOR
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
        if plain() {
            return Some(0);
        }
        let on = IsWindowEnabled(d.from) != 0;
        let c = colors();
        if role == Role::Plain {
            // Windows draws these itself, but not dark.
            if !IS_DARK.load(Ordering::Relaxed) || class_of(d.from) != "Button" {
                return Some(0);
            }
            if d.stage != 0x1 {
                return Some(0);
            }
            draw_button(d, on);
            return Some(4);
        }        if role == Role::Slider {
            return Some(match (d.stage, d.item) {
                (0x1, _) => 0x20, // CDDS_PREPAINT: its parts too, please
                (0x10001, 3) => {
                    fill(d.dc, d.rect, if on { c.slot } else { c.off }); // TBCD_CHANNEL
                    4
                }
                (0x10001, 2) => {
                    let w = d.rect.right - d.rect.left;
                    round(d.dc, d.rect, w / 2, if on { c.thumb } else { c.off_text }); // TBCD_THUMB
                    4
                }
                _ => 0,
            });
        }
        if d.stage != 0x1 {
            return Some(0);
        }
        let (mut face, ink) = match role {
            _ if !on => (c.off, c.off_text),
            Role::Danger => (c.danger, WHITE),
            _ => (ORANGE, NAVY),
        };
        if on && d.state & 0x1 != 0 {
            face = mix(face, NAVY, 25); // held down
        } else if on && d.state & 0x40 != 0 {
            face = mix(face, WHITE, 25); // under the pointer
        }
        let mut r = d.rect;
        fill(d.dc, r, if role == Role::MainOnTop { NAVY } else { c.back });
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

/// A plain button or a check box in dark mode.
unsafe fn draw_button(d: &CustomDraw, on: bool) {
    unsafe {
        let c = colors();
        let (r, high) = (d.rect, d.rect.bottom - d.rect.top);
        let (held, hot) = (on && d.state & 0x1 != 0, on && d.state & 0x40 != 0);
        let ink = if on { c.text } else { c.off_text };
        fill(d.dc, r, c.back);
        let frame = |r: Rect, corner: i32, edge: u32, face: u32| {
            round(d.dc, r, corner, edge);
            round(d.dc, Rect { left: r.left + 1, top: r.top + 1, right: r.right - 1, bottom: r.bottom - 1 }, corner, face);
        };
        let face = if held { c.back } else if hot { mix(c.field, WHITE, 10) } else { c.field };
        let mut text = [0u16; 128];
        GetWindowTextW(d.from, text.as_mut_ptr(), 128);
        let before = SelectObject(d.dc, SendMessageW(d.from, 0x0031, 0, 0));
        SetBkMode(d.dc, 1);
        SetTextColor(d.dc, ink);
        let mut inside = r;
        // BS_AUTOCHECKBOX
        if GetWindowLongW(d.from, -16) & 0xF == 3 {
            let side = high * 13 / 22;
            let top = r.top + (high - side) / 2;
            let square = Rect { left: r.left, top, right: r.left + side, bottom: top + side };
            let checked = SendMessageW(d.from, 0x00F0, 0, 0) == 1; // BM_GETCHECK
            if checked {
                round(d.dc, square, side / 3, if on { TEAL } else { c.off_text });
                let pen = CreatePen(0, (side / 7).max(2), if on { NAVY } else { c.back });
                let old = SelectObject(d.dc, pen);
                let at = |x: i32, y: i32| (square.left + side * x / 100, square.top + side * y / 100);
                let (a, b, e) = (at(24, 52), at(43, 72), at(78, 28));
                MoveToEx(d.dc, a.0, a.1, std::ptr::null_mut());
                LineTo(d.dc, b.0, b.1);
                LineTo(d.dc, e.0, e.1);
                SelectObject(d.dc, old);
                DeleteObject(pen);
            } else {
                frame(square, side / 3, if on { c.note } else { c.off_text }, face);
            }
            inside.left += side + side / 4;
            DrawTextW(d.dc, text.as_ptr(), -1, &mut inside, 0x4 | 0x20); // VCENTER | SINGLELINE
        } else {
            frame(r, high / 4, c.edge, if on { face } else { c.back });
            DrawTextW(d.dc, text.as_ptr(), -1, &mut inside, 0x1 | 0x4 | 0x20);
        }
        if d.state & 0x10 != 0 && SendMessageW(d.from, 0x0129, 0, 0) & 1 == 0 {
            DrawFocusRect(d.dc, &Rect { left: r.left + 3, top: r.top + 3, right: r.right - 3, bottom: r.bottom - 3 });
        }
        SelectObject(d.dc, before);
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
        let pairs = [&LIGHT, &DARK].map(|c| [(c.text, c.back), (c.note, c.back), (c.warn, c.back), (c.text, c.band), (c.text, c.field), (WHITE, c.danger)]);
        for (text, back) in pairs.concat().into_iter().chain([(NAVY, TEAL), (NAVY, ORANGE), (CREAM, NAVY), (SKY, NAVY), (ORANGE, NAVY)]) {
            assert!(contrast(text, back) >= 4.5, "{text:06x} on {back:06x}: {:.1}", contrast(text, back));
        }
        assert_eq!(rgb(0x123456), 0x563412);
        assert_eq!(mix(0x0000_0000, 0x00FF_FF64, 50), 0x007F_7F32);
    }
}