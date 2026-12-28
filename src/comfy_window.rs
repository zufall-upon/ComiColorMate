//! "ComfyUIの作り方": what the user can change of the motion made in ComfyUI: the words sent
//! to it, the workflow of each quality, and the seed. Opened from the settings window. It
//! shows a `View` the app hands it and queues `Change`s, like the settings' AI pages.
use crate::ai_window::{push, Change};
use crate::comfy::Words;
use crate::i18n::tr;
use crate::look::{self, Role, Tone};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

type Handle = isize;
type Bool = i32;
type Lresult = isize;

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
    fn GetWindowTextLengthW(hwnd: Handle) -> i32;
    fn GetWindowTextW(hwnd: Handle, text: *mut u16, max: i32) -> i32;
    fn SetWindowTextW(hwnd: Handle, text: *const u16) -> Bool;
    fn EnableWindow(hwnd: Handle, enable: Bool) -> Bool;
    fn MoveWindow(hwnd: Handle, x: i32, y: i32, w: i32, h: i32, repaint: Bool) -> Bool;
    fn MessageBoxW(hwnd: Handle, text: *const u16, title: *const u16, kind: u32) -> i32;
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

/// What the window shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// The words set in the app; an empty one is not set.
    pub words: Words,
    pub seed: u64,
    /// The workflow of the usual and of the higher quality is the user's own.
    pub own: [bool; 2],
    /// What each workflow is, and what of the settings it does not take.
    pub state: [String; 2],
    pub status: String,
    /// The motion is left to the AI, with a text for each picture: what was sent for the
    /// one on screen. The words set go in front of it, the standard ones are not used.
    pub sent: Option<String>,
}

impl View {
    /// A field left empty means something else than the standard words.
    fn blank(&self) -> bool {
        self.sent.is_some() || self.own.contains(&true)
    }
}

const W: i32 = 500;
const H: i32 = 660;
const ID_FACE: usize = 20;
const ID_NO_FACE: usize = 21;
const ID_STANDARD: usize = 22;
const ID_SEED: usize = 23;
const ID_DICE: usize = 24;
const ID_APPLY: usize = 25;
const ID_CLOSE: usize = 26;
const ID_STATUS: usize = 27;
const ID_BLANK: usize = 28;
/// One for each quality: + 0 the usual, + 1 the higher.
const ID_PICK: usize = 30;
const ID_EXPORT: usize = 32;
const ID_RESET: usize = 34;
const ID_STATE: usize = 36;
const ID_TEXT: usize = 40;
const ID_FACE_LABEL: usize = 41;
const ID_NO_FACE_LABEL: usize = 42;
const ID_SENT_LABEL: usize = 43;
const ID_SENT: usize = 44;
/// Whole numbers ComfyUI's page keeps exactly are up to 2^53.
const SEED_DIGITS: usize = 15;

static HWND: AtomicIsize = AtomicIsize::new(0);
static FONT: AtomicIsize = AtomicIsize::new(0);
static PICKING: AtomicBool = AtomicBool::new(false);
thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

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

/// The words a field shows: those set, else the standard ones, or nothing where an empty
/// one means others (`View::blank`).
fn shown(set: &str, standard: &str, own: bool) -> String {
    if !set.trim().is_empty() {
        set.to_owned()
    } else if own {
        String::new()
    } else {
        standard.trim().to_owned()
    }
}

/// What a field's text means: "" (not set) for the standard words, unless that would mean
/// others (`View::blank`).
fn meant(typed: &str, standard: &str, own: bool) -> String {
    let typed = typed.trim();
    if !own && typed == standard.trim() { String::new() } else { typed.to_owned() }
}

pub fn open(view: &View) {
    if hwnd() != 0 {
        unsafe {
            ShowWindow(hwnd(), 9); // SW_RESTORE
            SetForegroundWindow(hwnd());
        }
        return;
    }
    let s = scale();
    let px = |v: i32| (v as f32 * s) as i32;
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let name = wide("ComiColorMate.ComfyWindow");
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
        // WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, with a button in the taskbar
        let (style, ex) = (0x00C0_0000 | 0x0008_0000 | 0x0002_0000, 0x0004_0000);
        let mut r = Rect { left: 0, top: 0, right: px(W), bottom: px(H) };
        AdjustWindowRectEx(&mut r, style, 0, ex);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut work = Rect::default();
        SystemParametersInfoW(0x30, 0, (&mut work as *mut Rect).cast(), 0);
        let (x, y) = ((work.left + work.right - w) / 2, ((work.top + work.bottom - h) / 2).max(work.top));
        let title = wide(tr("ComfyUIの作り方"));
        let window = CreateWindowExW(ex, name.as_ptr(), title.as_ptr(), style, x, y, w, h, 0, 0, instance, std::ptr::null_mut());
        if window == 0 {
            return;
        }
        HWND.store(window, Ordering::Relaxed);
        look::follow();
        look::frame(window);
        build(window, s);
        VIEW.with(|v| *v.borrow_mut() = None);
        refresh(view);
        ShowWindow(window, 5);
        SetForegroundWindow(window);
    }
}

/// Again in the language just chosen, unless something is typed and not applied.
pub fn reopen(view: &View) {
    if hwnd() != 0 && !unapplied() {
        close();
        open(view);
    }
}

pub fn close() {
    if hwnd() != 0 {
        unsafe { DestroyWindow(hwnd()) };
    }
}

fn build(window: Handle, s: f32) {
    let px = |v: i32| (v as f32 * s) as i32;
    let face = wide("Yu Gothic UI");
    let font = unsafe { CreateFontW(-(12. * s) as i32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) };
    FONT.store(font, Ordering::Relaxed);
    let create = |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize| unsafe {
        let style = if class == "STATIC" { style | 0x80 } else { style }; // SS_NOPREFIX
        let (class, text) = (wide(class), wide(text));
        let c = CreateWindowExW(0, class.as_ptr(), text.as_ptr(), 0x4000_0000 | 0x1000_0000 | style, px(x), px(y), px(w), px(h),
            window, id as Handle, GetModuleHandleW(std::ptr::null()), std::ptr::null_mut());
        SendMessageW(c, 0x0030, font as usize, 1); // WM_SETFONT
        look::dress(c);
        c
    };
    let (x, full) = (16, W - 32);
    let heading = |text: &str, y: i32| {
        create("STATIC", "", 0, x, y, 4, 21, look::ID_BAR);
        create("STATIC", &format!(" {text}"), 0x200, x + 4, y, full - 4, 21, look::ID_HEAD);
    };
    let button = |text: &str, x: i32, y: i32, w: i32, id: usize| create("BUTTON", text, 0x0001_0000, x, y, w, 26, id);
    // WS_BORDER | WS_TABSTOP | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN
    let words = |id: usize| unsafe {
        let c = create("EDIT", "", 0x0080_0000 | 0x0001_0000 | 0x0020_0000 | 0x4 | 0x40 | 0x1000, x, 0, full, 0, id);
        SendMessageW(c, 0x00C5, Words::LIMIT, 0); // EM_LIMITTEXT
    };
    create("STATIC", tr("変えた条件で作った動きは、標準とは別に自動で保存します。標準に戻すと、前に作った動きをまた使います。"), 0, x, 10, full, 34, look::ID_NOTE);
    heading(tr("ComfyUIに送る文"), 48);
    // Where these go: `arrange`.
    create("STATIC", tr("いまの絵に送った文（自動・見るだけ）"), 0, x, 0, full, 0, ID_SENT_LABEL);
    // As the fields below, ES_READONLY
    create("EDIT", "", 0x0080_0000 | 0x0001_0000 | 0x0020_0000 | 0x4 | 0x40 | 0x800, x, 0, full, 0, ID_SENT);
    create("STATIC", "", 0, x, 0, full, 0, ID_FACE_LABEL);
    words(ID_FACE);
    create("STATIC", "", 0, x, 0, full, 0, ID_NO_FACE_LABEL);
    words(ID_NO_FACE);
    create("STATIC", "", 0, x, 0, full, 0, ID_BLANK);
    button(tr("標準の文を入れる"), x + full - 140, 287, 140, ID_STANDARD);

    heading(tr("使うワークフロー"), 326);
    for (i, name) in [tr("体と顔・顔のみ"), tr("体と顔（高画質）")].into_iter().enumerate() {
        let y = 354 + 66 * i as i32;
        create("STATIC", name, 0, x, y + 5, 132, 18, ID_TEXT);
        button(tr("選ぶ…"), x + full - 332, y, 72, ID_PICK + i);
        button(tr("標準を書き出す…"), x + full - 254, y, 144, ID_EXPORT + i);
        button(tr("標準に戻す"), x + full - 104, y, 104, ID_RESET + i);
        create("STATIC", "", 0, x, y + 30, full, 34, ID_STATE + i);
    }

    heading(tr("動きのシード"), 490);
    // ES_NUMBER | ES_AUTOHSCROLL
    let seed = create("EDIT", "", 0x0080_0000 | 0x0001_0000 | 0x2000 | 0x80, x, 519, 130, 24, ID_SEED);
    unsafe { SendMessageW(seed, 0x00C5, SEED_DIGITS, 0) };
    button(tr("別の番号にする"), x + 138, 518, 130, ID_DICE);
    create("STATIC", tr("番号を変えると別の動きになります。0は標準です。"), 0, x + 276, 516, full - 276, 34, look::ID_NOTE);

    create("STATIC", "", 0, x, 552, full, 54, ID_STATUS);
    button(tr("適用"), x + full - 236, H - 40, 120, ID_APPLY);
    button(tr("閉じる"), x + full - 108, H - 40, 108, ID_CLOSE);
}

/// The upper part: the two fields, or above them, smaller, the text sent for the picture.
fn arrange(sent: bool) {
    let s = scale();
    let px = |v: i32| (v as f32 * s) as i32;
    let full = W - 32;
    let rows: [(usize, i32, i32); 6] = if sent {
        [(ID_SENT_LABEL, 75, 18), (ID_SENT, 94, 88), (ID_FACE_LABEL, 187, 18), (ID_FACE, 205, 32), (ID_NO_FACE_LABEL, 240, 18), (ID_NO_FACE, 258, 32)]
    } else {
        [(ID_SENT_LABEL, 0, 0), (ID_SENT, 0, 0), (ID_FACE_LABEL, 75, 18), (ID_FACE, 94, 92), (ID_NO_FACE_LABEL, 192, 18), (ID_NO_FACE, 211, 70)]
    };
    unsafe {
        for (id, y, h) in rows {
            MoveWindow(ctl(id), px(16), px(y), px(full), px(h), 1);
        }
        for id in [ID_SENT_LABEL, ID_SENT] {
            ShowWindow(ctl(id), if sent { 5 } else { 0 });
        }
        let (y, h, w) = if sent { (293, 32, full) } else { (286, 34, full - 148) };
        MoveWindow(ctl(ID_BLANK), px(16), px(y), px(w), px(h), 1);
        ShowWindow(ctl(ID_STANDARD), if sent { 0 } else { 5 });
    }
    set_text(ID_FACE_LABEL, if sent { tr("どの絵にも足す文: 顔が写っている所") } else { tr("顔が写っている所") });
    set_text(ID_NO_FACE_LABEL, if sent { tr("どの絵にも足す文: 顔が写っていない所（手・服など）") } else { tr("顔が写っていない所（手・服など）") });
}

fn ctl(id: usize) -> Handle {
    unsafe { GetDlgItem(hwnd(), id as i32) }
}
fn set_text(id: usize, text: &str) {
    let text = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    unsafe { SetWindowTextW(ctl(id), text.as_ptr()) };
}
fn get_text(id: usize) -> String {
    unsafe {
        let mut text = vec![0u16; GetWindowTextLengthW(ctl(id)).max(0) as usize + 1];
        let n = GetWindowTextW(ctl(id), text.as_mut_ptr(), text.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&text[..n]).replace("\r\n", "\n")
    }
}

/// What the fields say now.
fn typed(view: &View) -> (Words, u64) {
    let own = view.blank();
    let words = Words {
        face: meant(&get_text(ID_FACE), Words::STANDARD[0], own),
        no_face: meant(&get_text(ID_NO_FACE), Words::STANDARD[1], own),
    };
    (words, get_text(ID_SEED).trim().parse().unwrap_or(0))
}
/// The words set, as `typed` gives them (the standard ones are not set).
fn set(view: &View) -> Words {
    let own = view.blank();
    Words { face: meant(&view.words.face, Words::STANDARD[0], own), no_face: meant(&view.words.no_face, Words::STANDARD[1], own) }
}
fn unapplied() -> bool {
    VIEW.with(|v| v.borrow().clone()).is_some_and(|view| typed(&view) != (set(&view), view.seed))
}

/// Shows `view`; what is typed stays unless the words themselves changed.
pub fn refresh(view: &View) {
    if hwnd() == 0 {
        return;
    }
    let old = VIEW.with(|v| v.borrow().clone());
    if old.as_ref() == Some(view) {
        return;
    }
    let own = view.blank();
    let typing = old.is_some() && unapplied();
    if old.as_ref().is_none_or(|o| o.sent.is_some() != view.sent.is_some()) {
        arrange(view.sent.is_some());
    }
    // Only a new text: setting it scrolls back to its start.
    if let Some(sent) = view.sent.as_ref().filter(|sent| old.as_ref().is_none_or(|o| o.sent.as_ref() != Some(*sent))) {
        set_text(ID_SENT, sent);
    }
    if !typing || old.as_ref().is_some_and(|o| o.words != view.words) {
        set_text(ID_FACE, &shown(&view.words.face, Words::STANDARD[0], own));
        set_text(ID_NO_FACE, &shown(&view.words.no_face, Words::STANDARD[1], own));
    }
    if !typing || old.as_ref().is_some_and(|o| o.seed != view.seed) {
        set_text(ID_SEED, &view.seed.to_string());
    }
    set_text(ID_BLANK, if view.sent.is_some() {
        tr("空欄のままで大丈夫です。書くと、どの絵でも自動の文の前に付けて送ります。英語がおすすめです。")
    } else if own {
        tr("書いたとおりに送ります。空欄なら、自分のワークフローの中の文を使います。")
    } else {
        tr("書いたとおりに送ります。英語がおすすめです。空欄なら標準の文を使います。")
    });
    for (i, state) in view.state.iter().enumerate() {
        set_text(ID_STATE + i, state);
        unsafe { EnableWindow(ctl(ID_RESET + i), Bool::from(view.own[i])) };
    }
    set_text(ID_STATUS, &view.status);
    VIEW.with(|v| *v.borrow_mut() = Some(view.clone()));
}

fn apply() {
    if let Some(view) = VIEW.with(|v| v.borrow().clone()) {
        let (words, seed) = typed(&view);
        push(Change::ComfyApply { words, seed });
    }
}

/// A file dialog on its own thread: it runs its own message loop.
fn picker(save: bool, name: &'static str, then: impl FnOnce(std::path::PathBuf) -> Change + Send + 'static) {
    if PICKING.swap(true, Ordering::Relaxed) {
        return;
    }
    let owner = hwnd();
    std::thread::spawn(move || {
        if let Some(path) = crate::ai_preset_file::workflow_dialog(owner, save, name) {
            push(then(path));
        }
        PICKING.store(false, Ordering::Relaxed);
    });
}

fn command(id: usize) {
    match id {
        ID_STANDARD => {
            set_text(ID_FACE, Words::STANDARD[0].trim());
            set_text(ID_NO_FACE, Words::STANDARD[1].trim());
        }
        ID_DICE => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.as_nanos());
            set_text(ID_SEED, &(1 + crate::ai_prompt::digest(&now.to_le_bytes()) % 999_999_999).to_string());
        }
        ID_APPLY => apply(),
        ID_CLOSE => unsafe {
            SendMessageW(hwnd(), 0x0010, 0, 0); // WM_CLOSE
        },
        _ => {
            for (i, hq) in [false, true].into_iter().enumerate() {
                if id == ID_PICK + i {
                    picker(false, "", move |path| Change::ComfyPick(hq, path));
                } else if id == ID_EXPORT + i {
                    picker(true, if hq { "ccm-workflow-hq" } else { "ccm-workflow" }, move |path| Change::ComfyExport(hq, path));
                } else if id == ID_RESET + i {
                    push(Change::ComfyReset(hq));
                }
            }
        }
    }
}

unsafe extern "system" fn proc_(window: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            0x004E => look::custom_draw(lp, |id| if id == ID_APPLY { Role::Main } else { Role::Plain }).unwrap_or(0),
            0x0111 => {
                // WM_COMMAND: a button pressed
                if lp != 0 && wp >> 16 == 0 {
                    command(wp & 0xffff);
                }
                0
            }
            0x0138 | 0x0135 => {
                let id = look::id_of(lp);
                look::text_color(wp as Handle, match id {
                    ID_BLANK => Tone::Note,
                    _ if (ID_STATE..ID_STATE + 2).contains(&id) => Tone::Note,
                    _ => look::part(id).unwrap_or(Tone::Text),
                })
            }
            0x0133 | 0x0134 => look::field_color(wp as Handle).unwrap_or_else(|| DefWindowProcW(window, msg, wp, lp)),
            0x0014 => {
                if look::erase(window, wp as Handle, 0) { 1 } else { DefWindowProcW(window, msg, wp, lp) }
            }
            0x0010 => {
                if unapplied() {
                    // MB_YESNOCANCEL | MB_ICONQUESTION
                    match MessageBoxW(window, wide(tr("変えた文やシードを適用しますか？")).as_ptr(), wide("ComiColorMate").as_ptr(), 0x3 | 0x20) {
                        6 => apply(),
                        7 => {}
                        _ => return 0,
                    }
                }
                DestroyWindow(window);
                0
            }
            0x0002 => {
                HWND.store(0, Ordering::Relaxed);
                0
            }
            0x0082 => {
                // WM_NCDESTROY: the controls that used the font are gone.
                DeleteObject(FONT.swap(0, Ordering::Relaxed));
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
    fn the_standard_words_are_not_a_choice_of_the_users() {
        let standard = Words::STANDARD[0];
        assert_eq!(shown("", standard, false), standard.trim());
        assert_eq!(meant(&shown("", standard, false), standard, false), "");
        assert_eq!(meant(" smile\n", standard, false), "smile");
        assert_eq!(shown("smile", standard, false), "smile");
    }

    #[test]
    fn a_workflow_of_the_users_keeps_its_words_until_some_are_written() {
        let standard = Words::STANDARD[0];
        assert_eq!(shown("", standard, true), "");
        assert_eq!(meant("", standard, true), "");
        // The standard ones can be asked for there; back at the standard workflow they are
        // no choice left to apply.
        assert_eq!(meant(standard, standard, true), standard.trim());
        let mut view = View { words: Words { face: standard.trim().to_owned(), no_face: String::new() }, own: [true, false], ..View::default() };
        assert_eq!(set(&view).face, standard.trim());
        view.own = [false; 2];
        assert_eq!(set(&view), Words::default());
        // Left to the AI the standard words are not used: an empty field stays empty.
        view.sent = Some(String::new());
        assert!(view.blank() && shown("", standard, view.blank()).is_empty());
    }
}
