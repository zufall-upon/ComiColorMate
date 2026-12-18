//! The small AI window: the AI loop's mode and the folder prebuild (P3b): its
//! folder, subfolders and layout, start / pause-resume / stop, progress, and one
//! line on what it is waiting for. Modeless and topmost, so it can stay open while
//! reading; it has a taskbar button and can be minimized. Like the settings window it shows a `View` the
//! app hands it and queues `Change`s that the app takes on its next poll.
use crate::i18n::tr;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

type Handle = isize;
type Bool = i32;
type Lresult = isize;
type WndProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> Lresult;
type BrowseProc = unsafe extern "system" fn(Handle, u32, isize, isize) -> i32;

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
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct InitControls {
    size: u32,
    classes: u32,
}
#[repr(C)]
struct BrowseInfo {
    owner: Handle,
    root: *const std::ffi::c_void,
    display: *mut u16,
    title: *const u16,
    flags: u32,
    callback: Option<BrowseProc>,
    param: isize,
    image: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WinClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut std::ffi::c_void) -> Handle;
    fn DefWindowProcW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn DestroyWindow(hwnd: Handle) -> Bool;
    fn SendMessageW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn ShowWindow(hwnd: Handle, how: i32) -> Bool;
    fn EnableWindow(hwnd: Handle, enable: Bool) -> Bool;
    fn SetWindowTextW(hwnd: Handle, text: *const u16) -> Bool;
    fn SetWindowPos(hwnd: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> Bool;
    fn SetForegroundWindow(hwnd: Handle) -> Bool;
    fn GetDpiForSystem() -> u32;
    fn GetSysColorBrush(index: i32) -> Handle;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: Bool, ex: u32) -> Bool;
    fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, ini: u32) -> Bool;
    fn IsWindowVisible(hwnd: Handle) -> Bool;
    fn GetWindowRect(hwnd: Handle, rect: *mut Rect) -> Bool;
    fn GetParent(hwnd: Handle) -> Handle;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateFontW(height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, precision: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> Handle;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
}
#[link(name = "comctl32")]
unsafe extern "system" {
    fn InitCommonControlsEx(init: *const InitControls) -> Bool;
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn SHBrowseForFolderW(info: *const BrowseInfo) -> *mut std::ffi::c_void;
    fn SHGetPathFromIDListW(list: *const std::ffi::c_void, path: *mut u16) -> Bool;
}
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const std::ffi::c_void, model: u32) -> i32;
    fn CoTaskMemFree(p: *mut std::ffi::c_void);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// What the window shows; the app rebuilds it on every refresh.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// The AniSora pack is in place.
    pub ai_ready: bool,
    /// 0 off, 1 whole figures, 2 faces only.
    pub mode: usize,
    /// GPU 50 % instead of 75 %.
    pub gentle: bool,
    /// The folder prebuild also runs while the reader is in front.
    pub while_reading: bool,
    pub folder: String,
    /// 0 this folder only, 1 one level of subfolders, 2 all.
    pub depth: usize,
    pub spread: bool,
    pub running: bool,
    pub paused: bool,
    /// Per mille.
    pub progress: u16,
    pub status: String,
    pub guide: String,
    /// Where the window was left last time (screen pixels, top left), used on opening.
    pub position: Option<(i32, i32)>,
}

#[derive(Clone, Debug)]
pub enum Change {
    Mode(usize),
    Gentle(bool),
    WhileReading(bool),
    Folder(String),
    Depth(usize),
    Spread(bool),
    Start,
    PauseResume,
    Stop,
    /// The window was moved or closed here (screen pixels, top left).
    Position(i32, i32),
}

static HWND: AtomicIsize = AtomicIsize::new(0);
static CHANGES: Mutex<Vec<Change>> = Mutex::new(Vec::new());
/// Where the window was left this session (screen pixels, top left); the saved
/// place (View::position) is used before that.
static POSITION: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static PICKING: AtomicBool = AtomicBool::new(false);

const CLASS: &str = "ComiColorMate.AiWindow";
const CLIENT_W: i32 = 340;
const CLIENT_H: i32 = 300;
const ID_MODE: usize = 10;
const ID_GENTLE: usize = 11;
const ID_WHILE: usize = 12;
const ID_FOLDER: usize = 13;
const ID_PICK: usize = 14;
const ID_DEPTH: usize = 15;
const ID_LAYOUT: usize = 16;
const ID_START: usize = 17;
const ID_PAUSE: usize = 18;
const ID_STOP: usize = 19;
const ID_BAR: usize = 20;
const ID_STATUS: usize = 21;
const ID_GUIDE: usize = 22;
const ID_LABEL: usize = 90;

#[derive(Default)]
struct Ui {
    controls: Vec<(usize, Handle)>,
    view: Option<View>,
    font: Handle,
    scale: f32,
    updating: bool,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
}

pub fn hwnd() -> Handle {
    HWND.load(Ordering::Relaxed)
}

/// The window or one of its dialogs (the folder picker): part of the app, not a reader.
pub fn is_own(hwnd: Handle) -> bool {
    let own = HWND.load(Ordering::Relaxed);
    own != 0 && hwnd != 0 && (hwnd == own || unsafe { GetParent(hwnd) } == own)
}

pub fn take_changes() -> Vec<Change> {
    CHANGES.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default()
}

fn push(change: Change) {
    if let Ok(mut c) = CHANGES.lock() {
        c.push(change);
    }
}

/// Keeps the window above the color overlay when the overlay is raised.
pub fn keep_on_top() {
    let h = hwnd();
    if h != 0 && unsafe { IsWindowVisible(h) } != 0 {
        unsafe {
            SetWindowPos(h, -1, 0, 0, 0, 0, 0x0010 | 0x0002 | 0x0001);
        }
    }
}

/// Opens the window, or brings it forward when it is already open.
pub fn open(view: View) {
    let existing = hwnd();
    if existing != 0 {
        unsafe {
            ShowWindow(existing, 9); // SW_RESTORE (it may be minimized)
            SetForegroundWindow(existing);
        }
        refresh(&view);
        return;
    }
    unsafe {
        let init = InitControls { size: 8, classes: 0x4 | 0x20 | 0x4000 };
        InitCommonControlsEx(&init);
        let instance = GetModuleHandleW(std::ptr::null());
        let name = wide(CLASS);
        let class = WinClass {
            style: 0,
            proc_: Some(proc_),
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: 0,
            cursor: LoadCursorW(0, 32512 as *const u16),
            brush: GetSysColorBrush(5),
            menu: std::ptr::null(),
            name: name.as_ptr(),
        };
        RegisterClassW(&class);
        let scale = GetDpiForSystem().max(96) as f32 / 96.;
        UI.with(|ui| {
            let mut ui = ui.borrow_mut();
            ui.scale = scale;
            ui.view = None;
        });
        let style = 0x00C00000 | 0x00080000 | 0x00020000; // WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        // WS_EX_TOPMOST | WS_EX_APPWINDOW: a taskbar button, so it can be minimized
        // and brought back (a tool window has no minimize button).
        let ex = 0x8 | 0x40000;
        let mut r = Rect { left: 0, top: 0, right: (CLIENT_W as f32 * scale) as i32, bottom: (CLIENT_H as f32 * scale) as i32 };
        AdjustWindowRectEx(&mut r, style, 0, ex);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut work = Rect::default();
        SystemParametersInfoW(0x30, 0, (&mut work as *mut Rect).cast(), 0);
        let (x, y) = POSITION
            .lock()
            .ok()
            .and_then(|p| *p)
            .or(view.position)
            .map(|(x, y)| (x.min(work.right - w).max(work.left), y.min(work.bottom - h).max(work.top)))
            .unwrap_or((work.right - w - 12, work.bottom - h - 12));
        let title = wide(tr("ComiColorMate AI生成補完"));
        let hwnd = CreateWindowExW(ex, name.as_ptr(), title.as_ptr(), style, x, y, w, h, 0, 0, instance, std::ptr::null_mut());
        if hwnd == 0 {
            return;
        }
        HWND.store(hwnd, Ordering::Relaxed);
        build(hwnd);
        refresh(&view);
        ShowWindow(hwnd, 5);
        SetForegroundWindow(hwnd);
    }
}

fn create(parent: Handle, class: &str, text: &str, style: u32, ex: u32, x: i32, y: i32, w: i32, h: i32, id: usize) -> Handle {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        let s = ui.scale;
        let px = |v: i32| (v as f32 * s) as i32;
        let (class, text) = (wide(class), wide(text));
        let hwnd = unsafe {
            CreateWindowExW(ex, class.as_ptr(), text.as_ptr(), 0x40000000 | 0x10000000 | style, px(x), px(y), px(w), px(h), parent, id as Handle, GetModuleHandleW(std::ptr::null()), std::ptr::null_mut())
        };
        if hwnd != 0 {
            unsafe {
                SendMessageW(hwnd, 0x0030, ui.font as usize, 1); // WM_SETFONT
            }
            ui.controls.push((id, hwnd));
        }
        hwnd
    })
}

fn label(parent: Handle, text: &str, x: i32, y: i32, w: i32) {
    create(parent, "STATIC", text, 0, 0, x, y + 3, w, 18, ID_LABEL);
}
fn check(parent: Handle, text: &str, x: i32, y: i32, w: i32, id: usize) {
    create(parent, "BUTTON", text, 0x00010000 | 3, 0, x, y, w, 22, id); // BS_AUTOCHECKBOX
}
fn button(parent: Handle, text: &str, x: i32, y: i32, w: i32, id: usize) {
    create(parent, "BUTTON", text, 0x00010000, 0, x, y, w, 26, id);
}
fn combo(parent: Handle, x: i32, y: i32, w: i32, id: usize, items: &[&str]) {
    // CBS_DROPDOWNLIST | WS_VSCROLL; the height includes the drop-down list.
    let h = create(parent, "COMBOBOX", "", 0x00010000 | 0x00200000 | 3, 0, x, y, w, 160, id);
    for item in items {
        let t = wide(item);
        unsafe {
            SendMessageW(h, 0x0143, 0, t.as_ptr() as isize); // CB_ADDSTRING
        }
    }
}

fn build(hwnd: Handle) {
    let font = UI.with(|ui| {
        let s = ui.borrow().scale;
        let face = wide("Yu Gothic UI");
        unsafe { CreateFontW(-(12. * s) as i32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) }
    });
    UI.with(|ui| ui.borrow_mut().font = font);
    let x0 = 12;
    let full = CLIENT_W - 2 * x0;
    label(hwnd, tr("AI生成補完"), x0, 10, 90);
    combo(hwnd, 104, 10, full - 92, ID_MODE, &[tr("オフ"), tr("体と顔（VRAM13GB要）"), tr("顔のみ（VRAM13GB要）")]);
    check(hwnd, tr("GPU控えめ（50%）"), x0, 38, 150, ID_GENTLE);
    check(hwnd, tr("読書中も作る"), 176, 38, 150, ID_WHILE);
    label(hwnd, tr("作り置き（フォルダの本を先に作っておく）"), x0, 68, full);
    // ES_AUTOHSCROLL | ES_READONLY, WS_EX_CLIENTEDGE
    create(hwnd, "EDIT", "", 0x80 | 0x800, 0x200, x0, 92, full - 72, 22, ID_FOLDER);
    button(hwnd, tr("選ぶ…"), CLIENT_W - x0 - 66, 90, 66, ID_PICK);
    label(hwnd, tr("サブフォルダ"), x0, 122, 74);
    combo(hwnd, x0 + 76, 122, 84, ID_DEPTH, &[tr("なし"), tr("1階層"), tr("すべて")]);
    label(hwnd, tr("並べ方"), 186, 122, 50);
    combo(hwnd, 238, 122, CLIENT_W - x0 - 238, ID_LAYOUT, &[tr("見開き"), tr("1ページ")]);
    let bw = (full - 16) / 3;
    button(hwnd, tr("開始"), x0, 156, bw, ID_START);
    button(hwnd, tr("一時停止"), x0 + bw + 8, 156, bw, ID_PAUSE);
    button(hwnd, tr("停止"), x0 + 2 * (bw + 8), 156, bw, ID_STOP);
    let bar = create(hwnd, "msctls_progress32", "", 0, 0, x0, 192, full, 10, ID_BAR);
    unsafe {
        SendMessageW(bar, 0x0406, 0, 1000); // PBM_SETRANGE32
    }
    create(hwnd, "STATIC", "", 0, 0, x0, 208, full, 36, ID_STATUS);
    create(hwnd, "STATIC", "", 0, 0, x0, 246, full, 50, ID_GUIDE);
}

fn ctl(id: usize) -> Handle {
    UI.with(|ui| ui.try_borrow().ok().and_then(|ui| ui.controls.iter().find(|c| c.0 == id).map(|c| c.1)).unwrap_or(0))
}
fn set_text(id: usize, text: &str) {
    let w = wide(text);
    unsafe {
        SetWindowTextW(ctl(id), w.as_ptr());
    }
}
fn set_check(id: usize, on: bool) {
    unsafe {
        SendMessageW(ctl(id), 0x00F1, usize::from(on), 0);
    }
}
fn get_check(id: usize) -> bool {
    unsafe { SendMessageW(ctl(id), 0x00F0, 0, 0) == 1 }
}
fn set_combo(id: usize, i: usize) {
    unsafe {
        SendMessageW(ctl(id), 0x014E, i, 0); // CB_SETCURSEL
    }
}
fn combo_selection(id: usize) -> Option<usize> {
    usize::try_from(unsafe { SendMessageW(ctl(id), 0x0147, 0, 0) }).ok() // CB_GETCURSEL
}
fn enable(id: usize, on: bool) {
    unsafe {
        EnableWindow(ctl(id), Bool::from(on));
    }
}

/// Shows `view`, touching only what changed since the last one.
pub fn refresh(view: &View) {
    if hwnd() == 0 {
        return;
    }
    let old = UI.with(|ui| ui.borrow().view.clone());
    if old.as_ref() == Some(view) {
        return;
    }
    UI.with(|ui| ui.borrow_mut().updating = true);
    let changed = |f: &dyn Fn(&View) -> bool| old.as_ref().is_none_or(|o| f(o) != f(view));
    let first = old.is_none();
    if first || old.as_ref().is_some_and(|o| o.mode != view.mode) {
        set_combo(ID_MODE, view.mode);
    }
    if changed(&|v| v.gentle) {
        set_check(ID_GENTLE, view.gentle);
    }
    if changed(&|v| v.while_reading) {
        set_check(ID_WHILE, view.while_reading);
    }
    if first || old.as_ref().is_some_and(|o| o.folder != view.folder) {
        set_text(ID_FOLDER, &view.folder);
    }
    if first || old.as_ref().is_some_and(|o| o.depth != view.depth) {
        set_combo(ID_DEPTH, view.depth);
    }
    if changed(&|v| v.spread) {
        set_combo(ID_LAYOUT, usize::from(!view.spread));
    }
    if changed(&|v| v.paused) {
        set_text(ID_PAUSE, tr(if view.paused { "再開" } else { "一時停止" }));
    }
    if first || old.as_ref().is_some_and(|o| o.progress != view.progress) {
        unsafe {
            SendMessageW(ctl(ID_BAR), 0x0402, usize::from(view.progress), 0); // PBM_SETPOS
        }
    }
    if first || old.as_ref().is_some_and(|o| o.status != view.status) {
        set_text(ID_STATUS, &view.status);
    }
    if first || old.as_ref().is_some_and(|o| o.guide != view.guide) {
        set_text(ID_GUIDE, &view.guide);
    }
    let on = view.ai_ready && view.mode != 0;
    enable(ID_MODE, view.ai_ready);
    enable(ID_GENTLE, on);
    enable(ID_WHILE, on);
    for id in [ID_FOLDER, ID_PICK, ID_DEPTH, ID_LAYOUT] {
        enable(id, !view.running);
    }
    enable(ID_START, on && !view.running && !view.folder.is_empty());
    enable(ID_PAUSE, view.running);
    enable(ID_STOP, view.running);
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.updating = false;
        ui.view = Some(view.clone());
    });
}

fn command(id: usize, code: u32) {
    let (selected, clicked) = (code == 1, code == 0); // CBN_SELCHANGE, BN_CLICKED
    match id {
        ID_MODE if selected => push(Change::Mode(combo_selection(ID_MODE).unwrap_or(0).min(2))),
        ID_GENTLE if clicked => push(Change::Gentle(get_check(ID_GENTLE))),
        ID_WHILE if clicked => push(Change::WhileReading(get_check(ID_WHILE))),
        ID_DEPTH if selected => push(Change::Depth(combo_selection(ID_DEPTH).unwrap_or(0).min(2))),
        ID_LAYOUT if selected => push(Change::Spread(combo_selection(ID_LAYOUT) != Some(1))),
        ID_START if clicked => push(Change::Start),
        ID_PAUSE if clicked => push(Change::PauseResume),
        ID_STOP if clicked => push(Change::Stop),
        ID_PICK if clicked => {
            if PICKING.swap(true, Ordering::Relaxed) {
                return;
            }
            let initial = UI.with(|ui| ui.borrow().view.as_ref().map(|v| v.folder.clone())).unwrap_or_default();
            let owner = hwnd();
            // Its own thread: the dialog runs its own message loop and needs a
            // single-threaded COM apartment; the app's loop keeps going.
            std::thread::spawn(move || {
                if let Some(folder) = pick_folder(owner, &initial) {
                    push(Change::Folder(folder.display().to_string()));
                }
                PICKING.store(false, Ordering::Relaxed);
            });
        }
        _ => {}
    }
}

unsafe extern "system" fn browse_start(hwnd: Handle, msg: u32, _lp: isize, data: isize) -> i32 {
    if msg == 1 && data != 0 {
        unsafe {
            SendMessageW(hwnd, 0x0467, 1, data); // BFFM_INITIALIZED -> BFFM_SETSELECTIONW
        }
    }
    0
}

/// The folder picker, opened at `initial`. None when cancelled.
fn pick_folder(owner: Handle, initial: &str) -> Option<PathBuf> {
    let title = wide(tr("作り置きする本のあるフォルダを選んでください"));
    let start = wide(initial);
    let mut display = vec![0u16; 260];
    let info = BrowseInfo {
        owner,
        root: std::ptr::null(),
        display: display.as_mut_ptr(),
        title: title.as_ptr(),
        flags: 0x1 | 0x40 | 0x200, // only folders, new style, no "new folder" button
        callback: Some(browse_start),
        param: if initial.is_empty() { 0 } else { start.as_ptr() as isize },
        image: 0,
    };
    // SAFETY: plain Win32 calls with buffers that outlive them.
    unsafe {
        CoInitializeEx(std::ptr::null(), 0x2);
        let list = SHBrowseForFolderW(&info);
        if list.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(list, buf.as_mut_ptr());
        CoTaskMemFree(list);
        if ok == 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    }
}

fn remember_position(hwnd: Handle) {
    let mut r = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut r) } != 0 {
        if let Ok(mut p) = POSITION.lock() {
            *p = Some((r.left, r.top));
        }
        push(Change::Position(r.left, r.top));
    }
}

unsafe extern "system" fn proc_(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            0x0111 => {
                // WM_COMMAND
                if UI.with(|ui| ui.try_borrow().is_ok_and(|ui| !ui.updating)) && lp != 0 {
                    command(wp & 0xffff, (wp >> 16) as u32);
                }
                0
            }
            0x0138 | 0x0135 => {
                // WM_CTLCOLORSTATIC / BTN: the window's own background.
                SetBkMode(wp as Handle, 1);
                GetSysColorBrush(5)
            }
            0x0010 => {
                remember_position(hwnd);
                DestroyWindow(hwnd);
                0
            }
            0x0232 => {
                remember_position(hwnd);
                0
            }
            0x0002 => {
                HWND.store(0, Ordering::Relaxed);
                UI.with(|ui| {
                    let mut ui = ui.borrow_mut();
                    ui.controls.clear();
                    ui.view = None;
                });
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}