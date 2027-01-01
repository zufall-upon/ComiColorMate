//! The small settings window: modeless, topmost, out of the taskbar. Coloring
//! and motion keep running while it is open, and every change applies at
//! once. The window only shows a `View` the app hands it and queues `Change`s
//! that the app's loop takes on its next poll.
use crate::app_update::Action;
use crate::look::{self, Role, Tone};
use crate::i18n::{tr, trf};
use crate::settings::{Mode, MotionProfile, FREQUENCIES, SPEEDS};
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

type Handle = isize;
type Bool = i32;
type Lresult = isize;
type WndProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> Lresult;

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
struct NmHdr {
    from: Handle,
    id: usize,
    code: u32,
}
#[repr(C)]
struct TcItem {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: *const u16,
    text_max: i32,
    image: i32,
    param: isize,
}
#[repr(C)]
struct InitControls {
    size: u32,
    classes: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WinClass) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: *mut std::ffi::c_void,
    ) -> Handle;
    fn DefWindowProcW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn DestroyWindow(hwnd: Handle) -> Bool;
    fn SendMessageW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
    fn ShowWindow(hwnd: Handle, how: i32) -> Bool;
    fn GetWindowLongW(hwnd: Handle, index: i32) -> i32;
    fn SetWindowLongW(hwnd: Handle, index: i32, value: i32) -> i32;
    fn EnableWindow(hwnd: Handle, enable: Bool) -> Bool;
    fn SetWindowTextW(hwnd: Handle, text: *const u16) -> Bool;
    fn GetWindowTextW(hwnd: Handle, text: *mut u16, max: i32) -> i32;
    fn SetWindowPos(hwnd: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> Bool;
    fn SetForegroundWindow(hwnd: Handle) -> Bool;
    fn GetDpiForSystem() -> u32;
    fn GetSysColorBrush(index: i32) -> Handle;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: Bool, ex: u32) -> Bool;
    fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, ini: u32) -> Bool;
    fn MessageBoxW(hwnd: Handle, text: *const u16, title: *const u16, flags: u32) -> i32;
    fn IsWindowVisible(hwnd: Handle) -> Bool;
    fn GetWindowRect(hwnd: Handle, rect: *mut Rect) -> Bool;
    fn MonitorFromRect(rect: *const Rect, flags: u32) -> Handle;
    fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfo) -> Bool;
    fn GetParent(hwnd: Handle) -> Handle;
    fn SetScrollInfo(hwnd: Handle, bar: i32, info: *const ScrollInfo, redraw: Bool) -> i32;
    fn GetScrollInfo(hwnd: Handle, bar: i32, info: *mut ScrollInfo) -> Bool;
    fn RedrawWindow(hwnd: Handle, rect: *const Rect, region: Handle, flags: u32) -> Bool;
}
#[repr(C)]
struct MinMaxInfo {
    reserved: [i32; 2],
    max_size: [i32; 2],
    max_position: [i32; 2],
    min_track: [i32; 2],
    max_track: [i32; 2],
}
#[repr(C)]
#[derive(Default)]
struct ScrollInfo {
    size: u32,
    mask: u32,
    min: i32,
    max: i32,
    page: u32,
    pos: i32,
    track: i32,
}
type SubclassProc = unsafe extern "system" fn(Handle, u32, usize, isize, usize, usize) -> Lresult;
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        precision: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> Handle;
    fn DeleteObject(object: Handle) -> Bool;
}
#[link(name = "comctl32")]
unsafe extern "system" {
    fn InitCommonControlsEx(init: *const InitControls) -> Bool;
    fn SetWindowSubclass(hwnd: Handle, proc_: SubclassProc, id: usize, data: usize) -> Bool;
    fn DefSubclassProc(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// What the window shows. The app rebuilds it on every poll; the window
/// redraws only what changed.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// The book in front, as its name, or None when no book is open.
    pub book: Option<String>,
    /// Presets (id, name), the open book's (None: the global settings) and
    /// whether its values were changed since it was saved.
    pub presets: Vec<(u32, String)>,
    pub preset: Option<u32>,
    pub preset_changed: bool,
    /// "この作品では着色しない／アニメしない".
    pub skip_color: bool,
    pub skip_motion: bool,
    /// One line at the top: what is on now.
    pub summary: String,
    /// The motion engine in effect (the light analysis or the GPU pack).
    pub engine_lite: bool,
    /// Books using a preset: (assignment key, "book → preset").
    pub books: Vec<(String, String)>,
    pub profile: MotionProfile,
    pub lite_ready: bool,
    pub gpu_ready: bool,
    pub ai_model: Option<crate::ai_loop::Model>,
    pub models: Vec<(String, bool)>,
    pub model: usize,
    pub strengths: Vec<u8>,
    pub strength: usize,
    pub devices: Vec<String>,
    pub device: usize,
    pub web: bool,
    pub generic: bool,
    pub sana_fields: Vec<(String, Vec<String>)>,
    pub sana: [u8; 5],
    pub sana_ready: bool,
    pub sana_selected: bool,
    /// "motion" or "sana" while a pack downloads.
    pub installing: Option<crate::installer::Pack>,
    /// The download's progress line and bar (per mille, None while it has no measure).
    pub install_progress: Option<(String, Option<u16>)>,
    /// The fast AniSora path made from the installed pack.
    pub fast: crate::fast_pack::Status,
    pub cache_bytes: u64,
    /// Index in app::PREFETCH_PAGES.
    pub prefetch_pages: usize,
    /// NeeView's page script is an old version (it sends only two screens).
    pub script_outdated: bool,
    pub can_clear_book: bool,
    /// A deletion is running.
    pub cache_busy: bool,
    /// What the last deletion did, shown under the buttons.
    pub cache_message: String,
    pub colors: Colors,
    /// Index in gif_record::MP4_SECONDS.
    pub mp4_length: usize,
    /// A GIF or MP4 of the page is being recorded or made.
    pub gif_busy: bool,
    /// The recording's progress or result, shown under its buttons.
    pub gif_message: String,
    /// "更新" on the data tab.
    pub update: crate::app_update::View,
    /// Where the window was last left (screen pixels, top left).
    pub position: Option<(i32, i32)>,
    /// Its height when last left (screen pixels, frame included).
    pub height: Option<i32>,
    /// Index in i18n::SETTINGS.
    pub language: usize,
    /// Where ComfyUI is, for the AI parts chosen to be made there.
    pub comfy_address: String,
    pub comfy_shares_gpu: bool,
    /// What the connection check said.
    pub comfy_status: String,
    /// Index in look::THEMES.
    pub theme: usize,
}

/// Where the open book's colors come from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Colors {
    /// The page on screen was in color from the start.
    pub can_pick: bool,
    /// They follow a page the reader chose.
    pub picked: bool,
    /// Why the last choice did not work.
    pub message: String,
}

#[derive(Clone, Debug)]
pub enum Change {
    /// The open book's colors follow the page on screen (true) or its cover again.
    PickColors(bool),
    BookColor(bool),
    BookMotion(bool),
    /// The open book uses this preset (None: the global settings).
    UsePreset(Option<u32>),
    /// The current values into the book's preset, or back to it.
    SavePreset,
    RevertPreset,
    /// A new preset of the current values (the open book uses it), by name.
    NewPreset(String),
    RenamePreset(String),
    DeletePreset,
    /// Make the fast AniSora files (true) or remove them.
    FastPack(bool),
    /// The book of this assignment key goes back to the global settings.
    DeleteBook(String),
    Profile(MotionProfile),
    Model(usize),
    Strength(usize),
    Device(usize),
    Web(bool),
    /// Toggle following the previously active program.
    Generic,
    Sana(usize, u8),
    Install(crate::installer::Pack),
    Uninstall(crate::installer::Pack),
    RegisterNeeView,
    /// A button or check box of "更新".
    Update(crate::app_update::Action),
    /// Confirmed in this window: true = every book.
    ClearCache(bool),
    /// Record the page on screen as a GIF.
    RecordGif,
    /// The same as an animated WebP.
    RecordWebp,
    /// The same as an MP4; index in gif_record::MP4_SECONDS.
    RecordMp4(usize),
    Mp4Length(usize),
    /// Show the saved GIF or MP4 (or its folder) in Explorer.
    RevealGif,
    RevealWanPack,
    /// Open ComiColorMate.log (cache hits and misses, with reasons).
    OpenLog,
    /// Index in app::PREFETCH_PAGES.
    PrefetchPages(usize),
    /// The window was moved or closed here (screen pixels, top left).
    Position(i32, i32),
    /// Its height then (screen pixels, frame included).
    Height(i32),
    /// Another tab is shown (index in TABS).
    Tab(usize),
    /// Index in i18n::SETTINGS.
    Language(usize),
    /// The address as typed (the field was left).
    ComfyAddress(String),
    ComfySharesGpu(bool),
    /// Ask the server at the typed address who it is.
    ComfyCheck(String),
    /// Index in look::THEMES.
    Theme(usize),
    /// The first start's window: started with these choices, or closed.
    Welcome(Option<crate::welcome::Choice>),
}

static HWND: AtomicIsize = AtomicIsize::new(0);
static CHANGES: Mutex<Vec<Change>> = Mutex::new(Vec::new());

struct Ctl {
    id: usize,
    hwnd: Handle,
    /// usize::MAX: shown on every tab.
    tab: usize,
    /// Where it sits with the tab scrolled to the top, and its height on screen
    /// (window units before scaling).
    x: i32,
    y: i32,
    h: i32,
    /// The "詳細設定" part it is in (shown when that part is open).
    more: Option<usize>,
}

#[derive(Default)]
struct Ui {
    controls: Vec<Ctl>,
    view: Option<View>,
    tab: usize,
    font: Handle,
    /// For the headings.
    bold: Handle,
    scale: f32,
    /// True while the window sets control values itself.
    updating: bool,
    /// Controls kept hidden even on their own tab.
    hidden: Vec<usize>,
    /// The hover tips' window.
    tip: Handle,
    /// How far the tab's content is scrolled (window units).
    offset: i32,
    /// The bottom of the scrolling view (window units): follows the window's height.
    bottom: i32,
    /// Where the dark strip with the tabs ends (screen pixels).
    strip: i32,
    /// The window's width and least height (screen pixels): only the height changes.
    frame: (i32, i32),
    /// Controls made from now on go in this "詳細設定" part.
    building_more: Option<usize>,
    /// The first control under "更新" on the data tab, and where that group starts.
    data_rest: usize,
    data_top: i32,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
    /// The closing window's fonts, deleted after its controls.
    static DROPPED: RefCell<Vec<Handle>> = const { RefCell::new(Vec::new()) };
}

/// The open settings window, or 0. Window tracking treats it as part of the
/// app, not as a reader.
pub fn hwnd() -> Handle {
    HWND.load(Ordering::Relaxed)
}

/// The settings window, the AI window, or one of their dialogs.
pub fn is_settings(hwnd: Handle) -> bool {
    if hwnd != 0 && hwnd == crate::welcome::hwnd() {
        return true;
    }
    let comfy = crate::comfy_window::hwnd();
    if comfy != 0 && hwnd != 0 && (hwnd == comfy || unsafe { GetParent(hwnd) } == comfy) {
        return true;
    }
    let own = HWND.load(Ordering::Relaxed);
    (own != 0 && (hwnd == own || unsafe { GetParent(hwnd) } == own)) || crate::ai_window::is_own(hwnd)
}

pub fn take_changes() -> Vec<Change> {
    CHANGES.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default()
}

pub(crate) fn push(change: Change) {
    if let Ok(mut c) = CHANGES.lock() {
        c.push(change);
    }
}

const CLASS: &str = "ComiColorMate.Settings";
const TAB_BOOK: usize = 0;
const TAB_MOTION: usize = 1;
const TAB_COLOR: usize = 2;
const TAB_AI: usize = 3;
const TAB_AHEAD: usize = 4;
pub const TAB_SETUP: usize = 5;
pub const TAB_DATA: usize = 6;
const TABS: [&str; 7] = ["この作品", "動き", "着色", "AI生成", "作り置き", "導入", "データ"];
/// The tabs showing the AI window's pages (ai_window::embed): (tab, page).
pub const AI_TABS: [(usize, usize); 2] = [(TAB_AI, 0), (TAB_AHEAD, 1)];
/// The tab shown last; the app saves it (Change::Tab) and gives it back (start_tab).
static LAST_TAB: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(TAB_MOTION);
/// Whether each "詳細設定" part (0 motion, 1 coloring) is open; kept while the app runs.
static MORE: [std::sync::atomic::AtomicBool; 2] = [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(false)];
const CLIENT_W: i32 = 400;
/// The tabs' content is laid out for this width; the scroll bar sits beside it.
const WINDOW_W: i32 = CLIENT_W + 16;
/// The client height of a new window (window units); it can be made taller or shorter.
const CLIENT_H: i32 = 528;
/// The least client height (window units): the AI pages fit (they do not scroll).
const MIN_CLIENT_H: i32 = CLIENT_H;
/// The area under the tab headers where the content scrolls.
const VIEW_TOP: i32 = TOP + 32;
const VIEW_MARGIN: i32 = 14;
const ID_SCROLL: usize = 12;
const ID_AI_WINDOW: usize = 207;
/// Room above the tabs for the summary and what the settings apply to.
const TOP: i32 = 48;
const ID_SUMMARY: usize = 11;
const ID_TARGET: usize = 13;
const ID_SAVE_TOP: usize = 14;

// Control ids.
const ID_TAB: usize = 10;
const ID_BOOK: usize = 100;
const ID_PRESET: usize = 101;
const ID_COLOR_ON: usize = 103;
const ID_MOTION_ON: usize = 104;
const ID_PRESET_STATE: usize = 105;
const ID_PRESET_SAVE: usize = 112;
const ID_PRESET_REVERT: usize = 113;
const ID_PRESET_DELETE: usize = 114;
const ID_PRESET_NAME: usize = 115;
const ID_PRESET_NEW: usize = 116;
const ID_PRESET_RENAME: usize = 117;
const ID_LIST: usize = 107;
const ID_DELETE_BOOK: usize = 108;
const ID_GIF: usize = 109;
const ID_GIF_OPEN: usize = 110;
const ID_GIF_STATE: usize = 111;
const ID_PICK: usize = 118;
const ID_PICK_UNDO: usize = 119;
const ID_PICK_STATE: usize = 120;
const ID_MP4: usize = 121;
const ID_MP4_LENGTH: usize = 122;
const ID_WEBP: usize = 123;
const ID_ENGINE: usize = 200;
const ID_FREQ: usize = 201;
const ID_SIZE: usize = 202;
const ID_SPEED: usize = 203;
const ID_SPEED_VALUE: usize = 204;
const ID_EXPR: usize = 205;
const ID_SFX: usize = 206;
const ID_FPS60: usize = 208;
const ID_MODE: usize = 210; // ..213
const ID_MODE_SIZE: usize = 213; // ..216
const ID_DET: usize = 240; // ..245
const ID_DET_VALUE: usize = 245; // ..250
const ID_DET_RESET: usize = 230;
const ID_DET_LABEL: usize = 250; // ..255
const ID_LANG: usize = 420;
const ID_THEME: usize = 421;
const ID_COMFY_ADDRESS: usize = 423;
const ID_COMFY_SHARES_GPU: usize = 426;
const ID_COMFY_CHECK: usize = 424;
const ID_COMFY_STATE: usize = 425;
const ID_COMFY_OPEN: usize = 427;
const ID_MODEL: usize = 300;
const ID_STRENGTH: usize = 301;
const ID_DEVICE: usize = 302;
const ID_WEB: usize = 303;
const ID_GENERIC: usize = 304;
const ID_SANA: usize = 310; // ..315
const ID_LITE_STATE: usize = 400;
const ID_GPU_STATE: usize = 401;
const ID_GPU_BTN: usize = 402;
const ID_SANA_STATE: usize = 403;
const ID_SANA_BTN: usize = 404;
const ID_NEEVIEW: usize = 405;
const ID_GPU_BAR: usize = 406;
const ID_GPU_DETAIL: usize = 407;
const ID_SANA_BAR: usize = 408;
const ID_SANA_DETAIL: usize = 409;
const ID_AI_STATE: usize = 410;
const ID_AI_BTN: usize = 411;
const ID_AI_BAR: usize = 412;
const ID_AI_DETAIL: usize = 413;
const ID_FAST_STATE: usize = 414;
const ID_FAST_BTN: usize = 415;
const ID_CACHE_STATE: usize = 500;
const ID_CLEAR_BOOK: usize = 501;
const ID_CLEAR_ALL: usize = 502;
const ID_CLEAR_ALL_YES: usize = 503;
const ID_CLEAR_ALL_NO: usize = 504;
const ID_CACHE_NOTE: usize = 505;
const ID_CACHE_RESULT: usize = 506;
const ID_OPEN_LOG: usize = 507;
const ID_LOG_NOTE: usize = 508;
const ID_PREFETCH: usize = 509;
const ID_PREFETCH_NOTE: usize = 510;
const ID_PREFETCH_WARN: usize = 511;
const ID_NEEVIEW_NOTE: usize = 512;
const ID_MORE: usize = 520;
const ID_SANA_HEAD: usize = 522;
const ID_UPDATE_VERSION: usize = 600;
const ID_UPDATE_CHECK: usize = 601;
const ID_UPDATE_AUTO: usize = 602;
const ID_UPDATE_NOTE: usize = 603;
const ID_UPDATE_STATE: usize = 604;
const ID_UPDATE_GO: usize = 605;
const ID_UPDATE_SKIP: usize = 606;
const ID_UPDATE_PAGE: usize = 607;
const ID_UPDATE_BAR: usize = 608;
const ID_UPDATE_DETAIL: usize = 609;
const ID_UPDATE_RESTORE: usize = 610;
const ID_UPDATE_NV_WARN: usize = 611;
const ID_UPDATE_NEEVIEW: usize = 612;
/// Where the data tab's other groups are built; they move down under "更新".
const DATA_REST: i32 = 38;
const ID_LABEL: usize = 900;

/// Detection sliders: label, range, and the profile field.
const DETECTION: [(&str, i32, i32); 5] = [
    ("顔のしきい値", 10, 90),
    ("体に重なる顔", 10, 90),
    ("体のしきい値", 10, 90),
    ("頭の範囲（上へ）", 0, 100),
    ("自動の基準", 10, 90),
];
const MODE_IDS: [&str; 3] = ["head_slide", "shaft_bob", "hip_bob_aggressive"];
const MODE_NAMES: [&str; 3] = ["頭のスライド", "棒に沿う動き", "腰の揺れ（強め）"];
/// The size combo, in order of panel_motion::SIZES.
pub(crate) const SIZE_NAMES: [&str; 3] = ["size|控えめ", "size|ふつう", "size|大きめ"];
/// What each of them moves, shown under its row and as its tooltip.
const MODE_WHAT: [&str; 3] = [
    "頭が手元の物に沿って前後にすべる",
    "棒状の物に沿って下半身が動く",
    "腰が大きめに上下に揺れる",
];

fn detection(p: &MotionProfile, i: usize) -> u8 {
    [p.face_score, p.face_in_body, p.body_score, p.head_up, p.auto_score][i]
}
fn set_detection(p: &mut MotionProfile, i: usize, v: u8) {
    match i {
        0 => p.face_score = v,
        1 => p.face_in_body = v,
        2 => p.body_score = v,
        3 => p.head_up = v,
        _ => p.auto_score = v,
    }
}

/// Opens the window, or brings it forward when it is already open.
pub fn open(view: View) {
    let existing = hwnd();
    if existing != 0 {
        unsafe {
            ShowWindow(existing, 5);
            SetForegroundWindow(existing);
        }
        refresh(&view);
        return;
    }
    unsafe {
        let init = InitControls { size: 8, classes: 0x4 | 0x8 | 0x4000 };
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
            brush: GetSysColorBrush(5), // COLOR_WINDOW
            menu: std::ptr::null(),
            name: name.as_ptr(),
        };
        RegisterClassW(&class); // fails harmlessly when already registered
        let scale = GetDpiForSystem().max(96) as f32 / 96.;
        #[cfg(test)]
        let scale = std::env::var("CCM_SHOT_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(scale);
        UI.with(|ui| {
            let mut ui = ui.borrow_mut();
            ui.scale = scale;
            ui.view = None;
            ui.tab = LAST_TAB.load(Ordering::Relaxed);
            ui.bottom = CLIENT_H - VIEW_MARGIN;
        });
        let style = 0x00C00000 | 0x00080000 | 0x00040000; // WS_CAPTION | WS_SYSMENU | WS_THICKFRAME
        let ex = 0x8 | 0x80; // WS_EX_TOPMOST | WS_EX_TOOLWINDOW
        let mut r = Rect { left: 0, top: 0, right: (WINDOW_W as f32 * scale) as i32, bottom: (CLIENT_H as f32 * scale) as i32 };
        AdjustWindowRectEx(&mut r, style, 0, ex);
        let (w, frame_h) = (r.right - r.left, r.bottom - r.top - (CLIENT_H as f32 * scale) as i32);
        let least = frame_h + (MIN_CLIENT_H as f32 * scale) as i32;
        UI.with(|ui| ui.borrow_mut().frame = (w, least));
        let h = view.height.map_or(r.bottom - r.top, |h| h.max(least));
        // Bottom right of the work area, beside the tray.
        let mut work = Rect::default();
        SystemParametersInfoW(0x30, 0, (&mut work as *mut Rect).cast(), 0);
        let (x, y) = match view.position {
            Some((x, y)) => on_screen(x, y, w, h),
            None => (work.right - w - 12, work.bottom - h - 12),
        };
        let title = wide(tr("ComiColorMate の設定"));
        let hwnd = CreateWindowExW(ex, name.as_ptr(), title.as_ptr(), style, x, y, w, h, 0, 0, instance, std::ptr::null_mut());
        if hwnd == 0 {
            return;
        }
        HWND.store(hwnd, Ordering::Relaxed);
        look::follow();
        look::frame(hwnd);
        build(hwnd);
        // Made for CLIENT_H: the remembered height may differ.
        resized(h - frame_h);
        refresh(&view);
        show_tab(LAST_TAB.load(Ordering::Relaxed));
        ShowWindow(hwnd, 5);
        SetForegroundWindow(hwnd);
    }
}

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

/// Brings a remembered position back inside the work area of the nearest
/// monitor (a monitor may have been unplugged or rearranged since).
fn on_screen(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let r = Rect { left: x, top: y, right: x + w, bottom: y + h };
    let mut info = MonitorInfo { size: std::mem::size_of::<MonitorInfo>() as u32, ..Default::default() };
    unsafe {
        let monitor = MonitorFromRect(&r, 2); // MONITOR_DEFAULTTONEAREST
        if monitor == 0 || GetMonitorInfoW(monitor, &mut info) == 0 {
            return (x, y);
        }
    }
    let a = info.work;
    let x = x.min(a.right - w).max(a.left);
    let y = y.min(a.bottom - h).max(a.top);
    (x, y)
}

fn remember_position(hwnd: Handle) {
    let mut r = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut r) } != 0 {
        push(Change::Position(r.left, r.top));
        push(Change::Height(r.bottom - r.top));
    }
}

#[repr(C)]
struct ToolInfo {
    size: u32,
    flags: u32,
    hwnd: Handle,
    id: usize,
    rect: Rect,
    instance: Handle,
    text: *const u16,
    param: isize,
    reserved: *mut std::ffi::c_void,
}

/// A hover tip on one control. The tip window copies the text.
pub(crate) fn tooltip(parent: Handle, control: Handle, text: &str) {
    let tip = UI.with(|ui| ui.borrow().tip);
    let tip = if tip != 0 {
        tip
    } else {
        let class = wide("tooltips_class32");
        let tip = unsafe {
            // WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX, above the topmost window.
            CreateWindowExW(0x8, class.as_ptr(), std::ptr::null(), 0x8000_0000 | 0x1 | 0x2, 0, 0, 0, 0, parent, 0, GetModuleHandleW(std::ptr::null()), std::ptr::null_mut())
        };
        if tip == 0 {
            return;
        }
        unsafe {
            SendMessageW(tip, 0x0418, 0, 320); // TTM_SETMAXTIPWIDTH
            SendMessageW(tip, 0x0403, 2, 20_000); // TTM_SETDELAYTIME, TTDT_AUTOPOP: time to read the long ones
        }
        look::dress(tip);
        UI.with(|ui| ui.borrow_mut().tip = tip);
        tip
    };
    let text = wide(text);
    let info = ToolInfo {
        size: std::mem::size_of::<ToolInfo>() as u32,
        flags: 0x1 | 0x10, // TTF_IDISHWND | TTF_SUBCLASS
        hwnd: parent,
        id: control as usize,
        rect: Rect::default(),
        instance: 0,
        text: text.as_ptr(),
        param: 0,
        reserved: std::ptr::null_mut(),
    };
    unsafe {
        SendMessageW(tip, 0x0432, 0, &info as *const ToolInfo as isize); // TTM_ADDTOOLW
    }
}

/// Closes the window (it opens again in the new language).
pub fn close() {
    let h = hwnd();
    if h != 0 {
        unsafe {
            DestroyWindow(h);
        }
    }
}

/// Light or dark was chosen, here or in Windows: the open window follows.
pub fn recolor() {
    let h = hwnd();
    if h == 0 || !look::follow() {
        return;
    }
    look::frame(h);
    let (controls, tip) = UI.with(|ui| ui.try_borrow().map_or_else(|_| Default::default(), |ui| (ui.controls.iter().map(|c| c.hwnd).collect::<Vec<_>>(), ui.tip)));
    for control in controls.into_iter().chain(Some(tip).filter(|t| *t != 0)) {
        look::dress(control);
    }
    crate::ai_window::dress();
    unsafe { RedrawWindow(h, std::ptr::null(), 0, 0x1 | 0x4 | 0x80); } // INVALIDATE | ERASE | ALLCHILDREN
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

fn create(parent: Handle, class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize, tab: usize) -> Handle {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        let s = ui.scale;
        let px = |v: i32| (v as f32 * s) as i32;
        let y = if tab == usize::MAX && id != ID_TAB { y } else { y + TOP };
        let class_name = class;
        // "&" is a character here, not an underline mark.
        let style = if class == "STATIC" { style | 0x80 } else { style }; // SS_NOPREFIX
        let text = if class == "BUTTON" { text.replace('&', "&&") } else { text.to_owned() };
        let class = wide(class);
        let text = wide(&text);
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                0x40000000 | 0x10000000 | style, // WS_CHILD | WS_VISIBLE
                px(x),
                px(y),
                px(w),
                px(h),
                parent,
                id as Handle,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null_mut(),
            )
        };
        if hwnd != 0 {
            unsafe {
                SendMessageW(hwnd, 0x0030, ui.font as usize, 1); // WM_SETFONT
                look::dress(hwnd);
                // The wheel scrolls the tab, not the value under the pointer.
                if class_name == "COMBOBOX" || class_name == "msctls_trackbar32" {
                    SetWindowSubclass(hwnd, wheel_to_parent, 1, 0);
                }
            }
            let h = if class_name == "COMBOBOX" { 24 } else { h };
            let more = ui.building_more;
            ui.controls.push(Ctl { id, hwnd, tab, x, y, h, more });
        }
        hwnd
    })
}

fn label(parent: Handle, text: &str, x: i32, y: i32, w: i32, tab: usize) -> Handle {
    create(parent, "STATIC", text, 0x100, x, y + 3, w, 18, ID_LABEL, tab) // SS_NOTIFY: for the hover tips
}
fn note(parent: Handle, text: &str, x: i32, y: i32, w: i32, tab: usize) {
    create(parent, "STATIC", text, 0, x, y + 3, w, 18, look::ID_NOTE, tab);
}
/// A group's title on a band, after a mark.
fn heading(parent: Handle, text: &str, y: i32, tab: usize) {
    create(parent, "STATIC", "", 0, 20, y, 4, 21, look::ID_BAR, tab);
    // SS_CENTERIMAGE: in the middle of the band
    embolden(create(parent, "STATIC", &format!(" {text}"), 0x200, 24, y, CLIENT_W - 44, 21, look::ID_HEAD, tab));
}
fn embolden(control: Handle) {
    unsafe {
        SendMessageW(control, 0x0030, UI.with(|ui| ui.borrow().bold) as usize, 1); // WM_SETFONT
    }
}
/// What a control looks like when it is drawn by hand.
fn role(id: usize) -> Role {
    match id {
        ID_PRESET_SAVE => Role::Main,
        ID_SAVE_TOP => Role::MainOnTop,
        ID_CLEAR_ALL_YES => Role::Danger,
        ID_SPEED => Role::Slider,
        id if (ID_DET..ID_DET + DETECTION.len()).contains(&id) => Role::Slider,
        _ => Role::Plain,
    }
}
fn tone(id: usize, unsaved: bool) -> Tone {
    match id {
        ID_SUMMARY => Tone::Top,
        ID_TARGET if unsaved => Tone::TopWarn,
        ID_TARGET => Tone::TopNote,
        ID_PREFETCH_WARN | ID_UPDATE_NV_WARN => Tone::Warn,
        ID_PICK_STATE | ID_PRESET_STATE | ID_NEEVIEW_NOTE | ID_PREFETCH_NOTE | ID_CACHE_NOTE | ID_LOG_NOTE | ID_UPDATE_NOTE => Tone::Note,
        _ => look::part(id).unwrap_or(Tone::Text),
    }
}
fn check(parent: Handle, text: &str, x: i32, y: i32, w: i32, id: usize, tab: usize) {
    create(parent, "BUTTON", text, 0x00010000 | 3, x, y, w, 22, id, tab); // BS_AUTOCHECKBOX
}
fn button(parent: Handle, text: &str, x: i32, y: i32, w: i32, id: usize, tab: usize) {
    create(parent, "BUTTON", text, 0x00010000, x, y, w, 26, id, tab);
}
fn combo(parent: Handle, x: i32, y: i32, w: i32, id: usize, tab: usize) {
    // CBS_DROPDOWNLIST | WS_VSCROLL; the height includes the drop-down list.
    create(parent, "COMBOBOX", "", 0x00010000 | 0x00200000 | 3, x, y, w, 240, id, tab);
}
fn progress_bar(parent: Handle, x: i32, y: i32, w: i32, id: usize, tab: usize) {
    let h = create(parent, "msctls_progress32", "", 1, x, y, w, 10, id, tab); // PBS_SMOOTH
    unsafe {
        SendMessageW(h, 0x0406, 0, 1000); // PBM_SETRANGE32
    }
    look::progress(h);
}
fn slider(parent: Handle, x: i32, y: i32, w: i32, id: usize, tab: usize, min: i32, max: i32) {
    let h = create(parent, "msctls_trackbar32", "", 0x00010000, x, y, w, 26, id, tab);
    unsafe {
        SendMessageW(h, 0x0406, 1, ((max as u32) << 16 | min as u32 & 0xffff) as isize); // TBM_SETRANGE
        SendMessageW(h, 0x0415, 0, 5); // TBM_SETPAGESIZE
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
    create(hwnd, "STATIC", "", 0, 12, 8, WINDOW_W - 24, 18, ID_SUMMARY, usize::MAX);
    // On every tab: whose settings are being changed, and saving them.
    create(hwnd, "STATIC", "", 0x4000, 12, 30, WINDOW_W - 24 - 116, 18, ID_TARGET, usize::MAX); // SS_ENDELLIPSIS
    create(hwnd, "BUTTON", tr("変更を保存"), 0x00010000, WINDOW_W - 120, 25, 108, 25, ID_SAVE_TOP, usize::MAX);
    embolden(ctl(ID_SUMMARY));
    embolden(ctl(ID_SAVE_TOP));
    unsafe { ShowWindow(ctl(ID_SAVE_TOP), 0) };
    let tab = create(hwnd, "SysTabControl32", "", 0x04000000, 6, 6, WINDOW_W - 12, CLIENT_H - 12 - TOP, ID_TAB, usize::MAX);
    create(hwnd, "SCROLLBAR", "", 0x1, CLIENT_W - 8, VIEW_TOP, 14, CLIENT_H - VIEW_MARGIN - VIEW_TOP, ID_SCROLL, usize::MAX); // SBS_VERT
    unsafe {
        // Narrow tabs: all of them in the window's width, without the strip's scroll arrows
        // (the last two were out of sight).
        let px = |v: i32| (v as f32 * UI.with(|ui| ui.borrow().scale)) as isize;
        SendMessageW(tab, 0x132B, 0, px(3) << 16 | px(5)); // TCM_SETPADDING
        SendMessageW(tab, 0x1331, 0, px(40)); // TCM_SETMINTABWIDTH
    }
    for (i, name) in TABS.iter().enumerate() {
        let text = wide(tr(name));
        let item = TcItem { mask: 1, state: 0, state_mask: 0, text: text.as_ptr(), text_max: 0, image: 0, param: 0 };
        unsafe {
            SendMessageW(tab, 0x133E, i, (&item as *const TcItem) as isize); // TCM_INSERTITEMW
        }
    }
    let row = look::tabs(tab, look::Tabs::Main, bold);
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.strip = ((6 + TOP) as f32 * ui.scale) as i32 + row;
    });
    let (x0, lw, cx) = (20, 120, 145);
    let cw = CLIENT_W - cx - 22;
    let full = CLIENT_W - 2 * x0;

    // この作品
    let t = TAB_BOOK;
    create(hwnd, "STATIC", "", 0, x0, 38, full, 34, ID_BOOK, t);
    embolden(ctl(ID_BOOK));
    check(hwnd, tr("この作品では着色しない"), x0, 74, 174, ID_COLOR_ON, t);
    check(hwnd, tr("この作品ではアニメしない"), x0 + 180, 74, 180, ID_MOTION_ON, t);
    heading(hwnd, tr("この作品の色の基準"), 108, t);
    button(hwnd, tr("このページの色で読む"), x0, 134, 176, ID_PICK, t);
    button(hwnd, tr("選んだ色をやめる"), x0 + 184, 134, 176, ID_PICK_UNDO, t);
    tooltip(hwnd, ctl(ID_PICK), tr("いま表示しているカラーページの配色に、この作品の着色を寄せます。元からカラーのページで使えます"));
    create(hwnd, "STATIC", "", 0, x0, 165, full, 36, ID_PICK_STATE, t);
    heading(hwnd, tr("プリセット（作品ごとに使い分ける設定）"), 206, t);
    combo(hwnd, x0, 232, full, ID_PRESET, t);
    create(hwnd, "STATIC", "", 0, x0, 261, full, 36, ID_PRESET_STATE, t);
    button(hwnd, tr("変更を保存"), x0, 300, 114, ID_PRESET_SAVE, t);
    embolden(ctl(ID_PRESET_SAVE));
    button(hwnd, tr("変更を取り消す"), x0 + 123, 300, 114, ID_PRESET_REVERT, t);
    button(hwnd, tr("プリセットを削除"), x0 + 246, 300, 114, ID_PRESET_DELETE, t);
    label(hwnd, tr("名前"), x0, 336, 40, t);
    create(hwnd, "EDIT", "", 0x00800000 | 0x80, x0 + 42, 335, 126, 24, ID_PRESET_NAME, t); // WS_BORDER | ES_AUTOHSCROLL
    button(hwnd, tr("新しく保存"), x0 + 176, 334, 90, ID_PRESET_NEW, t);
    button(hwnd, tr("名前を変更"), x0 + 270, 334, 90, ID_PRESET_RENAME, t);
    tooltip(hwnd, ctl(ID_PRESET_NEW), tr("いまの設定に名前を付けて新しいプリセットを作り、この作品で使います"));
    heading(hwnd, tr("読んでいるページを動画で保存（着色と動きごと）"), 374, t);
    button(hwnd, tr("GIFに保存"), x0, 400, 88, ID_GIF, t);
    button(hwnd, tr("WebPに保存"), x0 + 94, 400, 88, ID_WEBP, t);
    button(hwnd, tr("MP4に保存"), x0 + 188, 400, 88, ID_MP4, t);
    combo(hwnd, x0 + 278, 401, 66, ID_MP4_LENGTH, t);
    button(hwnd, tr("保存先を開く"), x0, 430, 104, ID_GIF_OPEN, t);
    tooltip(hwnd, ctl(ID_GIF), tr("6秒のくり返す画像。貼り付けるだけで動きます"));
    tooltip(hwnd, ctl(ID_WEBP), tr("6秒のくり返す画像。GIFよりなめらかで色もきれいです"));
    tooltip(hwnd, ctl(ID_MP4), tr("右で選んだ長さの動画。GIFよりなめらかで色もきれいです（音はありません）"));
    create(hwnd, "STATIC", "", 0, x0, 462, full, 52, ID_GIF_STATE, t);
    heading(hwnd, tr("プリセットを使っている作品"), 519, t);
    create(hwnd, "LISTBOX", "", 0x00010000 | 0x00200000 | 0x00800000 | 1 | 0x100, x0, 545, full, 92, ID_LIST, t);
    button(hwnd, tr("選んだ作品を全体の設定に戻す"), x0, 643, 220, ID_DELETE_BOOK, t);

    // 動き
    let t = TAB_MOTION;
    let mut y = 40;
    let row = |text: &str, tip: &str, id: usize, y: i32| {
        let l = label(hwnd, text, x0, y, lw, t);
        tooltip(hwnd, l, tip);
        tooltip(hwnd, ctl(id), tip);
    };
    combo(hwnd, cx, y, cw, ID_ENGINE, t);
    row(tr("方式"), tr("軽量はCPUだけで動きます。高品質はGPUパックを使い、人物や表情をより細かく見つけます"), ID_ENGINE, y);
    y += 28;
    combo(hwnd, cx, y, cw, ID_FREQ, t);
    row(tr("頻度"), tr("動きをくり返す間隔。「1回だけ」は各コマがひと通り動いて止まり、「常に」は動き続けます"), ID_FREQ, y);
    y += 28;
    combo(hwnd, cx, y, cw, ID_SIZE, t);
    row(tr("大きさ"), tr("人物が動く幅"), ID_SIZE, y);
    y += 28;
    slider(hwnd, cx - 4, y, cw - 50, ID_SPEED, t, 0, SPEEDS.len() as i32 - 1);
    row(tr("スピード"), tr("動きの速さ（1.0倍が標準）"), ID_SPEED, y);
    create(hwnd, "STATIC", "", 2, CLIENT_W - 70, y + 3, 48, 18, ID_SPEED_VALUE, t);
    embolden(ctl(ID_SPEED_VALUE));
    y += 30;
    label(hwnd, tr("いっしょに動かす"), x0, y, lw, t);
    check(hwnd, tr("表情"), cx, y, 106, ID_EXPR, t);
    check(hwnd, tr("擬音"), cx + 112, y, 120, ID_SFX, t);
    tooltip(hwnd, ctl(ID_EXPR), tr("顔の表情に合わせた動きも足します"));
    tooltip(hwnd, ctl(ID_SFX), tr("描き文字の擬音も動かします"));
    y += 26;
    label(hwnd, tr("なめらかさ"), x0, y, lw, t);
    check(hwnd, tr("60fps以上（画面に合わせる）"), cx, y, cw, ID_FPS60, t);
    tooltip(hwnd, ctl(ID_FPS60), tr("オン: 画面の更新に合わせて動かします（60Hzなら60fps、120Hzなら120fps）。GPUで描けないときは最大60fps、大きい表示では約40fpsです。オフ: 約30fpsで動かします（なめらかすぎて気になるとき）"));
    y += 34;
    button(hwnd, "", x0, y, 144, ID_MORE, t);
    button(hwnd, tr("AI生成補完・作り置き…"), x0 + 152, y, 208, ID_AI_WINDOW, t);
    y += 36;
    building_more(Some(0));
    heading(hwnd, tr("特別な動き"), y, t);
    y += 26;
    for i in 0..MODE_WHAT.len() {
        let what = tr(MODE_WHAT[i]);
        let l = create(hwnd, "STATIC", tr(MODE_NAMES[i]), 0x100, x0, y + 3, lw + 4, 18, ID_LABEL, t); // SS_NOTIFY
        combo(hwnd, cx, y, 110, ID_MODE + i, t);
        combo(hwnd, cx + 118, y, cw - 118, ID_MODE_SIZE + i, t);
        let d = create(hwnd, "STATIC", what, 0x100, x0 + 10, y + 25, full - 10, 16, look::ID_NOTE, t);
        // The name in the README and the log.
        let tip = format!("{what} ({})", MODE_IDS[i]);
        tooltip(hwnd, l, &tip);
        tooltip(hwnd, d, &tip);
        tooltip(hwnd, ctl(ID_MODE + i), tr("自動: 確かに人物と分かるコマだけ。オン: いつも。オフ: 使わない。"));
        tooltip(hwnd, ctl(ID_MODE_SIZE + i), tr("動く幅。小=60%、普=100%、大=150%"));
        y += 44;
    }
    note(hwnd, tr("自動: 確かに人物と分かるコマだけ動かす"), x0, y - 2, full, t);
    y += 26;
    // Both methods run the same analysis, so the values apply to either.
    heading(hwnd, tr("検出の調整（▲が既定）"), y, t);
    y += 26;
    for (i, (name, min, max)) in DETECTION.iter().enumerate() {
        let l = create(hwnd, "STATIC", tr(name), 0x100, x0, y + 3, lw, 18, ID_DET_LABEL + i, t);
        slider(hwnd, cx - 4, y, cw - 50, ID_DET + i, t, *min, *max);
        let tip = match i {
            0 => tr("顔とみなす確からしさ。下げるほど多く見つけ、まちがいも増える"),
            1 => tr("体の枠の中にある顔は、この値まで低くても顔とみなす"),
            2 => tr("体とみなす確からしさ。下げるほど多く見つけ、まちがいも増える"),
            3 => tr("顔の枠から上へどこまでを頭として動かすか"),
            _ => tr("「自動」で動かす人物の確からしさ。下げるほど多く動く"),
        };
        tooltip(hwnd, l, tip);
        tooltip(hwnd, ctl(ID_DET + i), tip);
        create(hwnd, "STATIC", "", 2, CLIENT_W - 70, y + 3, 48, 18, ID_DET_VALUE + i, t);
        embolden(ctl(ID_DET_VALUE + i));
        y += 28;
    }
    button(hwnd, tr("検出の調整を既定に戻す"), x0, y + 2, 200, ID_DET_RESET, t);
    building_more(None);

    // 着色 (the model names are long: a wider column)
    let t = TAB_COLOR;
    let (cx, lw) = (118, 94);
    let cw = CLIENT_W - cx - 20;
    let mut y = 40;
    let row = |text: &str, tip: &str, id: usize, y: i32| {
        let l = label(hwnd, text, x0, y, lw, t);
        tooltip(hwnd, l, tip);
        tooltip(hwnd, ctl(id), tip);
    };
    combo(hwnd, cx, y, cw, ID_MODEL, t);
    unsafe { SendMessageW(ctl(ID_MODEL), 0x0160, (330. * UI.with(|ui| ui.borrow().scale)) as usize, 0) }; // CB_SETDROPPEDWIDTH: the whole names
    row(tr("モデル"), tr("色の付け方を決めるAI。（未導入）を選ぶと「導入」タブへ移ります"), ID_MODEL, y);
    y += 28;
    combo(hwnd, cx, y, cw, ID_STRENGTH, t);
    row(tr("着色の濃さ"), tr("0%に近いほど白黒のまま、大きいほど濃い色になります"), ID_STRENGTH, y);
    y += 28;
    combo(hwnd, cx, y, cw, ID_DEVICE, t);
    row(tr("使うGPU・CPU"), tr("着色と高品質アニメの計算をどこで行うか。迷ったら「自動」。AI生成は別に専用GPUを使います"), ID_DEVICE, y);
    y += 34;
    button(hwnd, "", x0, y, 144, ID_MORE + 1, t);
    y += 36;
    building_more(Some(1));
    check(hwnd, tr("ブラウザでも着色・アニメーション"), x0, y, full, ID_WEB, t);
    y += 24;
    check(hwnd, tr("直前のウィンドウのアプリを対象にする"), x0, y, full, ID_GENERIC, t);
    y += 32;
    building_more(None);
    // Shown only with Sana chosen as the model (refresh).
    create(hwnd, "STATIC", tr("Sana Manga Coloring の設定"), 0, x0, y + 3, 300, 18, ID_SANA_HEAD, t);
    embolden(ctl(ID_SANA_HEAD));
    y += 22;
    for i in 0..5 {
        create(hwnd, "STATIC", "", 0, x0, y + 3, lw, 18, ID_LABEL + 10 + i, t);
        combo(hwnd, cx, y, cw, ID_SANA + i, t);
        y += 28;
    }

    // 導入
    let t = TAB_SETUP;
    let (tw, bx) = (full - 110, CLIENT_W - 128); // the text beside a button, the button
    heading(hwnd, tr("NeeViewとつなぐ"), 38, t);
    create(hwnd, "STATIC", tr("NeeView にページ送りとメニューを登録します。"), 0, x0, 64, tw, 52, ID_NEEVIEW_NOTE, t);
    // In its place while NeeView's page script is an old version.
    create(hwnd, "STATIC", tr("NeeViewのスクリプトが古い版で、次の2画面しか先読みできません。もう一度登録してください。"), 0, x0, 64, tw, 52, ID_PREFETCH_WARN, t);
    button(hwnd, tr("NeeViewに登録…"), bx, 64, 108, ID_NEEVIEW, t);
    label(hwnd, tr("先読みページ数"), x0, 120, 150, t);
    combo(hwnd, bx, 119, 108, ID_PREFETCH, t);
    create(hwnd, "STATIC", tr("NeeViewで次のページの色と動きを、手が空いているときに先に作ります。多いほどGPUを長く使い、メモリも1ページ約7MB使います。"),
           0, x0, 148, full, 52, ID_PREFETCH_NOTE, t);
    heading(hwnd, tr("追加パック（なくても使えます）"), 208, t);
    create(hwnd, "STATIC", "", 0, x0, 234, full, 34, ID_LITE_STATE, t);
    for (i, (state, btn)) in [(ID_GPU_STATE, ID_GPU_BTN), (ID_SANA_STATE, ID_SANA_BTN), (ID_AI_STATE, ID_AI_BTN), (ID_FAST_STATE, ID_FAST_BTN)].into_iter().enumerate() {
        let y = 272 + 58 * i as i32;
        create(hwnd, "STATIC", "", 0, x0, y, tw, 52, state, t);
        button(hwnd, "", bx, y, 108, btn, t);
    }
    // One download at a time: the three share the place under the list.
    for (bar, detail) in [(ID_GPU_BAR, ID_GPU_DETAIL), (ID_SANA_BAR, ID_SANA_DETAIL), (ID_AI_BAR, ID_AI_DETAIL)] {
        progress_bar(hwnd, x0, 526, full, bar, t);
        create(hwnd, "STATIC", "", 0, x0, 540, full, 18, detail, t);
    }
    note(hwnd, tr("ダウンロードはこの画面を閉じても続きます。"), x0, 504, full, t);
    heading(hwnd, tr("ComfyUI（別に用意した場合）"), 566, t);
    // What is sent where, before anything is typed.
    create(hwnd, "STATIC", tr("AI生成補完で「ComfyUI」の項目を選ぶと、読むページや作り置きする本の絵を、このアドレスに送って作ります。"), 0, x0, 594, full, 34, ID_LABEL, t);
    label(hwnd, tr("アドレス"), x0, 635, 90, t);
    // WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL
    let address = create(hwnd, "EDIT", "", 0x00800000 | 0x00010000 | 0x80, x0 + 92, 632, full - 92, 24, ID_COMFY_ADDRESS, t);
    // Where an empty field connects, shown grey in it (also while it has the focus).
    let hint = wide(tr("127.0.0.1:8188（このPC）"));
    unsafe { SendMessageW(address, 0x1501, 1, hint.as_ptr() as isize) }; // EM_SETCUEBANNER
    create(hwnd, "STATIC", tr("別のPCを使うときは、192.168.1.20:8188 のように入力します。"), 0, x0 + 92, 660, full - 92, 34, ID_LABEL, t);
    button(hwnd, tr("つながるか確かめる"), x0 + 92, 698, 170, ID_COMFY_CHECK, t);
    button(hwnd, tr("作り方…"), x0 + 270, 698, full - 270, ID_COMFY_OPEN, t);
    create(hwnd, "STATIC", "", 0, x0, 730, full, 34, ID_COMFY_STATE, t);
    check(hwnd, tr("ComfyUIをこのPCのGPUで動かしている"), x0, 768, full, ID_COMFY_SHARES_GPU, t);
    create(hwnd, "STATIC", tr("オンにすると、AIで作る間は着色と動き解析のモデルをGPUから外します。"), 0, x0 + 18, 792, full - 18, 34, ID_LABEL, t);
    // Also in the tray menu, under a name every language can read.
    heading(hwnd, "表示言語 / Language / 显示语言", 836, t);
    combo(hwnd, x0, 862, 200, ID_LANG, t);
    heading(hwnd, tr("設定画面の色"), 896, t);
    combo(hwnd, x0, 922, 200, ID_THEME, t);

    // データ
    let t = TAB_DATA;
    // "更新": what is below the check box is placed by stack_update.
    heading(hwnd, tr("更新"), 38, t);
    create(hwnd, "STATIC", "", 0, x0, 70, 224, 18, ID_UPDATE_VERSION, t);
    button(hwnd, tr("今すぐ確かめる"), CLIENT_W - 148, 66, 128, ID_UPDATE_CHECK, t);
    check(hwnd, tr("新しい版を自動で確かめる"), x0, 96, 176, ID_UPDATE_AUTO, t);
    create(hwnd, "STATIC", tr("確かめるときGitHubに接続します"), 0, x0 + 180, 99, full - 180, 18, ID_UPDATE_NOTE, t);
    create(hwnd, "STATIC", "", 0, x0, 124, full, 36, ID_UPDATE_STATE, t);
    button(hwnd, "", x0, 164, 134, ID_UPDATE_GO, t);
    button(hwnd, tr("この版はスキップ"), x0 + 138, 164, 122, ID_UPDATE_SKIP, t);
    button(hwnd, tr("Releasesを開く"), x0 + 264, 164, 96, ID_UPDATE_PAGE, t);
    progress_bar(hwnd, x0, 166, full, ID_UPDATE_BAR, t);
    create(hwnd, "STATIC", "", 0, x0, 180, full, 18, ID_UPDATE_DETAIL, t);
    button(hwnd, "", x0, 198, 220, ID_UPDATE_RESTORE, t);
    create(hwnd, "STATIC", tr("NeeViewのスクリプトが古い版です。"), 0, x0, 232, full, 18, ID_UPDATE_NV_WARN, t);
    button(hwnd, tr("NeeViewに登録し直す"), x0, 254, 220, ID_UPDATE_NEEVIEW, t);
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.data_rest = ui.controls.len();
        ui.data_top = DATA_REST;
    });
    heading(hwnd, tr("保存した着色と動き"), DATA_REST, t);
    create(hwnd, "STATIC", "", 0, x0, 66, full, 18, ID_CACHE_STATE, t);
    create(hwnd, "STATIC", tr(NOTE), 0, x0, 88, full, 36, ID_CACHE_NOTE, t);
    button(hwnd, tr("この作品の保存データを消す"), x0, 128, 220, ID_CLEAR_BOOK, t);
    button(hwnd, tr("すべての保存データを消す"), x0, 160, 220, ID_CLEAR_ALL, t);
    // Asked here, not in a dialog box that the topmost window could cover.
    button(hwnd, tr("本当にすべて消す"), x0, 160, 140, ID_CLEAR_ALL_YES, t);
    embolden(ctl(ID_CLEAR_ALL_YES));
    button(hwnd, tr("やめる"), x0 + 150, 160, 70, ID_CLEAR_ALL_NO, t);
    create(hwnd, "STATIC", "", 0, x0, 194, full, 54, ID_CACHE_RESULT, t);
    heading(hwnd, tr("困ったとき"), 256, t);
    button(hwnd, tr("ログを開く"), x0, 282, 120, ID_OPEN_LOG, t);
    create(hwnd, "STATIC", tr("保存から表示したか、新しく作ったか（とその理由）が「着色:」「動き:」の行に出ます。"),
           0, x0, 314, full, 54, ID_LOG_NOTE, t);
    arm_clear_all(false);
    set_more_labels();

    // The AI window's pages, under the tab headers (shown on AI_TABS).
    let scale = UI.with(|ui| ui.borrow().scale);
    crate::ai_window::embed(hwnd, 8, VIEW_TOP, crate::ai_window::CLIENT_W, CLIENT_H - VIEW_MARGIN - VIEW_TOP, scale);
    unsafe {
        // The tab draws below its sibling controls.
        SetWindowPos(tab, 1, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010);
    }
}

fn ctl(id: usize) -> Handle {
    UI.with(|ui| ui.borrow().controls.iter().find(|c| c.id == id).map_or(0, |c| c.hwnd))
}

/// The tab saved by an earlier run: the window opens on it.
pub fn start_tab(tab: usize) {
    if tab < TABS.len() {
        LAST_TAB.store(tab, Ordering::Relaxed);
    }
}
fn keep_tab(tab: usize) {
    if LAST_TAB.swap(tab, Ordering::Relaxed) != tab {
        push(Change::Tab(tab));
    }
}

fn show_tab(tab: usize) {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        keep_tab(tab);
        ui.tab = tab;
        ui.offset = 0;
        layout(&mut ui);
        let t = ui.controls.iter().find(|c| c.id == ID_TAB).map_or(0, |c| c.hwnd);
        unsafe {
            SendMessageW(t, 0x130C, tab, 0); // TCM_SETCURSEL
        }
    });
    crate::ai_window::show_embedded(AI_TABS.iter().find(|(t, _)| *t == tab).map(|(_, page)| *page));
}

/// Opens the window's tab (the tray's "AI生成補完・作り置き…": the AI tab).
pub fn select_tab(tab: usize) {
    if hwnd() != 0 && tab < TABS.len() {
        show_tab(tab);
    }
}

/// Controls made from now on go in this "詳細設定" part (None: always shown).
fn building_more(part: Option<usize>) {
    UI.with(|ui| ui.borrow_mut().building_more = part);
}

fn set_more_labels() {
    for (i, more) in MORE.iter().enumerate() {
        set_text(ID_MORE + i, tr(if more.load(Ordering::Relaxed) { "詳細設定を隠す ▲" } else { "詳細設定を表示 ▼" }));
    }
}

/// Opens or closes a "詳細設定" part.
fn toggle_more(part: usize) {
    MORE[part].fetch_xor(true, Ordering::Relaxed);
    set_more_labels();
    UI.with(|ui| {
        let Ok(mut ui) = ui.try_borrow_mut() else { return };
        layout(&mut ui);
    });
}

/// Shown on its tab: not hidden, and its "詳細設定" part (if any) open.
fn shown(ui: &Ui, c: &Ctl) -> bool {
    c.tab == ui.tab && !ui.hidden.contains(&c.id) && c.more.is_none_or(|k| MORE[k].load(Ordering::Relaxed))
}

/// Shows or hides a control on its tab.
fn show(id: usize, on: bool) {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        let was = !ui.hidden.contains(&id);
        if was == on {
            return;
        }
        if on {
            ui.hidden.retain(|h| *h != id);
        } else {
            ui.hidden.push(id);
        }
        layout(&mut ui);
    });
}

/// The data tab: "更新" shows only what applies now, and the other groups follow
/// right under it.
fn stack_update(view: &View) {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        let u = &view.update;
        let mut moved = false;
        // (controls in one row, shown, the first one's height, room to the next row)
        let state_h = 18 * (u.text.lines().count() as i32 + 1).min(4);
        let rows: [(&[usize], bool, i32, i32); 7] = [
            (&[ID_UPDATE_STATE], !u.text.is_empty(), state_h, state_h + 4),
            (&[ID_UPDATE_GO, ID_UPDATE_SKIP, ID_UPDATE_PAGE], u.go.is_some(), 26, 34),
            (&[ID_UPDATE_BAR], u.progress.is_some(), 10, 14),
            (&[ID_UPDATE_DETAIL], u.progress.is_some(), 18, 24),
            (&[ID_UPDATE_RESTORE], u.previous.is_some(), 26, 34),
            (&[ID_UPDATE_NV_WARN], view.script_outdated, 18, 22),
            (&[ID_UPDATE_NEEVIEW], view.script_outdated, 26, 34),
        ];
        let mut y = 124;
        for (ids, on, h, room) in rows {
            for &id in ids {
                if ui.hidden.contains(&id) == on {
                    moved = true;
                    ui.hidden.retain(|x| *x != id);
                    if !on {
                        ui.hidden.push(id);
                    }
                }
                let scale = ui.scale;
                let Some(c) = ui.controls.iter_mut().find(|c| c.id == id).filter(|_| on) else { continue };
                if c.y != y + TOP || c.h != h {
                    moved = true;
                    if c.h != h {
                        let width = (CLIENT_W - 40) as f32;
                        unsafe { SetWindowPos(c.hwnd, 0, 0, 0, (width * scale) as i32, (h as f32 * scale) as i32, 0x0002 | 0x0004 | 0x0010) }; // NOMOVE | NOZORDER | NOACTIVATE
                    }
                    (c.y, c.h) = (y + TOP, h);
                }
            }
            if on {
                y += room;
            }
        }
        let top = y + 10;
        let by = top - ui.data_top;
        if by != 0 {
            moved = true;
            ui.data_top = top;
            let first = ui.data_rest;
            for c in ui.controls.iter_mut().skip(first).filter(|c| c.tab == TAB_DATA) {
                c.y += by;
            }
        }
        if moved {
            layout(&mut ui);
        }
    });
}

/// How far the current tab can scroll: its lowest shown control below the view.
fn scroll_room(ui: &Ui) -> i32 {
    let bottom = ui.controls.iter().filter(|c| shown(ui, c)).map(|c| c.y + c.h).max().unwrap_or(0);
    (bottom + 8 - ui.bottom).max(0)
}

/// Puts the current tab's controls at the scroll offset. Controls not wholly
/// inside the view are hidden (they would cover the tab headers or its border),
/// and the scroll bar shows only when the tab is taller than the view.
fn layout(ui: &mut Ui) {
    let room = scroll_room(ui);
    ui.offset = ui.offset.clamp(0, room);
    let px = |v: i32| (v as f32 * ui.scale) as i32;
    for c in ui.controls.iter().filter(|c| c.tab != usize::MAX) {
        let y = c.y - ui.offset;
        let on = shown(ui, c) && y >= VIEW_TOP && y + c.h <= ui.bottom;
        unsafe {
            if on {
                SetWindowPos(c.hwnd, 0, px(c.x), px(y), 0, 0, 0x0001 | 0x0004 | 0x0010); // NOSIZE | NOZORDER | NOACTIVATE
            }
            ShowWindow(c.hwnd, if on { 5 } else { 0 });
        }
    }
    if let Some(bar) = ui.controls.iter().find(|c| c.id == ID_SCROLL) {
        let page = ui.bottom - VIEW_TOP;
        let info = ScrollInfo { size: std::mem::size_of::<ScrollInfo>() as u32, mask: 0x1 | 0x2 | 0x4, min: 0, max: room + page - 1, page: page as u32, pos: ui.offset, track: 0 };
        unsafe {
            SetScrollInfo(bar.hwnd, 2, &info, 1); // SB_CTL
            ShowWindow(bar.hwnd, if room > 0 { 5 } else { 0 });
        }
    }
    // Moved and hidden controls left their old text behind (overlapping labels,
    // half a button): the whole window paints again.
    unsafe { RedrawWindow(hwnd(), std::ptr::null(), 0, 0x1 | 0x4 | 0x80); } // INVALIDATE | ERASE | ALLCHILDREN
}

/// The window's new client height (screen pixels): the tab, its scroll bar and the
/// view follow it.
fn resized(client_h: i32) {
    UI.with(|ui| {
        let Ok(mut ui) = ui.try_borrow_mut() else { return };
        let s = ui.scale;
        let units = ((client_h as f32 / s) as i32).max(MIN_CLIENT_H);
        ui.bottom = units - VIEW_MARGIN;
        let px = |v: i32| (v as f32 * s) as i32;
        for c in ui.controls.iter().filter(|c| c.id == ID_TAB || c.id == ID_SCROLL) {
            let (w, h) = if c.id == ID_TAB { (WINDOW_W - 12, units - 12 - TOP) } else { (14, ui.bottom - VIEW_TOP) };
            unsafe { SetWindowPos(c.hwnd, 0, 0, 0, px(w), px(h), 0x0002 | 0x0004 | 0x0010); } // NOMOVE | NOZORDER | NOACTIVATE
        }
        layout(&mut ui);
    });
}

/// Scrolls the tab by `by` window units, or to `to`.
fn scroll_tab(by: i32, to: Option<i32>) {
    UI.with(|ui| {
        let Ok(mut ui) = ui.try_borrow_mut() else { return };
        let before = ui.offset;
        ui.offset = to.unwrap_or(ui.offset + by);
        ui.offset = ui.offset.clamp(0, scroll_room(&ui));
        if ui.offset != before {
            layout(&mut ui);
        }
    });
}

/// Combo boxes and sliders pass the wheel to the window (it scrolls the tab), unless
/// a combo's list is open.
unsafe extern "system" fn wheel_to_parent(hwnd: Handle, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> Lresult {
    unsafe {
        if msg == 0x020A && SendMessageW(hwnd, 0x0157, 0, 0) == 0 {
            // WM_MOUSEWHEEL, CB_GETDROPPEDSTATE (0 from a slider)
            return SendMessageW(GetParent(hwnd), msg, wp, lp);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}
fn set_bar(id: usize, permille: Option<u16>) {
    let h = ctl(id);
    unsafe {
        let style = GetWindowLongW(h, -16);
        let marquee = permille.is_none();
        if (style & 0x08 != 0) != marquee {
            SetWindowLongW(h, -16, if marquee { style | 0x08 } else { style & !0x08 }); // PBS_MARQUEE
            SendMessageW(h, 0x040A, usize::from(marquee), 30); // PBM_SETMARQUEE
        }
        if let Some(p) = permille {
            SendMessageW(h, 0x0402, usize::from(p), 0); // PBM_SETPOS
        }
    }
}
fn set_text(id: usize, text: &str) {
    let w = wide(text);
    unsafe {
        SetWindowTextW(ctl(id), w.as_ptr());
    }
}
fn get_text(id: usize) -> String {
    let h = ctl(id);
    let mut buf = vec![0u16; 256];
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}
fn set_check(id: usize, on: bool) {
    unsafe {
        SendMessageW(ctl(id), 0x00F1, usize::from(on), 0);
    }
}
fn get_check(id: usize) -> bool {
    unsafe { SendMessageW(ctl(id), 0x00F0, 0, 0) == 1 }
}
fn enable(id: usize, on: bool) {
    unsafe {
        EnableWindow(ctl(id), Bool::from(on));
    }
}
fn fill_combo(id: usize, items: &[String], selected: usize) {
    let h = ctl(id);
    unsafe {
        SendMessageW(h, 0x014B, 0, 0); // CB_RESETCONTENT
        for item in items {
            let w = wide(item);
            SendMessageW(h, 0x0143, 0, w.as_ptr() as isize); // CB_ADDSTRING
        }
        SendMessageW(h, 0x014E, selected, 0); // CB_SETCURSEL
    }
}
fn combo_selection(id: usize) -> Option<usize> {
    let v = unsafe { SendMessageW(ctl(id), 0x0147, 0, 0) };
    (v >= 0).then_some(v as usize)
}
fn set_slider(id: usize, pos: i32) {
    unsafe {
        SendMessageW(ctl(id), 0x0405, 1, pos as isize);
    }
}
fn slider_pos(id: usize) -> i32 {
    unsafe { SendMessageW(ctl(id), 0x0400, 0, 0) as i32 }
}

fn engine_index(p: &MotionProfile) -> usize {
    if p.auto_engine { 0 } else if p.lite { 1 } else { 2 }
}

fn speed_label(percent: u32) -> String {
    let n = format!("{:.2}", percent as f32 / 100.);
    trf("{}倍", &[&n.strip_suffix('0').filter(|n| n.ends_with(".0")).unwrap_or(&n)])
}

fn size_text(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes / (1 << 20))
    }
}

/// Shows `view`. Lists are filled again only when their contents change.
pub fn refresh(view: &View) {
    if hwnd() == 0 {
        return;
    }
    let old = UI.with(|ui| ui.borrow().view.clone());
    if old.as_ref() == Some(view) {
        return;
    }
    UI.with(|ui| ui.borrow_mut().updating = true);
    let first = old.is_none();
    let changed = |f: &dyn Fn(&View) -> bool| first || old.as_ref().is_some_and(|o| f(o) != f(view));
    let p = &view.profile;

    // この作品
    set_text(ID_BOOK, &match &view.book {
        Some(name) => trf("作品: {}", &[name]),
        None => tr("作品: （本を開くとここに表示されます）").into(),
    });
    set_text(ID_SUMMARY, &view.summary);
    set_check(ID_COLOR_ON, view.skip_color);
    set_check(ID_MOTION_ON, view.skip_motion);
    let has_book = view.book.is_some();
    let preset_name = view.preset.and_then(|id| view.presets.iter().find(|(i, _)| *i == id)).map(|(_, n)| n.as_str());
    if first || old.as_ref().is_some_and(|o| o.presets != view.presets || o.preset != view.preset) {
        let mut names = vec![tr("全体の設定（プリセットなし）").to_owned()];
        names.extend(view.presets.iter().map(|(_, n)| n.clone()));
        let at = view.preset.and_then(|id| view.presets.iter().position(|(i, _)| *i == id)).map_or(0, |i| i + 1);
        fill_combo(ID_PRESET, &names, at);
        set_text(ID_PRESET_NAME, preset_name.unwrap_or(""));
    }
    set_text(ID_PRESET_STATE, tr(match (view.preset.is_some(), view.preset_changed) {
        (false, _) => "動き・AI生成・着色タブの設定が、プリセットのない作品すべてに使われます。",
        (true, false) => "動き・AI生成・着色タブの設定を、このプリセットの作品で使います。",
        (true, true) => "変更はまだ保存されていません。「変更を保存」で、このプリセットを使う作品すべてに反映します。",
    }));
    set_text(ID_TARGET, &match preset_name {
        None => tr("設定の対象: すべての作品（全体の設定）").to_owned(),
        Some(name) if view.preset_changed => trf("設定の対象: プリセット「{}」（未保存）", &[&name]),
        Some(name) => trf("設定の対象: プリセット「{}」", &[&name]),
    });
    if changed(&|v| v.preset_changed) {
        unsafe { ShowWindow(ctl(ID_SAVE_TOP), if view.preset_changed { 5 } else { 0 }) };
    }
    enable(ID_PRESET, has_book);
    enable(ID_PRESET_SAVE, view.preset_changed);
    enable(ID_PRESET_REVERT, view.preset_changed);
    enable(ID_PRESET_DELETE, view.preset.is_some());
    enable(ID_PRESET_RENAME, view.preset.is_some());
    enable(ID_COLOR_ON, has_book);
    enable(ID_MOTION_ON, has_book);
    if first || old.as_ref().is_some_and(|o| o.books != view.books) {
        let h = ctl(ID_LIST);
        unsafe {
            SendMessageW(h, 0x0184, 0, 0); // LB_RESETCONTENT
            for (_, name) in &view.books {
                let w = wide(name);
                SendMessageW(h, 0x0180, 0, w.as_ptr() as isize); // LB_ADDSTRING
            }
        }
    }
    enable(ID_DELETE_BOOK, !view.books.is_empty());

    // 動き
    if changed(&|v| v.gpu_ready) || changed(&|v| v.engine_lite) || changed(&|v| v.profile.lite) {
        let gpu = tr(if view.gpu_ready { "高品質（GPU）" } else { "高品質（GPU・未導入）" });
        let auto = tr(if view.engine_lite { "自動（いまは軽量）" } else { "自動（いまは高品質）" });
        fill_combo(ID_ENGINE, &[auto.to_owned(), tr("軽量（CPU・同梱）").to_owned(), gpu.to_owned()], engine_index(p));
    }
    if first {
        fill_combo(ID_FREQ, &FREQUENCIES.map(|f| tr(f).to_owned()), usize::from(p.frequency));
        let sizes: Vec<String> = SIZE_NAMES.iter().map(|l| tr(l).to_owned()).collect();
        fill_combo(ID_SIZE, &sizes, usize::from(p.size));
        for i in 0..3 {
            fill_combo(ID_MODE + i, &Mode::ALL.map(|m| tr(m.label()).to_owned()), 0);
            let sizes: Vec<String> = ["mode|小", "mode|普", "mode|大"].iter().map(|l| trf("大きさ {}", &[&tr(l)])).collect();
            fill_combo(ID_MODE_SIZE + i, &sizes, 1);
        }
        for (i, _) in DETECTION.iter().enumerate() {
            let d = detection(&MotionProfile::default(), i);
            unsafe {
                SendMessageW(ctl(ID_DET + i), 0x0404, 0, d as isize); // TBM_SETTIC
            }
        }
        unsafe {
            SendMessageW(ctl(ID_SPEED), 0x0404, 0, 3); // 1.0x
        }
    }
    // Set the controls only when the values change, so a control being used
    // (an open list, a dragged thumb) is left alone.
    if changed(&|v| v.profile == view.profile) || first {
    unsafe {
        SendMessageW(ctl(ID_ENGINE), 0x014E, engine_index(p), 0);
        SendMessageW(ctl(ID_FREQ), 0x014E, usize::from(p.frequency), 0);
        SendMessageW(ctl(ID_SIZE), 0x014E, usize::from(p.size), 0);
        for i in 0..3 {
            let m = Mode::ALL.iter().position(|m| *m == p.modes[i]).unwrap_or(2);
            SendMessageW(ctl(ID_MODE + i), 0x014E, m, 0);
            SendMessageW(ctl(ID_MODE_SIZE + i), 0x014E, usize::from(p.mode_sizes[i]), 0);
        }
    }
    let speed = SPEEDS.iter().position(|s| *s == p.speed).unwrap_or(3);
    set_slider(ID_SPEED, speed as i32);
    set_text(ID_SPEED_VALUE, &speed_label(p.speed));
    set_check(ID_EXPR, p.expressions);
    set_check(ID_SFX, p.sfx);
    set_check(ID_FPS60, p.fps60);
    for i in 0..DETECTION.len() {
        let v = detection(p, i);
        set_slider(ID_DET + i, i32::from(v));
        set_text(ID_DET_VALUE + i, &format!("{:.2}", f32::from(v) / 100.));
    }
    enable(ID_DET_RESET, !p.detection_is_default());
    }

    // 着色
    if first || old.as_ref().is_some_and(|o| o.models != view.models) {
        let names: Vec<String> = view.models.iter().map(|(n, ok)| if *ok { n.clone() } else { trf("{}（未導入）", &[n]) }).collect();
        fill_combo(ID_MODEL, &names, view.model);
    }
    if first || old.as_ref().is_some_and(|o| o.model != view.model) {
        unsafe {
            SendMessageW(ctl(ID_MODEL), 0x014E, view.model, 0);
        }
    }
    if first {
        fill_combo(ID_STRENGTH, &view.strengths.iter().map(|s| format!("{s}%")).collect::<Vec<_>>(), view.strength);
    }
    if first || old.as_ref().is_some_and(|o| o.strength != view.strength) {
        unsafe {
            SendMessageW(ctl(ID_STRENGTH), 0x014E, view.strength, 0);
        }
    }
    if first || old.as_ref().is_some_and(|o| o.devices != view.devices) {
        fill_combo(ID_DEVICE, &view.devices.iter().map(|d| crate::i18n::tr_str(d)).collect::<Vec<_>>(), view.device);
    }
    if first || old.as_ref().is_some_and(|o| o.device != view.device) {
        unsafe {
            SendMessageW(ctl(ID_DEVICE), 0x014E, view.device, 0);
        }
    }
    set_check(ID_WEB, view.web);
    set_check(ID_GENERIC, view.generic);
    if first || old.as_ref().is_some_and(|o| o.sana_fields != view.sana_fields) {
        for (i, (name, options)) in view.sana_fields.iter().enumerate().take(5) {
            set_text(ID_LABEL + 10 + i, &crate::i18n::tr_str(name));
            let opts: Vec<String> = options.iter().map(|o| crate::i18n::tr_str(o)).collect();
            fill_combo(ID_SANA + i, &opts, usize::from(view.sana[i]));
        }
    }
    for i in 0..5 {
        if first || old.as_ref().is_some_and(|o| o.sana[i] != view.sana[i]) {
            unsafe {
                SendMessageW(ctl(ID_SANA + i), 0x014E, usize::from(view.sana[i]), 0);
            }
        }
        enable(ID_SANA + i, view.sana_ready && view.sana_selected);
        show(ID_SANA + i, view.sana_selected);
        show(ID_LABEL + 10 + i, view.sana_selected);
    }
    show(ID_SANA_HEAD, view.sana_selected);

    // 導入
    use crate::installer::Pack;
    set_text(ID_LITE_STATE, tr(if view.lite_ready {
        "軽量アニメ（同梱）: 使えます"
    } else {
        "軽量アニメ（同梱）: モデルが見つかりません。ZIPの motion-lite フォルダーを exe の隣に置いてください。"
    }));
    let state = |ready: bool, pack: Pack, name: &'static str, size: &str| -> (String, &'static str) {
        let name = tr(name);
        let what = match pack {
            Pack::Motion => tr("人物や表情をGPUで細かく見つけます"),
            Pack::Sana => tr("雰囲気や配色を選べる着色モデルです"),
            Pack::AiLoop => tr("コマの動きをAIの絵で作ります"),
        };
        let (text, button) = if view.installing == Some(pack) {
            (trf("{}（{}）: 導入中…", &[&name, &size]), tr("導入中…"))
        } else if ready {
            (trf("{}（{}）: 導入済み", &[&name, &size]), tr("削除"))
        } else {
            (trf("{}（{}）: 未導入", &[&name, &size]), tr("ダウンロード"))
        };
        (format!("{text}\n{what}"), button)
    };
    let (text, btn) = state(view.gpu_ready, Pack::Motion, "高品質アニメ GPUパック", "1.12 GB");
    set_text(ID_GPU_STATE, &text);
    set_text(ID_GPU_BTN, btn);
    enable(ID_GPU_BTN, view.installing.is_none());
    let (text, btn) = state(view.sana_ready, Pack::Sana, "Sana着色モデル", "2.7 GB");
    set_text(ID_SANA_STATE, &text);
    set_text(ID_SANA_BTN, btn);
    enable(ID_SANA_BTN, view.installing.is_none());
    let (text, btn) = if view.ai_model == Some(crate::ai_loop::Model::Wan13B) {
        // This local pack has no public download to restore it from.
        let (text, _) = state(true, Pack::AiLoop, "AI生成補完 Wan 1.3B・VRAM8GB要", "4.83 GB");
        (text, tr("場所を開く"))
    } else {
        state(view.ai_model.is_some(), Pack::AiLoop, "AI生成補完パック・VRAM12GB要", "11.4 GB")
    };
    set_text(ID_AI_STATE, &text);
    set_text(ID_AI_BTN, btn);
    enable(ID_AI_BTN, view.installing.is_none());
    {
        use crate::fast_pack::Status;
        let (text, btn, on) = match &view.fast {
            Status::NoPack => (tr("AI生成の高速版（試験的）: AI生成補完パックを入れると使えます。").to_owned(), "高速版にする", false),
            Status::Off => (tr("AI生成の高速版（試験的）: VRAM 16GB以上で速くなり、12GBでは必須です（12GBの実物は未確認）。約3.2GBのファイルを作ります。").to_owned(), "高速版にする", true),
            Status::Making(p) => (trf("AI生成の高速版を作っています… {}%", &[&(p / 10)]), "高速版にする", false),
            Status::On => (tr("AI生成の高速版を使っています（VRAMが16GB以上か12GBのGPUのとき）。").to_owned(), "元に戻す", true),
            Status::Failed(e) => (trf("AI生成の高速版を作れませんでした: {}", &[e]), "高速版にする", true),
        };
        set_text(ID_FAST_STATE, &text);
        set_text(ID_FAST_BTN, tr(btn));
        enable(ID_FAST_BTN, on && view.installing.is_none());
    }
    for (pack, bar, detail) in [(Pack::Motion, ID_GPU_BAR, ID_GPU_DETAIL), (Pack::Sana, ID_SANA_BAR, ID_SANA_DETAIL), (Pack::AiLoop, ID_AI_BAR, ID_AI_DETAIL)] {
        let progress = view.installing.filter(|p| *p == pack).and(view.install_progress.as_ref());
        show(bar, progress.is_some());
        show(detail, progress.is_some());
        if let Some((text, permille)) = progress {
            set_text(detail, text);
            set_bar(bar, *permille);
        }
    }

    if first {
        let mut names = vec![tr("Windowsに合わせる").to_owned()];
        names.extend(crate::i18n::NATIVE.map(str::to_owned));
        fill_combo(ID_LANG, &names, view.language);
        fill_combo(ID_THEME, &[tr("自動（Windowsに合わせる）"), tr("ライト"), tr("ダーク")].map(str::to_owned), view.theme);
    }

    // ComfyUI
    // Only when the saved address changes: not while it is typed.
    if first || old.as_ref().is_some_and(|o| o.comfy_address != view.comfy_address) {
        set_text(ID_COMFY_ADDRESS, &view.comfy_address);
    }
    set_check(ID_COMFY_SHARES_GPU, view.comfy_shares_gpu);
    set_text(ID_COMFY_STATE, &view.comfy_status);

    // この作品の色の基準
    enable(ID_PICK, view.colors.can_pick);
    enable(ID_PICK_UNDO, view.colors.picked);
    set_text(ID_PICK_STATE, if !view.colors.message.is_empty() {
        &view.colors.message
    } else if view.colors.picked {
        tr("選んだページの色で読んでいます。保存済みのページにも使います。")
    } else if view.colors.can_pick {
        tr("表紙か最初のカラーページの色で読んでいます。このページに変えられます。")
    } else {
        tr("カラーページを開くと選べます（ブラウザを除く）。")
    });

    // GIF
    enable(ID_GIF, !view.gif_busy);
    enable(ID_MP4, !view.gif_busy);
    enable(ID_WEBP, !view.gif_busy);
    if first {
        let lengths: Vec<String> = crate::gif_record::MP4_SECONDS.iter().map(|n| trf("{}秒", &[n])).collect();
        fill_combo(ID_MP4_LENGTH, &lengths, view.mp4_length);
    }
    set_text(ID_GIF_STATE, &view.gif_message);

    // 保存データ
    set_text(ID_CACHE_STATE, &trf("保存データ: {}", &[&size_text(view.cache_bytes)]));
    enable(ID_CLEAR_BOOK, view.can_clear_book);
    enable(ID_CLEAR_ALL, !view.cache_busy);
    enable(ID_CLEAR_ALL_YES, !view.cache_busy);
    set_text(ID_CACHE_RESULT, &view.cache_message);
    if first {
        let pages: Vec<String> = crate::app::PREFETCH_PAGES.iter().map(|n| trf("{}ページ", &[n])).collect();
        fill_combo(ID_PREFETCH, &pages, view.prefetch_pages);
    }
    show(ID_PREFETCH_WARN, view.script_outdated);
    show(ID_NEEVIEW_NOTE, !view.script_outdated);

    // 更新
    let update = &view.update;
    set_text(ID_UPDATE_VERSION, &trf("今の版: v{}", &[&env!("CARGO_PKG_VERSION")]));
    set_check(ID_UPDATE_AUTO, update.auto);
    enable(ID_UPDATE_CHECK, !update.busy);
    set_text(ID_UPDATE_STATE, &update.text);
    if let Some((action, on)) = update.go {
        set_text(ID_UPDATE_GO, tr(if action == Action::Restart { "再起動して更新" } else { "更新する" }));
        enable(ID_UPDATE_GO, on);
    }
    if let Some((text, permille)) = &update.progress {
        set_text(ID_UPDATE_DETAIL, text);
        set_bar(ID_UPDATE_BAR, *permille);
    }
    if let Some((text, on)) = &update.previous {
        set_text(ID_UPDATE_RESTORE, text);
        enable(ID_UPDATE_RESTORE, *on);
    }
    stack_update(view);

    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.view = Some(view.clone());
        ui.updating = false;
    });
    if changed(&|v| v.preset_changed) {
        // Its color follows the view stored just now.
        unsafe { RedrawWindow(ctl(ID_TARGET), std::ptr::null(), 0, 0x1 | 0x4) }; // INVALIDATE | ERASE
    }
    let tab = UI.with(|ui| ui.borrow().tab);
    if first {
        show_tab(tab);
    }
}

fn current() -> Option<View> {
    UI.with(|ui| ui.borrow().view.clone())
}

/// A profile edit: shown at once and queued for the app.
fn edit(f: impl FnOnce(&mut MotionProfile)) {
    let Some(mut view) = current() else { return };
    f(&mut view.profile);
    push(Change::Profile(view.profile));
    UI.with(|ui| ui.borrow_mut().view = Some(view));
}

const NOTE: &str = "着色と動きの結果を消します。設定は残ります。";

/// The second step of "clear everything", in place of a dialog box.
fn arm_clear_all(armed: bool) {
    show(ID_CLEAR_ALL, !armed);
    show(ID_CLEAR_ALL_YES, armed);
    show(ID_CLEAR_ALL_NO, armed);
    set_text(ID_CACHE_NOTE, tr(if armed {
        "すべての作品の着色と動きの結果を消します。よければ「本当にすべて消す」を押してください。"
    } else {
        NOTE
    }));
}

fn confirm(text: &str) -> bool {
    let (t, title) = (wide(text), wide("ComiColorMate"));
    unsafe { MessageBoxW(hwnd(), t.as_ptr(), title.as_ptr(), 0x4 | 0x30 | 0x100) == 6 } // YESNO | WARNING | DEFBUTTON2
}

fn command(id: usize, code: u32) {
    use crate::installer::Pack;
    let Some(view) = current() else { return };
    let clicked = code == 0;
    let selected = code == 1; // CBN_SELCHANGE
    match id {
        ID_PRESET if selected => {
            let i = combo_selection(ID_PRESET).unwrap_or(0);
            let id = i.checked_sub(1).and_then(|i| view.presets.get(i)).map(|(id, _)| *id);
            if id != view.preset {
                if !view.preset_changed || confirm(tr("このプリセットの変更は保存されていません。保存せずに切り替えますか？")) {
                    push(Change::UsePreset(id));
                } else {
                    let at = view.preset.and_then(|id| view.presets.iter().position(|(i, _)| *i == id)).map_or(0, |i| i + 1);
                    unsafe { SendMessageW(ctl(ID_PRESET), 0x014E, at, 0) }; // CB_SETCURSEL
                }
            }
        }
        ID_FAST_BTN if clicked => match view.fast {
            crate::fast_pack::Status::On => {
                if confirm(tr("AI生成の高速版のファイル（約3.2GB）を消して、元の処理に戻しますか？")) {
                    push(Change::FastPack(false));
                }
            }
            crate::fast_pack::Status::Off | crate::fast_pack::Status::Failed(_) => push(Change::FastPack(true)),
            _ => {}
        },
        ID_PRESET_SAVE | ID_SAVE_TOP if clicked => push(Change::SavePreset),
        ID_PRESET_REVERT if clicked => push(Change::RevertPreset),
        ID_PRESET_DELETE if clicked => {
            if let Some((_, name)) = view.preset.and_then(|id| view.presets.iter().find(|(i, _)| *i == id)) {
                if confirm(&trf("プリセット「{}」を削除しますか？使っている作品は全体の設定に戻ります。", &[name])) {
                    push(Change::DeletePreset);
                }
            }
        }
        ID_PRESET_NEW | ID_PRESET_RENAME if clicked => {
            let mut name = get_text(ID_PRESET_NAME).trim().replace(['\r', '\n'], " ");
            if name.is_empty() {
                if id == ID_PRESET_RENAME {
                    return;
                }
                name = trf("プリセット{}", &[&(view.presets.len() + 1)]);
            }
            push(if id == ID_PRESET_NEW { Change::NewPreset(name) } else { Change::RenamePreset(name) });
        }
        ID_THEME if selected => {
            if let Some(i) = combo_selection(ID_THEME).filter(|i| *i != view.theme) {
                push(Change::Theme(i));
            }
        }
        ID_LANG if selected => {
            let i = unsafe { SendMessageW(ctl(ID_LANG), 0x0147, 0, 0) }; // CB_GETCURSEL
            if i >= 0 && i as usize != view.language {
                push(Change::Language(i as usize));
            }
        }
        // EN_KILLFOCUS
        ID_COMFY_ADDRESS if code == 0x0200 => {
            let typed = get_text(ID_COMFY_ADDRESS);
            if typed != view.comfy_address {
                push(Change::ComfyAddress(typed));
            }
        }
        ID_COMFY_SHARES_GPU if clicked => push(Change::ComfySharesGpu(get_check(ID_COMFY_SHARES_GPU))),
        ID_COMFY_OPEN if clicked => crate::ai_window::push(crate::ai_window::Change::OpenComfy),
        ID_COMFY_CHECK if clicked => push(Change::ComfyCheck(get_text(ID_COMFY_ADDRESS))),
        ID_PREFETCH if selected => {
            if let Some(i) = combo_selection(ID_PREFETCH).filter(|i| *i != view.prefetch_pages) {
                push(Change::PrefetchPages(i));
            }
        }
        ID_COLOR_ON if clicked => push(Change::BookColor(get_check(ID_COLOR_ON))),
        ID_MOTION_ON if clicked => push(Change::BookMotion(get_check(ID_MOTION_ON))),
        ID_DELETE_BOOK if clicked => {
            let i = unsafe { SendMessageW(ctl(ID_LIST), 0x0188, 0, 0) }; // LB_GETCURSEL
            if let Some((key, name)) = (i >= 0).then(|| view.books.get(i as usize)).flatten() {
                if confirm(&trf("「{}」を全体の設定に戻しますか？", &[name])) {
                    push(Change::DeleteBook(key.clone()));
                }
            }
        }
        ID_ENGINE if selected => {
            let choice = combo_selection(ID_ENGINE).unwrap_or(0);
            if choice == 2 && !view.gpu_ready {
                // Nothing to run yet: point to the download instead.
                unsafe {
                    SendMessageW(ctl(ID_ENGINE), 0x014E, engine_index(&view.profile), 0);
                }
                show_tab(TAB_SETUP);
                return;
            }
            edit(|p| {
                p.auto_engine = choice == 0;
                p.lite = choice != 2;
            });
        }
        ID_FREQ if selected => edit(|p| p.frequency = combo_selection(ID_FREQ).unwrap_or(0).min(5) as u8),
        ID_SIZE if selected => edit(|p| p.size = combo_selection(ID_SIZE).unwrap_or(1).min(2) as u8),
        ID_EXPR if clicked => edit(|p| p.expressions = get_check(ID_EXPR)),
        ID_SFX if clicked => edit(|p| p.sfx = get_check(ID_SFX)),
        ID_AI_WINDOW if clicked => show_tab(TAB_AI),
        ID_FPS60 if clicked => edit(|p| p.fps60 = get_check(ID_FPS60)),
        id if (ID_MORE..ID_MORE + 2).contains(&id) && clicked => toggle_more(id - ID_MORE),
        id if (ID_MODE..ID_MODE + 3).contains(&id) && selected => {
            let m = Mode::ALL[combo_selection(id).unwrap_or(2).min(2)];
            edit(|p| p.modes[id - ID_MODE] = m);
        }
        id if (ID_MODE_SIZE..ID_MODE_SIZE + 3).contains(&id) && selected => {
            let s = combo_selection(id).unwrap_or(1).min(2) as u8;
            edit(|p| p.mode_sizes[id - ID_MODE_SIZE] = s);
        }
        ID_DET_RESET if clicked => edit(MotionProfile::reset_detection),
        ID_MODEL if selected => {
            if let Some(i) = combo_selection(ID_MODEL) {
                if view.models.get(i).is_some_and(|m| m.1) {
                    push(Change::Model(i));
                } else {
                    unsafe {
                        SendMessageW(ctl(ID_MODEL), 0x014E, view.model, 0);
                    }
                    show_tab(TAB_SETUP);
                }
            }
        }
        ID_STRENGTH if selected => {
            if let Some(i) = combo_selection(ID_STRENGTH) {
                push(Change::Strength(i));
            }
        }
        ID_DEVICE if selected => {
            if let Some(i) = combo_selection(ID_DEVICE) {
                push(Change::Device(i));
            }
        }
        ID_WEB if clicked => push(Change::Web(get_check(ID_WEB))),
        ID_GENERIC if clicked => push(Change::Generic),
        id if (ID_SANA..ID_SANA + 5).contains(&id) && selected => {
            if let Some(i) = combo_selection(id) {
                push(Change::Sana(id - ID_SANA, i as u8));
            }
        }
        ID_GPU_BTN if clicked => {
            if view.gpu_ready {
                if confirm(tr("高品質アニメのGPUパック（約1.12 GB）を削除しますか？\n軽量アニメはそのまま使えます。")) {
                    push(Change::Uninstall(Pack::Motion));
                }
            } else {
                push(Change::Install(Pack::Motion));
            }
        }
        ID_SANA_BTN if clicked => {
            if view.sana_ready {
                if confirm(tr("Sana着色モデル（約2.7 GB）を削除しますか？")) {
                    push(Change::Uninstall(Pack::Sana));
                }
            } else {
                push(Change::Install(Pack::Sana));
            }
        }
        ID_AI_BTN if clicked => {
            if view.ai_model == Some(crate::ai_loop::Model::Wan13B) {
                push(Change::RevealWanPack);
            } else if view.ai_model.is_some() {
                if confirm(tr("AI生成補完パック（約11.4 GB）を削除しますか？")) {
                    push(Change::Uninstall(Pack::AiLoop));
                }
            } else {
                let card = crate::gpu::largest_vram_gb();
                // As Windows shows it: 12 GB is 12 x 1024 x 1024 x 1024 bytes.
                let shown = format!("{:.1}", card * 1e9 / f64::from(1u32 << 30));
                if !crate::ai_loop::Model::AniSora.too_large_for(card)
                    || confirm(&trf("このPCのGPUの専用VRAMは約{}GBです。「このPC」でAIの動きを作るには12GB以上が必要なので、入れても使えません。（ComfyUIで作るときは、このパックはいりません。）\n\nそれでもダウンロードしますか？（約11.4 GB）", &[&shown]))
                {
                    push(Change::Install(Pack::AiLoop));
                }
            }
        }
        ID_NEEVIEW | ID_UPDATE_NEEVIEW if clicked => push(Change::RegisterNeeView),
        ID_UPDATE_CHECK if clicked => push(Change::Update(Action::Check)),
        ID_UPDATE_AUTO if clicked => push(Change::Update(Action::Auto(get_check(ID_UPDATE_AUTO)))),
        ID_UPDATE_GO if clicked => {
            if let Some((action, _)) = view.update.go {
                push(Change::Update(action));
            }
        }
        ID_UPDATE_SKIP if clicked => push(Change::Update(Action::Skip)),
        ID_UPDATE_PAGE if clicked => push(Change::Update(Action::OpenPage)),
        ID_UPDATE_RESTORE if clicked => push(Change::Update(Action::Restore)),
        ID_PICK if clicked => push(Change::PickColors(true)),
        ID_PICK_UNDO if clicked => push(Change::PickColors(false)),
        ID_GIF if clicked => push(Change::RecordGif),
        ID_WEBP if clicked => push(Change::RecordWebp),
        ID_MP4 if clicked => push(Change::RecordMp4(combo_selection(ID_MP4_LENGTH).unwrap_or(view.mp4_length))),
        ID_MP4_LENGTH if selected => {
            if let Some(i) = combo_selection(ID_MP4_LENGTH) {
                push(Change::Mp4Length(i));
            }
        }
        ID_GIF_OPEN if clicked => push(Change::RevealGif),
        ID_OPEN_LOG if clicked => push(Change::OpenLog),
        ID_CLEAR_BOOK if clicked => {
            arm_clear_all(false);
            push(Change::ClearCache(false));
        }
        ID_CLEAR_ALL if clicked => arm_clear_all(true),
        ID_CLEAR_ALL_NO if clicked => arm_clear_all(false),
        ID_CLEAR_ALL_YES if clicked => {
            arm_clear_all(false);
            push(Change::ClearCache(true));
        }
        _ => {}
    }
}

fn scroll(slider: Handle, code: u32) {
    let Some(id) = UI.with(|ui| ui.borrow().controls.iter().find(|c| c.hwnd == slider).map(|c| c.id)) else { return };
    let pos = slider_pos(id);
    // TB_ENDTRACK (8): analysis values apply once the thumb is let go.
    let done = code == 8;
    if id == ID_SPEED {
        let speed = SPEEDS[(pos.max(0) as usize).min(SPEEDS.len() - 1)];
        set_text(ID_SPEED_VALUE, &speed_label(speed));
        if current().is_some_and(|v| v.profile.speed != speed) {
            edit(|p| p.speed = speed);
        }
    } else if (ID_DET..ID_DET + DETECTION.len()).contains(&id) {
        let i = id - ID_DET;
        set_text(ID_DET_VALUE + i, &format!("{:.2}", pos as f32 / 100.));
        if done && current().is_some_and(|v| detection(&v.profile, i) != pos as u8) {
            edit(|p| set_detection(p, i, pos as u8));
        }
    }
}

unsafe extern "system" fn proc_(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> Lresult {
    unsafe {
        match msg {
            0x004E => {
                // WM_NOTIFY: TCN_SELCHANGE
                if let Some(done) = look::custom_draw(lp, role) {
                    return done;
                }
                if let Some(h) = (lp as *const NmHdr).as_ref() {
                    if h.id == ID_TAB && h.code == (-551i32) as u32 {
                        let tab = SendMessageW(h.from, 0x130B, 0, 0); // TCM_GETCURSEL
                        if tab >= 0 {
                            show_tab(tab as usize);
                        }
                    }
                }
                0
            }
            0x0111 => {
                // WM_COMMAND
                if UI.with(|ui| ui.try_borrow().is_ok_and(|ui| !ui.updating)) && lp != 0 {
                    command(wp & 0xffff, (wp >> 16) as u32);
                }
                0
            }
            0x0115 => {
                // WM_VSCROLL from the tab's scroll bar
                let page = UI.with(|ui| ui.try_borrow().map_or(VIEW_TOP + 100, |u| u.bottom)) - VIEW_TOP;
                match wp & 0xffff {
                    0 => scroll_tab(-24, None),
                    1 => scroll_tab(24, None),
                    2 => scroll_tab(-(page - 24), None),
                    3 => scroll_tab(page - 24, None),
                    5 | 4 => {
                        let mut info = ScrollInfo { size: std::mem::size_of::<ScrollInfo>() as u32, mask: 0x10, ..Default::default() }; // SIF_TRACKPOS
                        if GetScrollInfo(lp, 2, &mut info) != 0 {
                            scroll_tab(0, Some(info.track));
                        }
                    }
                    6 => scroll_tab(0, Some(0)),
                    7 => scroll_tab(0, Some(i32::MAX)),
                    _ => {}
                }
                0
            }
            0x020A => {
                // WM_MOUSEWHEEL: three notches about a third of the view
                let delta = i32::from((wp >> 16) as u16 as i16);
                scroll_tab(-delta * 48 / 120, None);
                0
            }
            0x0114 => {
                // WM_HSCROLL from a trackbar
                if UI.with(|ui| ui.try_borrow().is_ok_and(|ui| !ui.updating)) && lp != 0 {
                    scroll(lp, (wp & 0xffff) as u32);
                }
                0
            }
            0x0138 | 0x0135 => {
                // WM_CTLCOLORSTATIC / BTN
                let unsaved = UI.with(|ui| ui.try_borrow().is_ok_and(|ui| ui.view.as_ref().is_some_and(|v| v.preset_changed)));
                look::text_color(wp as Handle, tone(look::id_of(lp), unsaved))
            }
            0x0133 | 0x0134 => {
                // WM_CTLCOLOREDIT / LISTBOX
                look::field_color(wp as Handle).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
            }
            0x001A => {
                // WM_SETTINGCHANGE: Windows went light or dark
                recolor();
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            0x0014 => {
                // WM_ERASEBKGND
                let strip = UI.with(|ui| ui.try_borrow().map_or(0, |ui| ui.strip));
                if look::erase(hwnd, wp as Handle, strip) { 1 } else { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            0x0010 => {
                remember_position(hwnd);
                DestroyWindow(hwnd);
                0
            }
            0x0232 => {
                // WM_EXITSIZEMOVE
                remember_position(hwnd);
                0
            }
            0x0005 => {
                // WM_SIZE
                resized(((lp as usize >> 16) & 0xffff) as i32);
                0
            }
            0x0024 => {
                // WM_GETMINMAXINFO: only the height changes
                let (w, least) = UI.with(|ui| ui.try_borrow().map_or((0, 0), |u| u.frame));
                if let Some(m) = (lp as *mut MinMaxInfo).as_mut().filter(|_| w > 0) {
                    m.min_track = [w, least];
                    m.max_track[0] = w;
                }
                0
            }
            0x0002 => {
                HWND.store(0, Ordering::Relaxed);
                let fonts = UI.with(|ui| {
                    let mut ui = ui.borrow_mut();
                    ui.controls.clear();
                    ui.view = None;
                    ui.hidden.clear();
                    ui.tip = 0;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_ids_do_not_share_a_number() {
        // (first id, how many in a row). Two controls on one id lose their settings:
        // hip_bob_aggressive and the language list were left empty in v0.5.0.
        let ids = [(ID_SCROLL, 1), (ID_TARGET, 2), (ID_AI_WINDOW, 1), (ID_SUMMARY, 1), (ID_TAB, 1), (ID_BOOK, 1), (ID_PRESET, 1), (ID_COLOR_ON, 1), (ID_MOTION_ON, 1), (ID_PRESET_STATE, 1), (ID_PRESET_SAVE, 6), (ID_LIST, 1), (ID_DELETE_BOOK, 1), (ID_PICK, 1), (ID_PICK_UNDO, 1), (ID_PICK_STATE, 1), (ID_GIF, 1), (ID_MP4, 1), (ID_MP4_LENGTH, 1), (ID_WEBP, 1), (ID_GIF_OPEN, 1), (ID_GIF_STATE, 1), (ID_ENGINE, 1), (ID_FREQ, 1), (ID_SIZE, 1), (ID_SPEED, 1), (ID_SPEED_VALUE, 1), (ID_EXPR, 1), (ID_SFX, 1), (ID_FPS60, 1), (ID_MODE, 3), (ID_MODE_SIZE, 3), (ID_DET, 5), (ID_DET_VALUE, 5), (ID_DET_RESET, 1), (ID_DET_LABEL, 5), (ID_LANG, 2), (ID_COMFY_ADDRESS, 4), (ID_MODEL, 1), (ID_STRENGTH, 1), (ID_DEVICE, 1), (ID_WEB, 1), (ID_GENERIC, 1), (ID_SANA, 5), (ID_LITE_STATE, 1), (ID_GPU_STATE, 1), (ID_GPU_BTN, 1), (ID_SANA_STATE, 1), (ID_SANA_BTN, 1), (ID_NEEVIEW, 1), (ID_GPU_BAR, 1), (ID_GPU_DETAIL, 1), (ID_SANA_BAR, 1), (ID_SANA_DETAIL, 1), (ID_AI_STATE, 1), (ID_AI_BTN, 1), (ID_AI_BAR, 1), (ID_AI_DETAIL, 1), (ID_FAST_STATE, 2), (ID_CACHE_STATE, 1), (ID_CLEAR_BOOK, 1), (ID_CLEAR_ALL, 1), (ID_CLEAR_ALL_YES, 1), (ID_CLEAR_ALL_NO, 1), (ID_CACHE_NOTE, 1), (ID_CACHE_RESULT, 1), (ID_OPEN_LOG, 1), (ID_LOG_NOTE, 1), (ID_PREFETCH, 1), (ID_PREFETCH_NOTE, 1), (ID_PREFETCH_WARN, 1), (ID_NEEVIEW_NOTE, 1), (ID_MORE, 2), (ID_SANA_HEAD, 1), (ID_UPDATE_VERSION, 1), (ID_UPDATE_CHECK, 1), (ID_UPDATE_AUTO, 1), (ID_UPDATE_NOTE, 1), (ID_UPDATE_STATE, 1), (ID_UPDATE_GO, 1), (ID_UPDATE_SKIP, 1), (ID_UPDATE_PAGE, 1), (ID_UPDATE_BAR, 1), (ID_UPDATE_DETAIL, 1), (ID_UPDATE_RESTORE, 1), (ID_UPDATE_NV_WARN, 1), (ID_UPDATE_NEEVIEW, 1)];
        let mut used = std::collections::HashSet::new();
        for (first, count) in ids {
            for id in first..first + count {
                assert!(used.insert(id), "control id {id} used twice");
            }
        }
    }

    fn sample() -> View {
        View {
            book: Some("花屋さんの一日 第1巻.zip".into()),
            presets: vec![(1, "アクション向け".into()), (2, "日常もの".into())],
            preset: Some(2),
            preset_changed: true,
            skip_color: false,
            skip_motion: false,
            summary: trf("いま: 着色{}・アニメ{}", &[&tr("オン"), &tr("オン（軽量）")]),
            engine_lite: true,
            books: vec![("book_preset_v1/book/a".into(), "花屋さんの一日 第1巻.zip → 日常もの".into())],
            profile: MotionProfile::default(),
            lite_ready: true,
            gpu_ready: false,
            ai_model: Some(crate::ai_loop::Model::AniSora),
            models: crate::engine::Model::ALL.iter().map(|m| (m.name().to_owned(), *m != crate::engine::Model::Sana)).collect(),
            model: 0,
            strengths: vec![30, 45, 60],
            strength: 1,
            devices: vec![crate::gpu::AUTO_NAME.into(), "CPU".into()],
            device: 0,
            web: true,
            generic: false,
            sana_fields: crate::engine::sana::FIELDS.iter().map(|(n, o)| (n.to_string(), o.iter().map(|o| o.to_string()).collect())).collect(),
            sana: [0; 5],
            sana_ready: false,
            sana_selected: false,
            installing: None,
            install_progress: None,
            fast: crate::fast_pack::Status::Off,
            cache_bytes: 734 << 20,
            prefetch_pages: 1,
            script_outdated: false,
            can_clear_book: true,
            cache_busy: false,
            cache_message: String::new(),
            colors: Colors { can_pick: true, ..Default::default() },
            mp4_length: 1,
            gif_busy: false,
            gif_message: String::new(),
            update: crate::app_update::View { auto: true, ..Default::default() },
            position: Some((40, 40)),
            height: None,
            language: 0,
            comfy_address: crate::comfy::DEFAULT_ADDRESS.into(),
            comfy_shares_gpu: false,
            comfy_status: String::new(),
            theme: 0,
        }
    }

    /// CCM_SHOT_DIR=<folder> cargo test draws_every_tab -- --ignored: a PNG of each tab in
    /// each language, to look at after a change (cut or overlapping text). CCM_SHOT_H: the
    /// window's height; CCM_SHOT_SCALE: 1.5 for 150%;
    /// CCM_SHOT_DARK: 0 light, 1 dark, whatever Windows is.
    #[test]
    #[ignore]
    fn draws_every_tab() {
        #[repr(C)]
        #[derive(Default)]
        struct Msg { hwnd: Handle, msg: u32, wp: usize, lp: isize, time: u32, x: i32, y: i32, private: u32 }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn PeekMessageW(msg: *mut Msg, hwnd: Handle, min: u32, max: u32, remove: u32) -> Bool;
            fn DispatchMessageW(msg: *const Msg) -> Lresult;
            fn GetDC(hwnd: Handle) -> Handle;
            fn ReleaseDC(hwnd: Handle, dc: Handle) -> i32;
            fn PrintWindow(hwnd: Handle, dc: Handle, flags: u32) -> Bool;
            fn CreateDesktopW(name: *const u16, device: *const u16, mode: *const u8, flags: u32, access: u32, security: *const u8) -> Handle;
            fn SetThreadDesktop(desktop: Handle) -> Bool;
        }
        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn GetPixel(dc: Handle, x: i32, y: i32) -> u32;
            fn CreateCompatibleDC(dc: Handle) -> Handle;
            fn CreateCompatibleBitmap(dc: Handle, w: i32, h: i32) -> Handle;
            fn SelectObject(dc: Handle, o: Handle) -> Handle;
            fn DeleteDC(dc: Handle) -> Bool;
            fn DeleteObject(o: Handle) -> Bool;
        }
        let Some(dir) = std::env::var_os("CCM_SHOT_DIR").map(std::path::PathBuf::from) else { return };
        // A desktop of its own: nothing shows on the screen in use.
        let desk = wide("ccm-shots");
        unsafe { assert!(SetThreadDesktop(CreateDesktopW(desk.as_ptr(), std::ptr::null(), std::ptr::null(), 0, 0x1000_0000, std::ptr::null())) != 0) };
        look::set_theme(std::env::var("CCM_SHOT_DARK").ok().and_then(|v| v.parse::<usize>().ok()).map_or(0, |v| v + 1));
        let height = std::env::var("CCM_SHOT_H").ok().and_then(|h| h.parse().ok());
        let pump = |ms: u64| {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < until {
                let mut m = Msg::default();
                while unsafe { PeekMessageW(&mut m, 0, 0, 0, 1) } != 0 {
                    unsafe { DispatchMessageW(&m); }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let shot_of = |hwnd: Handle, name: String| unsafe {
            let mut r = Rect::default();
            GetWindowRect(hwnd, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let screen = GetDC(0);
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(dc, bitmap);
            PrintWindow(hwnd, dc, 0);
            let img = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
                let c = GetPixel(dc, x as i32, y as i32);
                image::Rgb([c as u8, (c >> 8) as u8, (c >> 16) as u8])
            });
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(0, screen);
            img.save(dir.join(name)).unwrap();
        };
        let shot = |name: String| shot_of(hwnd(), name);
        for (lang, code) in [(crate::i18n::Lang::Ja, "ja"), (crate::i18n::Lang::En, "en"), (crate::i18n::Lang::Zh, "zh")] {
            crate::i18n::set(lang);
            crate::welcome::open(0);
            pump(300);
            shot_of(crate::welcome::hwnd(), format!("{code}-welcome.png"));
            crate::welcome::close();
            // The standard, then a workflow of the user's with less in it.
            let mut comfy = crate::comfy_window::View { state: [0, 1].map(|_| tr("標準のワークフローを使っています。").to_owned()), ..Default::default() };
            crate::comfy_window::open(&comfy);
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy.png"));
            comfy.sent = Some("[1] The head turns to the left and comes back. The hair follows a little later. The camera, the background and the lettering stay still.\n\n[2] A hand waves slowly. The sleeve follows it.".to_owned());
            crate::comfy_window::refresh(&comfy);
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy-act.png"));
            // Typed over; it stays with its picture, also with the window closed in between.
            (comfy.editable, comfy.remake, comfy.place) = (true, Some(1), format!("this in {code}"));
            crate::comfy_window::refresh(&comfy);
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy-act-ready.png"));
            let typed = "[1] The head nods twice, slowly. The hair follows a little later.\n\n[2] A hand waves slowly. The sleeve follows it.";
            assert!(matches!(&crate::comfy_window::press_apply()[..], [crate::ai_window::Change::ComfyApply { .. }]));
            // For the part the caret is in.
            let acted = crate::comfy_window::press_play(comfy.sent.as_ref().unwrap().find("[2]").unwrap() + 9);
            assert!(acted.starts_with("[1] The head turns") && acted.ends_with(&format!("[2] {} {}", tr("[演技]"), tr("（文は自動で作ります）"))), "{acted}");
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy-act-switched.png"));
            assert_eq!(crate::comfy_window::type_over(Some(typed)), typed);
            assert!(matches!(&crate::comfy_window::press_apply()[..], [crate::ai_window::Change::ComfyRemake(1, text)] if text == typed));
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy-act-typed.png"));
            let making = crate::comfy_window::View { editable: false, remake: None, status: tr("この画面を再生成中です。ページをめくると中止します。").to_owned(), ..comfy.clone() };
            crate::comfy_window::refresh(&making);
            assert_eq!(crate::comfy_window::type_over(None), typed);
            let other = crate::comfy_window::View { place: "other".to_owned(), ..comfy.clone() };
            crate::comfy_window::refresh(&other);
            assert_eq!(Some(crate::comfy_window::type_over(None)), comfy.sent, "the same text sent for another picture");
            crate::comfy_window::refresh(&comfy);
            crate::comfy_window::close();
            crate::comfy_window::open(&comfy);
            assert_eq!(crate::comfy_window::type_over(None), typed);
            let made = crate::comfy_window::View { sent: Some(typed.to_owned()), keep: Some(1), status: tr("試しの再生成が完了しました。残すには「このページに保存」。").to_owned(), ..comfy.clone() };
            crate::comfy_window::refresh(&made);
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy-act-made.png"));
            // Typed over, then applied with new words for every picture: they make the picture
            // again with a new text sent, and what was typed stays, still to be made.
            let over = "[1] The head tilts to the right, slowly.\n\n[2] A hand waves slowly. The sleeve follows it.";
            assert_eq!(crate::comfy_window::type_over(Some(over)), over);
            crate::comfy_window::type_face("smiling");
            assert!(matches!(&crate::comfy_window::press_apply()[..], [crate::ai_window::Change::ComfyApply { words, .. }] if words.face == "smiling"));
            let applied = crate::comfy_window::View { sent: Some(format!("smiling. {typed}")), keep: None, words: crate::comfy::Words { face: "smiling".to_owned(), ..made.words.clone() }, ..made.clone() };
            crate::comfy_window::refresh(&applied);
            assert_eq!(crate::comfy_window::type_over(None), over, "what was typed is not lost to new words");
            assert!(matches!(&crate::comfy_window::press_apply()[..], [crate::ai_window::Change::ComfyRemake(1, text)] if text == over));
            crate::comfy_window::refresh(&made);
            crate::comfy_window::refresh(&applied);
            assert_eq!(crate::comfy_window::type_over(None), over, "and it stays with that picture");
            crate::comfy_window::refresh(&made);
            // As in the app: another picture's note, the picture's own while it is made, then
            // its new text sent.
            let over = "[1] The head shakes once, slowly.\n\n[2] A hand waves slowly. The sleeve follows it.";
            assert_eq!(crate::comfy_window::type_over(Some(over)), over);
            crate::comfy_window::type_face("waving");
            assert!(matches!(&crate::comfy_window::press_apply()[..], [crate::ai_window::Change::ComfyApply { .. }]));
            let waving = crate::comfy::Words { face: "waving".to_owned(), ..made.words.clone() };
            let note = |place: &str, text: &'static str| crate::comfy_window::View { place: place.to_owned(), sent: Some(tr(text).to_owned()), editable: false, remake: None, keep: None, words: waving.clone(), ..made.clone() };
            crate::comfy_window::refresh(&note("other", "この絵には、まだ送っていません。"));
            crate::comfy_window::refresh(&note(&made.place, "作っているところです。できあがると、ここに出ます。"));
            assert_eq!(crate::comfy_window::type_over(None), tr("作っているところです。できあがると、ここに出ます。"));
            let done = crate::comfy_window::View { sent: Some(format!("waving. {typed}")), keep: None, words: waving.clone(), ..made.clone() };
            // Its text comes a moment before it is done, while it is saved.
            crate::comfy_window::refresh(&crate::comfy_window::View { editable: false, remake: None, ..done.clone() });
            assert_eq!(crate::comfy_window::type_over(None), format!("waving. {typed}"));
            crate::comfy_window::refresh(&done);
            assert_eq!(crate::comfy_window::type_over(None), over, "what was typed is there once the picture is made");
            crate::comfy_window::refresh(&made);
            comfy.sent = None;
            comfy.own = [false, true];
            comfy.state[1] = format!("{}\n{}", crate::i18n::trf("自分のワークフロー: {}", &[&"my-workflow.json"]), tr("「CCM prompt」と「CCM seed」がないので、アプリの文・まばたき・口の動き・シードは効きません。"));
            comfy.status = crate::i18n::trf("書き出しました: {}\nComfyUIの画面に落とすと開けます。直したら「エクスポート（API）」で保存して、「選ぶ…」で選んでください。", &[&"ccm-workflow.json"]);
            crate::comfy_window::refresh(&comfy);
            pump(300);
            shot_of(crate::comfy_window::hwnd(), format!("{code}-comfy-own.png"));
            crate::comfy_window::close();
            open(View { height, ..sample() });
            let ai = crate::ai_window::View {
                ai_ready: true, mode: 2, rerun_generation: Some(1), binding_generation: Some(1),
                tuning: crate::ai_window::Tuning::default(), binding_label: tr("割り当てなし").into(),
                prompt_label: tr("標準プロンプトを使用").into(), folder: "D:\\comics".into(),
                page_guide: tr("オンです。開いたページの動きをAIが裏で作り、できたら差し替えます。結果は保存され、次からすぐ出ます。").into(),
                guide: tr("読書中は待ちます。NeeViewを最小化するか、5分操作しないと作り始めます。読書中も作るときは「読書中も作る」をオンにしてください。").into(),
                no_pack: true, ..Default::default()
            };
            crate::ai_window::refresh(&ai);
            pump(300);
            for tab in 0..TABS.len() {
                show_tab(tab);
                pump(250);
                shot(format!("{code}-{tab}.png"));
                if let Some(part) = [TAB_MOTION, TAB_COLOR].iter().position(|t| *t == tab) {
                    toggle_more(part);
                    pump(250);
                    shot(format!("{code}-{tab}-details.png"));
                    toggle_more(part);
                }
            }
            // ComfyUI chosen: the way to its settings, and nothing that does not work there.
            crate::ai_window::refresh(&crate::ai_window::View { mode: 4, comfy: true, expression_on: true, no_pack: false, prompt_label: tr("ComfyUIに自分の文を送ります").into(), ..ai.clone() });
            show_tab(TAB_AI);
            pump(250);
            shot(format!("{code}-ai-comfy.png"));
            // "更新" with something to say, then NeeView's old script too.
            let data = dir.join("sample-data");
            std::fs::create_dir_all(&data).unwrap();
            show_tab(TAB_DATA);
            for name in ["available", "downloading", "blocked", "failed", "offline"] {
                let update = crate::app_update::sample(name, &data);
                refresh(&View { height, update, script_outdated: name == "blocked", ..sample() });
                pump(250);
                shot(format!("{code}-update-{name}.png"));
                if name == "blocked" {
                    scroll_tab(0, Some(i32::MAX));
                    pump(250);
                    shot(format!("{code}-update-{name}-end.png"));
                    scroll_tab(0, Some(0));
                }
            }
            refresh(&View { height, ..sample() });
            show_tab(TAB_AHEAD);
            crate::ai_window::show_export(true);
            let book = crate::export_job::View { source: "D:\\comics\\a book.zip".into(), motion: 6, quality: 2, ..Default::default() };
            for (name, export) in [
                ("idle", book.clone()),
                ("running", crate::export_job::View { running: true, progress: 84, status: format!("{}{}\n{}", trf("書き出し中: {}/{}ページ", &[&28, &335]), trf("・このページのAI {}/{}", &[&0, &2]), trf("残り約{}分（目安）", &[&151])), ..book.clone() }),
                ("finished", crate::export_job::View { finished: true, progress: 1000, status: trf("完了: {}\n全{}ページ: 着色{}・そのまま{}・失敗{}", &[&"a book (color).zip", &335, &330, &5, &0]), ..book }),
            ] {
                crate::ai_window::refresh(&crate::ai_window::View { export, no_pack: false, ..ai.clone() });
                pump(250);
                shot(format!("{code}-export-{name}.png"));
            }
            crate::ai_window::show_export(false);
            // Light and dark chosen while the window is open.
            let theme = look::theme();
            for (i, (to, tab)) in [(1, TAB_MOTION), (2, TAB_MOTION), (1, TAB_MOTION), (2, TAB_AI), (1, TAB_AI), (1, TAB_AHEAD), (2, TAB_AHEAD)].into_iter().enumerate() {
                show_tab(tab);
                pump(150);
                look::set_theme(to);
                recolor();
                pump(250);
                shot(format!("{code}-live-{i}.png"));
            }
            look::set_theme(theme);
            close();
            pump(100);
        }
        crate::i18n::set(crate::i18n::Lang::Ja);
    }

    #[test]
    fn the_tab_shown_last_is_saved_once_and_opened_again() {
        let saved = || take_changes().into_iter().filter_map(|c| if let Change::Tab(t) = c { Some(t) } else { None }).collect::<Vec<_>>();
        start_tab(TAB_COLOR);
        start_tab(TABS.len()); // from a version with more tabs
        assert_eq!(LAST_TAB.load(Ordering::Relaxed), TAB_COLOR);
        assert!(saved().is_empty());
        keep_tab(TAB_DATA);
        keep_tab(TAB_DATA);
        assert_eq!(saved(), [TAB_DATA]);
    }
}
