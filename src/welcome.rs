//! The one small window a new user sees at the first start: the language, how much the
//! panels move, registering with NeeView, and how to stop or change things later.
//! Closing it changes nothing.
use crate::i18n::tr;
use crate::look::{self, Role, Tone};
use crate::settings_window::{push, Change};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

type Handle = isize;
type Bool = i32;
type Lresult = isize;

/// The coloring: off, or app::STRENGTHS in order.
pub const COLORS: [&str; 4] = ["color|オフ", "color|ふつう", "color|濃いめ", "color|いちばん濃い"];
/// How much the panels move: off, or the first sizes of the settings window.
pub const MOTIONS: [&str; 3] = ["motion|オフ", crate::settings_window::SIZE_NAMES[0], crate::settings_window::SIZE_NAMES[1]];

/// What was chosen: indices in COLORS and MOTIONS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub color: usize,
    pub motion: usize,
}

/// Setting "welcome": the window is still to be shown ("1") or was closed ("0").
pub const KEY: &str = "welcome";

/// Whether to show it. Only a fresh install gets the mark, so nobody who updates sees
/// it; quitting with the window open shows it once more at the next start.
pub fn due(fresh: bool, for_one_program: bool, saved: Option<&str>) -> bool {
    !for_one_program && (fresh || saved == Some("1"))
}

#[repr(C)]
struct WinClass {
    style: u32,
    proc_: Option<unsafe extern "system" fn(Handle, u32, usize, isize) -> Lresult>,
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
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WinClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
        parent: Handle, menu: Handle, instance: Handle, param: *mut std::ffi::c_void) -> Handle;
    fn DefWindowProcW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn DestroyWindow(hwnd: Handle) -> Bool;
    fn SendMessageW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn ShowWindow(hwnd: Handle, how: i32) -> Bool;
    fn SetForegroundWindow(hwnd: Handle) -> Bool;
    fn GetDlgItem(hwnd: Handle, id: i32) -> Handle;
    fn GetDpiForSystem() -> u32;
    fn GetSysColorBrush(index: i32) -> Handle;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn LoadIconW(instance: Handle, name: *const u16) -> Handle;
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: Bool, ex: u32) -> Bool;
    fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, ini: u32) -> Bool;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateFontW(height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32,
        strike: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> Handle;
    fn DeleteObject(object: Handle) -> Bool;
}

const W: i32 = 452;
const H: i32 = 448;
/// The dark strip at the top.
const STRIP: i32 = 58;
const ID_TITLE: usize = 10;
const ID_LEAD: usize = 11;
const ID_LANG: usize = 20;
const ID_MOTION: usize = 21;
const ID_NEEVIEW: usize = 22;
const ID_START: usize = 23;
const ID_COLOR: usize = 24;
const ID_TEXT: usize = 30;

static HWND: AtomicIsize = AtomicIsize::new(0);
static FONTS: [AtomicIsize; 2] = [AtomicIsize::new(0), AtomicIsize::new(0)];
/// Kept while the window is made again in another language.
static COLOR: AtomicUsize = AtomicUsize::new(1);
static MOTION: AtomicUsize = AtomicUsize::new(2);

pub fn hwnd() -> Handle {
    HWND.load(Ordering::Relaxed)
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
fn scale() -> f32 {
    #[cfg(test)]
    if let Some(s) = std::env::var("CCM_SHOT_SCALE").ok().and_then(|s| s.parse().ok()) {
        return s;
    }
    unsafe { GetDpiForSystem().max(96) as f32 / 96. }
}

/// Shows it. The language is an index in i18n::SETTINGS.
pub fn open(language: usize) {
    if hwnd() != 0 {
        return;
    }
    let s = scale();
    let px = |v: i32| (v as f32 * s) as i32;
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let name = wide("ComiColorMate.Welcome");
        let class = WinClass {
            style: 0,
            proc_: Some(proc_),
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: LoadIconW(instance, 101 as *const u16), // the application's
            cursor: LoadCursorW(0, 32512 as *const u16),
            brush: GetSysColorBrush(5),
            menu: std::ptr::null(),
            name: name.as_ptr(),
        };
        RegisterClassW(&class); // fails harmlessly when already registered
        // WS_CAPTION | WS_SYSMENU, with a button in the taskbar
        let (style, ex) = (0x00C0_0000 | 0x0008_0000, 0x0004_0000);
        let mut r = Rect { left: 0, top: 0, right: px(W), bottom: px(H) };
        AdjustWindowRectEx(&mut r, style, 0, ex);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut work = Rect::default();
        SystemParametersInfoW(0x30, 0, (&mut work as *mut Rect).cast(), 0);
        let (x, y) = ((work.left + work.right - w) / 2, (work.top + work.bottom - h) / 2);
        let title = wide("ComiColorMate");
        let window = CreateWindowExW(ex, name.as_ptr(), title.as_ptr(), style, x, y, w, h, 0, 0, instance, std::ptr::null_mut());
        if window == 0 {
            return;
        }
        HWND.store(window, Ordering::Relaxed);
        look::follow();
        look::frame(window);
        build(window, language, s);
        ShowWindow(window, 5);
        SetForegroundWindow(window);
    }
}
#[cfg(test)]
pub fn close() {
    unsafe { DestroyWindow(hwnd()) };
}
/// Again, in the language just chosen.
pub fn reopen(language: usize) {
    if hwnd() != 0 {
        unsafe { DestroyWindow(hwnd()) };
        open(language);
    }
}

fn build(window: Handle, language: usize, s: f32) {
    let px = |v: i32| (v as f32 * s) as i32;
    let face = wide("Yu Gothic UI");
    let font = |size: f32, weight: i32| unsafe { CreateFontW(-(size * s) as i32, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) };
    let (normal, bold) = (font(12., 400), font(15., 700));
    FONTS[0].store(normal, Ordering::Relaxed);
    FONTS[1].store(bold, Ordering::Relaxed);
    let create = |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize| unsafe {
        let style = if class == "STATIC" { style | 0x80 } else { style }; // SS_NOPREFIX
        let (class, text) = (wide(class), wide(text));
        let c = CreateWindowExW(0, class.as_ptr(), text.as_ptr(), 0x4000_0000 | 0x1000_0000 | style, px(x), px(y), px(w), px(h),
            window, id as Handle, GetModuleHandleW(std::ptr::null()), std::ptr::null_mut());
        SendMessageW(c, 0x0030, if id == ID_TITLE { bold } else { normal } as usize, 1); // WM_SETFONT
        look::dress(c);
        c
    };
    let combo = |y: i32, id: usize, items: &[String], at: usize| unsafe {
        let c = create("COMBOBOX", "", 0x0001_0000 | 0x0020_0000 | 3, 160, y, 200, 240, id); // CBS_DROPDOWNLIST
        for item in items {
            SendMessageW(c, 0x0143, 0, wide(item).as_ptr() as isize); // CB_ADDSTRING
        }
        SendMessageW(c, 0x014E, at, 0); // CB_SETCURSEL
    };
    let (x, full) = (20, W - 40);
    create("STATIC", tr("ComiColorMate へようこそ"), 0, x, 9, full, 22, ID_TITLE);
    create("STATIC", tr("白黒漫画を開いてページを止めると、色がつきます。"), 0, x, 34, full, 18, ID_LEAD);

    create("STATIC", tr("表示言語"), 0, x, 77, 136, 18, ID_TEXT);
    let mut languages = vec![tr("Windowsに合わせる").to_owned()];
    languages.extend(crate::i18n::NATIVE.map(str::to_owned));
    combo(73, ID_LANG, &languages, language);
    create("STATIC", tr("着色"), 0, x, 111, 136, 18, ID_TEXT);
    let colors: Vec<String> = COLORS.iter().map(|c| tr(c).to_owned()).collect();
    combo(107, ID_COLOR, &colors, COLOR.load(Ordering::Relaxed));
    create("STATIC", tr("コマの動き"), 0, x, 145, 136, 18, ID_TEXT);
    let motions: Vec<String> = MOTIONS.iter().map(|m| tr(m).to_owned()).collect();
    combo(141, ID_MOTION, &motions, MOTION.load(Ordering::Relaxed));
    create("STATIC", tr("NeeViewを使う人"), 0, x, 180, 136, 18, ID_TEXT);
    create("BUTTON", tr("NeeViewに登録…"), 0x0001_0000, 160, 175, 140, 26, ID_NEEVIEW);
    create("STATIC", tr("先のページの準備や、キーでの操作が使えるようになります。"), 0, 160, 205, W - 172, 34, look::ID_NOTE);

    create("STATIC", "", 0, x, 246, 4, 21, look::ID_BAR);
    create("STATIC", &format!(" {}", tr("覚えておくと便利なこと")), 0x200, x + 4, 246, full - 4, 21, look::ID_HEAD);
    for (i, line) in [
        tr("着色のオン・オフ：Ctrl + Alt + C"),
        tr("元の絵と見比べる：Ctrl + Alt + X を押している間"),
        tr("設定：タスクトレイにある ComiColorMate のアイコンを左クリック"),
        tr("起動時に設定画面も開く：同じアイコンを右クリックしてオン・オフ"),
        tr("終了：同じアイコンを右クリック →「終了」"),
    ].iter().enumerate() {
        create("STATIC", line, 0, x, 274 + 20 * i as i32, full, 18, ID_TEXT);
    }
    create("STATIC", tr("アイコンが見えないときは、時計の近くの「∧」を押すと出ます。"), 0, x, 376, full, 18, look::ID_NOTE);
    create("BUTTON", tr("はじめる"), 0x0001_0000, W - 20 - 120, H - 42, 120, 28, ID_START);
}

fn selected(id: usize) -> usize {
    unsafe { SendMessageW(GetDlgItem(hwnd(), id as i32), 0x0147, 0, 0).max(0) as usize } // CB_GETCURSEL
}

unsafe extern "system" fn proc_(window: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            0x004E => look::custom_draw(lp, |id| if id == ID_START { Role::Main } else { Role::Plain }).unwrap_or(0),
            0x0111 => {
                // WM_COMMAND: a button pressed (0) or a line chosen (CBN_SELCHANGE, 1)
                match (wp & 0xffff, wp >> 16) {
                    (ID_LANG, 1) => push(Change::Language(selected(ID_LANG))),
                    (ID_COLOR, 1) => COLOR.store(selected(ID_COLOR), Ordering::Relaxed),
                    (ID_MOTION, 1) => MOTION.store(selected(ID_MOTION), Ordering::Relaxed),
                    (ID_NEEVIEW, 0) => push(Change::RegisterNeeView),
                    (ID_START, 0) => {
                        push(Change::Welcome(Some(Choice { color: selected(ID_COLOR), motion: selected(ID_MOTION) })));
                        DestroyWindow(window);
                    }
                    _ => {}
                }
                0
            }
            0x0138 | 0x0135 => {
                let id = look::id_of(lp);
                look::text_color(wp as Handle, match id {
                    ID_TITLE => Tone::Top,
                    ID_LEAD => Tone::TopNote,
                    _ => look::part(id).unwrap_or(Tone::Text),
                })
            }
            0x0133 | 0x0134 => look::field_color(wp as Handle).unwrap_or_else(|| DefWindowProcW(window, msg, wp, lp)),
            0x0014 => {
                if look::erase(window, wp as Handle, (STRIP as f32 * scale()) as i32) { 1 } else { DefWindowProcW(window, msg, wp, lp) }
            }
            0x0010 => {
                push(Change::Welcome(None));
                DestroyWindow(window);
                0
            }
            0x0002 => {
                HWND.store(0, Ordering::Relaxed);
                0
            }
            0x0082 => {
                // WM_NCDESTROY: the controls that used the fonts are gone.
                for font in &FONTS {
                    DeleteObject(font.swap(0, Ordering::Relaxed));
                }
                DefWindowProcW(window, msg, wp, lp)
            }
            _ => DefWindowProcW(window, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_user_sees_it() {
        assert!(due(true, false, None));
        // Quit with the window open: once more. Closed: never again.
        assert!(due(false, false, Some("1")));
        assert!(!due(false, false, Some("0")));
        // An update of an older version, which never wrote the setting.
        assert!(!due(false, false, None));
        // Started by NeeView's script.
        assert!(!due(true, true, None));
        assert!(!due(false, true, Some("1")));
    }

    #[test]
    fn its_choices_are_off_and_the_settings_in_order() {
        assert_eq!(COLORS.len(), 1 + crate::app::STRENGTHS.len());
        for name in COLORS {
            assert_ne!(crate::i18n::in_lang(crate::i18n::Lang::En, name), crate::i18n::in_lang(crate::i18n::Lang::Ja, name));
        }
        assert_eq!(MOTIONS.len(), 3);
        for (i, name) in MOTIONS.iter().enumerate() {
            // Each has a translation of its own.
            assert_ne!(crate::i18n::in_lang(crate::i18n::Lang::En, name), crate::i18n::in_lang(crate::i18n::Lang::Ja, name));
            if i > 0 {
                assert!(crate::panel_motion::SIZES[i - 1].0.starts_with(crate::i18n::in_lang(crate::i18n::Lang::Ja, name)));
            }
        }
    }
}
