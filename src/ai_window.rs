//! The settings window's "AI生成" and "作り置き" tabs: the AI loop's mode and values, and
//! the folder prebuild (P3b): its folder and subfolders, start / pause-resume / stop,
//! progress, and one line on what it is waiting for. The "作り置き" tab also holds the
//! colored book export, behind its own switch. Like the settings window it shows a
//! `View` the app hands it and queues `Change`s that the app takes on its next poll.
use crate::i18n::tr;
use crate::look::{self, Role, Tone};
use crate::settings::AiMake;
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
    fn SendMessageW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn ShowWindow(hwnd: Handle, how: i32) -> Bool;
    fn EnableWindow(hwnd: Handle, enable: Bool) -> Bool;
    fn SetWindowTextW(hwnd: Handle, text: *const u16) -> Bool;
    fn GetSysColorBrush(index: i32) -> Handle;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn GetWindowRect(hwnd: Handle, rect: *mut Rect) -> Bool;
    fn GetParent(hwnd: Handle) -> Handle;
    fn IsWindowVisible(hwnd: Handle) -> Bool;
    fn SetWindowPos(hwnd: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> Bool;
    fn CreatePopupMenu() -> Handle;
    fn AppendMenuW(menu: Handle, flags: u32, id: usize, text: *const u16) -> Bool;
    fn TrackPopupMenu(menu: Handle, flags: u32, x: i32, y: i32, reserved: i32, hwnd: Handle, rect: *const Rect) -> Bool;
    fn DestroyMenu(menu: Handle) -> Bool;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateFontW(height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, precision: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> Handle;
    fn DeleteObject(object: Handle) -> Bool;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    pub blend: u8,
    pub expression: u8,
}

impl Default for Tuning {
    fn default() -> Self { Self { blend: 100, expression: 0 } }
}

impl Tuning {
    pub fn decode(s: &str) -> Option<Self> {
        let (b, e) = s.split_once(',')?;
        let (blend, expression) = (b.parse::<u8>().ok()?, e.parse::<u8>().ok()?);
        (blend <= 100 && expression <= 100).then_some(Self { blend, expression })
    }
    pub fn encode(self) -> String { format!("{},{}", self.blend, self.expression) }
}

#[test]
fn saved_tuning_is_round_trippable_and_rejects_invalid_values() {
    let t = Tuning { blend: 42, expression: 27 };
    assert_eq!(Tuning::decode(&t.encode()), Some(t));
    assert_eq!(Tuning::decode("101,25"), None);
    assert_eq!(Tuning::decode("52,maybe"), None);
    assert_eq!(Tuning::default().encode(), "100,0");
}

/// What the window shows; the app rebuilds it on every refresh.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// What is chosen can be made: the pack is in place, or it is ComfyUI's.
    pub ai_ready: bool,
    /// Generation of the ready screen on which this one-shot action is allowed.
    pub rerun_generation: Option<u64>,
    pub save_page_generation: Option<u64>,
    /// 0 off, then `AiMake::ALL`.
    pub mode: usize,
    /// GPU 50 % instead of 75 %.
    pub gentle: bool,
    /// Only the largest parts of a screen are made.
    pub few: bool,
    /// The AI parts play at double speed.
    pub fast: bool,
    pub tuning: Tuning,
    /// 0 as `mode`, then `AiMake::ALL`.
    pub binding_mode: usize,
    pub binding_generation: Option<u64>,
    pub binding_label: String,
    /// The page's own choice, when it is another than the menu's.
    pub page_make: Option<&'static str>,
    pub prompt_busy: bool,
    pub prompt_label: String,
    /// The parts are made in ComfyUI: the way to its own settings shows.
    pub comfy: bool,
    /// The strength of blinks and mouths has an effect.
    pub expression_on: bool,
    /// The folder prebuild also runs while the reader is in front.
    pub while_reading: bool,
    pub folder: String,
    /// 0 this folder only, 1 one level of subfolders, 2 all.
    pub depth: usize,
    pub running: bool,
    pub paused: bool,
    /// Per mille.
    pub progress: u16,
    pub status: String,
    /// What the make-ahead is waiting for or what to press, and the same for the page on
    /// screen (each on its own tab).
    pub guide: String,
    pub page_guide: String,
    /// No pack on this PC: the way to the 導入 tab shows.
    pub no_pack: bool,
    pub export: crate::export_job::View,
}

#[derive(Clone, Debug)]
pub enum Change {
    Mode(usize),
    Gentle(bool),
    Few(bool),
    Fast(bool),
    Blend(u8),
    Expression(u8),
    ResetTuning,
    ImportTuning,
    ExportTuning,
    ExportPromptTuning,
    BindingMode(usize),
    SaveBinding(u64),
    ClearBinding(u64),
    EditPrompt,
    ApplyPrompt,
    ResetPrompt,
    OpenPromptSetup,
    /// ComfyUI's own settings (crate::comfy_window).
    OpenComfy,
    ComfyApply { words: crate::comfy::Words, seed: u64 },
    /// Of the higher quality's workflow (true) or the usual one's.
    ComfyPick(bool, PathBuf),
    ComfyExport(bool, PathBuf),
    ComfyReset(bool),
    /// The screen's parts made again, as a preview, with the text typed for them.
    ComfyRemake(u64, String),
    WhileReading(bool),
    Folder(String),
    Depth(usize),
    Start,
    Rerun(u64),
    SavePagePreview(u64),
    PauseResume,
    Stop,
    ExportSource(String),
    /// The folder for the results; None: beside the book.
    ExportTo(Option<String>),
    ExportOutput(usize),
    ExportQuality(usize),
    ExportLimit(usize),
    ExportMotion(usize),
    /// true: the AI motion is made anew.
    ExportStart(bool),
    ExportStop,
    ExportOpen,
}

static HWND: AtomicIsize = AtomicIsize::new(0);
static CHANGES: Mutex<Vec<Change>> = Mutex::new(Vec::new());
static PICKING: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct NotifyHead {
    from: Handle,
    id: usize,
    code: u32,
}

#[repr(C)]
struct TabItem {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: *const u16,
    text_max: i32,
    image: i32,
    param: isize,
}

const CLASS: &str = "ComiColorMate.AiWindow";
/// The pages are laid out for this width, in the settings window's units.
pub const CLIENT_W: i32 = 376;
const ID_MODE: usize = 10;
const ID_GENTLE: usize = 11;
const ID_WHILE: usize = 12;
const ID_FOLDER: usize = 13;
const ID_PICK: usize = 14;
const ID_DEPTH: usize = 15;
const ID_START: usize = 17;
const ID_PAUSE: usize = 18;
const ID_STOP: usize = 19;
const ID_BAR: usize = 20;
const ID_STATUS: usize = 21;
const ID_GUIDE: usize = 22;
const ID_FAST: usize = 23;
const ID_RERUN: usize = 24;
const ID_BLEND: usize = 30;
const ID_EXPRESSION: usize = 31;
const ID_BLEND_PC: usize = 32;
const ID_EXPRESSION_PC: usize = 33;
const ID_TUNING_RESET: usize = 37;
const ID_TUNING_IMPORT: usize = 38;
const ID_TUNING_EXPORT: usize = 39;
const ID_BIND_SCOPE: usize = 40;
const ID_BIND_SAVE: usize = 41;
const ID_BIND_CLEAR: usize = 42;
const ID_BIND_LABEL: usize = 43;
const ID_BIND_MODE: usize = 44;
const ID_PROMPT_ADVANCED: usize = 45;
const ID_PROMPT_STATUS: usize = 48;
const ID_SAVE_PAGE: usize = 49;
const ID_SETUP: usize = 51;
const ID_PAGE_GUIDE: usize = 52;
const ID_COMFY: usize = 54;
const ID_MAKE_NOTE: usize = 53;
/// `ID_MAKE_NOTE` under the menu for reading, where a page's own choice shows too.
const ID_MENU_NOTE: usize = 91;
const ID_LABEL: usize = 90;
const ID_HALVES: usize = 60;
const ID_EXPORT_SOURCE: usize = 62;
const ID_EXPORT_FILE: usize = 63;
const ID_EXPORT_FOLDER: usize = 64;
const ID_EXPORT_OUTPUT: usize = 65;
const ID_EXPORT_QUALITY: usize = 66;
const ID_EXPORT_LIMIT: usize = 67;
const ID_EXPORT_START: usize = 68;
const ID_EXPORT_STOP: usize = 69;
const ID_EXPORT_OPEN: usize = 70;
const ID_EXPORT_BAR: usize = 71;
const ID_EXPORT_STATUS: usize = 72;
const ID_EXPORT_MOTION: usize = 73;
const ID_EXPORT_REDO: usize = 75;
const ID_EXPORT_TO: usize = 92;
const ID_EXPORT_TO_PICK: usize = 93;
const ID_EXPORT_TO_BESIDE: usize = 94;
const ID_PARTS: usize = 79;
const ID_RUN_NAME: usize = 76;
const ID_RUN_CHOICES: usize = 77;
const ID_RUN_STATUS: usize = 78;
/// What an export can be without the AI, before `AiMake::ALL` (the order of
/// `export_job::View`'s numbers).
const MOTIONS: [&str; 2] = ["なし（静止画だけ）", "軽い動き（AIなし・早い）"];
/// The keys not written where they are translated (crate::i18n's tests).
#[cfg(test)]
pub const LISTED: [&str; 5] = [MOTIONS[0], MOTIONS[1], MAKE_NOTE, "オフ", "上の選択と同じ"];
/// What the AI's choices need, readable before one is taken.
const MAKE_NOTE: &str = "このPC: VRAM 12GB以上（12GBは未確認）とAIパックが必要です。\nComfyUI: 別に用意が必要です。絵をそのサーバーに送ります。";
const QUALITIES: [&str; 3] = ["高画質", "標準", "小さめ"];
const LIMITS: [&str; 4] = ["なし", "2MB", "1MB", "512KB"];
const OUTPUTS: [&str; 3] = ["1冊にまとめる（zip）", "ページごとの画像（フォルダー）", "1冊にまとめる（cbz）"];
/// The pages: AI生成, 作り置き, and the book export, the latter's second inner tab.
const PAGE_AHEAD: usize = 1;
const PAGE_EXPORT: usize = 2;
/// In its place while an export runs: how far it is, without the choices.
const PAGE_RUNNING: usize = 3;
/// The inner tabs, on both halves of 作り置き.
const PAGE_HALVES: usize = usize::MAX - 1;
/// How far the shared AI controls move down below the inner tabs.
const HALVES_H: i32 = 28;
/// Controls of every page but the export.
const PAGE_AI: usize = usize::MAX;
/// The "作り置き" tab shows the book export.
static EXPORT_SHOWN: AtomicBool = AtomicBool::new(false);
#[derive(Default)]
struct Ui {
    controls: Vec<(usize, Handle)>,
    view: Option<View>,
    font: Handle,
    /// For the headings.
    bold: Handle,
    scale: f32,
    updating: bool,
    /// The tab page of each control made on one (see `building`).
    pages: Vec<(Handle, usize)>,
    building: Option<usize>,
    /// The shared AI controls stand below the inner tabs.
    lowered: bool,
    /// The page last shown.
    tab: usize,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
    /// The closing pages' fonts, deleted after their controls.
    static DROPPED: RefCell<Vec<Handle>> = const { RefCell::new(Vec::new()) };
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

pub fn push(change: Change) {
    if let Ok(mut c) = CHANGES.lock() {
        c.push(change);
    }
}

/// The AI pages made inside the settings window (its "AI生成" and "作り置き" tabs), at
/// (x, y), w x h in its window units; hidden until `show_embedded`.
pub fn embed(parent: Handle, x: i32, y: i32, w: i32, h: i32, scale: f32) {
    if hwnd() != 0 {
        return;
    }
    unsafe {
        let init = InitControls { size: 8, classes: 0x4 | 0x8 | 0x20 | 0x4000 };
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
        UI.with(|ui| {
            let mut ui = ui.borrow_mut();
            ui.scale = scale;
            ui.view = None;
        });
        let px = |v: i32| (v as f32 * scale) as i32;
        // WS_CHILD | WS_CLIPSIBLINGS, WS_EX_CONTROLPARENT
        let hwnd = CreateWindowExW(0x10000, name.as_ptr(), std::ptr::null(), 0x40000000 | 0x04000000, px(x), px(y), px(w), px(h), parent, 0, instance, std::ptr::null_mut());
        if hwnd == 0 {
            return;
        }
        HWND.store(hwnd, Ordering::Relaxed);
        build(hwnd);
    }
}

/// Shows the embedded pages on one page (0 generate, 1 make ahead), or hides them.
pub fn show_embedded(page: Option<usize>) {
    let h = hwnd();
    if h == 0 {
        return;
    }
    if let Some(page) = page {
        show_tab(if page == PAGE_AHEAD && EXPORT_SHOWN.load(Ordering::Relaxed) { PAGE_EXPORT } else { page });
    }
    unsafe { ShowWindow(h, if page.is_some() { 5 } else { 0 }); }
}

/// Windows went light or dark.
pub fn dress() {
    for (_, control) in UI.with(|ui| ui.try_borrow().map_or_else(|_| Vec::new(), |ui| ui.controls.clone())) {
        look::dress(control);
    }
}

/// Which inner tab "作り置き" shows (the tray opens the export directly).
pub fn show_export(on: bool) {
    EXPORT_SHOWN.store(on, Ordering::Relaxed);
    let h = hwnd();
    if h != 0 && unsafe { IsWindowVisible(h) } != 0 {
        show_tab(if on { PAGE_EXPORT } else { PAGE_AHEAD });
    }
}

/// The window dialogs and file pickers belong to: the settings window.
pub fn owner() -> Handle {
    let h = hwnd();
    if h != 0 { unsafe { GetParent(h) } } else { 0 }
}

fn create(parent: Handle, class: &str, text: &str, style: u32, ex: u32, x: i32, y: i32, w: i32, h: i32, id: usize) -> Handle {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        let s = ui.scale;
        let px = |v: i32| (v as f32 * s) as i32;
        // "&" is a character here, not an underline mark.
        let style = if class == "STATIC" { style | 0x80 } else { style }; // SS_NOPREFIX
        let text = if class == "BUTTON" { text.replace('&', "&&") } else { text.to_owned() };
        let (class, text) = (wide(class), wide(&text));
        let hwnd = unsafe {
            CreateWindowExW(ex, class.as_ptr(), text.as_ptr(), 0x40000000 | 0x10000000 | style, px(x), px(y), px(w), px(h), parent, id as Handle, GetModuleHandleW(std::ptr::null()), std::ptr::null_mut())
        };
        if hwnd != 0 {
            unsafe {
                SendMessageW(hwnd, 0x0030, ui.font as usize, 1); // WM_SETFONT
            }
            look::dress(hwnd);
            ui.controls.push((id, hwnd));
            if let Some(page) = ui.building {
                ui.pages.push((hwnd, page));
            }
        }
        hwnd
    })
}

fn label(parent: Handle, text: &str, x: i32, y: i32, w: i32) {
    create(parent, "STATIC", text, 0, 0, x, y + 3, w, 18, ID_LABEL);
}
/// A group's title on a band, after a mark.
fn heading(parent: Handle, text: &str, y: i32) {
    create(parent, "STATIC", "", 0, 0, 12, y, 4, 21, look::ID_BAR);
    // SS_CENTERIMAGE: in the middle of the band
    embolden(create(parent, "STATIC", &format!(" {text}"), 0x200, 0, 16, y, CLIENT_W - 28, 21, look::ID_HEAD));
}
fn embolden(control: Handle) {
    unsafe {
        SendMessageW(control, 0x0030, UI.with(|ui| ui.borrow().bold) as usize, 1); // WM_SETFONT
    }
}
/// What a control looks like when it is drawn by hand.
fn role(id: usize) -> Role {
    match id {
        ID_START | ID_EXPORT_START | ID_SAVE_PAGE | ID_SETUP => Role::Main,
        ID_BLEND | ID_EXPRESSION => Role::Slider,
        _ => Role::Plain,
    }
}
fn tone(id: usize) -> Tone {
    match id {
        ID_GUIDE | ID_PAGE_GUIDE | ID_MAKE_NOTE | ID_MENU_NOTE | ID_BIND_LABEL | ID_PROMPT_STATUS | ID_RUN_CHOICES => Tone::Note,
        _ => look::part(id).unwrap_or(Tone::Text),
    }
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
    let bold = UI.with(|ui| {
        let s = ui.borrow().scale;
        let face = wide("Yu Gothic UI");
        unsafe { CreateFontW(-(12. * s) as i32, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) }
    });
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.font = font;
        ui.bold = bold;
    });
    let x0 = 12;
    let full = CLIENT_W - 2 * x0;
    let tip = |id: usize, text: &str| crate::settings_window::tooltip(hwnd, ctl(id), text);
    building(Some(PAGE_AI));
    label(hwnd, tr("AI生成補完"), x0, 4, 96);
    combo(hwnd, x0 + 98, 4, full - 98, ID_MODE, &make_names(&["オフ"]));
    tip(ID_MODE, tr("「顔のみ」は顔だけをAIで作り、体はアプリの動きのままなので、早くできます。「高画質」は時間がかかりますが、線がくっきりします"));
    create(hwnd, "STATIC", tr(MAKE_NOTE), 0, 0, x0, 31, full, 34, ID_MENU_NOTE);
    label(hwnd, tr("AIで動かす所"), x0, 69, 96);
    combo(hwnd, x0 + 98, 69, full - 98, ID_PARTS, &[tr("全部（時間がかかる）"), tr("大きい4か所だけ（早い）")]);
    tip(ID_PARTS, tr("1画面に動く人物や顔がたくさんあるときの決め方です。AIで作らない所は、軽い動きのままです。作り置きと本の書き出しにも使います。中止した書き出しは、これを変えると最初から作り直します"));
    // Paces generation on both tabs (reading and make ahead).
    check(hwnd, tr("GPU控えめ（50%）"), x0, 97, 190, ID_GENTLE);
    tip(ID_GENTLE, tr("GPUを休ませながら作ります。発熱・音・画面の重さは減り、時間は長くなります"));
    // Only while there is no pack (refresh).
    button(hwnd, tr("パックを入れる…"), x0 + full - 150, 96, 150, ID_SETUP);
    // In its place while ComfyUI is chosen (refresh).
    button(hwnd, tr("ComfyUIの作り方…"), x0 + full - 150, 96, 150, ID_COMFY);
    tip(ID_COMFY, tr("ComfyUIに送る文・使うワークフロー・シードを変えます"));

    building(Some(0));
    heading(hwnd, tr("動きの見え方"), 127);
    check(hwnd, tr("2倍速で再生（アクション向け）"), x0, 151, full - 92, ID_FAST);
    button(hwnd, tr("初期値"), x0 + full - 86, 150, 86, ID_TUNING_RESET);
    tip(ID_TUNING_RESET, tr("重ね具合を100%、まばたき・口の動きを0%に戻します"));
    label(hwnd, tr("AIアニメの重ね具合"), x0, 179, 150);
    trackbar(hwnd, x0 + 152, 176, full - 152 - 48, ID_BLEND);
    tip(ID_BLEND, tr("100%でAIの動きだけ、下げるほど元の動きが混ざります。すぐ反映されます"));
    create(hwnd, "STATIC", "", 0, 0, x0 + full - 42, 179, 42, 20, ID_BLEND_PC);
    label(hwnd, tr("まばたき・口の動き"), x0, 205, 150);
    trackbar(hwnd, x0 + 152, 202, full - 152 - 48, ID_EXPRESSION);
    tip(ID_EXPRESSION, tr("上げるほど、まばたきや口の動きを意識して作ります。次に作る動きから効きます"));
    create(hwnd, "STATIC", "", 0, 0, x0 + full - 42, 205, 42, 20, ID_EXPRESSION_PC);
    // A whole book uses a preset (the settings window's この作品 tab).
    heading(hwnd, tr("このページだけ変える"), 233);
    create(hwnd, "STATIC", tr("AI生成補完"), 0, 0, x0, 260, 96, 20, ID_BIND_SCOPE);
    combo(hwnd, x0 + 98, 257, full - 98, ID_BIND_MODE, &make_names(&["上の選択と同じ"]));
    create(hwnd, "STATIC", "", 0, 0, x0, 289, full - 136, 18, ID_BIND_LABEL);
    button(hwnd, tr("割り当て"), x0 + full - 128, 285, 62, ID_BIND_SAVE);
    tip(ID_BIND_SAVE, tr("この選択と上の2つの値を、このページ専用の設定にします。ほかのページは変わりません"));
    button(hwnd, tr("解除"), x0 + full - 62, 285, 62, ID_BIND_CLEAR);
    tip(ID_BIND_CLEAR, tr("このページ専用の設定をやめます"));
    button(hwnd, tr("試しに再生成"), x0, 316, (full - 8) / 2, ID_RERUN);
    tip(ID_RERUN, tr("いまの設定で、このページの動きを作り直して見せます。何も変えずに押すと、別の動きになります（「CCM seed」のないワークフローを除く）。保存するまで前の結果は残ります"));
    button(hwnd, tr("このページに保存"), x0 + (full + 8) / 2, 316, (full - 8) / 2, ID_SAVE_PAGE);
    tip(ID_SAVE_PAGE, tr("試した動きを、このページの保存済みの動きと入れ替えます"));
    button(hwnd, tr("ファイル・自由文…"), x0, 347, (full - 8) / 2, ID_PROMPT_ADVANCED);
    create(hwnd, "STATIC", "", 0, 0, x0 + (full + 8) / 2, 345, (full - 8) / 2, 34, ID_PROMPT_STATUS);
    create(hwnd, "STATIC", "", 0, 0, x0, 383, full, 48, ID_PAGE_GUIDE);

    building(Some(PAGE_HALVES));
    let tabs = create(hwnd, "SysTabControl32", "", 0x00010000 | 0x400, 0, x0 - 2, 2, full + 4, HALVES_H - 2, ID_HALVES); // TCS_FIXEDWIDTH
    for (i, name) in [tr("AIの作り置き"), tr("本の書き出し")].into_iter().enumerate() {
        let text = wide(name);
        let item = TabItem { mask: 1, state: 0, state_mask: 0, text: text.as_ptr(), text_max: 0, image: 0, param: 0 };
        unsafe {
            SendMessageW(tabs, 0x133E, i, (&item as *const TabItem) as isize); // TCM_INSERTITEMW
        }
    }
    let px = |v: i32| (v as f32 * UI.with(|ui| ui.borrow().scale)) as isize;
    unsafe { SendMessageW(tabs, 0x1329, 0, px(HALVES_H - 6) << 16 | px(full / 2)); } // TCM_SETITEMSIZE
    look::tabs(tabs, look::Tabs::Halves, bold);

    building(Some(PAGE_AHEAD));
    heading(hwnd, tr("作り置き（フォルダの本を先に作っておく）"), 157);
    // ES_AUTOHSCROLL | ES_READONLY, WS_EX_CLIENTEDGE
    create(hwnd, "EDIT", "", 0x80 | 0x800, 0x200, x0, 185, full - 72, 22, ID_FOLDER);
    button(hwnd, tr("選ぶ…"), x0 + full - 66, 183, 66, ID_PICK);
    label(hwnd, tr("サブフォルダ"), x0, 215, 84);
    combo(hwnd, x0 + 86, 215, 84, ID_DEPTH, &[tr("なし"), tr("1階層"), tr("すべて")]);
    check(hwnd, tr("読書中も作る"), x0 + 186, 215, full - 186, ID_WHILE);
    tip(ID_WHILE, tr("オフのときは、NeeViewが最小化されているか、5分操作がないときだけ作ります"));
    let bw = (full - 16) / 3;
    button(hwnd, tr("開始"), x0, 247, bw, ID_START);
    button(hwnd, tr("一時停止"), x0 + bw + 8, 247, bw, ID_PAUSE);
    button(hwnd, tr("停止"), x0 + 2 * (bw + 8), 247, bw, ID_STOP);
    let progress_bar = |y: i32, h: i32, id: usize| {
        let bar = create(hwnd, "msctls_progress32", "", 1, 0, x0, y, full, h, id); // PBS_SMOOTH
        unsafe {
            SendMessageW(bar, 0x0406, 0, 1000); // PBM_SETRANGE32
        }
        look::progress(bar);
    };
    progress_bar(283, 10, ID_BAR);
    create(hwnd, "STATIC", "", 0, 0, x0, 299, full, 36, ID_STATUS);
    create(hwnd, "STATIC", "", 0, 0, x0, 339, full, 82, ID_GUIDE);

    building(Some(PAGE_EXPORT));
    let half = (full - 8) / 2;
    label(hwnd, tr("着色して動く本を、新しく作ります。元の本は変えません。"), x0, 28, full);
    heading(hwnd, tr("1. 本を選ぶ"), 52);
    create(hwnd, "EDIT", "", 0x80 | 0x800, 0x200, x0, 76, full, 22, ID_EXPORT_SOURCE);
    button(hwnd, tr("本のファイルを選ぶ…"), x0, 101, half, ID_EXPORT_FILE);
    tip(ID_EXPORT_FILE, tr("zip・cbz・rar・cbr・7z・cb7を選べます。rarと7zはWindows 11 23H2以降で読めます"));
    button(hwnd, tr("フォルダーを選ぶ…"), x0 + half + 8, 101, half, ID_EXPORT_FOLDER);
    tip(ID_EXPORT_FOLDER, tr("画像の入ったフォルダーは1冊として書き出します。本のファイルや画像フォルダーが並んでいるフォルダーを選ぶと、その中の本を順に全部書き出します。もう書き出してある本は飛ばします"));
    heading(hwnd, tr("2. 仕上がりを選ぶ"), 133);
    // What each choice gives is in its name; the hover text has the details.
    label(hwnd, tr("動き"), x0, 157, 104);
    combo(hwnd, x0 + 108, 157, full - 108, ID_EXPORT_MOTION, &make_names(&MOTIONS));
    tip(ID_EXPORT_MOTION, tr("軽い動き: 読書中と同じ動きです。動くページは、くり返し動くWebPになります。このPC・ComfyUI: 読書中に作ったAIの動きを入れ、無いページは新しく作ります。1ページに数分かかることがあります。専用の設定があるページは、そちらを使います"));
    create(hwnd, "STATIC", tr(MAKE_NOTE), 0, 0, x0, 184, full, 34, ID_MAKE_NOTE);
    label(hwnd, tr("画質"), x0, 221, 104);
    combo(hwnd, x0 + 108, 221, 84, ID_EXPORT_QUALITY, &QUALITIES.map(tr));
    tip(ID_EXPORT_QUALITY, tr("解像度はどれも元のページと同じです。高画質と標準の動きは毎秒約30コマ、小さめは約12コマで、いちばん軽くなります"));
    label(hwnd, tr("上限/ページ"), x0 + 204, 221, 72);
    combo(hwnd, x0 + 278, 221, full - 278, ID_EXPORT_LIMIT, &[tr(LIMITS[0]), LIMITS[1], LIMITS[2], LIMITS[3]]);
    tip(ID_EXPORT_LIMIT, tr("超えるページは画質を下げます。解像度は下げません。動くページは先にコマ数を減らし、それでも超えるときは静止画にします"));
    label(hwnd, tr("保存の形"), x0, 247, 104);
    combo(hwnd, x0 + 108, 247, full - 108, ID_EXPORT_OUTPUT, &OUTPUTS.map(tr));
    tip(ID_EXPORT_OUTPUT, tr("zipとcbzは中身が同じで、名前の終わりだけが違います。同じ名前があるときは番号を付けます"));
    label(hwnd, tr("保存先"), x0, 273, 56);
    create(hwnd, "EDIT", "", 0x80 | 0x800, 0x200, x0 + 60, 273, full - 60 - 132, 22, ID_EXPORT_TO);
    button(hwnd, tr("選ぶ…"), x0 + full - 126, 272, 54, ID_EXPORT_TO_PICK);
    button(hwnd, tr("元の隣"), x0 + full - 66, 272, 66, ID_EXPORT_TO_BESIDE);
    tip(ID_EXPORT_TO_PICK, tr("選んだフォルダーには、元の本と同じ名前で作ります。アプリを終えると「元の本の隣」に戻ります"));
    tip(ID_EXPORT_TO_BESIDE, tr("元の本と同じ場所に「名前 (color)」で作ります"));
    check(hwnd, tr("キャッシュを利用しない（AIの動きを作り直す）"), x0, 298, full, ID_EXPORT_REDO);
    tip(ID_EXPORT_REDO, tr("普段はオフのままで、保存済みのAIの動きを使って早く作ります。動きが気に入らないときだけオンにすると、別の動きを作って置き換えます。読書中の表示も新しい動きになります"));
    heading(hwnd, tr("3. 書き出す"), 324);
    button(hwnd, tr("書き出す"), x0, 352, 2 * bw + 8, ID_EXPORT_START);
    button(hwnd, tr("保存先を開く"), x0 + 2 * (bw + 8), 352, bw, ID_EXPORT_OPEN);
    create(hwnd, "STATIC", "", 0, 0, x0, 386, full, 60, ID_EXPORT_STATUS);

    building(Some(PAGE_RUNNING));
    heading(hwnd, tr("書き出し中"), 40);
    create(hwnd, "STATIC", "", 0x8000, 0, x0, 72, full, 18, ID_RUN_NAME); // SS_PATHELLIPSIS
    create(hwnd, "STATIC", "", 0, 0, x0, 93, full, 34, ID_RUN_CHOICES);
    progress_bar(136, 16, ID_EXPORT_BAR);
    create(hwnd, "STATIC", "", 0, 0, x0, 162, full, 57, ID_RUN_STATUS);
    button(hwnd, tr("中止"), x0, 228, bw, ID_EXPORT_STOP);
    for id in [ID_START, ID_EXPORT_START, ID_SAVE_PAGE, ID_SETUP, ID_BLEND_PC, ID_EXPRESSION_PC, ID_RUN_NAME, ID_RUN_STATUS] {
        embolden(ctl(id));
    }
    building(None);
    show_tab(0);
}

/// Controls made from now on belong to this tab page (None: always shown).
fn building(page: Option<usize>) {
    UI.with(|ui| ui.borrow_mut().building = page);
}

/// Whether a control made for `page` shows on `tab`.
fn on_page(page: usize, tab: usize, exporting: bool) -> bool {
    match page {
        PAGE_AI => tab != PAGE_EXPORT,
        PAGE_HALVES => tab != 0,
        PAGE_EXPORT => tab == PAGE_EXPORT && !exporting,
        PAGE_RUNNING => tab == PAGE_EXPORT && exporting,
        page => page == tab,
    }
}

fn show_tab(tab: usize) {
    let pages = UI.with(|ui| ui.borrow().pages.clone());
    if tab != 0 {
        unsafe { SendMessageW(ctl(ID_HALVES), 0x130C, usize::from(tab == PAGE_EXPORT), 0); } // TCM_SETCURSEL
    }
    let lower = tab == PAGE_AHEAD;
    let (moves, scale) = UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        (std::mem::replace(&mut ui.lowered, lower) != lower, ui.scale)
    });
    if moves {
        let by = (HALVES_H as f32 * scale) as i32 * if lower { 1 } else { -1 };
        let (mut own, mut at) = (Rect::default(), Rect::default());
        for &(h, _) in pages.iter().filter(|(_, page)| *page == PAGE_AI) {
            unsafe {
                GetWindowRect(hwnd(), &mut own);
                GetWindowRect(h, &mut at);
                SetWindowPos(h, 0, at.left - own.left, at.top - own.top + by, 0, 0, 0x0001 | 0x0004 | 0x0010); // NOSIZE | NOZORDER | NOACTIVATE
            }
        }
    }
    let running = UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.tab = tab;
        ui.view.as_ref().is_some_and(|v| v.export.running)
    });
    for (h, page) in pages {
        unsafe { ShowWindow(h, if on_page(page, tab, running) { 5 } else { 0 }); }
    }
    // The way to the packs shows only while there is none (refresh).
    if UI.with(|ui| ui.borrow().view.as_ref().is_some_and(|v| !v.no_pack)) {
        unsafe { ShowWindow(ctl(ID_SETUP), 0); }
    }
    if UI.with(|ui| ui.borrow().view.as_ref().is_none_or(|v| !v.comfy)) {
        unsafe { ShowWindow(ctl(ID_COMFY), 0); }
    }
}

fn trackbar(parent: Handle, x: i32, y: i32, w: i32, id: usize) {
    let h = create(parent, "msctls_trackbar32", "", 0x00010000 | 0x0010, 0, x, y, w, 23, id);
    unsafe {
        SendMessageW(h, 0x0406, 1, 100 << 16); // TBM_SETRANGE: 0–100
        SendMessageW(h, 0x0415, 0, 10);
    }
}

fn set_slider(id: usize, value: u8) {
    unsafe { SendMessageW(ctl(id), 0x0405, 1, isize::from(value)); }
}

fn slider_move(from: Handle) {
    let updating = UI.with(|ui| ui.try_borrow().map_or(true, |u| u.updating));
    if updating || from == 0 { return; }
    let value = unsafe { SendMessageW(from, 0x0400, 0, 0) }.clamp(0, 100) as u8;
    if from == ctl(ID_BLEND) {
        set_text(ID_BLEND_PC, &format!("{value}%"));
        push(Change::Blend(value));
    }
    if from == ctl(ID_EXPRESSION) {
        set_text(ID_EXPRESSION_PC, &format!("{value}%"));
        push(Change::Expression(value));
    }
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
/// A list with the AI's choices after `first`: the same names in the same order
/// for the reader, a page and an export.
fn make_names(first: &[&'static str]) -> Vec<&'static str> {
    first.iter().copied().chain(AiMake::ALL.map(AiMake::label)).map(tr).collect()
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
    if first || old.as_ref().is_some_and(|o| o.tuning != view.tuning) {
        set_slider(ID_BLEND, view.tuning.blend);
        set_slider(ID_EXPRESSION, view.tuning.expression);
        set_text(ID_BLEND_PC, &format!("{}%", view.tuning.blend));
        set_text(ID_EXPRESSION_PC, &format!("{}%", view.tuning.expression));
    }
    if first || old.as_ref().is_some_and(|o| o.binding_mode != view.binding_mode) {
        set_combo(ID_BIND_MODE, view.binding_mode);
    }
    if first || old.as_ref().is_some_and(|o| o.page_make != view.page_make) {
        set_text(ID_MENU_NOTE, &view.page_make.map_or_else(|| tr(MAKE_NOTE).to_owned(), |make| {
            crate::i18n::trf("このページ専用の設定: {}\nメニューに合わせるには「解除」を押してください。", &[&tr(make)])
        }));
    }
    if first || old.as_ref().is_some_and(|o| o.binding_label != view.binding_label) {
        set_text(ID_BIND_LABEL, &view.binding_label);
    }
    if first || old.as_ref().is_some_and(|o| o.prompt_label != view.prompt_label) {
        set_text(ID_PROMPT_STATUS, if view.prompt_label == tr("標準プロンプトを使用") { "" } else { &view.prompt_label });
    }
    if changed(&|v| v.fast) {
        set_check(ID_FAST, view.fast);
    }
    if changed(&|v| v.few) {
        set_combo(ID_PARTS, usize::from(view.few));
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
    if first || old.as_ref().is_some_and(|o| o.page_guide != view.page_guide) {
        set_text(ID_PAGE_GUIDE, &view.page_guide);
    }
    if changed(&|v| v.no_pack) {
        let here = on_page(PAGE_AI, UI.with(|ui| ui.borrow().tab), view.export.running);
        unsafe { ShowWindow(ctl(ID_SETUP), if view.no_pack && here { 5 } else { 0 }); }
    }
    if changed(&|v| v.comfy) {
        let here = on_page(PAGE_AI, UI.with(|ui| ui.borrow().tab), view.export.running);
        unsafe { ShowWindow(ctl(ID_COMFY), if view.comfy && here { 5 } else { 0 }); }
    }
    let on = view.ai_ready && view.mode != 0;
    // ComfyUI paces itself.
    enable(ID_GENTLE, on && !view.comfy);
    enable(ID_FAST, on);
    enable(ID_RERUN, on && view.rerun_generation.is_some());
    enable(ID_SAVE_PAGE, on && view.save_page_generation.is_some());
    for id in [ID_BLEND, ID_TUNING_RESET] {
        enable(id, on);
    }
    enable(ID_EXPRESSION, on && view.expression_on);
    for id in [ID_BIND_SCOPE, ID_BIND_MODE] {
        enable(id, on);
    }
    enable(ID_BIND_SAVE, on && view.binding_generation.is_some() && !view.prompt_busy);
    enable(ID_BIND_CLEAR, on && view.binding_generation.is_some());
    let export = &view.export;
    let shown = old.as_ref().map(|o| &o.export);
    if shown.is_none_or(|o| o.source != export.source) {
        set_text(ID_EXPORT_SOURCE, &export.source);
    }
    if shown.is_none_or(|o| (&o.source, &o.book) != (&export.source, &export.book)) {
        let name = if export.book.is_empty() { export.source.rsplit(['\\', '/']).next().unwrap_or_default() } else { &export.book };
        set_text(ID_RUN_NAME, name);
    }
    if shown.is_none_or(|o| o.to != export.to) {
        set_text(ID_EXPORT_TO, if export.to.is_empty() { tr("元の本の隣") } else { &export.to });
    }
    for (id, value, before) in [
        (ID_EXPORT_OUTPUT, export.output, shown.map(|o| o.output)),
        (ID_EXPORT_QUALITY, export.quality, shown.map(|o| o.quality)),
        (ID_EXPORT_LIMIT, export.limit, shown.map(|o| o.limit)),
        (ID_EXPORT_MOTION, export.motion, shown.map(|o| o.motion)),
    ] {
        if before != Some(value) {
            set_combo(id, value);
        }
        enable(id, !export.running);
    }
    let choices = |e: &crate::export_job::View| (e.motion, e.quality, e.limit, e.output);
    if shown.is_none_or(|o| choices(o) != choices(export)) {
        let name = |names: &[&'static str], i: usize| names.get(i).map_or("", |n| tr(n));
        let mut parts = vec![make_names(&MOTIONS).get(export.motion).copied().unwrap_or_default().to_owned(), name(&QUALITIES, export.quality).to_owned()];
        if let Some(limit) = LIMITS.get(export.limit).filter(|_| export.limit > 0) {
            parts.push(format!("{} {limit}", tr("上限/ページ")));
        }
        parts.push(name(&OUTPUTS, export.output).to_owned());
        set_text(ID_RUN_CHOICES, &parts.join(" / "));
    }
    if shown.is_none_or(|o| o.progress != export.progress) {
        unsafe {
            SendMessageW(ctl(ID_EXPORT_BAR), 0x0402, usize::from(export.progress), 0); // PBM_SETPOS
        }
    }
    if shown.is_none_or(|o| o.status != export.status) {
        set_text(ID_EXPORT_STATUS, &export.status);
        set_text(ID_RUN_STATUS, &export.status);
    }
    enable(ID_EXPORT_FILE, !export.running);
    enable(ID_EXPORT_FOLDER, !export.running);
    enable(ID_EXPORT_TO_PICK, !export.running);
    enable(ID_EXPORT_TO_BESIDE, !export.running && !export.to.is_empty());
    enable(ID_EXPORT_START, !export.running && !export.source.is_empty());
    enable(ID_EXPORT_STOP, export.running);
    enable(ID_EXPORT_REDO, !export.running && export.motion >= 2);
    enable(ID_EXPORT_OPEN, export.finished);
    // "読書中も作る" holds for the export too.
    enable(ID_WHILE, true);
    for id in [ID_FOLDER, ID_PICK, ID_DEPTH] {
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
    if changed(&|v| v.export.running) && UI.with(|ui| ui.borrow().tab) == PAGE_EXPORT {
        show_tab(PAGE_EXPORT);
    }
}

#[test]
fn a_running_export_takes_the_place_of_its_choices() {
    let on = |page, running| on_page(page, PAGE_EXPORT, running);
    assert!(on(PAGE_EXPORT, false) && !on(PAGE_RUNNING, false));
    assert!(!on(PAGE_EXPORT, true) && on(PAGE_RUNNING, true));
    assert!(on(PAGE_HALVES, true) && !on(PAGE_AI, true));
    assert!(!on_page(PAGE_RUNNING, PAGE_AHEAD, true) && on_page(PAGE_AHEAD, PAGE_AHEAD, true));
}

#[test]
fn rerun_button_uses_only_the_generation_displayed_when_clicked() {
    UI.with(|ui| ui.borrow_mut().view = Some(View { rerun_generation: Some(42), ..View::default() }));
    command(ID_RERUN, 0);
    assert!(matches!(&take_changes()[..], [Change::Rerun(42)]));
    UI.with(|ui| ui.borrow_mut().view = Some(View::default()));
    command(ID_RERUN, 0);
    assert!(take_changes().is_empty());
    UI.with(|ui| ui.borrow_mut().view = None);
}

fn prompt_menu() {
    // No RefCell borrow may survive the native nested menu event loop.
    let Some(view) = UI.with(|ui| ui.borrow().view.clone()) else { return; };
    let owner = hwnd();
    let button = ctl(ID_PROMPT_ADVANCED);
    let mut rect = Rect::default();
    if owner == 0 || button == 0 || unsafe { GetWindowRect(button, &mut rect) } == 0 { return; }
    let on = view.ai_ready && view.mode != 0;
    let can_edit = on && !view.prompt_busy;
    // An empty label is a separator.
    let options = [
        ("ファイルを読み込む", Change::ImportTuning, on),
        ("ファイルに書き出す", Change::ExportTuning, on),
        ("", Change::OpenPromptSetup, false),
        ("ComfyUIの文・ワークフロー・シード…", Change::OpenComfy, true),
        ("", Change::OpenPromptSetup, false),
        ("このPCの自由文: 準備ガイド", Change::OpenPromptSetup, true),
        ("このPCの自由文: 編集", Change::EditPrompt, can_edit),
        ("このPCの自由文: 変換して適用", Change::ApplyPrompt, can_edit),
        ("このPCの自由文: 標準に戻す", Change::ResetPrompt, can_edit),
        ("このPCの自由文: 付けて書き出す", Change::ExportPromptTuning, can_edit),
    ];
    let menu = unsafe { CreatePopupMenu() };
    if menu == 0 { return; }
    for (index, (label, _, enabled)) in options.iter().enumerate() {
        if label.is_empty() {
            unsafe { AppendMenuW(menu, 0x0800, 0, std::ptr::null()); } // MF_SEPARATOR
            continue;
        }
        unsafe { AppendMenuW(menu, if *enabled { 0 } else { 0x0001 }, index + 1, wide(tr(label)).as_ptr()); }
    }
    let chosen = unsafe {
        let result = TrackPopupMenu(menu, 0x0100 | 0x0080, rect.left, rect.bottom, 0, owner, std::ptr::null());
        DestroyMenu(menu);
        result
    };
    if let Some((_, change, true)) = (chosen > 0).then(|| options.get(chosen as usize - 1)).flatten() {
        push(change.clone());
    }
}

fn command(id: usize, code: u32) {
    let (selected, clicked) = (code == 1, code == 0); // CBN_SELCHANGE, BN_CLICKED
    match id {
        ID_PROMPT_ADVANCED if clicked => prompt_menu(),
        ID_MODE if selected => {
            push(Change::Mode(combo_selection(ID_MODE).unwrap_or(0)));
        }
        ID_PARTS if selected => push(Change::Few(combo_selection(ID_PARTS) == Some(1))),
        ID_GENTLE if clicked => push(Change::Gentle(get_check(ID_GENTLE))),
        ID_WHILE if clicked => push(Change::WhileReading(get_check(ID_WHILE))),
        ID_FAST if clicked => push(Change::Fast(get_check(ID_FAST))),
        ID_DEPTH if selected => push(Change::Depth(combo_selection(ID_DEPTH).unwrap_or(0).min(2))),
        ID_COMFY if clicked => push(Change::OpenComfy),
        ID_SETUP if clicked => crate::settings_window::select_tab(crate::settings_window::TAB_SETUP),
        ID_START if clicked => push(Change::Start),
        ID_TUNING_RESET if clicked => push(Change::ResetTuning),
        ID_TUNING_IMPORT if clicked => push(Change::ImportTuning),
        ID_TUNING_EXPORT if clicked => push(Change::ExportTuning),
        ID_SAVE_PAGE if clicked => {
            if let Some(g) = UI.with(|ui| ui.borrow().view.as_ref().and_then(|v| v.save_page_generation)) {
                push(Change::SavePagePreview(g));
            }
        }
        ID_BIND_MODE if selected => push(Change::BindingMode(combo_selection(ID_BIND_MODE).unwrap_or(0))),
        ID_BIND_SAVE | ID_BIND_CLEAR if clicked => {
            if let Some(g) = UI.with(|ui| ui.borrow().view.as_ref().and_then(|v| v.binding_generation)) {
                push(if id == ID_BIND_SAVE { Change::SaveBinding(g) } else { Change::ClearBinding(g) });
            }
        }
        ID_RERUN if clicked => {
            if let Some(g) = UI.with(|ui| ui.borrow().view.as_ref().and_then(|v| v.rerun_generation)) {
                push(Change::Rerun(g));
            }
        }
        ID_PAUSE if clicked => push(Change::PauseResume),
        ID_STOP if clicked => push(Change::Stop),
        ID_PICK if clicked => {
            let initial = UI.with(|ui| ui.borrow().view.as_ref().map(|v| v.folder.clone())).unwrap_or_default();
            picker(move |owner| {
                pick_folder(owner, &initial, tr("作り置きする本のあるフォルダを選んでください"))
                    .map(|f| Change::Folder(f.display().to_string()))
            });
        }
        ID_EXPORT_FILE if clicked => {
            let folder = UI.with(|ui| ui.borrow().view.as_ref().map(|v| v.export.folder())).unwrap_or_default();
            picker(move |owner| crate::ai_preset_file::pick_book(owner, &folder).map(|f| Change::ExportSource(f.display().to_string())));
        }
        ID_EXPORT_FOLDER if clicked => {
            let initial = UI.with(|ui| {
                let ui = ui.borrow();
                let export = ui.view.as_ref().map(|v| &v.export)?;
                Some(if std::path::Path::new(&export.source).is_dir() { export.source.clone() } else { export.folder() })
            }).unwrap_or_default();
            picker(move |owner| {
                pick_folder(owner, &initial, tr("書き出す本の画像フォルダーか、本が並んでいるフォルダーを選んでください"))
                    .map(|f| Change::ExportSource(f.display().to_string()))
            });
        }
        ID_EXPORT_TO_PICK if clicked => {
            let initial = UI.with(|ui| {
                let ui = ui.borrow();
                let export = ui.view.as_ref().map(|v| &v.export)?;
                Some(if export.to.is_empty() { export.folder() } else { export.to.clone() })
            }).unwrap_or_default();
            picker(move |owner| {
                pick_folder(owner, &initial, tr("書き出した本を入れるフォルダーを選んでください"))
                    .map(|f| Change::ExportTo(Some(f.display().to_string())))
            });
        }
        ID_EXPORT_TO_BESIDE if clicked => push(Change::ExportTo(None)),
        ID_EXPORT_OUTPUT if selected => push(Change::ExportOutput(combo_selection(ID_EXPORT_OUTPUT).unwrap_or(0))),
        ID_EXPORT_QUALITY if selected => push(Change::ExportQuality(combo_selection(ID_EXPORT_QUALITY).unwrap_or(0))),
        ID_EXPORT_LIMIT if selected => push(Change::ExportLimit(combo_selection(ID_EXPORT_LIMIT).unwrap_or(0))),
        ID_EXPORT_MOTION if selected => push(Change::ExportMotion(combo_selection(ID_EXPORT_MOTION).unwrap_or(0))),
        ID_EXPORT_START if clicked => push(Change::ExportStart(get_check(ID_EXPORT_REDO))),
        ID_EXPORT_STOP if clicked => push(Change::ExportStop),
        ID_EXPORT_OPEN if clicked => push(Change::ExportOpen),
        _ => {}
    }
}

/// A file or folder dialog on its own thread: it runs its own message loop and
/// needs a single-threaded COM apartment; the app's loop keeps going.
fn picker(pick: impl FnOnce(Handle) -> Option<Change> + Send + 'static) {
    if PICKING.swap(true, Ordering::Relaxed) {
        return;
    }
    let owner = owner();
    std::thread::spawn(move || {
        if let Some(change) = pick(owner) {
            push(change);
        }
        PICKING.store(false, Ordering::Relaxed);
    });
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
fn pick_folder(owner: Handle, initial: &str, title: &str) -> Option<PathBuf> {
    let title = wide(title);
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
            0x0114 => { slider_move(lp); 0 }
            0x004E => {
                // WM_NOTIFY: TCN_SELCHANGE of the inner tabs
                if let Some(done) = look::custom_draw(lp, role) {
                    return done;
                }
                let h = &*(lp as *const NotifyHead);
                if h.id == ID_HALVES && h.code == (-551i32) as u32 {
                    show_export(SendMessageW(h.from, 0x130B, 0, 0) == 1); // TCM_GETCURSEL
                }
                0
            }
            0x0133 | 0x0134 => {
                // WM_CTLCOLOREDIT / LISTBOX
                look::field_color(wp as Handle).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
            }
            0x0014 => {
                // WM_ERASEBKGND
                if look::erase(hwnd, wp as Handle, 0) { 1 } else { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            0x0138 | 0x0135 => {
                // WM_CTLCOLORSTATIC / BTN
                look::text_color(wp as Handle, tone(look::id_of(lp)))
            }
            0x0002 => {
                HWND.store(0, Ordering::Relaxed);
                let fonts = UI.with(|ui| {
                    let mut ui = ui.borrow_mut();
                    ui.controls.clear();
                    ui.pages.clear();
                    ui.building = None;
                    ui.lowered = false;
                    ui.view = None;
                    [std::mem::take(&mut ui.font), std::mem::take(&mut ui.bold)]
                });
                DROPPED.with(|d| d.borrow_mut().extend(fonts));
                0
            }
            0x0082 => {
                // WM_NCDESTROY: the controls that used the fonts are gone.
                for font in DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut())) {
                    DeleteObject(font);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}