use crate::i18n::{tr, trf};
use crate::scene_words::Play;
use crate::{
    jobs::{Job, Worker, WorkerEvent},
    layout::Area,
    profile::{Modes, Profiles},
    scene,
    settings::AiMake,
    window::{Frame, Platform, View},
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ONE: Duration = Duration::from_secs(1);
// A NeeView turn often yields a transition frame before the final spread.
// Starting CPU inference on that frame delays even an already cached spread.
const SETTLE: Duration = Duration::from_millis(240);
const NEEVIEW_SETTLE: Duration = Duration::from_millis(155);
const REPLAY_CHECK: Duration = Duration::from_millis(95);
const TURN_TRANSITION: Duration = Duration::from_millis(350);
/// NeeView draws a page quickly and repaints it with its resize filter a moment
/// later; the sparse change test sees the same view. Exact pixels decide:
/// before processing, a repaint within this time replaces the frame and restarts
/// SETTLE; after processing, one repaint within REPAINT_REDO redoes the page
/// (an overlay of the first draw showed as mismatched rectangles).
const REPAINT_WAIT: Duration = Duration::from_millis(1000);
const REPAINT_REDO: Duration = Duration::from_millis(1500);
/// While pages keep changing (a scrolled or animated browser page), wait for
/// this much stillness before processing again. Without it a browser whose page
/// area flipped between two sizes was resubmitted every 0.3-0.5 s, keeping the
/// color, motion and lettering processes on the GPU without a pause.
const CHURN_SETTLE: Duration = Duration::from_millis(800);
const CHURN_WINDOW: Duration = Duration::from_secs(3);
/// How long the capture sleeps at a time until a browser page changes.
const WATCH: Duration = Duration::from_millis(200);

#[derive(Debug, PartialEq, Eq)]
enum PageWork { Wait, StartPage, StartMotion }

// All inference requests originate on the reader thread. A worker stays busy until
// its in-flight native call has actually returned, including after a page turn.
// A page whose colors are already in memory needs no inference: it may start
// while the motion worker finishes an earlier page (memory_only).
fn page_work(color_idle: bool, motion_idle: bool, ready: bool, motion_waiting: bool,
             memory_only: bool) -> PageWork {
    if color_idle && ready && memory_only {
        PageWork::StartPage
    } else if !color_idle || !motion_idle {
        PageWork::Wait
    } else if ready {
        PageWork::StartPage
    } else if motion_waiting {
        PageWork::StartMotion
    } else {
        PageWork::Wait
    }
}

fn page_settle(recent_pages: usize, color_cached: bool) -> Duration {
    if recent_pages >= 3 { CHURN_SETTLE } else if color_cached { Duration::ZERO } else { SETTLE }
}

fn page_delays(neeview: bool, recent: usize, cached: bool, original_motion: bool) -> (Duration, Duration) {
    let mut inference = page_settle(recent, cached);
    if neeview && inference == SETTLE {
        inference = NEEVIEW_SETTLE;
    }
    // A stored motion may replay before the native inference deadline.
    let dispatch = if neeview && original_motion { inference.min(REPLAY_CHECK) } else { inference };
    (dispatch, inference)
}

/// Whether the moving panels of a colour page are one picture: one or two
/// panels that overlap or nearly touch (a wide CG split by the panel finder)
/// and together cover at least 60% of the page.
pub(crate) fn one_picture(panels: &[Area], page_w: u32, page_h: u32) -> bool {
    const GAP: i64 = 12;
    let near = |a: &Area, b: &Area| {
        let apart = |a0: u32, a1: u32, b0: u32, b1: u32| i64::from(a0.max(b0)) - i64::from((a0 + a1).min(b0 + b1));
        apart(a.x, a.w, b.x, b.w) <= GAP && apart(a.y, a.h, b.y, b.h) <= GAP
    };
    match panels {
        [_] => {}
        [a, b] if near(a, b) => {}
        _ => return false,
    }
    let x0 = panels.iter().map(|p| p.x).min().unwrap_or(0);
    let y0 = panels.iter().map(|p| p.y).min().unwrap_or(0);
    let x1 = panels.iter().map(|p| p.x + p.w).max().unwrap_or(0).min(page_w);
    let y1 = panels.iter().map(|p| p.y + p.h).max().unwrap_or(0).min(page_h);
    u64::from(x1.saturating_sub(x0)) * u64::from(y1.saturating_sub(y0)) * 100 >= u64::from(page_w) * u64::from(page_h) * 60
}

/// The cues the AI makes as whole pictures: those of a colour page that moves as one
/// picture (one_picture), each page by itself, as a book export does. Without `places`
/// (another viewer, a browser) the screen counts as one page, a picture if `picture`.
fn whole_cues(cues: &[crate::panel_motion::Cue], places: &[crate::qwen::Place], picture: bool, width: u32, height: u32) -> Vec<bool> {
    let screen = [crate::qwen::Place { area: Area { x: 0, y: 0, w: width, h: height }, color: picture }];
    let places = if places.is_empty() { &screen[..] } else { places };
    let mut whole = vec![false; cues.len()];
    for p in places.iter().filter(|p| p.color) {
        let on = |c: &crate::panel_motion::Cue| {
            let (x, y) = (c.panel.x + c.panel.w / 2, c.panel.y + c.panel.h / 2);
            places.len() < 2 || (p.area.x..p.area.x + p.area.w).contains(&x) && (p.area.y..p.area.y + p.area.h).contains(&y)
        };
        let panels: Vec<Area> = cues.iter().filter(|c| c.effect.scene.is_some() && on(c))
            .map(|c| Area { x: c.panel.x.saturating_sub(p.area.x), y: c.panel.y.saturating_sub(p.area.y), ..c.panel }).collect();
        if one_picture(&panels, p.area.w, p.area.h) {
            for (w, c) in whole.iter_mut().zip(cues) {
                *w |= on(c);
            }
        }
    }
    whole
}
fn count_turn(neeview: bool, same_turn: bool, elapsed: Option<Duration>) -> bool {
    // A CLI page event, new title or submitted page breaks this group.
    // Do not slide the deadline on every transition frame.
    !(neeview && same_turn && elapsed.is_some_and(|age| age < TURN_TRANSITION))
}

/// NeeView sends the pages only on a page turn: for the screen shown before the first
/// one, the pages last shown of this book (prefetch::remember) when the capture shows
/// them (prefetch::locate); else none, as before. Tried once a book.
fn restore_pages(log: &std::path::Path, book: &str, view: &View, frame: &crate::window::Frame, tried: &mut Option<String>) -> Option<crate::prefetch::Pages> {
    if view.kind != crate::browser::ReaderKind::NeeView || book.is_empty() || tried.as_deref() == Some(book) {
        return None;
    }
    *tried = Some(book.to_owned());
    let mut pages = crate::prefetch::remembered(&log.parent()?.join("neeview-pages.txt")).into_iter().find(|p| reader_pages(p, view, book))?;
    // This is the main loop: a rar or 7z book may take many seconds to get to a page.
    if pages.view.iter().any(|p| crate::prefetch::packed(p)) {
        return None;
    }
    let names: Vec<_> = pages.view.iter().map(|p| p.rsplit(['\\', '/']).next().unwrap_or_default().to_owned()).collect();
    let mut loader = crate::prefetch::Loader::default();
    let files = match pages.view.iter().map(|p| loader.load(p)).collect::<Result<Vec<_>, _>>() {
        Ok(f) => f,
        Err(e) => {
            crate::record(log, &format!("動き: 覚えていたページ {names:?} を読めません（{e}）"));
            return None;
        }
    };
    let refs: Vec<&crate::window::Frame> = files.iter().collect();
    match crate::prefetch::locate(frame, &refs) {
        Ok(_) => {
            crate::record(log, &format!("動き: 起動後の画面を覚えていたページ {names:?} と確認しました"));
            pages.pid = view.pid;
            Some(pages)
        }
        Err(d) => {
            crate::record(log, &format!("動き: 覚えていたページ {names:?} と画面が合いません（差{d:.1}）"));
            None
        }
    }
}

/// The page files NeeView's title names, which it shows after the book: "book (3/10) -
/// 003.webp", of a spread "008.webp | 009.webp". NeeView names its pages itself only on a page turn, so the first page the
/// app finds is told from this. `books` are paths the book may have.
fn titled_files(title: &str, books: &[String]) -> Vec<String> {
    title.match_indices(" - ").map(|(i, m)| title[i + m.len()..].trim()).filter(|name| !name.is_empty())
        .flat_map(|names| names.split(" | ").flat_map(|name| books.iter().map(move |b| format!("{}\\{}", b.trim_end_matches(['\\', '/']), name.trim()))))
        .collect()
}
fn reader_pages(pages: &crate::prefetch::Pages, view: &View, book: &str) -> bool {
    if view.kind != crate::browser::ReaderKind::NeeView || (pages.pid != 0 && pages.pid != view.pid) {
        return false;
    }
    pages_of_book(pages, book)
}

/// Whether the pages are of `book` (a reader's book key or title).
fn pages_of_book(pages: &crate::prefetch::Pages, book: &str) -> bool {
    let path = pages.book.replace('/', "\\").to_lowercase();
    path.is_empty() || book.strip_prefix("book:").is_some_and(|b| b.replace('/', "\\").to_lowercase() == path)
        || scene::matches_book_title(&format!("book:{path}"), book)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeTime {
    Standard,
    Fast,
}

impl FadeTime {
    pub const ALL: [Self; 2] = [Self::Standard, Self::Fast];

    fn millis(self) -> u64 {
        match self {
            Self::Standard => 375,
            Self::Fast => 188,
        }
    }

    pub fn label(self) -> String {
        crate::i18n::trf("{}秒", &[&format!("0.{:03}", self.millis())])
    }
}

pub const STRENGTHS: [u8; 3] = [45, 80, 100];
/// Choices for how many following pages to color and read ahead.
pub const PREFETCH_PAGES: [usize; 4] = [2, 4, 8, crate::prefetch::MAX_NEXT];

/// The global motion settings. Before v0.4.0 they were separate tray
/// settings; carry those over once. New installs start in light mode, and
/// installs that already have the GPU pack keep using it.
fn load_global_profile(
    settings: &crate::store::Store,
    _data: &std::path::Path,
    platform: &Platform,
) -> Result<crate::settings::MotionProfile, String> {
    use crate::settings::{Mode, MotionProfile, GLOBAL_KEY};
    if let Some(profile) = settings.setting(GLOBAL_KEY)?.and_then(|v| MotionProfile::decode(&v)) {
        return Ok(profile);
    }
    let mut profile = MotionProfile::default();
    profile.lite = !platform.has_motion_pack();
    profile.ai_make = AiMake::from_parts(crate::settings::old_place(), false, false);
    if let Some(repeat) = settings.setting("motion_repeat")? {
        profile.frequency = if repeat == "0" { 0 } else { platform.motion_pace().min(4) + 1 };
    }
    if settings.setting("motion_size")?.is_some() {
        profile.size = platform.motion_size();
    }
    for (i, key) in ["head_bob_aggressive", "shaft_bob_aggressive", "hip_bob_aggressive"].iter().enumerate() {
        if settings.setting(key)?.as_deref() == Some("1") {
            profile.modes[i] = Mode::On;
        }
    }
    settings.save_setting(GLOBAL_KEY, &profile.encode())?;
    Ok(profile)
}

/// Puts a motion profile into effect: engine, frequency, sizes, speed and analysis options.
fn apply_profile_to(
    platform: &mut Platform,
    qwen: &crate::qwen::Worker,
    profile: &crate::settings::MotionProfile,
    lite_ready: bool,
) {
    let lite = profile.engine_lite(platform.gpu_motion_possible());
    platform.set_motion_lite(lite, lite_ready);
    platform.set_motion_repeat(profile.repeat());
    platform.set_motion_pace(profile.pace());
    platform.set_motion_size(profile.size);
    crate::panel_motion::set_speed(profile.speed);
    crate::window::set_ai_fast(profile.ai_fast);
    crate::window::set_ai_few(profile.ai_few);
    for (mode, size) in profile.mode_sizes.iter().enumerate() {
        crate::panel_motion::set_mode_size(mode, *size);
    }
    let (head, shaft, hip) = profile.bob_options();
    platform.set_head_bob_aggressive(head);
    platform.set_shaft_bob_aggressive(shaft);
    platform.set_hip_bob_aggressive(hip);
    qwen.set_bob_options(head, shaft, hip);
    qwen.set_lite_options(profile.lite_options());
    qwen.configure(platform.motion_enabled(), &platform.device().key, platform.motion_lite());
    crate::rife::set_device(&platform.device().key);
}
/// A page that plays by itself (an animated GIF opened in the reader). Each of its
/// pictures looked like a new page: the whole view was read, analysed, covered and
/// uncovered again several times a second. While it plays the reader is left alone.
#[derive(Default)]
struct Playing {
    title: String,
    first: Option<Instant>,
    last: Option<Instant>,
    on: bool,
    print: u64,
}
impl Playing {
    const AFTER: Duration = Duration::from_secs(2);
    /// Changes further apart belong to a reader's own steps, not to an animation.
    const GAP: Duration = Duration::from_millis(700);
    /// The page counts as still again after this long without a change.
    const STILL: Duration = Duration::from_secs(1);
    /// How often a playing page is looked at.
    const CHECK: Duration = Duration::from_millis(250);

    /// The view changed; true when it plays from here on. A page turn changes the title.
    fn changed(&mut self, title: &str, now: Instant) -> bool {
        if self.title != title || self.last.is_none_or(|t| now.duration_since(t) > Self::GAP) {
            *self = Self { title: title.to_owned(), first: Some(now), ..Self::default() };
        }
        self.last = Some(now);
        self.on = self.first.is_some_and(|t| now.duration_since(t) >= Self::AFTER);
        self.on
    }
    /// Whether a playing page still plays; `print` tells its pictures apart.
    fn goes_on(&mut self, title: &str, print: u64, now: Instant) -> bool {
        if self.title == title && self.print != print {
            self.print = print;
            self.last = Some(now);
        }
        self.on = self.title == title && self.last.is_some_and(|t| now.duration_since(t) < Self::STILL);
        if !self.on {
            *self = Self::default();
        }
        self.on
    }
}
/// The window left alone while its page plays by itself, and its title then.
struct Resting {
    window: isize,
    title: String,
}
impl Resting {
    /// A page turn is named by NeeView about when the title changes.
    const NAMED: Duration = Duration::from_secs(2);

    /// Whether the window still shows that page: another title without NeeView naming
    /// pages is another page it did not tell about.
    fn holds(&mut self, window: isize, title: &str, named: Option<Duration>) -> bool {
        if self.title != title && named.is_some_and(|ago| ago < Self::NAMED) {
            self.title = title.to_owned();
        }
        self.window == window && self.title == title
    }
}
/// Heights of the reader's own bars at the top and the bottom of one window, as far
/// as its pages have shown them.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Bars {
    window: (isize, u32, u32),
    seen: [Option<u32>; 2],
}
impl Bars {
    fn learn(&mut self, window: (isize, u32, u32), now: [Option<u32>; 2]) {
        if self.window != window {
            *self = Self { window, seen: [None; 2] };
        }
        for (seen, now) in self.seen.iter_mut().zip(now) {
            *seen = match (now, *seen) {
                // A page margin of the same color makes a bar look higher, never lower.
                (Some(n), Some(s)) if n > 0 && s > 0 => Some(n.min(s)),
                (Some(n), _) => Some(n),
                (None, s) => s,
            };
        }
    }
    /// The part of the window that is recorded: the page (x, y, w, h) without the bars. A bar
    /// that cannot be told from the page is taken to be there: it can name the book.
    fn page(&self, window: (isize, u32, u32), page: Area, usual: u32) -> Area {
        let [top, bottom] = if self.window == window { self.seen } else { [None; 2] }.map(|b| b.unwrap_or(usual));
        let y = page.y.max(top);
        let (right, end) = ((page.x + page.w).min(window.1), (page.y + page.h).min(window.2.saturating_sub(bottom)));
        Area { x: page.x, y, w: right.saturating_sub(page.x), h: end.saturating_sub(y) }
    }
}
struct Candidate {
    illustration: bool,
    frame: Option<Frame>,
    observed: Instant,
    inference_after: Instant,
    /// When this view first appeared, its exact pixels, and whether a late
    /// repaint already caused a redo.
    first_seen: Instant,
    exact: String,
    redone: bool,
    motion_after: Option<Instant>,
    motion_paper: Option<Arc<Frame>>,
    pending_motion: Option<Arc<Frame>>,
    /// This page moved once before (another window was in front since), so it rests.
    motion_held: bool,
    preview: Option<Preview>,
    waiting_cues: Vec<crate::panel_motion::Cue>,
    scan_complete: bool,
    gauge_until: Option<Instant>,
    area: Area,
    scene: scene::Scene,
    /// Ready but held back by a busy worker: since when, and by which one.
    blocked: Option<(Instant, &'static str)>,
}
/// One short, non-looping movement while the first expression is computed.
/// It never enters the playlist or changes the once-per-page setting.
struct Preview {
    cue: crate::panel_motion::Cue,
    start: Instant,
    release: Option<Instant>,
}
impl Preview {
    fn strength(&mut self, now: Instant, resolved: bool) -> f32 {
        if resolved {
            self.release.get_or_insert(now);
        }
        // Return to rest before the fitted scene replaces the preview.
        let decay = self.release.map_or(0., |at| now.duration_since(at).as_secs_f32() / 0.065);
        0.55 * (1. - decay).clamp(0., 1.)
    }
}
/// Frame-rate log for motion playback: every 2 s of continuous playback, one
/// line with the frames shown, the CPU time per frame (GPU: without the wait for
/// the screen) and the whole app's CPU use.
static MOTION_FPS: std::sync::Mutex<Option<(Instant, Instant, Vec<u32>, u64, String)>> = std::sync::Mutex::new(None);

fn process_cpu_100ns() -> u64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(process: isize, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } == 0 {
        return 0;
    }
    k + u
}

/// What the GPU motion has to say, written when it happens.
fn record_gpu_motion_notes(platform: &mut Platform, log: &Path) {
    for line in platform.take_gpu_motion_notes() {
        crate::record(log, &line);
    }
}

/// Every 2 s of playback, one line: fps, who drew (GPU or CPU and why), the CPU
/// time per frame, the app's CPU share, the AI parts' in-between motion and the
/// test switches (ccm-test.txt).
fn motion_fps_sample(log: &Path, cost: (bool, Duration), path: String, drawn: Instant, view: Option<(u32, u32)>) {
    if !crate::test_switches::measuring() {
        return;
    }
    let now = Instant::now();
    let (gpu, gpu_cpu) = cost;
    let draw_us = if gpu { gpu_cpu } else { now.duration_since(drawn) }.as_micros();
    let draw_us = u32::try_from(draw_us).unwrap_or(u32::MAX);
    let mut guard = MOTION_FPS.lock().unwrap_or_else(|e| e.into_inner());
    // A pause longer than half a second (no playback) or a change of drawing starts a new window.
    if guard.as_ref().is_some_and(|(_, last, _, _, was)| now.duration_since(*last) > Duration::from_millis(500) || *was != path) {
        *guard = None;
    }
    let (start, last, samples, cpu0, _) = guard.get_or_insert_with(|| (drawn, drawn, Vec::new(), process_cpu_100ns(), path.clone()));
    *last = now;
    samples.push(draw_us);
    let span = now.duration_since(*start);
    if span >= Duration::from_secs(2) {
        let mut sorted = samples.clone();
        sorted.sort_unstable();
        let at = |p: f64| f64::from(sorted[((sorted.len() - 1) as f64 * p).round() as usize]) / 1000.;
        let (w, h) = view.unwrap_or_default();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let used = process_cpu_100ns().saturating_sub(*cpu0) as f64 / 1e7;
        crate::record(
            log,
            &format!(
                "motion fps {:.1} by {} frames={} cpu per frame med {:.2}ms p95 {:.2}ms max {:.2}ms app cpu {:.1}% of {} cores view={}x{} | AI in-between {} | {}",
                (sorted.len() - 1) as f64 / span.as_secs_f64(),
                path,
                sorted.len(),
                at(0.5),
                at(0.95),
                at(1.),
                100. * used / span.as_secs_f64() / cores,
                cores,
                w,
                h,
                crate::ai_loop::in_between(),
                crate::test_switches::get().line()
            ),
        );
        *guard = None;
    }
}

struct Playback {
    cues: Vec<crate::panel_motion::Cue>,
    duration: Duration,
    start: Instant,
    has_played: bool,
    /// It has come to rest and is not drawn until something new is there.
    still: bool,
    /// Fuller scenes waiting for their panel to come to rest: swapping a
    /// scene mid-movement made the panel jump.
    pending: Vec<(usize, crate::panel_motion::Cue)>,
}

impl Playback {
    /// The AI loops on each cue (`Platform::ai_lengths`) play whole: until when it moves.
    fn take_ai_lengths(&mut self, lengths: impl Iterator<Item = Duration>) {
        for (cue, length) in self.cues.iter_mut().zip(lengths) {
            cue.ai = length;
        }
        self.duration = self.cues.iter().map(|c| c.end()).max().unwrap_or_default();
    }

    /// Where the motion plays once, a cue that has come to rest plays again for the AI part
    /// that is there only now.
    fn show_late_part(&mut self, cue: usize, elapsed: Duration) {
        if let Some(cue) = self.cues.get_mut(cue).filter(|c| elapsed >= c.end()) {
            cue.delay = elapsed;
        }
    }
}

#[test]
fn a_late_ai_part_plays_once_to_its_end() {
    let area = crate::layout::Area { x: 0, y: 0, w: 100, h: 100 };
    let cue = crate::panel_motion::Cue::grounded(area, area, "breathe").unwrap();
    let own = cue.effect.duration();
    let long = Duration::from_millis(5040);
    assert!(own < long);
    let mut play = Playback { cues: vec![cue.clone(), cue], duration: own, start: Instant::now(), has_played: false, still: false, pending: Vec::new() };
    play.cues[1].delay = Duration::from_secs(1);
    // Made long after both have come to rest.
    let late = Duration::from_secs(60);
    play.show_late_part(1, late);
    play.take_ai_lengths([Duration::ZERO, long].into_iter());
    assert_eq!((play.cues[0].delay, play.cues[1].delay, play.duration), (Duration::ZERO, late, late + long));
    assert!(at_rest(&play.cues[0], late) && !at_rest(&play.cues[1], late + own) && at_rest(&play.cues[1], late + long));
    // One that moves, or has not begun, keeps its time.
    play.show_late_part(1, late + own);
    assert_eq!(play.cues[1].delay, late);
}

/// Ready-to-paint animations for a few recently viewed screens, shared with
/// the live overlay. They are not new files and never change the disk cache.
type AiPart = crate::ai_loop::Part;
#[derive(PartialEq)]
struct ReplayKey {
    book: String,
    exact: String,
    area: Area,
    profile: crate::settings::MotionProfile,
    expression: u8,
    prompt: Option<u64>,
    saved: Option<u64>,
    /// ai_loop::comfy_tag.
    recipe: String,
}

struct ReplayScreen {
    key: ReplayKey,
    base: u64,
    cues: Vec<crate::panel_motion::Cue>,
    parts: Vec<AiPart>,
    bytes: usize,
}

/// What was chosen for a page: the values, what the AI makes and where (None: as
/// for every page), the prompt, and the motion saved for it.
pub type TuningBinding = (crate::ai_window::Tuning, Option<AiMake>, Option<u64>, Option<u64>);

pub fn decode_tuning_binding(value: &str) -> Option<TuningBinding> {
    decode_tuning_binding_with(value, crate::settings::old_place())
}

/// `old_place`: where the parts of a page given a range before the place was part of
/// the choice were made.
fn decode_tuning_binding_with(value: &str, old_place: bool) -> Option<TuningBinding> {
    let mut values = value.split(';');
    let tuning = crate::ai_window::Tuning::decode(values.next()?)?;
    // 0 as for every page; from before: 1 faces, 2 body and faces, 3 the same at
    // the higher quality; then AiMake's.
    let make = match values.next().unwrap_or("0").parse::<usize>().ok()? {
        0 => None,
        old @ 1..=3 => Some(AiMake::from_parts(old_place, old == 1, old == 3)),
        code => Some(AiMake::from_code(code)?),
    };
    let prompt = match values.next() {
        None | Some("-") => None,
        Some(text) if text.len() == 16 => Some(u64::from_str_radix(text, 16).ok()?),
        _ => return None,
    };
    let saved = match values.next() {
        None | Some("-") => None,
        Some(text) if text.len() == 16 => Some(u64::from_str_radix(text, 16).ok()?),
        _ => return None,
    };
    if values.next().is_some() { return None; }
    Some((tuning, make, prompt, saved))
}

/// `decode_tuning_binding` for a page: a motion saved for it says itself what it was
/// made as.
pub fn page_tuning_binding(data: &Path, value: &str) -> Option<TuningBinding> {
    let (tuning, make, prompt, saved) = decode_tuning_binding(value)?;
    let made = saved.and_then(|id| crate::ai_loop::chosen_parts(data, id)).map(|(made, _)| made);
    Some((tuning, made.or(make), prompt, saved))
}

/// Setting: the file name of the user's own workflow, to show.
fn workflow_name_key(hq: bool) -> &'static str {
    if hq { "ai_comfy_workflow_hq_name" } else { "ai_comfy_workflow_name" }
}

/// What of the app's settings the user's workflow does not take, in words for the screen.
fn workflow_limits(takes: crate::comfy::Takes) -> Option<&'static str> {
    Some(match (takes.words, takes.seed) {
        (true, true) => return None,
        (false, true) => "「CCM prompt」がないので、アプリの文と、まばたき・口の動きは効きません。",
        (true, false) => "「CCM seed」がないので、シードは効かず、作り直しても同じ動きです。",
        (false, false) => "「CCM prompt」と「CCM seed」がないので、アプリの文・まばたき・口の動き・シードは効きません。",
    })
}

/// Puts the user's workflow in its place, or takes it away (None). The one before is kept
/// beside it under another name: it may be the only copy.
fn set_workflow(data: &Path, hq: bool, text: Option<&String>) -> std::io::Result<()> {
    let path = crate::ai_loop::workflow_path(data, hq);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if path.is_file() {
        std::fs::rename(&path, path.with_extension("previous.json"))?;
    }
    text.map_or(Ok(()), |text| std::fs::write(&path, text))
}

#[test]
fn a_workflow_is_put_in_place_and_taken_away_but_never_lost() {
    let data = std::env::temp_dir().join(format!("ccm-own-workflow-{}", std::process::id()));
    let standard = crate::comfy::standard_workflow(true);
    let mine = standard.replace("Fixed camera", "Slow zoom");
    let tag = || crate::ai_loop::comfy_tag(&data, AiMake::ComfyHq);
    assert_eq!(tag(), "");
    set_workflow(&data, true, Some(&mine)).unwrap();
    assert!(tag().starts_with("-own"));
    // The other quality and this PC's parts are not touched by it.
    assert_eq!(crate::ai_loop::comfy_tag(&data, AiMake::ComfyBody), "");
    assert_eq!(crate::ai_loop::comfy_tag(&data, AiMake::LocalBody), "");
    set_workflow(&data, true, None).unwrap();
    assert_eq!(tag(), "");
    assert_eq!(std::fs::read_to_string(data.join("comfyui").join("workflow_hq.previous.json")).unwrap(), mine);
    // The same as the built-in one, put there by hand: nothing is made anew.
    set_workflow(&data, true, Some(&format!("{standard}\n\n"))).unwrap();
    assert_eq!(tag(), "");
    let _ = std::fs::remove_dir_all(data);
}

/// A page's choice while the menu's goes before it: made as that says, and not shown
/// from the motion saved for the page. Its sliders and text stay.
fn menu_over_page((tuning, make, prompt, saved): TuningBinding, menu: Option<AiMake>) -> TuningBinding {
    match menu {
        Some(menu) if make != Some(menu) => (tuning, Some(menu), prompt, None),
        _ => (tuning, make, prompt, saved),
    }
}

/// The text being edited for the page now read: the one applied there and not yet assigned,
/// else its `choice`. Another page (None: not known yet) ends the wait.
fn waiting_draft(kept: &mut Option<(String, Option<u64>)>, page: Option<&str>, choice: Option<u64>) -> Option<u64> {
    if page.is_some() && kept.as_ref().is_some_and(|(key, _)| Some(key.as_str()) != page) {
        *kept = None;
    }
    match kept {
        Some((_, draft)) if page.is_some() => *draft,
        _ => choice,
    }
}

/// The words and the seed changed together: the seed reads the page again.
#[test]
fn a_text_applied_on_a_page_with_its_own_waits_for_the_assignment() {
    let mut kept = Some(("page 1".to_owned(), Some(7)));
    assert_eq!(waiting_draft(&mut kept, Some("page 1"), Some(3)), Some(7));
    assert_eq!(waiting_draft(&mut kept, None, Some(3)), Some(3));
    assert_eq!(waiting_draft(&mut kept, Some("page 1"), Some(3)), Some(7));
    // Another page has its own, and the first one's is not kept for later.
    assert_eq!(waiting_draft(&mut kept, Some("page 2"), None), None);
    assert_eq!(waiting_draft(&mut kept, Some("page 1"), Some(3)), Some(3));
    // The standard text waits as well.
    let mut kept = Some(("page 1".to_owned(), None));
    assert_eq!(waiting_draft(&mut kept, Some("page 1"), Some(3)), None);
}

#[test]
fn the_menu_goes_before_a_pages_own_choice_and_its_saved_motion() {
    let tuning = crate::ai_window::Tuning { blend: 90, expression: 15 };
    let page = (tuning, Some(AiMake::LocalFaces), Some(3), Some(7));
    assert_eq!(menu_over_page(page, None), page);
    assert_eq!(menu_over_page(page, Some(AiMake::ComfyHq)), (tuning, Some(AiMake::ComfyHq), Some(3), None));
    // What the page has already: its saved motion.
    assert_eq!(menu_over_page(page, Some(AiMake::LocalFaces)), page);
    // A page with sliders of its own only follows the menu anyway.
    assert_eq!(menu_over_page((tuning, None, None, None), Some(AiMake::ComfyBody)).1, Some(AiMake::ComfyBody));
}

fn encode_tuning_binding(tuning: &crate::ai_window::Tuning, make: Option<AiMake>, prompt: Option<u64>) -> String {
    let prompt = prompt.map_or_else(|| "-".to_owned(), |id| format!("{id:016x}"));
    format!("{};{};{prompt}", tuning.encode(), make.map_or(0, AiMake::code))
}

#[test]
fn tuning_binding_modes_round_trip_with_legacy_default() {
    // Before the place was part of the choice: made where the setting said.
    for (value, here, comfy) in [
        ("100,0", None, None),
        ("90,15;0", None, None),
        ("90,15;1", Some(AiMake::LocalFaces), Some(AiMake::ComfyFaces)),
        ("90,15;2", Some(AiMake::LocalBody), Some(AiMake::ComfyBody)),
        ("90,15;3", Some(AiMake::LocalBody), Some(AiMake::ComfyHq)),
    ] {
        assert_eq!(decode_tuning_binding_with(value, false).unwrap().1, here, "{value}");
        assert_eq!(decode_tuning_binding_with(value, true).unwrap().1, comfy, "{value}");
    }
    let tuning = crate::ai_window::Tuning { blend: 90, expression: 15 };
    for make in [None].into_iter().chain(AiMake::ALL.map(Some)) {
        let value = encode_tuning_binding(&tuning, make, Some(10));
        for old_place in [false, true] {
            assert_eq!(decode_tuning_binding_with(&value, old_place), Some((tuning, make, Some(10), None)));
        }
    }
    assert!(decode_tuning_binding("90,15;10").is_none());
    assert_eq!(decode_tuning_binding("90,15;2;000000000000000a").unwrap().2, Some(10));
    assert!(decode_tuning_binding("90,15;2;private.cbz").is_none());
    assert_eq!(decode_tuning_binding("90,15;2;-;000000000000002a").unwrap().3, Some(42));
    assert!(decode_tuning_binding("90,15;2;-;../other").is_none());
}

/// What the global settings had while a preset is in effect (put back after).
#[derive(Clone, Copy)]
struct PresetGlobals {
    tuning: crate::ai_window::Tuning,
    prompt: Option<u64>,
    model: crate::engine::Model,
    strength: u8,
}

fn tuning_key(salt: u64, book: &str, screen: Option<&str>) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (salt, book.replace('/', "\\").to_lowercase(), screen).hash(&mut h);
    format!("ai_tuning_binding_v1_{}_{:016x}", if screen.is_some() { "page" } else { "book" }, h.finish())
}

/// The longest a page waits still for its saved AI parts (from the page change).
const AI_HOLD_MAX: Duration = Duration::from_secs(6);

fn use_ai_replay(profile: &crate::settings::MotionProfile, motion_enabled: bool, paused: bool) -> bool {
    motion_enabled && profile.ai_loop && !profile.ai_draft_only && !paused
}

#[derive(Default)]
struct ReplayCache(std::collections::VecDeque<ReplayScreen>);

impl ReplayCache {
    // A whole-picture part is about 330 MB (29 frames of 1680 x 1680), so the old
    // 448 MB kept only the last such screen and going back made it again.
    const LIMIT: usize = 1536 * 1024 * 1024;
    const SCREENS: usize = 8;

    fn remember(&mut self, mut replay: ReplayScreen) {
        replay.bytes = replay.parts.iter().map(AiPart::resident_bytes).sum();
        if replay.parts.is_empty() || replay.bytes > Self::LIMIT {
            return;
        }
        self.0.retain(|old| old.key != replay.key || old.base != replay.base);
        self.0.push_front(replay);
        while self.0.len() > Self::SCREENS || self.0.iter().map(|r| r.bytes).sum::<usize>() > Self::LIMIT {
            self.0.pop_back();
        }
    }

    fn get(&mut self, enabled: bool, key: &ReplayKey, base: impl FnOnce() -> u64) -> Option<&ReplayScreen> {
        if !enabled || !self.0.iter().any(|r| &r.key == key) {
            return None;
        }
        let base = base();
        let i = self.0.iter().position(|r| &r.key == key && r.base == base)?;
        let replay = self.0.remove(i)?;
        self.0.push_front(replay);
        self.0.front()
    }
}

/// The next screen's saved AI parts finished ahead (ai_loop::ahead): its files, its cues as
/// read ahead, the choices they were made with, and the parts once finished.
struct AiAhead {
    pages: Vec<String>,
    cues: Vec<crate::panel_motion::Cue>,
    /// (expression, prompt, saved preview, ComfyUI's recipe) the parts were looked up with.
    tuning: (u8, Option<u64>, Option<u64>, String),
    whole: Vec<bool>,
    make: AiMake,
    job: Option<crate::ai_loop::Job>,
    planned: Option<usize>,
    parts: Vec<AiPart>,
    finished: bool,
}

/// The experimental AI loop of one page: its generation, the playlist length
/// it was drafted from, and the running tool (None: the pack is missing).
struct PagePreviewTask {
    generation: u64,
    key: String,
    previous: Option<String>,
    id: u64,
    binding: String,
    /// The files of the pages on screen, for a book export.
    pages: Vec<String>,
    done: std::sync::mpsc::Receiver<Result<(), String>>,
}

type SentText = (crate::ai_loop::PartAt, Option<std::sync::Arc<str>>);

#[cfg(test)]
fn at(cue: usize) -> crate::ai_loop::PartAt {
    (cue, (0, 0, 8, 8))
}

#[test]
fn the_text_sent_is_shown_in_the_pages_order() {
    use crate::i18n::tr;
    assert_eq!(sent_note(&[(at(0), Some("she waves".into()))], false), "she waves");
    assert_eq!(sent_note(&[(at(2), None), (at(0), Some("she waves".into()))], true), format!("[1] she waves\n\n[2] {}", tr("（文の記録なし）")));
    assert_eq!(sent_note(&[(at(0), None)], false), tr("文を残していなかったころの動きなので、分かりません。作り直すと出ます。"));
    assert_ne!(sent_note(&[], true), sent_note(&[], false));
}

fn sent_texts(parts: &[AiPart]) -> Vec<SentText> {
    parts.iter().map(|p| ((p.cue, p.rect), p.sent.clone())).collect()
}

/// How a part moves, as the ComfyUI window writes it before the part's text.
fn play_mark(play: Play) -> &'static str {
    match play {
        Play::Act => crate::i18n::tr("[演技]"),
        Play::Led => "",
    }
}

/// A part's text with that mark, from the one kept with it, and the other way round. The
/// marks of every language count, and the kept ones.
fn shown_text(kept: &str) -> String {
    match Play::unmark(kept) {
        (Some(play), text) => format!("{} {text}", play_mark(play)),
        (None, text) => text.to_owned(),
    }
}
fn play_of(shown: &str) -> (Option<Play>, &str) {
    let shown = shown.trim();
    if let Some(text) = ["[演技]", "[Acting]", "[表演]"].iter().find_map(|m| shown.strip_prefix(m)) {
        return (Some(Play::Act), text.trim());
    }
    Play::unmark(shown)
}

/// `shown` (the window's text) with the part the caret is in acted out, also where the app
/// led it: its text is made anew for that. `caret`: in characters (UTF-16, as the window counts).
pub fn act_out(shown: &str, caret: usize) -> String {
    let automatic = crate::i18n::tr("（文は自動で作ります）");
    let mut at = 0;
    let mut starts = Vec::new();
    for line in shown.split_inclusive('\n') {
        if line.trim_start().strip_prefix(&format!("[{}]", starts.len() + 1)).is_some() {
            starts.push(at);
        }
        at += line.len();
    }
    let caret = shown.char_indices().scan(0, |n, (i, c)| { *n += c.len_utf16(); Some((*n, i)) }).find(|(n, _)| *n > caret).map_or(shown.len(), |(_, i)| i);
    let part = starts.iter().rposition(|s| *s <= caret).unwrap_or(0);
    let (from, to) = (starts.get(part).copied().unwrap_or(0), starts.get(part + 1).copied().unwrap_or(shown.len()));
    let number = if starts.is_empty() { String::new() } else { format!("[{}] ", part + 1) };
    let act = play_mark(Play::Act);
    let gap = if to < shown.len() { "\n\n" } else { "" };
    format!("{}{number}{act} {automatic}{gap}{}", &shown[..from], &shown[to..])
}

#[test]
fn the_part_the_caret_is_in_is_acted_out() {
    use crate::i18n::tr;
    let auto = tr("（文は自動で作ります）");
    let act = play_mark(Play::Act);
    // "[quiet]": kept by the version before, not shown any more.
    let one = [(at(0), Some("[quiet] She blinks.".into()))];
    let shown = sent_note(&one, false);
    assert_eq!(shown, "She blinks.");
    let turned = act_out(&shown, 3);
    assert_eq!(turned, format!("{act} {auto}"));
    assert_eq!(typed_texts(&turned, &one), Some(vec![(at(0), "[act]".into())]));
    assert_eq!(act_out(&turned, 0), turned);
    // The second of three; the others are sent as they were.
    let more = [(at(0), Some("[act] 手 waves.".into())), (at(1), Some("wind".into())), (at(2), Some("[quiet] She blinks.".into()))];
    let shown = sent_note(&more, false);
    let caret = shown[..shown.find("wind").unwrap() + 2].encode_utf16().count();
    let turned = act_out(&shown, caret);
    assert_eq!(turned, format!("[1] {act} 手 waves.\n\n[2] {act} {auto}\n\n[3] She blinks."));
    assert_eq!(typed_texts(&turned, &more), Some(vec![(at(0), "[act] 手 waves.".into()), (at(1), "[act]".into()), (at(2), "She blinks.".into())]));
    // The mark written over by hand: the text was for the other one. Without a mark it moves as before.
    assert_eq!(typed_texts("[Acting] She blinks.", &one), Some(vec![(at(0), "[act]".into())]));
    assert_eq!(typed_texts("[演技] She jumps.", &one), Some(vec![(at(0), "[act] She jumps.".into())]));
    assert_eq!(typed_texts("She jumps.", &one), Some(vec![(at(0), "She jumps.".into())]));
    assert_eq!(typed_texts("", &one), Some(Vec::new()));
}

/// What the ComfyUI window says was sent for the screen's parts, in the page's order;
/// `making`: parts are still to come.
fn sent_note(sent: &[SentText], making: bool) -> String {
    use crate::i18n::tr;
    if sent.is_empty() {
        return tr(if making { "作っているところです。できあがると、ここに出ます。" } else { "この絵には、まだ送っていません。" }).to_owned();
    }
    if sent.iter().all(|(_, text)| text.is_none()) {
        return tr("文を残していなかったころの動きなので、分かりません。作り直すと出ます。").to_owned();
    }
    let mut sent: Vec<_> = sent.iter().collect();
    sent.sort_by_key(|(at, _)| *at);
    let one = sent.len() == 1;
    sent.iter().enumerate().map(|(i, (_, text))| {
        let text = text.as_deref().map_or(tr("（文の記録なし）").to_owned(), shown_text);
        if one { text } else { format!("[{}] {text}", i + 1) }
    }).collect::<Vec<_>>().join("\n\n")
}

/// The texts typed over `sent_note`'s, for the parts they are for. A part whose text was
/// taken out gets its automatic one again (it is not among them, or only with how it is to
/// move, where that was changed). None: the numbers that
/// tell the parts apart are not all there.
fn typed_texts(typed: &str, sent: &[SentText]) -> Option<Vec<(crate::ai_loop::PartAt, std::sync::Arc<str>)>> {
    let mut parts: Vec<_> = sent.iter().map(|(at, text)| (*at, Play::unmark(text.as_deref().unwrap_or_default()))).collect();
    parts.sort_unstable_by_key(|(at, _)| *at);
    let mut texts = vec![String::new(); parts.len()];
    if let [text] = &mut texts[..] {
        typed.clone_into(text);
    } else {
        let mut n = 0;
        for line in typed.lines() {
            let numbered = line.trim_start().strip_prefix(&format!("[{}]", n + 1)).filter(|_| n < parts.len());
            if numbered.is_some() {
                n += 1;
            } else if n == 0 {
                if line.trim().is_empty() { continue; }
                return None;
            }
            let text = &mut texts[n - 1];
            text.push_str(numbered.unwrap_or(line));
            text.push('\n');
        }
        if n != parts.len() {
            return None;
        }
    }
    let none = [crate::i18n::tr("（文の記録なし）"), crate::i18n::tr("（文は自動で作ります）")];
    Some(parts.into_iter().zip(texts).filter_map(|((at, (before, sent)), text)| {
        let (play, text) = play_of(&text);
        let changed = play.is_some() && play != before;
        let text = if none.contains(&text) || changed && text == sent { "" } else { text };
        match play {
            Some(play) if changed || !text.is_empty() => Some((at, play.mark(text).trim().into())),
            _ if text.is_empty() => None,
            _ => Some((at, before.map_or(text.to_owned(), |play| play.mark(text)).into())),
        }
    }).collect())
}

#[test]
fn a_text_typed_over_the_one_sent_goes_to_its_part() {
    let one = [(at(3), Some("she waves".into()))];
    assert_eq!(typed_texts(" she sings\n\nsoftly\n", &one), Some(vec![(at(3), "she sings\n\nsoftly".into())]));
    assert_eq!(typed_texts("\n", &one), Some(Vec::new()), "the automatic one again");
    // As they are shown: in the page's order, not the one they were made in.
    let more = [(at(2), None), (at(1), Some("wind".into())), (at(0), Some("she waves".into()))];
    let shown = sent_note(&more, false);
    assert_eq!(typed_texts(&shown, &more), Some(vec![(at(0), "she waves".into()), (at(1), "wind".into())]));
    assert_eq!(typed_texts(&shown.replace("wind", "rain\nand wind"), &more), Some(vec![(at(0), "she waves".into()), (at(1), "rain\nand wind".into())]));
    assert_eq!(typed_texts(&shown.replace("wind", ""), &more), Some(vec![(at(0), "she waves".into())]));
    for broken in ["", "she waves", "[1] she waves", "[1] she waves\n[3] wind", "text\n[1] a\n[2] b\n[3] c"] {
        assert_eq!(typed_texts(broken, &more), None, "{broken}");
    }
}

/// A rerun with the texts typed in the ComfyUI window (`Change::ComfyRemake`).
struct TypedRerun {
    generation: u64,
    make: AiMake,
    texts: Vec<(crate::ai_loop::PartAt, std::sync::Arc<str>)>,
    /// Nothing was changed: another motion with the same texts.
    again: bool,
}

/// The AI's parts on screen: what they were made as, and the place and the text sent to
/// ComfyUI (where known) of each (`Part::sent`). Kept through a rerun until its parts replace them.
struct AiShown {
    generation: u64,
    make: AiMake,
    sent: Vec<SentText>,
}

/// The ComfyUI window's text for the picture on screen; None: not one left to the AI.
/// `making`: what is being made now; `page`: the page's choice, for a screen with neither.
fn sent_view(shown: Option<(AiMake, &[SentText])>, making: Option<AiMake>, page: AiMake) -> Option<String> {
    let coming = making.is_some_and(AiMake::act);
    match shown {
        Some((make, sent)) if make.act() => Some(sent_note(sent, coming)),
        Some(_) => coming.then(|| sent_note(&[], true)),
        None => making.unwrap_or(page).act().then(|| sent_note(&[], coming)),
    }
}

#[test]
fn the_text_sent_goes_by_the_motion_on_screen() {
    let (act, body) = (AiMake::ComfyAct, AiMake::ComfyBody);
    let waves = [(at(0), Some("she waves".into()))];
    let nothing = [(at(0), None)];
    // Tried for this page only: the page's own choice is still another.
    assert_eq!(sent_view(Some((act, &waves)), None, body).as_deref(), Some("she waves"));
    assert_eq!(sent_view(Some((body, &nothing)), None, act), None);
    // While another is made, the one on screen counts; a first one says it is coming.
    assert_eq!(sent_view(Some((act, &waves)), Some(body), act).as_deref(), Some("she waves"));
    assert_eq!(sent_view(Some((act, &waves)), Some(act), body).as_deref(), Some("she waves"));
    assert_eq!(sent_view(Some((body, &nothing)), Some(act), body), Some(sent_note(&[], true)));
    // Nothing on screen yet.
    assert_eq!(sent_view(None, Some(act), act), Some(sent_note(&[], true)));
    assert_eq!(sent_view(None, None, act), Some(sent_note(&[], false)));
    assert_eq!(sent_view(None, None, body), None);
}

struct AiLoopRun {
    generation: u64,
    cues: usize,
    job: Option<crate::ai_loop::Job>,
    /// Parts drafted, parts playing, all done.
    planned: Option<usize>,
    done: usize,
    finished: bool,
    /// Finished, and RIFE's motion for the parts is in too (Event::Settled).
    settled: bool,
    fresh: bool,
    preview_save: Option<Box<crate::ai_loop::PreviewSave>>,
    preview_choice: Option<(u8, Option<u64>)>,
    replacements: Vec<AiPart>,
    /// Same immutable drawing for the whole run or it cannot be memoized.
    replay_base: Option<u64>,
    replay_parts: Vec<AiPart>,
    replayed: bool,
    /// Drafts only (no AI): the setting it was started with.
    draft_only: bool,
    /// What it makes and where: the choice it was started with.
    make: AiMake,
    /// The GPU being lent to the AniSora tool: the lease and the coloring and
    /// motion workers' answers that their models are off the GPU.
    lending: Option<(crate::gpu::Lease, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Receiver<()>)>,
}

impl AiLoopRun {
    /// A page the AI loop does not run on (or has not started on yet).
    fn idle(generation: u64, cues: usize) -> Self {
        Self { generation, cues, job: None, planned: None, done: 0, finished: false, settled: false, fresh: false, preview_save: None, preview_choice: None, replacements: Vec::new(), replay_base: None, replay_parts: Vec::new(), replayed: false, draft_only: false, make: AiMake::LocalBody, lending: None }
    }
}

/// The AI window's choices for the folder prebuild (saved settings ai_batch_*).
#[derive(Clone, Default)]
struct BatchPrefs {
    folder: Option<String>,
    depth: usize,
    while_reading: bool,
}

/// The folder prebuild (P3): books, the book's screens, where it is.
struct BatchRun {
    /// As chosen in the window: a book opened meanwhile with a preset of its own does
    /// not send the folder's pages elsewhere.
    make: AiMake,
    root: std::path::PathBuf,
    books: Vec<crate::prebuild_batch::Book>,
    book: usize,
    plan: Option<crate::prebuild_batch::Plan>,
    screen: usize,
    stage: BatchStage,
    started: Instant,
    made: usize,
    /// Screens finished or skipped, for the progress bar.
    done: usize,
    /// Logged once while it waits (no view size, AI off).
    told: bool,
    /// Paused in the AI window: nothing new starts and its AI run stops.
    paused: bool,
    /// Paused by an error (Job::gpu_failed) until the user resumes: what to say.
    error: Option<String>,
    /// Time spent on screens (for the estimate), when the current one began and when
    /// the last one was done: screens made side by side count the time between them.
    busy: Duration,
    screen_started: Option<Instant>,
    last_done: Option<Instant>,
}

/// Screens of the folder prebuild under way at once in a ComfyUI with a GPU of its own:
/// with one at a time it waited while the next was analysed and drafted here.
const BATCH_SENT: usize = 4;

const SENDING: &str = "ComfyUIで作っています。次の画面も同時に準備して送ります。";

/// How a run in ComfyUI stands, in a word.
fn comfy_state(job: &crate::ai_loop::Job) -> String {
    match job.progress() {
        _ if job.queued() => crate::i18n::tr("順番待ち").to_owned(),
        Some(f) => format!("{}%", (f * 100.).floor().min(99.) as u32),
        None => crate::i18n::tr("準備中").to_owned(),
    }
}

/// Where an analysed screen of the folder prebuild belongs.
#[derive(Clone, Copy)]
struct BatchAt {
    book: usize,
    screen: usize,
    screens: usize,
    since: Instant,
}

/// The time one more finished screen adds to the estimate.
fn screen_time(since: Instant, last_done: Option<Instant>, now: Instant) -> Duration {
    now.saturating_duration_since(last_done.map_or(since, |t| t.max(since)))
}

/// Whether the folder prebuild may read its next screen: `waiting` analysed ones wait for
/// their AI, `sent` are being made elsewhere, `here`: one is made by the usual queue.
fn batch_reads_on(elsewhere: bool, waiting: usize, sent: usize, here: bool) -> bool {
    !here && waiting == 0 && sent < if elsewhere { BATCH_SENT } else { 1 }
}

enum BatchStage {
    /// The book's screens are read on a thread.
    Plan(std::sync::mpsc::Receiver<crate::prebuild_batch::Plan>),
    /// The next screen: color its pages (when coloring is on).
    Next,
    /// Its pages being checked for color pictures (a thread).
    Inspect(std::sync::mpsc::Receiver<bool>),
    /// Its pages being colored ahead since.
    Color(Instant),
    /// Its motion being analysed off screen since, for this generation.
    Analyze(Instant, u64),
}

/// AI parts being made for a screen read ahead (AI prebuild, NOTES 2026-12-18 P2).
struct PrebuildRun {
    job: crate::ai_loop::Job,
    screen: crate::qwen::AheadScreen,
    /// Of the folder prebuild.
    batch: Option<BatchAt>,
    lending: Option<(crate::gpu::Lease, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Receiver<()>)>,
}

/// Whether a cue is at rest at `elapsed`: not started, finished, or between loops.
fn at_rest(cue: &crate::panel_motion::Cue, elapsed: Duration) -> bool {
    let Some(local) = elapsed.checked_sub(cue.delay) else {
        return true;
    };
    let duration = if cue.repeat.is_some() { cue.effect.duration() } else { cue.length() };
    match cue.repeat {
        Some(period) if !period.is_zero() => {
            Duration::from_nanos((local.as_nanos() % period.as_nanos()) as u64) >= duration
        }
        _ => local >= duration,
    }
}
enum CacheClear {
    Draining(Option<String>),
    Deleting(std::sync::mpsc::Receiver<crate::jobs::CacheResponse>),
}

struct Reader {
    cache_clear: Option<CacheClear>,
    /// Started from the settings window: report there, not in a dialog box.
    cache_quiet: bool,
    /// Index in i18n::SETTINGS.
    language: usize,
    cache_message: String,
    /// A GIF being recorded from the settings window, and what to show for it.
    gif: Option<GifJob>,
    /// A recording that waits for the page to move again: what, by a key, since when.
    gif_wait: Option<(Take, bool, Instant)>,
    gif_message: String,
    bars: Bars,
    playing: Playing,
    /// The files on screen when one of them plays by itself, told from the file
    /// (plays_check), and the window left alone for it: not even captured.
    plays: Option<Vec<String>>,
    plays_check: Option<crate::prefetch::PlaysCheck>,
    /// The same for a page only the window's title names: the title and the book looked
    /// at, its check while it runs, and whether that page plays.
    titled: ((String, String), Option<crate::prefetch::PlaysCheck>, bool),
    resting: Option<Resting>,
    /// When NeeView last named its pages.
    pages_at: Option<Instant>,
    gif_path: Option<std::path::PathBuf>,
    installer: Option<(crate::installer::Pack, std::process::Child, crate::install_progress::Tracker)>,
    settings: crate::store::Store,
    platform: Platform,
    worker: Worker,
    qwen: crate::qwen::Worker,
    color_enabled: bool,
    profiles: Profiles,
    view: Option<View>,
    book: String,
    identity_check: Instant,
    session_tag: String,
    scope_title: String,
    /// Last confirmed reader, separate from windows inspected by auto-detection.
    cache_target: Option<(String, String)>,
    /// The page read last, when it was in color from the start (one of a mixed
    /// spread): its book and that page. What "このページの色で読む" takes.
    color_page: Option<(String, Arc<Frame>)>,
    /// Why the last choice of a color page did not work, until the next page.
    pick_message: String,
    candidate: Option<Candidate>,
    /// The browser page colored last, to be followed when it is scrolled.
    tint: Option<Arc<crate::scroll::Base>>,
    scroll: Option<Scroll>,
    /// When a watched page changed without being scrolled: the last three times, if
    /// they were within a second.
    other_changes: std::collections::VecDeque<Instant>,
    generation: u64,
    fade_started: Option<Instant>,
    reference_fade: Option<Instant>,
    playback: Option<Playback>,
    /// The motion that played once and came to rest, of this generation.
    played: Option<(u64, Playback)>,
    ai_loop: Option<AiLoopRun>,
    replay_cache: ReplayCache,
    ai_rerun: Option<u64>,
    ai_shown: Option<AiShown>,
    ai_typed: Option<TypedRerun>,
    ai_rerun_expression: u8,
    /// The last preview's page and choices.
    ai_last_rerun: Option<(u64, (AiMake, u8, Option<u64>, String))>,
    /// The last line of ComfyUI's own settings window, and when it was refreshed.
    comfy_note: String,
    comfy_view_at: Instant,
    ai_saved_preview: Option<u64>,
    ai_save_task: Option<PagePreviewTask>,
    ai_save_status: Option<&'static str>,
    ai_tuning: crate::ai_window::Tuning,
    /// The values last set on a page without an assignment; such pages use them.
    ai_tuning_free: crate::ai_window::Tuning,
    ai_binding_salt: u64,
    ai_binding_source: Option<usize>,
    ai_bound_expression: u8,
    ai_bound_make: Option<AiMake>,
    /// Chosen in the menu while a page with a choice of its own (this key) was open: it
    /// goes before that one until another page comes. What is saved stays as it is.
    ai_menu_make: Option<(String, AiMake)>,
    ai_binding_make: Option<AiMake>,
    ai_prompt_active: Option<u64>,
    ai_prompt_bound: Option<u64>,
    ai_prompt_draft: Option<u64>,
    /// The draft applied while a page with a choice of its own (this key) was open: it waits
    /// for 「割り当て」, also when the page is read again, until another page comes.
    ai_draft_kept: Option<(String, Option<u64>)>,
    ai_prompt_task: Option<std::sync::mpsc::Receiver<Result<u64, ()>>>,
    ai_prompt_status: Option<&'static str>,
    ai_prompt_import: Option<PathBuf>,
    /// Screens read ahead waiting for their AI parts, and the one being made (off screen).
    prebuild_queue: std::collections::VecDeque<crate::qwen::AheadScreen>,
    prebuild: Option<PrebuildRun>,
    /// Last time a screen was not read ahead / not prebuilt (meter "x" for a few seconds).
    ahead_skipped: Option<Instant>,
    prebuild_skipped: Option<Instant>,
    /// The folder prebuild (P3): its run, its screen analysed and waiting for the
    /// AI, the folder being picked, and the reader's view size (largest capture).
    batch: Option<BatchRun>,
    batch_ready: std::collections::VecDeque<(crate::qwen::AheadScreen, BatchAt)>,
    /// The folder's screens being made in a ComfyUI with a GPU of its own (BATCH_SENT).
    batch_sent: Vec<PrebuildRun>,
    batch_pick: Option<std::sync::mpsc::Receiver<Option<(std::path::PathBuf, crate::prebuild_batch::Depth, Vec<crate::prebuild_batch::Book>)>>>,
    view_box: Option<(u32, u32)>,
    /// The reader's view width and where the current capture starts in it (left).
    reader_view: Option<(u32, u32)>,
    /// The AI window's folder prebuild choices (loaded on first use) and its last
    /// result line; when the window was last refreshed.
    batch_prefs: Option<BatchPrefs>,
    batch_message: String,
    /// The colored book export (settings window's 作り置き tab).
    export: crate::export_job::Panel,
    /// The GPU being lent to a book export's AniSora tool (as AiLoopRun::lending).
    export_lending: Option<(crate::gpu::Lease, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Receiver<()>)>,
    ai_view_at: Instant,
    /// The caller (NeeView) exited while the folder prebuild ran: logged once, and
    /// when a restarted caller was last looked for.
    caller_told: bool,
    caller_checked: Instant,
    /// Motion worker events taken while no reader was followed (poll_batch_events),
    /// for track() in their order.
    qwen_held: std::collections::VecDeque<crate::qwen::Event>,
    /// Set to end the folder scan of batch_pick early (the AI window's stop).
    batch_scan_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Dedicated VRAM in GB on the largest GPU. The required amount depends on the pack.
    ai_card: Option<f64>,
    last_motion_scene: Option<(String, scene::Scene)>,
    /// The motion settings in use.
    motion_profile: crate::settings::MotionProfile,
    /// The open book's preset as saved (id, values); None: the global settings.
    book_preset: Option<(u32, crate::settings::Preset)>,
    /// The global AI and coloring choices while a preset is in effect.
    preset_globals: Option<PresetGlobals>,
    /// All presets by id (read again after a change).
    presets: Option<Vec<(u32, crate::settings::Preset)>>,
    /// The fast AniSora files being made, and why the last try failed.
    fast_task: Option<crate::fast_pack::Task>,
    fast_error: Option<String>,
    /// The book key the motion settings were loaded for ("" for the global ones).
    profile_loaded_for: Option<String>,
    /// Books using a preset (refreshed when they change).
    profile_books: Option<Vec<(String, String)>>,
    settings_view_at: Instant,
    /// The top-right meter: progress estimates and the pages queued ahead.
    color_estimate: crate::meter::Estimate,
    motion_estimate: crate::meter::Estimate,
    /// The light analysis's last faces and bodies, when a detection slider
    /// last moved, and when the boxes for it appeared.
    judged: Option<crate::judge::Judged>,
    judge_asked: Option<Instant>,
    judge_shown: Option<Instant>,
    prefetch_total: usize,
    prefetch_seen: Option<Instant>,
    cache_bytes: (u64, Instant),
    /// Paused by `--command=off` / `toggle`: nothing is captured or shown,
    /// and every book keeps its modes. Not saved.
    paused: bool,
    /// The motion held still since then: the GPU is lent to the AniSora tool
    /// (the app drawing beside it preceded a PC reset, NOTES 2026-12-18 15:40).
    motion_frozen: Option<Instant>,
    /// The page (generation) that stays still until its AI parts saved on the page
    /// show, instead of first moving without them (see AI_HOLD_MAX).
    ai_hold: Option<u64>,
    ai_ahead: Option<AiAhead>,
    /// The next screen read ahead, waiting to have its saved AI parts finished (from when).
    ai_ahead_wait: Option<(crate::qwen::AheadScreen, Instant)>,
    /// Page appearances, including pages turned before inference could start.
    recent_pages: std::collections::VecDeque<Instant>,
    /// The latest page list from NeeView's OnPageChanged script.
    pages: Option<crate::prefetch::Pages>,
    /// The book whose remembered pages were tried for the screen before a page turn.
    pages_tried: Option<String>,
    /// Pages to color ahead, handed to the worker one at a time while the GPU is idle.
    prefetch_queue: std::collections::VecDeque<String>,
    /// Screens (page files, left to right) whose motion to read ahead, nearest first.
    motion_queue: std::collections::VecDeque<Vec<String>>,
    motion_span: usize,
    /// The capture the last page's motion was read in: size, background and
    /// whether it was an illustration. The next screens share it.
    motion_screen: Option<(u32, u32, [u8; 3], bool)>,
    /// The capture (before coloring) the page's motion was analysed from, by generation.
    motion_capture: Option<(u64, Arc<Frame>)>,
    /// Where the page files sit on the screen of this generation (qwen::Event::Places).
    page_places: Option<(u64, Vec<crate::qwen::Place>)>,
    /// The generation whose late AI start was logged.
    ai_wait_logged: u64,
    /// How many following pages to color and read ahead (setting "prefetch_pages").
    prefetch_pages: usize,
    /// NeeView's page script is older than this version and sends fewer pages.
    script_outdated: bool,
    /// The user's word that ComfyUI runs on this PC's GPU.
    comfy_shares_gpu: bool,
    comfy_address: String,
    comfy_check: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    comfy_status: String,
    /// "更新": checks, the download, and what the tray names.
    updates: crate::app_update::Updates,
    /// When the view last changed (see invalidate).
    page_changed: Instant,
    capture_resume: Option<Instant>,
    log: PathBuf,
    next_capture: Instant,
    last_err: Option<(String, Instant)>,
}
impl Reader {
    fn modes(&self) -> Modes {
        Modes { color: self.color_enabled, motion: self.platform.motion_enabled() }
    }
    fn apply_modes(&mut self, modes: Modes) {
        if self.modes() == modes {
            return;
        }
        if self.color_enabled && !modes.color {
            self.worker.stop_color_jobs();
        }
        self.color_enabled = modes.color;
        self.platform.set_motion_enabled(modes.motion);
        self.qwen.configure(self.platform.motion_enabled(), &self.platform.device().key, self.platform.motion_lite());
        self.last_motion_scene = None;
        self.invalidate("reader modes");
        if self.view.is_some() {
            // A still window has no new frame to give; ask for the page again.
            self.platform.suspend_capture();
        }
        self.next_capture = Instant::now();
    }
    fn select_profile(&mut self, view: &View, now: Instant) -> bool {
        match self.profiles.select(&self.settings, view.kind, &view.title) {
            Ok(selected) => {
                self.load_motion_profile(false);
                if let Some(modes) = selected {
                    self.apply_modes(modes);
                }
                true
            }
            Err(e) => {
                self.error(e, now);
                false
            }
        }
    }
    fn book_profile_key(&self) -> Option<String> {
        self.profiles.key().and_then(crate::settings::book_key)
    }
    /// The open book's own motion settings, or the global ones.
    /// Experimental AI loop: once an illustration's motion is complete, its
    /// moving parts are drafted off screen and finished by the AI loop pack;
    /// each finished part plays over the live motion as it arrives.
    fn page_motion_profile(&self) -> crate::settings::MotionProfile {
        let mut profile = self.motion_profile;
        profile.ai_make = self.page_make();
        profile
    }

    /// What the AI makes for the page and where: its own choice, else the profile's.
    fn page_make(&self) -> AiMake {
        self.ai_bound_make.unwrap_or(self.motion_profile.ai_make)
    }

    /// The choices kept for these page files, wherever they are on screen.
    fn files_bindings(&self, pages: &[String]) -> Vec<TuningBinding> {
        pages.iter().filter_map(|page| {
            let key = crate::export_job::page_choice_key(self.ai_binding_salt, page);
            page_tuning_binding(self.log.parent()?, &self.settings.setting(&key).ok().flatten()?)
        }).collect()
    }

    /// The text chosen for the page (it may be one for the other place only).
    fn prompt_choice(&self) -> Option<u64> {
        if self.ai_binding_source.is_some() { self.ai_prompt_bound } else { self.ai_prompt_active }
    }

    /// Its form for where the page's parts are made.
    fn effective_prompt(&self) -> Option<crate::ai_prompt::Context> {
        crate::ai_prompt::context(self.log.parent()?, self.prompt_choice()?, self.page_make())
    }

    /// What the user changed of ComfyUI's recipe for these parts.
    fn recipe(&self, make: AiMake) -> String {
        self.log.parent().map(|data| crate::ai_loop::comfy_tag(data, make)).unwrap_or_default()
    }

    fn replay_key(&self) -> Option<ReplayKey> {
        let c = self.candidate.as_ref()?;
        Some(ReplayKey { book: self.book.clone(), exact: c.exact.clone(),
            area: c.area, profile: self.page_motion_profile(), expression: self.ai_bound_expression, prompt: self.effective_prompt().map(|p| p.id), saved: self.ai_saved_preview, recipe: self.recipe(self.page_make()) })
    }

    fn remember_ai_replay(&mut self) {
        let (Some(key), Some(play), Some(run)) = (self.replay_key(), self.playback.as_ref(), self.ai_loop.as_mut()) else { return };
        if !run.settled || run.fresh || run.replayed || run.replay_parts.is_empty() {
            return;
        }
        // The final cue may be waiting for the current panel's rest. Cache
        // its settled playlist, not a partial layout.
        if !play.pending.is_empty() {
            return;
        }
        let parts = std::mem::take(&mut run.replay_parts);
        if run.planned != Some(parts.len()) || play.cues.len() != run.cues {
            return;
        }
        let Some(base) = run.replay_base.filter(|&b| b == self.platform.animation_base()) else { return };
        self.replay_cache.remember(ReplayScreen { key, base, cues: play.cues.clone(), parts, bytes: 0 });
    }

    /// Warm exact views start with the finished animation, before accepting
    /// any normal-motion preview for this generation.
    fn replay_ai_if_ready(&mut self) {
        let enabled = use_ai_replay(&self.motion_profile, self.platform.motion_enabled(), self.paused);
        if !enabled || self.playback.is_some() || crate::gpu::lent_busy()
            || self.candidate.as_ref().is_none_or(|c| c.motion_after.is_none() || c.preview.is_some())
        {
            return;
        }
        let Some(key) = self.replay_key() else { return };
        let Some(screen) = self.replay_cache.get(enabled, &key, || self.platform.animation_base()) else { return };
        let mut cues = screen.cues.clone();
        let parts = screen.parts.clone();
        let planned = parts.len();
        let sent = sent_texts(&parts);
        let continuous = self.platform.motion_repeat() && self.platform.motion_pace() == crate::panel_motion::CONTINUOUS_PACE;
        if continuous {
            for cue in &mut cues {
                cue.delay = Duration::ZERO;
                cue.repeat = Some(cue.loop_period());
            }
        } else {
            for cue in &mut cues { cue.repeat = None; }
            crate::panel_motion::schedule(&mut cues, crate::panel_motion::pace(self.platform.motion_pace()).0);
        }
        if !self.platform.prepare_motion(&cues, &[]) || !self.platform.replay_ai_parts(parts) {
            self.platform.finish_motion();
            return;
        }
        if let Some(c) = &mut self.candidate {
            c.waiting_cues.clear();
            c.scan_complete = true;
            c.gauge_until = None;
        }
        self.platform.set_motion_progress(None);
        let start = Instant::now();
        let duration = cues.iter().map(|c| c.end()).max().unwrap_or_default();
        self.platform.draw_motion(&cues, Duration::ZERO, 1.);
        self.ai_shown = Some(AiShown { generation: self.generation, make: self.page_make(), sent });
        self.ai_loop = Some(AiLoopRun { planned: Some(planned), done: planned, finished: true, replayed: true,
            make: self.page_make(), ..AiLoopRun::idle(self.generation, cues.len()) });
        self.playback = Some(Playback { cues, duration, start, has_played: false, still: false, pending: Vec::new() });
        self.ai_hold = None;
        crate::record(&self.log, &format!("AI instant replay gen={} parts={} elapsed={}ms",
            self.generation, planned, self.page_changed.elapsed().as_millis()));
    }

    fn poll_ai_loop(&mut self) {
        let cues = self.playback.as_ref().map(|p| p.cues.len());
        let make = self.page_make();
        if self.ai_loop.as_ref().is_some_and(|run| {
            run.generation != self.generation
                || cues != Some(run.cues)
                || !self.motion_profile.ai_loop
                || self.motion_profile.ai_draft_only
                || (run.job.is_some() && run.draft_only != self.motion_profile.ai_draft_only)
                || (run.job.is_some() && !run.fresh && run.make != make)
        }) {
            self.ai_loop = None;
            self.ai_shown = None;
        }
        let gpu_free = self.worker.idle() && self.qwen.idle();
        if let Some(run) = &mut self.ai_loop {
            if let Some(job) = &run.job {
                job.set_gpu_free(gpu_free);
                // AniSora needs about 11 GB: with the app's models resident the
                // 16 GB card ran over and the driver reset (NOTES 2026-12-18 15:23).
                if run.lending.is_none() && job.wants_gpu() && gpu_free && !crate::gpu::lent() && crate::rife::release_gpu() {
                    crate::record(&self.log, &format!("AIループ: 着色と動き解析のモデルをGPUから外して{}に渡します", job.model.name()));
                    // The GPU motion's pictures leave the VRAM first (the AI tool counts what is free).
                    self.platform.release_gpu_motion();
                    record_gpu_motion_notes(&mut self.platform, &self.log);
                    run.lending = Some((crate::gpu::lend(), self.worker.release_gpu(), self.qwen.release_gpu()));
                }
                let done = |r: &std::sync::mpsc::Receiver<()>| !matches!(r.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
                if run.lending.as_ref().is_some_and(|(_, a, b)| done(a) && done(b)) {
                    let (lease, _, _) = run.lending.take().unwrap();
                    job.grant(lease);
                }
            }
            while let Some(event) = run.job.as_ref().and_then(|j| j.events.try_recv().ok()) {
                match event {
                    crate::ai_loop::Event::Preview(part) => {
                        // To be generated: the page moves meanwhile.
                        self.ai_hold = None;
                        self.platform.add_ai_part(part, false);
                    }
                    crate::ai_loop::Event::Planned(n) => {
                        run.planned = Some(n);
                        if n == 0 { self.ai_hold = None; }
                    }
                    crate::ai_loop::Event::SavedOnPage(n) => {
                        if n == 0 { self.ai_hold = None; }
                    }
                    crate::ai_loop::Event::Part(part) if run.fresh => {
                        run.replacements.push(part);
                        run.done = run.replacements.len();
                    }
                    crate::ai_loop::Event::Motion { frames, flows, times } => {
                        // RIFE's motion after the part: on screen at its loop's next
                        // start; the copies kept for replay and replacement at once.
                        self.platform.ai_motion(&frames, &flows, &times);
                        for p in run.replay_parts.iter_mut().chain(run.replacements.iter_mut()) {
                            if std::sync::Arc::ptr_eq(&p.frames, &frames) {
                                p.take_motion(flows.clone(), times.clone(), false);
                            }
                        }
                    }
                    event @ (crate::ai_loop::Event::Part(_) | crate::ai_loop::Event::CachedPart(_)) => {
                        let (part, instant) = match event {
                            crate::ai_loop::Event::Part(p) => (p, false),
                            crate::ai_loop::Event::CachedPart(p) => (p, true),
                            _ => unreachable!(),
                        };
                        self.ai_hold = None;
                        let rect = part.rect;
                        let ready = part.clone();
                        if self.platform.add_ai_part(part, instant) {
                            if let Some(play) = self.playback.as_mut().filter(|_| !self.platform.motion_repeat()) {
                                play.show_late_part(ready.cue, self.motion_frozen.unwrap_or_else(Instant::now).saturating_duration_since(play.start));
                            }
                            self.ai_shown.get_or_insert_with(|| AiShown { generation: run.generation, make: run.make, sent: Vec::new() })
                                .sent.push(((ready.cue, ready.rect), ready.sent.clone()));
                            run.replay_parts.push(ready);
                            run.done += 1;
                            if instant {
                                crate::record(&self.log, &format!("AI cache visible gen={} part={}/{} elapsed={}ms",
                                    run.generation, run.done, run.planned.unwrap_or(0), self.page_changed.elapsed().as_millis()));
                            }
                        } else {
                            crate::record(&self.log, &format!("AIループ: パーツ {rect:?} は表示が変わったので使いません"));
                        }
                    }
                    crate::ai_loop::Event::Saveable(preview) => run.preview_save = Some(preview),
                    crate::ai_loop::Event::Finished => {
                        if run.fresh {
                            let parts = std::mem::take(&mut run.replacements);
                            let sent = sent_texts(&parts);
                            let cues: Vec<_> = parts.iter().map(|p| p.cue).collect();
                            if self.platform.replace_ai_parts(parts, run.planned) {
                                if let Some(play) = self.playback.as_mut().filter(|_| !self.platform.motion_repeat()) {
                                    let elapsed = self.motion_frozen.unwrap_or_else(Instant::now).saturating_duration_since(play.start);
                                    cues.into_iter().for_each(|cue| play.show_late_part(cue, elapsed));
                                }
                                self.ai_shown = Some(AiShown { generation: run.generation, make: run.make, sent });
                            } else {
                                run.done = 0;
                                run.preview_save = None;
                                crate::record(&self.log, "AI rerun incomplete; kept previous animation");
                            }
                        }
                        run.finished = true;
                        self.ai_hold = None;
                        crate::record(&self.log, &format!("AIループ: 完了 {}/{} パーツ gen={}", run.done, run.planned.unwrap_or(0), run.generation));
                    }
                    crate::ai_loop::Event::Settled => run.settled = true,
                    crate::ai_loop::Event::Log(line) => crate::record(&self.log, &line),
                }
            }
            // Kept for replay with RIFE's motion in it, not before.
            if run.settled && !run.replay_parts.is_empty() {
                self.remember_ai_replay();
            }
            return;
        }
        // Why the page's AI has not started 5 s after the page came (once a page, for the log).
        if self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only && self.ai_wait_logged != self.generation
            && self.page_changed.elapsed() > Duration::from_secs(5)
        {
            let mut why = Vec::new();
            match (&self.playback, &self.candidate) {
                (None, _) => why.push("動きの再生なし".to_owned()),
                (_, None) => why.push("画面なし".to_owned()),
                (Some(_), Some(c)) => {
                    if !self.qwen.idle() { why.push(format!("動き解析中{}", if self.qwen.reading_ahead() { "（先読み）" } else { "" })); }
                    if !c.scan_complete { why.push("解析が未完了".into()); }
                    if !c.waiting_cues.is_empty() { why.push(format!("待ちの動き{}個", c.waiting_cues.len())); }
                }
            }
            if !why.is_empty() {
                self.ai_wait_logged = self.generation;
                crate::record(&self.log, &format!("AIループ: 開始待ち gen={} {}", self.generation, why.join("・")));
            }
        }
        let (Some(play), Some(c)) = (&self.playback, &self.candidate) else { return };
        // The draft-only choice is gone from the settings: a saved one is off.
        // Fuller scenes still waiting to swap in (at rest) need no wait: the drafts
        // take them now, and the parts move over to them (update_patches).
        if !self.motion_profile.ai_loop
            || self.motion_profile.ai_draft_only
            || !c.scan_complete
            || !c.waiting_cues.is_empty()
        {
            return;
        }
        // Color pictures first (CG); the parts themselves would also suit manga panels.
        // Color pictures and manga pages alike (black and white stays so, see ai_loop::finish).
        let data = self.log.parent().unwrap().to_path_buf();
        let fresh = self.ai_rerun == Some(self.generation);
        // Made anew, the motion before stays on screen until it is replaced.
        if !fresh { self.ai_shown = None; }
        let typed = self.ai_typed.as_ref().filter(|t| fresh && t.generation == self.generation).map(|t| t.make);
        let make = typed.or(self.ai_binding_make.filter(|_| fresh)).unwrap_or(self.page_make());
        let model = match crate::ai_loop::Model::available(&data, &mut self.ai_card, make)
            .and_then(|m| play.cues.iter().any(|c| c.effect.scene.is_some()).then_some(m).ok_or("動きパーツなし"))
        {
            Ok(m) => m,
            Err(why) => {
                crate::record(&self.log, &format!("AIループ: 対象外（{why}） gen={}", self.generation));
                self.ai_hold = None;
                self.ai_loop = Some(AiLoopRun::idle(self.generation, play.cues.len()));
                return;
            }
        };
        // A colour picture moving as one panel (a CG): the whole picture goes
        // to the AI at once instead of its moving parts. The panel finder may
        // split a wide CG into two panels that overlap or touch.
        // A browser page in colour is a picture only where one was found: the rest may be a form.
        let browser = self.view.as_ref().is_some_and(|v| v.kind.is_browser());
        let places = self.page_places.as_ref().filter(|(g, _)| *g == self.generation).map_or(&[][..], |(_, p)| p);
        let whole = whole_cues(&play.cues, places, c.illustration || c.scene.is_color && !browser, c.area.w, c.area.h);
        let draft_only = self.motion_profile.ai_draft_only;
        self.ai_rerun = None;
        let typed = self.ai_typed.take().filter(|_| typed.is_some());
        // A choice made before the files were kept with it.
        if let (Some(0), Some(p), Some(v)) = (self.ai_binding_source, &self.pages, &self.view) {
            if reader_pages(p, v, &self.book) {
                let pages = p.view.clone();
                if let Some(value) = self.current_tuning_key(0).and_then(|key| self.settings.setting(&key).ok().flatten()) {
                    self.note_page_choice(&pages, Some(&value), true);
                }
            }
        }
        if !fresh && !draft_only && self.use_ai_ahead(&whole, make) {
            return;
        }
        let Some(play) = &self.playback else { return };
        crate::record(&self.log, &format!("AIループ: 開始 gen={} cues={} ページ表示から{:.1}秒{}{}{}", self.generation, play.cues.len(), self.page_changed.elapsed().as_secs_f32(), if whole.contains(&true) { " 1枚絵まるごと" } else { "" }, if draft_only { " 下絵のみ" } else { "" }, format_args!(" {}", make.label())));
        let exe = if draft_only { None } else { crate::ai_loop::exe(&data, make) };
        if !draft_only && exe.is_none() {
            crate::record(&self.log, "AIループ: ComiColorMate-AiLoop.exe がありません（ComiColorMate-data\\ai-pack）。下絵のみで動かします");
        }
        let expression = if fresh { self.ai_rerun_expression } else { self.ai_bound_expression };
        let prompt = if fresh { self.ai_prompt_draft.and_then(|id| crate::ai_prompt::context(&data, id, make)) } else { self.effective_prompt() };
        let fast17 = self.motion_profile.ai_fast17 && model.supports_fast17(&data);
        // NeeView's page files on screen: parts are filed by page too (prebuild).
        let screen = match (&self.pages, &self.view, self.motion_screen) {
            (Some(p), Some(v), Some((width, height, background, _))) if reader_pages(p, v, &self.book) && !p.view.is_empty() => {
                let capture = self.motion_capture.as_ref().filter(|(g, _)| *g == self.generation).map(|(_, f)| Arc::clone(f));
                let view = self.reader_view.unwrap_or((width, 0));
                Some(crate::ai_loop::ScreenFiles { fast17, files: p.view.clone(), width, height, view, background, check: None, capture })
            }
            _ => None,
        };
        let mut cues = play.cues.clone();
        for (i, cue) in &play.pending {
            if let Some(c) = cues.get_mut(*i) {
                *c = cue.clone();
            }
        }
        let replay_base = (!fresh && exe.is_some()).then(|| self.platform.animation_base());
        if fresh || exe.is_none() {
            self.ai_hold = None;
        }
        // A preview asked for with nothing changed would only be what is shown already.
        let another = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.as_millis() as u64);
        let noise = if let Some(typed) = &typed {
            typed.again.then(another)
        } else if fresh {
            let asked = (make, expression, prompt.as_ref().map(|p| p.id), self.recipe(make));
            let shown = (self.page_make(), self.ai_bound_expression, self.effective_prompt().map(|p| p.id), self.recipe(self.page_make()));
            let again = asked == shown || self.ai_last_rerun.as_ref().is_some_and(|(g, last)| *g == self.generation && *last == asked);
            self.ai_last_rerun = Some((self.generation, asked));
            again.then(another)
        } else {
            None
        };
        let again = fresh.then(|| crate::ai_loop::Again { noise, texts: typed.map(|t| t.texts).unwrap_or_default() });
        let job = Some(crate::ai_loop::start(data.clone(), model, make, exe, self.platform.ai_drafts(&cues, &whole, make, expression, data, screen.clone()), model.gpu_duty(self.motion_profile.ai_gentle), screen, fast17, fresh, expression, prompt.clone(), if fresh { None } else { self.ai_saved_preview }, again));
        let preview_choice = fresh.then_some((expression, self.ai_prompt_draft));
        self.ai_loop = Some(AiLoopRun { job, draft_only, make, fresh, preview_choice, replay_base, ..AiLoopRun::idle(self.generation, play.cues.len()) });
    }

    /// Finishes the next screen's saved AI parts off screen once the page's own AI is done
    /// (one screen, CPU only), so that page starts with them (use_ai_ahead).
    fn poll_ai_ahead(&mut self) {
        if let Some(ahead) = &mut self.ai_ahead {
            while let Some(event) = ahead.job.as_ref().and_then(|j| j.events.try_recv().ok()) {
                match event {
                    crate::ai_loop::Event::Planned(n) => ahead.planned = Some(n),
                    crate::ai_loop::Event::CachedPart(part) => ahead.parts.push(part),
                    crate::ai_loop::Event::Motion { frames, flows, times } => {
                        for p in ahead.parts.iter_mut().filter(|p| std::sync::Arc::ptr_eq(&p.frames, &frames)) {
                            p.take_motion(flows.clone(), times.clone(), false);
                        }
                    }
                    crate::ai_loop::Event::Finished => {
                        // The job goes on with RIFE's motion for the parts.
                        ahead.finished = true;
                        let names: Vec<_> = ahead.pages.iter().map(|p| p.rsplit(['\\', '/']).next().unwrap_or_default().to_owned()).collect();
                        crate::record(&self.log, &format!("AI先読み: 表示の準備 {}/{} パーツ {names:?}", ahead.parts.len(), ahead.planned.unwrap_or(0)));
                    }
                    crate::ai_loop::Event::Settled => ahead.job = None,
                    crate::ai_loop::Event::Log(line) => crate::record(&self.log, &line.replacen("AIループ:", "AI先読み:", 1)),
                    _ => {}
                }
            }
        }
        let Some((_, since)) = &self.ai_ahead_wait else { return };
        if since.elapsed() < Duration::from_millis(300)
            || self.ai_ahead.as_ref().is_some_and(|a| !a.finished)
            || self.ai_loop.as_ref().is_some_and(|r| r.generation == self.generation && !r.finished)
            || crate::gpu::lent_busy() && self.ai_loop.as_ref().is_some_and(|r| r.generation == self.generation)
        {
            return;
        }
        let (screen, _) = self.ai_ahead_wait.take().unwrap();
        let immediate = match (&self.pages, &self.view) {
            (Some(p), Some(v)) => reader_pages(p, v, &self.book) && is_immediate_ahead(&p.next, self.motion_span, &screen.pages),
            _ => false,
        };
        if !immediate || !self.motion_profile.ai_loop || self.motion_profile.ai_draft_only {
            return;
        }
        let make = self.page_make();
        let Ok(model) = self.ai_model(make) else { return };
        let data = self.log.parent().unwrap().to_path_buf();
        let Some(exe) = crate::ai_loop::exe(&data, make) else { return };
        let panels: Vec<_> = screen.cues.iter().filter(|c| c.effect.scene.is_some()).map(|c| c.panel).collect();
        if panels.is_empty() {
            return;
        }
        // Colored on screen: drawn from the pages colored ahead (as the prebuild).
        let color_ok = self.color_enabled && self.platform.model() != crate::engine::Model::Sana;
        let colored = if color_ok {
            match self.worker.colored_pages(self.platform.model(), &screen.pages) {
                Some(c) => Some(c),
                None => {
                    // Its colors are still being made: again shortly.
                    self.ai_ahead_wait = Some((screen, Instant::now()));
                    return;
                }
            }
        } else {
            None
        };
        let whole = whole_cues(&screen.cues, &screen.places, screen.illustration, screen.width, screen.height);
        let prompt = self.effective_prompt();
        let tuning = (self.ai_bound_expression, prompt.as_ref().map(|p| p.id), self.ai_saved_preview, self.recipe(make));
        let fast17 = self.motion_profile.ai_fast17 && model.supports_fast17(&data);
        let job = crate::ai_loop::ahead(data, model, exe, crate::ai_loop::Prebuild {
            screen: crate::ai_loop::ScreenFiles { fast17, files: screen.pages.clone(), width: screen.width, height: screen.height, view: (screen.width, 0), background: screen.background, check: None, capture: None },
            cues: screen.cues.clone(),
            whole: whole.clone(),
            make,
            expression: tuning.0,
            colored,
        }, prompt);
        self.ai_ahead = Some(AiAhead { pages: screen.pages, cues: screen.cues, tuning, whole, make, job: Some(job), planned: None, parts: Vec::new(), finished: false });
    }

    /// The page shown is the screen finished ahead, with the same cues (moved alike, as
    /// NeeView may place the page a little apart): its parts start now, no drafting.
    fn use_ai_ahead(&mut self, whole: &[bool], make: AiMake) -> bool {
        let (Some(ahead), Some(pages), Some(play)) = (self.ai_ahead.as_ref(), self.pages.as_ref(), self.playback.as_ref()) else { return false };
        if pages.view != ahead.pages {
            return false;
        }
        let tuning = (self.ai_bound_expression, self.effective_prompt().map(|p| p.id), self.ai_saved_preview, self.recipe(make));
        let mut cues = play.cues.clone();
        for (i, cue) in &play.pending {
            if let Some(c) = cues.get_mut(*i) {
                *c = cue.clone();
            }
        }
        let shift = |a: Area, b: Area| (i64::from(a.x) - i64::from(b.x), i64::from(a.y) - i64::from(b.y));
        let (dx, dy) = match (cues.first(), ahead.cues.first()) {
            (Some(c), Some(h)) => shift(c.effect.area(), h.effect.area()),
            _ => (0, 0),
        };
        let same_cues = cues.len() == ahead.cues.len() && cues.iter().zip(&ahead.cues).all(|(c, h)| {
            let (a, b) = (c.effect.area(), h.effect.area());
            let (sx, sy) = shift(a, b);
            (sx - dx).abs() <= 2 && (sy - dy).abs() <= 2
                && (i64::from(a.w) - i64::from(b.w)).abs() <= 2 && (i64::from(a.h) - i64::from(b.h)).abs() <= 2
        });
        let why = if !ahead.finished {
            "準備中"
        } else if ahead.parts.is_empty() || ahead.planned != Some(ahead.parts.len()) {
            "保存のないパーツあり"
        } else if ahead.tuning != tuning || ahead.make != make || ahead.whole != whole {
            "設定が違う"
        } else if !same_cues {
            "動きが違う"
        } else {
            ""
        };
        if !why.is_empty() {
            crate::record(&self.log, &format!("AI先読み: 使いません（{why}） gen={}", self.generation));
            self.ai_ahead = None;
            return false;
        }
        let moved = |v: u32, d: i64| u32::try_from(i64::from(v) + d).ok();
        let parts: Option<Vec<AiPart>> = ahead.parts.iter().map(|p| {
            let mut p = p.clone();
            p.area.x = moved(p.area.x, dx)?;
            p.area.y = moved(p.area.y, dy)?;
            p.shown = Instant::now();
            Some(p)
        }).collect();
        let Some(parts) = parts else { return false };
        let planned = parts.len();
        let base = self.platform.animation_base();
        // All of them or none: with some missing the usual run finds and makes the rest.
        let shown = parts.clone();
        // RIFE may still be at work on them: its motion then comes to the page on screen.
        let job = self.ai_ahead.take().and_then(|a| a.job);
        if !self.platform.replay_ai_parts(parts) {
            crate::record(&self.log, &format!("AI先読み: 使いません（表示が変わった） gen={}", self.generation));
            return false;
        }
        crate::record(&self.log, &format!("AI先読みから表示 gen={} parts={}/{planned} ずれ({dx},{dy}) elapsed={}ms",
            self.generation, planned, self.page_changed.elapsed().as_millis()));
        self.ai_hold = None;
        self.ai_shown = Some(AiShown { generation: self.generation, make, sent: sent_texts(&shown) });
        self.ai_loop = Some(AiLoopRun { planned: Some(planned), done: shown.len(), finished: true, settled: job.is_none(), job, replay_base: Some(base), replay_parts: shown, make,
            ..AiLoopRun::idle(self.generation, play.cues.len()) });
        true
    }

    /// The AI may run off screen: the reader is behind other windows, or nobody has
    /// touched the PC for 5 minutes (the screen's motion stops while AniSora has the GPU).
    /// `batch`: for the folder prebuild, which may also run while reading (AI window).
    fn prebuild_allowed(&self, batch: bool) -> bool {
        if batch && self.batch_prefs.as_ref().is_some_and(|p| p.while_reading) {
            return true;
        }
        const LEFT_ALONE: Duration = Duration::from_secs(300);
        let reader_front = self.view.as_ref().is_some_and(|v| crate::window::is_front(v.hwnd));
        !reader_front || crate::window::input_idle() >= LEFT_ALONE
    }

    /// The parts are made on another PC: nothing on this one waits for them.
    fn made_elsewhere(&self, make: AiMake) -> bool {
        make.comfy() && !self.comfy_shares_gpu
    }

    /// The folder prebuild's choices, read from the settings once.
    fn prefs(&mut self) -> BatchPrefs {
        if self.batch_prefs.is_none() {
            let set = |k: &str| self.settings.setting(k).ok().flatten();
            self.batch_prefs = Some(BatchPrefs {
                folder: set("ai_batch_folder").filter(|f| !f.is_empty()),
                depth: set("ai_batch_depth").and_then(|v| v.parse().ok()).unwrap_or(0usize).min(2),
                while_reading: set("ai_batch_while_reading").as_deref() == Some("1"),
            });
        }
        self.batch_prefs.clone().unwrap_or_default()
    }

    fn save_pref(&mut self, key: &str, value: &str) {
        if let Err(e) = self.settings.save_setting(key, value) {
            self.error(e, Instant::now());
        }
    }

    fn current_tuning_key(&self, scope: usize) -> Option<String> {
        let c = self.candidate.as_ref().filter(|c| c.motion_after.is_some() && !c.scene.blank)?;
        if scope == 1 && !self.book.starts_with("book:") {
            return None; // Only a verified book, not a mutable browser/window title.
        }
        Some(tuning_key(self.ai_binding_salt, &self.book, (scope == 0).then_some(c.exact.as_str())))
    }

    /// On a page without an assignment the sliders set what such pages use, now and after a restart.
    fn remember_free_tuning(&mut self) {
        if self.ai_binding_source.is_some() || self.ai_tuning_free == self.ai_tuning {
            return;
        }
        self.ai_tuning_free = self.ai_tuning;
        if self.book_preset.is_none() {
            // With a preset the values wait for its 保存.
            let value = self.ai_tuning.encode();
            self.save_pref("ai_tuning_free", &value);
        }
    }

    fn restore_tuning_binding(&mut self) {
        self.migrate_book_binding();
        let page = self.current_tuning_key(0);
        // Another page, or the menu itself changed since (a book's preset).
        if page.is_some() && self.ai_menu_make.as_ref().is_some_and(|(key, make)| Some(key) != page.as_ref() || *make != self.motion_profile.ai_make) {
            self.ai_menu_make = None;
        }
        let menu = self.ai_menu_make.as_ref().map(|(_, make)| *make);
        let found = [0].into_iter().find_map(|scope| {
            let key = self.current_tuning_key(scope)?;
            let value = self.settings.setting(&key).ok().flatten()?;
            page_tuning_binding(self.log.parent()?, &value).map(|binding| {
                let (tuning, make, prompt, saved) = menu_over_page(binding, menu);
                (scope, tuning, make, prompt, saved)
            })
        });
        self.ai_binding_source = found.map(|(scope, _, _, _, _)| scope);
        self.ai_tuning = found.map_or(self.ai_tuning_free, |(_, values, _, _, _)| values);
        self.ai_bound_make = found.and_then(|(_, _, make, _, _)| make);
        self.ai_prompt_bound = found.and_then(|(_, _, _, prompt, _)| prompt);
        self.ai_saved_preview = found.and_then(|(scope, _, _, _, saved)| if scope == 0 { saved } else { None });
        let choice = self.prompt_choice();
        self.ai_prompt_draft = waiting_draft(&mut self.ai_draft_kept, page.as_deref(), choice);
        self.ai_binding_make = self.ai_bound_make;
        self.ai_bound_expression = self.ai_tuning.expression;
        crate::window::set_ai_blend(self.ai_tuning.blend);
    }

    /// The tray's "AI生成補完・作り置き…": the settings window on its AI tab.
    fn open_ai_window(&mut self) {
        let view = self.settings_view();
        crate::settings_window::open(view);
        crate::settings_window::select_tab(crate::settings_window::AI_TABS[0].0);
        self.settings_view_at = Instant::now();
        self.ai_pages_opened();
    }

    /// The tray's "着色した本の書き出し…": the settings window on that half of 作り置き.
    fn open_export_window(&mut self) {
        let view = self.settings_view();
        crate::settings_window::open(view);
        crate::ai_window::show_export(true);
        crate::settings_window::select_tab(crate::settings_window::AI_TABS[1].0);
        self.settings_view_at = Instant::now();
        self.ai_pages_opened();
    }

    /// The tray's new version line: the settings window on "更新".
    fn open_update_page(&mut self) {
        let view = self.settings_view();
        crate::settings_window::open(view);
        crate::settings_window::select_tab(crate::settings_window::TAB_DATA);
        self.settings_view_at = Instant::now();
        self.ai_pages_opened();
    }

    /// Work that restarting for an update would break.
    fn update_busy(&self) -> Option<crate::app_update::Busy> {
        use crate::app_update::Busy;
        let making_ahead = self.batch.is_some()
            || self.batch_pick.is_some()
            || self.prebuild.is_some()
            || self.ai_ahead.as_ref().is_some_and(|a| !a.finished);
        if making_ahead {
            Some(Busy::MakeAhead)
        } else if self.export.running() {
            Some(Busy::Export)
        } else if self.installer.is_some() {
            Some(Busy::Install)
        } else if self.fast_task.is_some() {
            Some(Busy::FastPack)
        } else {
            None
        }
    }

    /// "更新": its buttons, the checks and the download. True: the updater was
    /// started and the app must quit.
    fn poll_update(&mut self, actions: Vec<crate::app_update::Action>) -> bool {
        for action in actions {
            let busy = self.update_busy();
            if self.updates.act(action, &self.settings, busy) {
                return true;
            }
        }
        if let Some(news) = self.updates.poll(&self.settings, self.platform.notifies()) {
            self.platform.notify(&news);
        }
        self.platform.set_update(self.updates.announced());
        false
    }

    /// Why no export page can be colored now: reading and the AI come first, as
    /// with the make-ahead. None while the GPU is free for one.
    fn export_wait(&mut self) -> Option<&'static str> {
        use crate::i18n::tr;
        self.prefs(); // "読書中も作る" holds for the export too.
        // Only work that can start now holds the export back.
        let ai_on = self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only;
        let ai_waiting = ai_on
            && ((!self.prebuild_queue.is_empty() && self.prebuild_allowed(false))
                || (self.view_box.is_some() && self.batch.as_ref().is_some_and(|b| !b.paused)));
        let color_ahead = self.color_enabled && self.platform.model() != crate::engine::Model::Sana && !self.prefetch_queue.is_empty();
        let motion_ahead = self.platform.motion_enabled() && self.qwen.adapter().is_some() && self.motion_screen.is_some() && !self.motion_queue.is_empty();
        if self.paused {
            Some(tr("一時停止中です。再開すると続きを作ります。"))
        } else if !self.prebuild_allowed(true) {
            Some(tr("読書中は待ちます。読書中も作るときは「作り置き」タブの「読書中も作る」をオンにしてください。"))
        } else if (crate::gpu::lent_busy() && !self.export.ai_busy())
            || self.prebuild.is_some()
            || !self.batch_sent.is_empty()
            || ai_waiting
            || self.ai_loop.as_ref().is_some_and(|r| r.job.is_some() && !r.finished)
        {
            Some(tr("AIの生成や作り置きが終わるのを待っています。"))
        } else if !(self.qwen.idle() || self.qwen.exporting())
            || self.gif.is_some()
            || self.page_changed.elapsed() < Duration::from_secs(2)
            // A page on screen is waiting for the worker.
            || self.candidate.as_ref().is_some_and(|c| c.blocked.is_some())
            || (self.view.is_some() && (color_ahead || motion_ahead))
        {
            Some(tr("表示中のページの処理を待っています。"))
        } else {
            None
        }
    }

    fn poll_export(&mut self) {
        if !self.export.running() {
            self.export_lending = None;
            return;
        }
        // The worker itself takes the reader's pages before an export's.
        let free = self.export_wait().is_none();
        self.export.poll(free, &self.log);
        if !self.export.running() {
            // Parts made for it show on screen the next time, not the ones in memory.
            self.replay_cache.0.clear();
        }
        self.lend_to_export(free);
    }

    /// The GPU goes to the export's AniSora tool as it does to the page's AI loop:
    /// one tool at a time, with the app's own models off the GPU.
    fn lend_to_export(&mut self, free: bool) {
        if !self.export.ai_wants_gpu() {
            self.export_lending = None;
            return;
        }
        if self.export_lending.is_none() && free && self.worker.idle() && self.qwen.idle() && !crate::gpu::lent() && crate::rife::release_gpu() {
            crate::record(&self.log, "書き出し AI: 着色と動き解析のモデルをGPUから外してAniSoraに渡します");
            // The GPU motion's pictures leave the VRAM first (the AI tool counts what is free).
            self.platform.release_gpu_motion();
            record_gpu_motion_notes(&mut self.platform, &self.log);
            self.export_lending = Some((crate::gpu::lend(), self.worker.release_gpu(), self.qwen.release_gpu()));
        }
        let done = |r: &std::sync::mpsc::Receiver<()>| !matches!(r.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
        if self.export_lending.as_ref().is_some_and(|(_, a, b)| done(a) && done(b)) {
            let (lease, _, _) = self.export_lending.take().unwrap();
            // Something came up meanwhile: given back, and asked for again later.
            if free {
                self.export.grant_gpu(lease);
            }
        }
    }

    fn export_view(&mut self) -> crate::export_job::View {
        let waiting = if self.export.running() { self.export_wait() } else { None };
        let shown = match (self.platform.motion_enabled(), self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => crate::export_job::motion_with(self.motion_profile.ai_make),
        };
        self.export.load(&self.settings, &self.book, shown, self.motion_profile.ai_make);
        self.export.view(waiting)
    }

    /// The files of the pages on screen, as the reader last named them.
    fn pages_on_screen(&self) -> Option<Vec<String>> {
        let view = self.view.as_ref()?;
        self.pages.as_ref().filter(|p| !p.view.is_empty() && reader_pages(p, view, &self.book)).map(|p| p.view.clone())
    }

    fn start_export(&mut self, redo: bool) {
        let mut tuning = crate::panel_motion::Tuning::current();
        let data = self.log.parent().unwrap().to_path_buf();
        let mut ai = None;
        if let Some(make) = self.export.make() {
            let model = match self.ai_model(make) {
                Ok(model) => model,
                Err(why) => {
                    self.export.refuse(why);
                    return;
                }
            };
            let Some(exe) = crate::ai_loop::exe(&data, make) else { return };
            // Each page's own choices, else these.
            tuning.ai_blend = self.ai_tuning_free.blend;
            ai = Some(crate::export_job::AiChoice {
                model,
                exe,
                make,
                gentle: self.motion_profile.ai_gentle,
                fast17: self.motion_profile.ai_fast17 && model.supports_fast17(&data),
                expression: self.ai_tuning_free.expression,
                prompt: self.ai_prompt_active.and_then(|id| crate::ai_prompt::context(&data, id, make)),
                redo,
                saved: None,
                pages: Some(self.ai_binding_salt),
            });
        }
        let lite = self.platform.motion_lite();
        let params = crate::export_job::Params {
            source: Default::default(),
            ai,
            tuning,
            output: crate::export::Output::Book,
            motion: false,
            lite,
            // What decides an animated page: the analysis and its values, and how
            // fast and how far things move.
            analysis: format!(
                "{}-{}-{}-{}-{:?}",
                if lite { "lite" } else { "gpu" },
                self.qwen.analysis_tag(),
                self.motion_profile.speed,
                self.motion_profile.size,
                self.motion_profile.mode_sizes
            ),
            quality: 0,
            limit: 0,
            model: self.platform.model(),
            device: self.platform.device().key.clone(),
            sana: self.platform.sana_options(),
            strength: self.platform.strength(),
            db: data.join("ComiColorMate.sqlite3"),
            view: self.view_box,
            log: self.log.clone(),
            work: data.join("export"),
            to: None,
        };
        self.export.begin(&self.settings, params, self.worker.exporter(), self.qwen.analyzer());
    }

    /// The AI pages were just made inside the settings window: filled at once.
    fn ai_pages_opened(&mut self) {
        if crate::ai_window::hwnd() != 0 {
            let view = self.ai_view();
            crate::ai_window::refresh(&view);
            self.ai_view_at = Instant::now();
        }
    }

    /// Keeps what was chosen for the page on screen under its files too, where a book
    /// export finds it. None: nothing is chosen any more. `taken_over`: an older choice,
    /// which leaves a page alone that has one (made in another view of it).
    fn note_page_choice(&mut self, pages: &[String], value: Option<&str>, taken_over: bool) {
        let mut changed = false;
        let result = pages.iter().try_for_each(|page| {
            let key = crate::export_job::page_choice_key(self.ai_binding_salt, page);
            let now = self.settings.setting(&key)?;
            if now.as_deref() == value || (taken_over && now.is_some()) {
                return Ok(());
            }
            changed = true;
            match value {
                Some(value) => self.settings.save_setting(&key, value),
                None => self.settings.delete_setting(&key),
            }
        });
        let result = result.and_then(|()| {
            if !changed {
                return Ok(());
            }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
            self.settings.save_setting(crate::export_job::PAGE_CHOICES, &now.to_string())
        });
        if let Err(e) = result {
            self.error(e, Instant::now());
        }
    }

    /// The AI window's changes, and its view refreshed twice a second.
    fn start_save_page_preview(&mut self, generation: u64) {
        if generation != self.generation || self.ai_save_task.is_some() { return; }
        let Some(key) = self.current_tuning_key(0) else { return };
        let previous = match self.settings.setting(&key) {
            Ok(value) => value,
            Err(e) => { self.error(e, Instant::now()); return; }
        };
        let Some(run) = self.ai_loop.as_mut().filter(|r| r.finished && r.fresh && r.done > 0) else { return };
        let Some((expression, prompt)) = run.preview_choice else { return };
        let Some(preview) = run.preview_save.take() else { return };
        let make = run.make;
        let data = self.log.parent().unwrap().to_path_buf();
        let t = crate::ai_window::Tuning { blend: self.ai_tuning.blend, expression };
        let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
        let binding = format!("{};{id:016x}", encode_tuning_binding(&t, Some(make), prompt));
        let (tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || { let _ = tx.send(preview.persist(&data, id)); });
        self.ai_save_status = Some("このページに保存中…");
        let pages = self.pages_on_screen().unwrap_or_default();
        self.ai_save_task = Some(PagePreviewTask { generation, key, previous, id, binding, pages, done });
    }

    fn poll_ai_window(&mut self) {
        if let Some(result) = self.ai_save_task.as_ref().and_then(|task| match task.done.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("preview save disconnected".into())),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        }) {
            let task = self.ai_save_task.take().unwrap();
            let result = result.and_then(|()| {
                if self.settings.setting(&task.key)? != task.previous {
                    return Err("page assignment changed while saving".into());
                }
                self.settings.save_setting(&task.key, &task.binding)
            });
            if result.is_ok() {
                self.note_page_choice(&task.pages, Some(&task.binding), false);
            }
            if let Err(e) = &result {
                crate::record(&self.log, &format!("AIページ保存: {e}"));
            }
            let retire = if result.is_err() { Some(task.id) } else {
                task.previous.as_deref().and_then(decode_tuning_binding).and_then(|(_, _, _, id)| id)
            };
            if let Some(id) = retire {
                if let Ok(cache) = crate::ai_cache::Cache::open(self.log.parent().unwrap()) {
                    cache.retire_selected(id);
                }
            }
            if task.generation == self.generation {
                if result.is_ok() {
                    self.ai_menu_make = None;
                    self.ai_draft_kept = None;
                    self.restore_tuning_binding();
                    // Keep the already displayed preview alive even when its
                    // explicit generation range differs from the old default.
                }
                self.ai_save_status = Some(if result.is_ok() {
                    "このページの設定とアニメを保存しました。"
                } else {
                    "保存できませんでした。前の保存データはそのままです。"
                });
            }
        }
        if let Some(result) = self.ai_prompt_task.as_ref().and_then(|task| match task.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(())),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        }) {
            self.ai_prompt_task = None;
            match result {
                Ok(id) => self.change_prompt(|_, pc| *pc = Some(id)),
                Err(()) => self.ai_prompt_status = Some("変換できませんでした。準備と文章を確認してください。"),
            }
        }
        let changes = crate::ai_window::take_changes();
        let any = !changes.is_empty();
        for c in changes {
            self.handle_ai_change(c);
        }
        if crate::comfy_window::hwnd() != 0 && (any || self.comfy_view_at.elapsed() > Duration::from_millis(500)) {
            crate::comfy_window::refresh(&self.comfy_view());
            self.comfy_view_at = Instant::now();
        }
        if crate::ai_window::hwnd() != 0 && (any || self.ai_view_at.elapsed() > Duration::from_millis(500)) {
            let view = self.ai_view();
            crate::ai_window::refresh(&view);
            self.ai_view_at = Instant::now();
        }
    }

    fn rerun_generation(&self) -> Option<u64> {
        let ready = self.view.is_some() && !self.paused
            && self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only
            && self.ai_rerun.is_none()
            && self.ai_loop.as_ref().is_none_or(|r| r.finished || r.job.is_none())
            && self.playback.as_ref().is_some_and(|p| p.cues.iter().any(|c| c.effect.scene.is_some()))
            && self.candidate.as_ref().is_some_and(|c| c.scan_complete && c.waiting_cues.is_empty());
        ready.then_some(self.generation)
    }

    fn rerun(&mut self, generation: u64) {
        self.ai_loop = None;
        self.ai_rerun = Some(generation);
        self.ai_save_status = None;
        self.ai_rerun_expression = self.ai_tuning.expression;
    }

    /// The parts on screen made again with the texts typed for them, as a preview: only
    /// "このページに保存" keeps it.
    fn rerun_typed(&mut self, generation: u64, typed: &str) {
        let Some(shown) = self.ai_shown.as_ref().filter(|s| s.generation == generation && s.make.act()) else { return };
        let (make, texts) = (shown.make, typed_texts(typed, &shown.sent));
        let known: Vec<_> = shown.sent.iter().filter_map(|(at, text)| Some((*at, text.clone()?))).collect();
        if self.rerun_generation() != Some(generation) || self.ai_model(make).is_err() {
            return;
        }
        let Some(texts) = texts else {
            self.comfy_note = crate::i18n::tr("作り直していません。[1] などの番号は、行の始めに残してください。").to_owned();
            return;
        };
        let again = texts.len() == known.len() && known.iter().all(|(at, text)| texts.iter().any(|(a, t)| a == at && **t == *text.trim()));
        self.comfy_note.clear();
        self.ai_typed = Some(TypedRerun { generation, make, texts, again });
        self.rerun(generation);
    }

    /// The try-out on screen that "このページに保存" would keep.
    fn save_page_generation(&self) -> Option<u64> {
        (self.ai_save_task.is_none() && self.current_tuning_key(0).is_some()
            && self.ai_loop.as_ref().is_some_and(|r| r.generation == self.generation && r.fresh && r.finished && r.preview_save.is_some()))
            .then_some(self.generation)
    }

    /// How the try-out of the page on screen stands.
    fn preview_note(&self) -> Option<&'static str> {
        use crate::i18n::tr;
        let fresh_run = self.ai_loop.as_ref().filter(|r| r.generation == self.generation && r.fresh);
        if let Some(status) = self.ai_save_status { Some(tr(status)) } else if self.ai_rerun == Some(self.generation) || fresh_run.is_some_and(|r| !r.finished) {
            Some(tr("この画面を再生成中です。ページをめくると中止します。"))
        } else if let Some(r) = fresh_run {
            if r.planned.is_some_and(|p| p != 0 && p == r.done) {
                Some(tr(if r.preview_save.is_some() {
                    "試しの再生成が完了しました。残すには「このページに保存」。"
                } else {
                    "再生成は完了しましたが、この結果は保存できません。"
                }))
            } else {
                Some(tr("この画面の再生成は一部または全部が完了しませんでした。"))
            }
        } else {
            None
        }
    }

    /// Changes the text for one of the two places; the other's stays.
    fn change_prompt(&mut self, change: impl Fn(&mut crate::comfy::Words, &mut Option<u64>)) {
        match crate::ai_prompt::change(self.log.parent().unwrap(), self.ai_prompt_active, self.ai_prompt_draft, change) {
            Ok([active, draft]) => self.set_custom_prompt(active, draft),
            Err(()) => self.ai_prompt_status = Some("保存できませんでした。"),
        }
    }

    /// The words and the seed of ComfyUI's own settings window.
    fn apply_comfy(&mut self, words: crate::comfy::Words, seed: u64) {
        let page_has_own = self.ai_binding_source.is_some();
        let before = self.comfy_view();
        if words == before.words && seed == before.seed {
            self.comfy_note = crate::i18n::tr("変えた所はありません。").to_owned();
            return;
        }
        let making = self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only && self.page_make().comfy();
        let mut failed = false;
        // Not for the seed alone: the words shown may be the page's, not every page's.
        if words != before.words {
            self.change_prompt(|w, _| {
                // Only what was typed: the rest may be the page's.
                if words.face != before.words.face { w.face.clone_from(&words.face); }
                if words.no_face != before.words.no_face { w.no_face.clone_from(&words.no_face); }
            });
            failed = self.ai_prompt_status.is_some();
        }
        if seed != before.seed {
            crate::ai_loop::set_comfy_seed(seed);
            if let Err(e) = self.settings.save_setting("ai_comfy_seed", &seed.to_string()) {
                self.error(e, Instant::now());
                failed = true;
            }
            self.recipe_changed(None);
        }
        self.comfy_note = crate::i18n::tr(if failed {
            "保存できませんでした。"
        } else if page_has_own {
            "適用しました。表示中のページには専用の設定があります。このページの文も変えるには「割り当て」を押してください。"
        } else if self.book_preset.is_some() {
            "適用しました。文をこの作品のプリセットに残すには、「変更を保存」を押してください。"
        } else if making {
            "適用しました。表示中のページから作り直し、できた動きは自動で保存します。"
        } else {
            "適用しました。「ComfyUI・」の項目で次に作る動きから使います。"
        }).to_owned();
    }

    /// ComfyUI makes the parts another way now (of this quality, or both): the page shown
    /// is made anew, or found again, under its own name.
    fn recipe_changed(&mut self, hq: Option<bool>) {
        let make = self.page_make();
        if make.comfy() && hq.is_none_or(|hq| hq == make.hq() && !make.act()) && self.candidate.is_some() {
            self.last_motion_scene = None;
            self.invalidate("AI recipe");
            self.platform.suspend_capture(); // a still page gives no new frame
            self.next_capture = Instant::now();
        }
    }

    /// Takes a copy of the user's workflow, if it can be used.
    fn pick_workflow(&mut self, hq: bool, path: &Path) {
        let read = std::fs::metadata(path).and_then(|m| if m.len() > 4 << 20 { Err(std::io::Error::other("> 4 MB")) } else { std::fs::read(path) });
        let text = match read {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                self.comfy_note = trf("ファイルを読めません: {}", &[&e]);
                return;
            }
        };
        if let Err(flaw) = crate::comfy::inspect(&text) {
            self.comfy_note = trf("使えないファイルです。前のままにしました。\n{}", &[&flaw.text()]);
            return;
        }
        let standard = crate::comfy::is_standard(&text, hq);
        let data = self.log.parent().unwrap().to_path_buf();
        if let Err(e) = set_workflow(&data, hq, (!standard).then_some(&text)) {
            self.comfy_note = trf("変えられませんでした: {}", &[&e]);
            return;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Err(e) = self.settings.save_setting(workflow_name_key(hq), &name) {
            self.error(e, Instant::now());
        }
        self.comfy_note = if standard {
            crate::i18n::tr("標準と同じ内容なので、標準のワークフローを使います。").to_owned()
        } else {
            trf("このワークフローを使います: {}\nComfyUIで直したときは、もう一度選んでください。", &[&name])
        };
        self.recipe_changed(Some(hq));
    }

    /// What ComfyUI's own settings window shows.
    fn comfy_view(&self) -> crate::comfy_window::View {
        let data = self.log.parent().unwrap();
        let own = [false, true].map(|hq| crate::ai_loop::own_state(data, hq));
        let state = [false, true].map(|hq| match &own[usize::from(hq)] {
            None => crate::i18n::tr("標準のワークフローを使っています。").to_owned(),
            Some(own) => match &own.takes {
                Err(flaw) => flaw.text(),
                Ok(takes) => {
                    let name = self.settings.setting(workflow_name_key(hq)).ok().flatten().unwrap_or_else(|| "workflow.json".to_owned());
                    let name = trf("自分のワークフロー: {}", &[&name]);
                    match workflow_limits(*takes) {
                        Some(limits) => format!("{name}\n{}", crate::i18n::tr(limits)),
                        None => name,
                    }
                }
            },
        });
        let shown = self.ai_shown.as_ref().filter(|s| s.generation == self.generation);
        let making = self.ai_loop.as_ref().filter(|r| r.generation == self.generation && r.job.is_some() && !r.finished).map(|r| r.make);
        let sent = sent_view(shown.map(|s| (s.make, &s.sent[..])), making, self.page_make());
        // Once all the parts are there, and only with a text to start from.
        let editable = making.is_none() && self.ai_rerun != Some(self.generation)
            && shown.is_some_and(|s| s.make.act() && s.sent.iter().any(|(_, text)| text.is_some()));
        let status = [Some(self.comfy_note.as_str()).filter(|n| !n.is_empty()), self.preview_note().filter(|_| sent.is_some())];
        crate::comfy_window::View {
            words: self.ai_prompt_draft.map(|id| crate::ai_prompt::both(data, id).0).unwrap_or_default(),
            seed: crate::ai_loop::comfy_seed().unwrap_or(0),
            own: own.map(|own| own.is_some()),
            state,
            status: status.into_iter().flatten().collect::<Vec<_>>().join("\n"),
            place: self.current_tuning_key(0).unwrap_or_else(|| self.generation.to_string()),
            editable,
            remake: self.rerun_generation().filter(|_| editable),
            keep: self.save_page_generation().filter(|_| sent.is_some()),
            sent,
        }
    }

    /// `draft`: the one being edited, a page's own where it has one.
    fn set_custom_prompt(&mut self, prompt: Option<u64>, draft: Option<u64>) {
        let value = prompt.map_or_else(|| "-".to_owned(), |id| format!("{id:016x}"));
        // With a preset the prompt waits for its 保存.
        if self.book_preset.is_none() {
            if let Err(e) = self.settings.save_setting("ai_prompt_default_v1", &value) {
                self.error(e, Instant::now());
                return;
            }
        }
        let previous = self.ai_prompt_active;
        self.ai_prompt_active = prompt;
        self.ai_prompt_draft = draft;
        self.ai_draft_kept = self.ai_binding_source.and(self.current_tuning_key(0)).map(|key| (key, draft));
        self.ai_prompt_status = None;
        if self.ai_binding_source.is_none() && previous != prompt && self.candidate.is_some() {
            self.last_motion_scene = None;
            self.invalidate("AI prompt settings");
            self.platform.suspend_capture(); // a still page gives no new frame
            self.next_capture = Instant::now();
        }
    }

    fn handle_ai_change(&mut self, change: crate::ai_window::Change) {
        use crate::ai_window::Change;
        let mut prefs = self.prefs();
        let mut profile = self.motion_profile.clone();
        match change {
            Change::Mode(i) => {
                self.ai_save_status = None;
                if i == 0 { self.ai_rerun = None; }
                profile.ai_loop = i != 0;
                // Off keeps what was chosen, for the make-ahead's and the next time.
                if let Some(make) = i.checked_sub(1).and_then(|i| AiMake::ALL.get(i)) {
                    profile.ai_make = *make;
                    self.set_batch_make(*make);
                    // The page open now too, though it has a choice of its own.
                    self.ai_menu_make = self.ai_binding_source.and(self.current_tuning_key(0)).map(|key| (key, *make));
                }
                profile.ai_draft_only = false;
                let shown = self.generation;
                self.handle_profile_change(crate::settings_window::Change::Profile(profile));
                // (Nothing else changed: the menu said so already.)
                if i != 0 && self.generation == shown && self.page_make() != self.motion_profile.ai_make {
                    self.last_motion_scene = None;
                    self.invalidate("AI menu");
                    self.platform.suspend_capture(); // a still page gives no new frame
                    self.next_capture = Instant::now();
                }
            }
            Change::Gentle(on) => {
                profile.ai_gentle = on;
                self.handle_profile_change(crate::settings_window::Change::Profile(profile));
            }
            Change::Few(on) => {
                profile.ai_few = on;
                self.handle_profile_change(crate::settings_window::Change::Profile(profile));
            }
            Change::Blend(percent) => {
                self.ai_tuning.blend = percent;
                crate::window::set_ai_blend(percent);
                self.remember_free_tuning();
            }
            Change::Expression(percent) => {
                self.ai_tuning.expression = percent;
                self.remember_free_tuning();
            }
            Change::ResetTuning => {
                self.ai_tuning = crate::ai_window::Tuning::default();
                crate::window::set_ai_blend(self.ai_tuning.blend);
                self.remember_free_tuning();
            }
            Change::ImportTuning => {
                match crate::ai_preset_file::import_with_prompt(crate::ai_window::owner()) {
                    Some(Ok((value, prompt))) => {
                        if let Some(prompt) = prompt {
                            match crate::ai_prompt::stage_import(self.log.parent().unwrap(), &prompt) {
                                Ok(path) => {
                                    self.ai_prompt_import = Some(path);
                                    self.ai_prompt_status = Some("共有された自由文を編集用に読み込みました。使うには「このPCの自由文: 変換して適用」。");
                                }
                                Err(()) => {
                                    self.platform.notify(crate::i18n::tr("設定ファイルを読み込めませんでした。"));
                                    return;
                                }
                            }
                        }
                        self.ai_tuning = value;
                        crate::window::set_ai_blend(value.blend);
                        self.remember_free_tuning();
                    }
                    Some(Err(())) => self.platform.notify(crate::i18n::tr("設定ファイルを読み込めませんでした。")),
                    None => {}
                }
            }
            Change::ExportTuning => {
                if matches!(crate::ai_preset_file::export(crate::ai_window::owner(), self.ai_tuning), Some(Err(()))) {
                    self.platform.notify(crate::i18n::tr("設定ファイルを書き出せませんでした。"));
                }
            }
            Change::ExportPromptTuning => {
                let text = crate::ai_prompt::editor_text(self.log.parent().unwrap(), self.ai_prompt_import.as_deref());
                match text {
                    Ok(text) if matches!(crate::ai_preset_file::export_with_prompt(crate::ai_window::owner(), self.ai_tuning, &text), Some(Err(()))) =>
                        self.platform.notify(crate::i18n::tr("設定ファイルを書き出せませんでした。")),
                    Ok(_) => {},
                    Err(()) => self.ai_prompt_status = Some("書き出す自由文がありません。「このPCの自由文: 編集」で保存してください。"),
                }
            }
            Change::BindingMode(i) => self.ai_binding_make = i.checked_sub(1).and_then(|i| AiMake::ALL.get(i)).copied(),
            Change::EditPrompt => {
                if self.log.parent().is_none_or(|p| crate::ai_prompt::edit(p, self.ai_prompt_import.as_deref()).is_err()) {
                    self.ai_prompt_status = Some("プロンプトを開けませんでした。");
                }
            }
            Change::ApplyPrompt => {
                if self.ai_prompt_task.is_none() {
                    match crate::ai_prompt::start(self.log.parent().unwrap(), self.ai_prompt_import.as_deref()) {
                        Ok(task) => { self.ai_prompt_task = Some(task); self.ai_prompt_status = None; }
                        Err(message) => self.ai_prompt_status = Some(message),
                    }
                }
            }
            Change::OpenPromptSetup => {
                if crate::ai_prompt::open_setup().is_err() {
                    self.ai_prompt_status = Some("セットアップ案内を開けませんでした。");
                }
            }
            Change::ResetPrompt => { self.ai_prompt_import = None; self.change_prompt(|_, pc| *pc = None); }
            Change::OpenComfy => crate::comfy_window::open(&self.comfy_view()),
            Change::ComfyApply { words, seed } => self.apply_comfy(words, seed),
            Change::ComfyPick(hq, path) => self.pick_workflow(hq, &path),
            Change::ComfyExport(hq, path) => {
                self.comfy_note = match std::fs::write(&path, crate::comfy::standard_workflow(hq)) {
                    Ok(()) => trf("書き出しました: {}\nComfyUIの画面に落とすと開けます。直したら「エクスポート（API）」で保存して、「選ぶ…」で選んでください。", &[&path.file_name().unwrap_or_default().to_string_lossy()]),
                    Err(e) => trf("書き出せませんでした: {}", &[&e]),
                };
            }
            Change::ComfyReset(hq) => {
                let data = self.log.parent().unwrap().to_path_buf();
                self.comfy_note = match set_workflow(&data, hq, None) {
                    Ok(()) => crate::i18n::tr("標準のワークフローに戻しました。").to_owned(),
                    Err(e) => trf("変えられませんでした: {}", &[&e]),
                };
                self.recipe_changed(Some(hq));
            }
            Change::SavePagePreview(generation) => self.start_save_page_preview(generation),
            Change::SaveBinding(generation) | Change::ClearBinding(generation) => {
                if generation == self.generation && self.view.is_some() {
                    if let Some(key) = self.current_tuning_key(0) {
                        self.ai_menu_make = None;
                        let old = (self.ai_bound_expression, self.page_make(), self.effective_prompt().map(|p| p.id), self.ai_saved_preview);
                        let result = if matches!(change, Change::SaveBinding(_)) {
                            self.settings.save_setting(&key, &encode_tuning_binding(&self.ai_tuning, self.ai_binding_make, self.ai_prompt_draft))
                        } else {
                            self.settings.delete_setting(&key)
                        };
                        match result {
                            Ok(()) => {
                                self.ai_draft_kept = None;
                                if let Some(pages) = self.pages_on_screen() {
                                    let value = self.settings.setting(&key).ok().flatten();
                                    self.note_page_choice(&pages, value.as_deref(), false);
                                }
                                self.restore_tuning_binding();
                                if old != (self.ai_bound_expression, self.page_make(), self.effective_prompt().map(|p| p.id), self.ai_saved_preview) {
                                    self.last_motion_scene = None;
                                    self.invalidate("AI page assignment");
                                    self.platform.suspend_capture(); // a still page gives no new frame
                                    self.next_capture = Instant::now();
                                }
                            }
                            Err(error) => self.error(error, Instant::now()),
                        }
                    }
                }
            }
            Change::Fast(on) => {
                profile.ai_fast = on;
                self.handle_profile_change(crate::settings_window::Change::Profile(profile));
            }
            Change::WhileReading(on) => {
                prefs.while_reading = on;
                self.save_pref("ai_batch_while_reading", if on { "1" } else { "0" });
            }
            Change::Folder(f) => {
                self.save_pref("ai_batch_folder", &f);
                prefs.folder = Some(f);
            }
            Change::Depth(d) => {
                prefs.depth = d.min(2);
                self.save_pref("ai_batch_depth", &prefs.depth.to_string());
            }
            Change::Start => {
                let folder = self.batch_folder();
                if self.batch.is_some() || self.batch_pick.is_some() || folder.is_empty() || self.ai_model(self.motion_profile.ai_make).is_err() {
                    return;
                }
                // The suggested folder is remembered once it is used.
                self.save_pref("ai_batch_folder", &folder);
                prefs.folder = Some(folder.clone());
                let (root, depth) = (std::path::PathBuf::from(folder), crate::prebuild_batch::Depth::from_index(prefs.depth));
                let (tx, rx) = std::sync::mpsc::channel();
                let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let stopped = std::sync::Arc::clone(&stop);
                std::thread::spawn(move || {
                    let books = crate::prebuild_batch::scan(&root, depth, &stopped);
                    let _ = tx.send(Some((root, depth, books)));
                });
                self.batch_pick = Some(rx);
                self.batch_scan_stop = Some(stop);
                self.batch_message = crate::i18n::tr("フォルダの本を探しています…").to_owned();
            }
            Change::Rerun(generation) => {
                // Do not let a click queued by the old window state rerun a new page.
                if self.rerun_generation() == Some(generation) && self.ai_model(self.ai_binding_make.unwrap_or(self.page_make())).is_ok() {
                    self.ai_typed = None;
                    self.rerun(generation);
                }
            }
            Change::ComfyRemake(generation, typed) => self.rerun_typed(generation, &typed),
            Change::PauseResume => {
                if let Some(b) = self.batch.as_mut() {
                    b.paused = !b.paused;
                    b.error = None;
                    crate::record(&self.log, if b.paused { "AI一括: 一時停止" } else { "AI一括: 再開" });
                }
            }
            Change::ExportSource(path) => {
                if let Err(e) = self.export.choose_source(&self.settings, path) {
                    self.error(e, Instant::now());
                }
            }
            Change::ExportTo(folder) => self.export.choose_target(folder.map(PathBuf::from)),
            Change::ExportOutput(i) => {
                if let Err(e) = self.export.choose(&self.settings, "export_output", i) {
                    self.error(e, Instant::now());
                }
            }
            Change::ExportQuality(i) => {
                if let Err(e) = self.export.choose(&self.settings, "export_quality", i) {
                    self.error(e, Instant::now());
                }
            }
            Change::ExportLimit(i) => {
                if let Err(e) = self.export.choose(&self.settings, "export_limit", i) {
                    self.error(e, Instant::now());
                }
            }
            Change::ExportMotion(i) => {
                if let Err(e) = self.export.choose(&self.settings, "export_motion", i) {
                    self.error(e, Instant::now());
                }
            }
            Change::ExportStart(redo) => self.start_export(redo),
            Change::ExportStop => self.export.stop(),
            Change::ExportOpen => {
                if let Some(path) = self.export.result().filter(|p| p.exists()) {
                    crate::gif_record::reveal(path);
                }
            }
            Change::Stop => {
                if self.batch_pick.take().is_some() {
                    // Still looking through the folder: the scan ends and nothing starts.
                    if let Some(stop) = self.batch_scan_stop.take() {
                        stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    crate::record(&self.log, "AI一括: 停止（フォルダを探している途中）");
                    self.batch_message = crate::i18n::tr("停止しました。").to_owned();
                }
                if let Some(b) = self.batch.take() {
                    crate::record(&self.log, &format!("AI一括: 停止 画面{}個作成", b.made));
                    self.batch_message = crate::i18n::trf("停止しました（{}画面を作り置き）", &[&b.made]);
                    self.batch_ready.clear();
                    self.batch_sent.clear();
                    self.prebuild = self.prebuild.take().filter(|r| !r.screen.batch);
                }
            }
        }
        self.batch_prefs = Some(prefs);
    }

    /// The model that makes `make`, or the reason it cannot be made, shown in the AI window.
    fn ai_model(&mut self, make: AiMake) -> Result<crate::ai_loop::Model, &'static str> {
        use crate::i18n::tr;
        let data = self.log.parent().unwrap();
        let model = crate::ai_loop::Model::available(data, &mut self.ai_card, make)?;
        if crate::ai_loop::exe(data, make).is_none() {
            return Err(tr("AI生成補完のプログラム（ComiColorMate-AiLoop.exe）が見つかりません。"));
        }
        Ok(model)
    }

    /// The chosen folder, else the one holding the book open in the reader.
    fn batch_folder(&mut self) -> String {
        self.prefs().folder.unwrap_or_else(|| {
            self.pages
                .as_ref()
                .and_then(|p| p.view.first())
                .and_then(|page| crate::prebuild_batch::book_parent(page))
                .map(|f| f.display().to_string())
                .unwrap_or_default()
        })
    }

    fn ai_view(&mut self) -> crate::ai_window::View {
        use crate::i18n::{tr, trf};
        let prefs = self.prefs();
        let export = self.export_view();
        let folder = self.batch_folder();
        let model = self.ai_model(self.motion_profile.ai_make);
        let page_model = self.ai_model(self.page_make());
        let p = &self.motion_profile;
        let mode = if !p.ai_loop || p.ai_draft_only { 0 } else { 1 + p.ai_make.index() };
        let (mut progress, mut status) = (0, self.batch_message.clone());
        if let Some(b) = &self.batch {
            let screens = b.plan.as_ref().map_or(0, |p| p.screens.len());
            let unread = |k: &crate::prebuild_batch::Book| k.pages.len();
            let later: usize = b.books.iter().skip(b.book + 1).map(unread).sum();
            let current = if b.plan.is_some() { screens.saturating_sub(b.screen) } else { b.books.get(b.book).map_or(0, unread) };
            // Read and sent, but not done.
            let out = self.batch_out();
            let left = current + later + out;
            progress = (b.done * 1000 / (b.done + left).max(1)) as u16;
            // Estimate three parts until the first actual screen time is available.
            let per = if b.made > 0 { b.busy.as_secs_f32() / b.made as f32 }
                else { model.map_or(180., |m| 3. * m.part_seconds(b.make.faces(), p.ai_gentle, false) + 11.) };
            let minutes = (left as f32 * per / 60.).ceil() as u32;
            status = if b.plan.is_some() {
                trf("本 {}/{} ・ 画面 {}/{} ・ 残り約{}分（目安）", &[&(b.book + 1), &b.books.len(), &(b.screen.saturating_sub(out) + 1).min(screens), &screens, &minutes])
            } else {
                trf("本 {}/{} を読み込んでいます", &[&(b.book + 1).min(b.books.len()), &b.books.len()])
            };
        }
        let paused = self.batch.as_ref().is_some_and(|b| b.paused);
        let page_ai = self.ai_loop.as_ref().and_then(|r| r.job.as_ref()).is_some_and(|j| j.comes_first());
        // What concerns the page on screen; else each tab says what it does next.
        let page_note = self.preview_note();
        // Off before what is missing: nothing is needed until one is chosen.
        let off = |model: Result<_, &'static str>| match model {
            _ if mode == 0 => Some(tr("AI生成補完はオフです。上のメニューから選ぶと、表示中のページの動きをAIが作ります。")),
            Err(why) => Some(why),
            Ok(_) => None,
        };
        let page_guide = page_note.or(off(page_model)).unwrap_or_else(|| tr("オンです。開いたページの動きをAIが裏で作り、できたら差し替えます。結果は保存され、次からすぐ出ます。"));
        let off = off(model);
        // What ComfyUI lacks for this page's parts comes before the rest.
        let page_job = self.ai_loop.as_ref().filter(|r| r.generation == self.generation && !r.finished).and_then(|r| r.job.as_ref());
        let page_guide = self.ai_loop.as_ref().filter(|r| r.generation == self.generation)
            .and_then(|r| r.job.as_ref()).and_then(|j| j.problem())
            .or_else(|| page_job.filter(|j| page_note.is_none() && j.remote && j.comes_first()).map(|j| trf("ComfyUIで作っています: {}", &[&comfy_state(j)])))
            .unwrap_or_else(|| page_guide.to_owned());
        let guide = if let Some(why) = off {
            why
        } else if self.batch.is_none() && self.batch_pick.is_none() {
            if folder.is_empty() {
                tr("「選ぶ…」で本のあるフォルダを選んで、「開始」を押してください。")
            } else {
                tr("「開始」を押すと、フォルダの本を1画面ずつ作り置きします。作り置きした画面は、開くとすぐ動きます。")
            }
        } else if self.batch.is_none() {
            tr("フォルダの本を探しています…")
        } else if let Some(why) = self.batch.as_ref().filter(|b| b.paused).and_then(|b| b.error.as_deref()) {
            why
        } else if paused {
            tr("一時停止中です。「再開」で続きから作ります。")
        } else if self.view_box.is_none() {
            tr("NeeViewでページを1回表示してください（画面の大きさを覚えます）。")
        } else if !self.prebuild_allowed(true) {
            tr("読書中は待ちます。NeeViewを最小化するか、5分操作しないと作り始めます。読書中も作るときは「読書中も作る」をオンにしてください。")
        } else if page_ai {
            tr("表示中のページのAIが終わるのを待っています。")
        } else if !self.batch_sent.is_empty() {
            tr(SENDING)
        } else if self.prebuild.as_ref().is_some_and(|r| r.screen.batch) {
            tr("AIで作っています。作っている間は、表示中のページの動きが止まります。")
        } else {
            tr("次の画面を準備しています（着色と動きの解析）。")
        };
        // Each screen's own number, in the order they were sent.
        let sending = (!self.batch_sent.is_empty() && guide == tr(SENDING))
            .then(|| trf("ComfyUIで作っています: {}", &[&self.batch_sent.iter().map(|r| comfy_state(&r.job)).collect::<Vec<_>>().join(" ・ ")]));
        let page_comfy = self.page_make().comfy();
        let own_words = self.ai_prompt_draft.is_some_and(|id| crate::ai_prompt::context(self.log.parent().unwrap(), id, self.page_make()).is_some());
        let takes_words = crate::ai_loop::takes_words(self.log.parent().unwrap(), self.page_make());
        crate::ai_window::View {
            ai_ready: model.is_ok(),
            comfy: page_comfy,
            // This PC's text says all by itself; ComfyUI's is added to.
            expression_on: if page_comfy { takes_words } else { !own_words },
            rerun_generation: self.rerun_generation(),
            save_page_generation: self.save_page_generation(),
            mode,
            gentle: p.ai_gentle,
            few: p.ai_few,
            fast: p.ai_fast,
            tuning: self.ai_tuning,
            binding_mode: self.ai_binding_make.map_or(0, |make| 1 + make.index()),
            binding_generation: (self.view.is_some() && self.current_tuning_key(0).is_some())
                .then_some(self.generation),
            page_make: self.ai_bound_make.filter(|make| mode != 0 && *make != p.ai_make).map(AiMake::label),
            binding_label: tr(match self.ai_binding_source {
                Some(0) if self.ai_menu_make.is_some() => "メニューの選択を優先中",
                Some(0) => "ページの設定を適用中",
                Some(1) => "本の設定を適用中",
                _ => "割り当てなし",
            }).to_owned(),
            prompt_busy: self.ai_prompt_task.is_some(),
            prompt_label: tr(self.ai_prompt_status.unwrap_or(if self.ai_prompt_task.is_some() {
                "自由文を変換中…"
            } else if self.ai_binding_source.is_some() && self.prompt_choice() != self.ai_prompt_draft {
                "この画面に使うには再生成または割り当て"
            } else if !takes_words {
                "文と、まばたき・口の動きは、このワークフローでは効きません"
            } else if own_words && page_comfy {
                "ComfyUIに自分の文を送ります"
            } else if own_words {
                "自由文を使用（まばたき・口の動きの調整は無効）"
            } else {
                "標準プロンプトを使用"
            })).to_owned(),
            while_reading: prefs.while_reading,
            folder,
            depth: prefs.depth,
            running: self.batch.is_some() || self.batch_pick.is_some(),
            paused,
            progress,
            status,
            guide: sending.unwrap_or_else(|| guide.to_owned()),
            page_guide,
            no_pack: !p.ai_make.comfy() && crate::ai_loop::Model::installed(self.log.parent().unwrap()).is_none(),
            export,
        }
    }

    /// The folder prebuild, one screen at a time: the book's screens (a thread), the
    /// pages colored ahead, the motion analysed off screen, then the AI parts through
    /// the prebuild queue. Same rule as the read-ahead prebuild (prebuild_allowed).
    fn poll_batch(&mut self) {
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = &self.batch_pick {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                Ok(None) | Err(TryRecvError::Disconnected) => self.batch_pick = None,
                Ok(Some((root, depth, books))) => {
                    self.batch_pick = None;
                    let pages: usize = books.iter().map(|b| b.pages.len()).sum();
                    crate::record(&self.log, &format!("AI一括: 開始 {} サブフォルダ{} 本{}冊 {}ページ", root.display(), depth.label(), books.len(), pages));
                    if books.is_empty() {
                        self.batch_message = crate::i18n::tr("本が見つかりませんでした（jpg・png・webp・avifの入ったフォルダか、zip・cbz）。").to_owned();
                    } else {
                        self.batch_message.clear();
                        self.batch = Some(BatchRun { make: self.motion_profile.ai_make, root, books, book: 0, plan: None, screen: 0, stage: BatchStage::Next, started: Instant::now(), made: 0, done: 0, told: false, paused: false, error: None, busy: Duration::ZERO, screen_started: None, last_done: None });
                    }
                }
            }
        }
        let out = self.batch_out();
        let Some(b) = self.batch.as_mut() else { return };
        if let BatchStage::Plan(rx) = &b.stage {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(plan) => {
                    crate::record(&self.log, &format!("AI一括: 本 {}/{} {} 画面{}", b.book + 1, b.books.len(), plan.name, plan.screens.len()));
                    b.plan = Some(plan);
                    b.screen = 0;
                }
                Err(TryRecvError::Disconnected) => {
                    b.plan = None;
                    b.book += 1;
                }
            }
            b.stage = BatchStage::Next;
        }
        if matches!(b.stage, BatchStage::Next) && b.plan.as_ref().is_none_or(|p| b.screen >= p.screens.len()) {
            // The last book's last screens are still being made.
            if out > 0 && b.book + 1 >= b.books.len() {
                return;
            }
            if b.plan.take().is_some() {
                b.book += 1;
            }
            if b.book >= b.books.len() {
                let minutes = b.started.elapsed().as_secs_f32() / 60.;
                crate::record(&self.log, &format!("AI一括: 完了 {} 画面{}個 {minutes:.0}分", b.root.display(), b.made));
                self.batch_message = crate::i18n::trf("完了しました（{}画面を作り置き・{}分）", &[&b.made, &(minutes.round() as u32)]);
                self.batch = None;
                return;
            }
            // One page at a time, however NeeView pairs them: the parts are filed by page
            // and found on any screen showing that page (ai_loop::place finds the pages).
            let book = b.books[b.book].clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::prebuild_batch::plan(&book, false, true));
            });
            b.stage = BatchStage::Plan(rx);
            return;
        }
        let off = !self.motion_profile.ai_loop || self.motion_profile.ai_draft_only;
        let Some(view) = self.view_box.filter(|_| !off) else {
            if !b.told {
                b.told = true;
                crate::record(&self.log, if off { "AI一括: 待機（AIの設定がオフ）" } else { "AI一括: 待機（画面の大きさがまだわからない：リーダーでページを1回表示してください）" });
            }
            return;
        };
        let held = b.paused;
        let allowed = self.prebuild_allowed(true) && !held;
        let elsewhere = self.batch.as_ref().is_some_and(|b| self.made_elsewhere(b.make));
        if !allowed || self.paused || !batch_reads_on(elsewhere, self.batch_ready.len(), self.batch_sent.len(), self.prebuild.is_some()) {
            return;
        }
        let b = self.batch.as_mut().unwrap();
        let Some(screen) = b.plan.as_ref().and_then(|p| p.screens.get(b.screen)).cloned() else { return };
        let book = b.plan.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        let color_ok = self.color_enabled && self.platform.model() != crate::engine::Model::Sana;
        let model = self.platform.model();
        if let BatchStage::Inspect(rx) = &b.stage {
            let color = match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Ok(c) => c,
                Err(_) => false,
            };
            if let Some(s) = b.plan.as_mut().and_then(|p| p.screens.get_mut(b.screen)) {
                s.color = Some(color);
            }
            b.stage = BatchStage::Next;
            return;
        }
        if matches!(b.stage, BatchStage::Next) && screen.color.is_none() {
            b.screen_started.get_or_insert_with(Instant::now);
            let pages = screen.pages.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::prebuild_batch::inspect(&pages));
            });
            b.stage = BatchStage::Inspect(rx);
            return;
        }
        let color = screen.color.unwrap_or(false);
        let send = match b.stage {
            BatchStage::Next => {
                b.screen_started.get_or_insert_with(Instant::now);
                if color_ok && !color {
                    let device = self.platform.device().key.clone();
                    self.worker.prefetch(screen.pages.iter().map(|page| crate::jobs::Prefetch { page: page.clone(), model, device: device.clone(), book: format!("batch:{book}") }).collect());
                    b.stage = BatchStage::Color(Instant::now());
                    false
                } else {
                    true
                }
            }
            BatchStage::Color(since) => {
                let colored = screen.pages.iter().all(|p| self.worker.colored_page(model, p).is_some());
                colored || (self.worker.idle() && since.elapsed() > Duration::from_secs(1)) || since.elapsed() > Duration::from_secs(60)
            }
            BatchStage::Analyze(since, generation) => generation != self.generation || since.elapsed() > Duration::from_secs(120),
            BatchStage::Plan(_) | BatchStage::Inspect(_) => false,
        };
        if !send || !self.qwen.idle() {
            return;
        }
        // The reader's whole view with the pages centered, as the capture mostly is
        // (2590x1675 with margins): analysed on the pages alone, the same page found
        // other faces and other parts, and none were found on display (NOTES P3b hits).
        let size = view;
        let background = self.motion_screen.map_or([0; 3], |m| m.2);
        self.qwen.ahead(crate::qwen::Ahead {
            generation: self.generation,
            book: format!("batch:{book}"),
            pages: screen.pages.clone(),
            shown: Vec::new(),
            width: size.0,
            height: size.1,
            background,
            illustration: color,
            batch: true,
        });
        b.stage = BatchStage::Analyze(Instant::now(), self.generation);
    }

    /// The folder prebuild's results from the motion worker, taken here as well:
    /// track() takes the worker's events only while it follows a reader. The other
    /// events wait for track() (the oldest dropped past 256).
    fn poll_batch_events(&mut self) {
        while let Ok(event) = self.qwen.events.try_recv() {
            match event {
                crate::qwen::Event::Ahead(screen) if screen.batch => self.batch_analyzed(screen),
                crate::qwen::Event::AheadSkipped(true) => self.batch_skipped(),
                other => {
                    if self.qwen_held.len() >= 256 {
                        self.qwen_held.pop_front();
                    }
                    self.qwen_held.push_back(other);
                }
            }
        }
    }

    /// The folder's screens read, but not done: waiting for their AI or being made.
    fn batch_out(&self) -> usize {
        self.batch_ready.len() + self.batch_sent.len() + usize::from(self.prebuild.as_ref().is_some_and(|r| r.batch.is_some()))
    }

    /// The batch screen's motion is ready: its AI parts go next, and the next one is read.
    fn batch_analyzed(&mut self, screen: crate::qwen::AheadScreen) {
        let Some(b) = self.batch.as_mut() else { return };
        let Some(plan) = &b.plan else { return };
        let current = plan.screens.get(b.screen).is_some_and(|s| s.pages == screen.pages);
        if current && matches!(b.stage, BatchStage::Analyze(..)) {
            let at = BatchAt { book: b.book, screen: b.screen, screens: plan.screens.len(), since: b.screen_started.take().unwrap_or_else(Instant::now) };
            b.screen += 1;
            b.stage = BatchStage::Next;
            self.batch_ready.push_back((screen, at));
        }
    }

    fn batch_skipped(&mut self) {
        if let Some(b) = self.batch.as_mut().filter(|b| matches!(b.stage, BatchStage::Analyze(..))) {
            crate::record(&self.log, &format!("AI一括: 画面{}を飛ばす（見開きの画像か白紙）", b.screen + 1));
            b.screen += 1;
            b.done += 1;
            b.screen_started = None;
            b.stage = BatchStage::Next;
        }
    }

    fn batch_screen_done(&mut self, at: BatchAt) {
        let Some(b) = self.batch.as_mut() else { return };
        b.made += 1;
        b.done += 1;
        let now = Instant::now();
        b.busy += screen_time(at.since, b.last_done.replace(now), now);
        crate::record(&self.log, &format!("AI一括: 画面 {}/{}（本 {}/{}） 経過{:.0}分", at.screen + 1, at.screens, at.book + 1, b.books.len(), b.started.elapsed().as_secs_f32() / 60.));
    }

    /// The closest complete screen is worth generating before analyzing more distant
    /// pages. Only trust the queue when it belongs to the reader's current view.
    fn closest_ai_ahead(&self) -> Option<usize> {
        let pages = self.pages.as_ref()?;
        let view = self.view.as_ref()?;
        if !reader_pages(pages, view, &self.book) {
            return None;
        }
        self.prebuild_queue.iter().position(|entry|
            !entry.batch && is_immediate_ahead(&pages.next, self.motion_span, &entry.pages))
    }

    /// The nearest screen still to come: a page already passed is not made while reading.
    fn next_ai_ahead(&self) -> Option<usize> {
        let (pages, view) = (self.pages.as_ref()?, self.view.as_ref()?);
        if !reader_pages(pages, view, &self.book) {
            return None;
        }
        self.prebuild_queue.iter().enumerate().filter(|(_, s)| !s.batch)
            .filter_map(|(i, s)| Some((pages_to_come(&pages.next, &s.pages)?, i))).min().map(|(_, i)| i)
    }

    /// The folder's make-ahead goes on with what is chosen in the window now.
    fn set_batch_make(&mut self, make: AiMake) {
        let Some(b) = self.batch.as_mut() else { return };
        let moved = b.make.comfy() != make.comfy();
        b.make = make;
        if moved {
            if self.prebuild.as_ref().is_some_and(|r| r.screen.batch) {
                self.put_back_prebuild(true);
            }
            self.put_back_batch();
        }
    }

    /// Stops the running make-ahead; its screen is made again when it may run (its
    /// finished parts are saved). `keep`: false drops a screen of the read-ahead.
    fn put_back_prebuild(&mut self, keep: bool) {
        let Some(run) = self.prebuild.take() else { return };
        if let Some(at) = run.batch {
            self.batch_ready.push_front((run.screen, at));
        } else if keep {
            self.prebuild_queue.push_front(run.screen);
        }
    }

    /// The same for the folder's screens sent to ComfyUI, in their order.
    fn put_back_batch(&mut self) {
        for run in self.batch_sent.drain(..).rev() {
            if let Some(at) = run.batch {
                self.batch_ready.push_front((run.screen, at));
            }
        }
    }

    /// The folder's screens being made in a ComfyUI with a GPU of its own, side by side.
    /// `stop`: why they must go back.
    fn poll_batch_sent(&mut self, stop: Option<&str>) {
        if self.batch_sent.is_empty() {
            return;
        }
        if let Some(why) = stop {
            crate::record(&self.log, &format!("AI作り置き: 中断（{why}） {}画面", self.batch_sent.len()));
            self.put_back_batch();
            return;
        }
        let mut i = 0;
        while i < self.batch_sent.len() {
            let run = &self.batch_sent[i];
            let mut finished = false;
            while let Ok(event) = run.job.events.try_recv() {
                match event {
                    crate::ai_loop::Event::Log(line) => crate::record(&self.log, &line.replacen("AIループ:", "AI作り置き:", 1)),
                    crate::ai_loop::Event::Finished => finished = true,
                    _ => {}
                }
            }
            if !finished {
                i += 1;
                continue;
            }
            if run.job.gpu_failed() {
                let why = run.job.problem().unwrap_or_else(|| crate::i18n::tr("ComfyUIで作れなかったので一時停止しました。ComfyUIの様子を確かめてから「再開」を押してください。").to_owned());
                crate::record(&self.log, "AI作り置き: ComfyUIを使えないため一時停止しました（「再開」で続けます）");
                self.put_back_batch();
                if let Some(b) = self.batch.as_mut() {
                    b.paused = true;
                    b.error = Some(why);
                }
                return;
            }
            let run = self.batch_sent.remove(i);
            let names: Vec<_> = run.screen.pages.iter().map(|p| p.rsplit(['\\', '/']).next().unwrap_or_default().to_owned()).collect();
            crate::record(&self.log, &format!("AI作り置き: 完了 {names:?} 同時に作成中{}画面", self.batch_sent.len()));
            if let Some(at) = run.batch {
                self.batch_screen_done(at);
            }
        }
    }

    /// AI parts for screens read ahead, made off screen while nothing else needs the
    /// GPU: the page on screen and its own AI first, then the read-ahead (colors,
    /// motion), then these, one screen at a time. They are saved by page file and
    /// found when the screen comes up.
    fn poll_ai_prebuild(&mut self) {
        // With no reader to follow (closed or minimized) track() returns before
        // poll_ai_loop, which drops the AI of a page gone from the screen: its job,
        // never finished, held the prebuild back for ever (Second 2026-12-19 13:18).
        if self.ai_loop.as_ref().is_some_and(|r| r.generation != self.generation) {
            crate::record(&self.log, "AIループ: 表示中のページが変わったのでやめます（作り置きを続けます）");
            self.ai_loop = None;
        }
        let page_ai = self.ai_loop.as_ref().is_some_and(|r| r.job.is_some() && !r.finished);
        let off = !self.motion_profile.ai_loop || self.motion_profile.ai_draft_only;
        if off {
            self.prebuild_queue.clear();
        }
        // Only when the page's own AI has parts to make (its saved parts need no GPU).
        let page_wants = self.ai_loop.as_ref().and_then(|r| r.job.as_ref()).is_some_and(|j| j.comes_first());
        // The screen's motion stops while AniSora has the GPU (safety, NOTES 15:40): only
        // while the reader is behind other windows or nobody has touched the PC for a while.
        let running_batch = self.prebuild.as_ref().is_some_and(|r| r.screen.batch);
        let batch_held = self.batch.as_ref().is_some_and(|b| b.paused);
        let stop_batch = if off {
            Some("設定がオフ")
        } else if page_wants {
            Some("表示中のページを優先")
        } else if batch_held {
            Some("一時停止")
        } else if self.comfy_shares_gpu {
            Some("ComfyUIがこのPCのGPUを使う設定になった")
        } else {
            (!self.prebuild_allowed(true)).then_some("読書に戻った")
        };
        self.poll_batch_sent(stop_batch);
        let elsewhere = self.prebuild.as_ref().is_some_and(|r| r.job.remote) && !self.comfy_shares_gpu;
        let allowed = self.prebuild_allowed(running_batch) || elsewhere && !running_batch;
        if self.prebuild.is_some() && (page_wants || off || !allowed || (running_batch && batch_held)) {
            let why = if off { "設定がオフ" } else if page_wants { "表示中のページを優先" } else if running_batch && batch_held { "一時停止" } else { "読書に戻った" };
            crate::record(&self.log, &format!("AI作り置き: 中断（{why}）"));
            self.put_back_prebuild(!off);
            return;
        }
        let gpu_free = self.worker.idle() && self.qwen.idle();
        if let Some(run) = &mut self.prebuild {
            run.job.set_gpu_free(gpu_free);
            if run.lending.is_none() && run.job.wants_gpu() && gpu_free && !crate::gpu::lent() && crate::rife::release_gpu() {
                crate::record(&self.log, &format!("AI作り置き: 着色と動き解析のモデルをGPUから外して{}に渡します", run.job.model.name()));
                // The GPU motion's pictures leave the VRAM first (the AI tool counts what is free).
                self.platform.release_gpu_motion();
                record_gpu_motion_notes(&mut self.platform, &self.log);
                run.lending = Some((crate::gpu::lend(), self.worker.release_gpu(), self.qwen.release_gpu()));
            }
            let done = |r: &std::sync::mpsc::Receiver<()>| !matches!(r.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
            if run.lending.as_ref().is_some_and(|(_, a, b)| done(a) && done(b)) {
                let (lease, _, _) = run.lending.take().unwrap();
                run.job.grant(lease);
            }
            let mut finished = false;
            while let Ok(event) = run.job.events.try_recv() {
                match event {
                    crate::ai_loop::Event::Log(line) => crate::record(&self.log, &line.replacen("AIループ:", "AI作り置き:", 1)),
                    crate::ai_loop::Event::Finished => finished = true,
                    crate::ai_loop::Event::Saveable(_) => {},
                    _ => {}
                }
            }
            if finished && run.job.gpu_failed() {
                // No more starts after a GPU error: the read-ahead queue goes and the folder
                // prebuild pauses on this screen (its finished parts are saved).
                let (cause, why) = if run.job.remote {
                    ("ComfyUIを使えない", run.job.problem().unwrap_or_else(|| crate::i18n::tr("ComfyUIで作れなかったので一時停止しました。ComfyUIの様子を確かめてから「再開」を押してください。").to_owned()))
                } else {
                    ("GPUエラーの", run.job.problem().unwrap_or_else(|| crate::i18n::tr("GPUでエラーが出たので一時停止しました。PCの様子を確かめてから「再開」を押してください。").to_owned()))
                };
                crate::record(&self.log, &format!("AI作り置き: {cause}ため一時停止しました（「再開」で続けます）"));
                let run = self.prebuild.take().unwrap();
                self.prebuild_queue.clear();
                if let Some(at) = run.batch {
                    self.batch_ready.push_front((run.screen, at));
                    if let Some(b) = self.batch.as_mut() {
                        b.paused = true;
                        b.error = Some(why);
                    }
                }
            } else if finished {
                let names: Vec<_> = run.screen.pages.iter().map(|p| p.rsplit(['\\', '/']).next().unwrap_or_default().to_owned()).collect();
                crate::record(&self.log, &format!("AI作り置き: 完了 {names:?} 残り{}画面", self.prebuild_queue.len()));
                let run = self.prebuild.take().unwrap();
                let screen = run.screen;
                if let Some(at) = run.batch {
                    self.batch_screen_done(at);
                } else if self.ai_ahead.as_ref().is_none_or(|a| a.pages == screen.pages && a.planned != Some(a.parts.len()))
                    && self.ai_ahead_wait.as_ref().is_none_or(|(s, _)| s.pages == screen.pages)
                {
                    // The next screen's parts are saved now: made ready to show.
                    self.ai_ahead = None;
                    self.ai_ahead_wait = Some((screen, Instant::now()));
                }
            }
            return;
        }
        const QUIET: Duration = Duration::from_secs(2);
        let alone = self.prebuild_allowed(false);
        let elsewhere = self.made_elsewhere(self.motion_profile.ai_make);
        let while_reading = if !alone && elsewhere { self.next_ai_ahead() } else { None };
        let reader_ok = !self.prebuild_queue.is_empty() && (alone || while_reading.is_some());
        let first_screen = reader_ok.then(|| self.closest_ai_ahead()).flatten();
        let batch_elsewhere = self.batch.as_ref().is_some_and(|b| self.made_elsewhere(b.make));
        let batch_ok = !self.batch_ready.is_empty() && !batch_held && self.prebuild_allowed(true)
            && self.batch_sent.len() < if batch_elsewhere { BATCH_SENT } else { 1 };
        if page_ai
            || !(reader_ok || batch_ok)
            || self.paused
            // The reader's read-ahead drains only while a reader is followed (feed_prefetch):
            // with NeeView closed or minimized it waited there for ever (Second 2026-12-19 13:25).
            || (first_screen.is_none() && self.view.is_some()
                && (!self.prefetch_queue.is_empty() || !self.motion_queue.is_empty()))
            || !(gpu_free || reader_ok && elsewhere || batch_ok && batch_elsewhere)
            || self.page_changed.elapsed() < QUIET
        {
            return;
        }
        // The reader's next screen does not wait behind the folder's.
        if reader_ok && !self.batch_sent.is_empty() {
            crate::record(&self.log, &format!("AI作り置き: 中断（次に読む画面を優先） {}画面", self.batch_sent.len()));
            self.put_back_batch();
        }
        let Some((screen, at)) = (if let Some(slot) = first_screen.or(while_reading) {
            self.prebuild_queue.remove(slot).map(|s| (s, None))
        } else if reader_ok {
            self.prebuild_queue.pop_front().map(|s| (s, None))
        } else {
            self.batch_ready.pop_front().map(|(s, at)| (s, Some(at)))
        }) else { return };
        let names: Vec<_> = screen.pages.iter().map(|p| p.rsplit(['\\', '/']).next().unwrap_or_default().to_owned()).collect();
        // A page's own choice holds here too: it says where its picture may go.
        let bindings = self.files_bindings(&screen.pages);
        let own = bindings.iter().find_map(|(_, make, _, _)| *make);
        let make = own.unwrap_or(match &self.batch {
            Some(b) if screen.batch => b.make,
            _ => self.motion_profile.ai_make,
        });
        if while_reading.is_some() && !self.made_elsewhere(make) {
            crate::record(&self.log, &format!("AI作り置き: 飛ばす {names:?}（このPCで作るページは、読書中は先に作りません）"));
            return;
        }
        let model = match self.ai_model(make) {
            Ok(model) => model,
            Err(why) if own.is_some() => {
                crate::record(&self.log, &format!("AI作り置き: 飛ばす {names:?}（{why}）"));
                if let Some(at) = at {
                    self.batch_screen_done(at);
                }
                return;
            }
            Err(why) => {
                self.prebuild_queue.clear();
                // The folder prebuild would wait on its screen for ever: it ends, saying why.
                // The read-ahead's may be for another place: the folder goes on.
                if let Some(b) = self.batch.take_if(|_| screen.batch) {
                    crate::record(&self.log, &format!("AI一括: 停止（{why}） 画面{}個作成", b.made));
                    self.batch_message = why.to_owned();
                    self.batch_ready.clear();
                    self.batch_sent.clear();
                }
                return;
            }
        };
        // A page of the folder with a place of its own on this PC: alone, once the GPU is free.
        let sent = at.is_some() && self.made_elsewhere(make);
        if let Some(at) = at.filter(|_| !sent && (!gpu_free || !self.batch_sent.is_empty())) {
            self.batch_ready.push_front((screen, at));
            return;
        }
        let data = self.log.parent().unwrap().to_path_buf();
        let Some(exe) = crate::ai_loop::exe(&data, make) else {
            if let Some(at) = at {
                self.batch_ready.push_front((screen, at));
            }
            return;
        };
        // Colored on screen: the pages colored ahead; uncolored: drawn gray like the capture.
        let color_ok = self.color_enabled && self.platform.model() != crate::engine::Model::Sana;
        let colored = if color_ok && screen.batch {
            // A page the colorizer left (a color page) is drawn as it is.
            Some(screen.pages.iter().map(|p| self.worker.colored_page(self.platform.model(), p)).collect())
        } else if color_ok {
            match self.worker.colored_pages(self.platform.model(), &screen.pages) {
                Some(c) => Some(c),
                None => {
                    crate::record(&self.log, &format!("AI作り置き: 飛ばす {names:?}（先読みの色がない）"));
                    self.prebuild_skipped = Some(Instant::now());
                    return;
                }
            }
        } else {
            None
        };
        let panels: Vec<_> = screen.cues.iter().filter(|c| c.effect.scene.is_some()).map(|c| c.panel).collect();
        if panels.is_empty() {
            if let Some(at) = at {
                crate::record(&self.log, &format!("AI作り置き: 動く人物なし {names:?}"));
                self.batch_screen_done(at);
            }
            return;
        }
        let whole = whole_cues(&screen.cues, &screen.places, screen.illustration, screen.width, screen.height);
        if first_screen.is_some() {
            crate::record(&self.log, &format!("AI先読み: 次の1画面を優先 {names:?}（遠方の着色{}・解析{}を保留）", self.prefetch_queue.len(), self.motion_queue.len()));
        }
        crate::record(&self.log, &format!("AI作り置き: 開始 {names:?}{} {} 残り{}画面", if whole.contains(&true) { " 1枚絵まるごと" } else { "" }, make.label(), self.prebuild_queue.len()));
        let fast17 = self.motion_profile.ai_fast17 && model.supports_fast17(&data);
        // As the page will be read: its own values and text, else those of every page (a
        // folder's books have nothing of the open book's preset).
        let (expression, prompt) = match bindings.first() {
            Some((tuning, _, prompt, _)) => (tuning.expression, *prompt),
            None if screen.batch => {
                let g = self.globals();
                (g.tuning.expression, g.prompt)
            }
            None => (self.ai_tuning_free.expression, self.ai_prompt_active),
        };
        let prompt = prompt.and_then(|id| crate::ai_prompt::context(&data, id, make));
        let job = crate::ai_loop::prebuild(
            data,
            model,
            exe,
            model.gpu_duty(self.motion_profile.ai_gentle),
            crate::ai_loop::Prebuild {
                screen: crate::ai_loop::ScreenFiles { fast17, files: screen.pages.clone(), width: screen.width, height: screen.height, view: (screen.width, 0), background: screen.background, check: None, capture: None },
                cues: screen.cues.clone(),
                whole,
                make,
                expression,
                colored,
            },
            prompt,
        );
        let run = PrebuildRun { job, screen, batch: at, lending: None };
        if sent {
            self.batch_sent.push(run);
        } else {
            self.prebuild = Some(run);
        }
    }

    fn load_motion_profile(&mut self, force: bool) {
        use crate::settings::{MotionProfile, GLOBAL_KEY};
        let key = self.book_profile_key();
        let tag = key.clone().unwrap_or_default();
        if !force && self.profile_loaded_for.as_deref() == Some(tag.as_str()) {
            return;
        }
        self.profile_loaded_for = Some(tag);
        match self.book_preset_in_use() {
            Some((id, preset)) => {
                self.apply_preset_choices(&preset);
                let profile = preset.profile;
                self.book_preset = Some((id, preset));
                self.apply_motion_profile(profile, force);
            }
            None => {
                self.book_preset = None;
                if let Some(g) = self.preset_globals.take() {
                    self.set_choices(g);
                }
                let profile = self.settings.setting(GLOBAL_KEY).ok().flatten().and_then(|v| MotionProfile::decode(&v));
                self.apply_motion_profile(profile.unwrap_or(self.motion_profile), force);
            }
        }
    }

    /// All presets by id.
    fn preset_list(&mut self) -> Vec<(u32, crate::settings::Preset)> {
        use crate::settings::{Preset, PRESET_PREFIX};
        if self.presets.is_none() {
            let names = self.settings.setting_names(PRESET_PREFIX).unwrap_or_default();
            let mut list: Vec<_> = names
                .into_iter()
                .filter_map(|k| {
                    let id = k.strip_prefix(PRESET_PREFIX)?.parse::<u32>().ok()?;
                    Some((id, Preset::decode(&self.settings.setting(&k).ok().flatten()?)?))
                })
                .collect();
            list.sort_by_key(|(id, _)| *id);
            self.presets = Some(list);
        }
        self.presets.clone().unwrap_or_default()
    }

    /// Saves a preset (a new id when None) and returns its id.
    fn save_preset(&mut self, id: Option<u32>, preset: &crate::settings::Preset) -> Option<u32> {
        let id = id.unwrap_or_else(|| self.new_preset_id());
        self.presets = None;
        self.profile_books = None;
        match self.settings.save_setting(&crate::settings::preset_key(id), &preset.encode()) {
            Ok(()) => Some(id),
            Err(e) => {
                self.error(e, Instant::now());
                None
            }
        }
    }

    /// Above every preset and every book's choice: a book can still name a deleted
    /// preset, and must not get a new one that took its number.
    fn new_preset_id(&mut self) -> u32 {
        let presets: Vec<u32> = self.preset_list().iter().map(|(id, _)| *id).collect();
        let named: Vec<u32> = self.settings.setting_names(crate::settings::BOOK_PRESET_PREFIX).unwrap_or_default()
            .iter()
            .filter_map(|k| self.settings.setting(k).ok().flatten()?.parse().ok())
            .collect();
        next_preset_id(&presets, &named)
    }

    /// The open book uses preset `id` (None: the global settings, kept as "-").
    fn assign_preset(&mut self, id: Option<u32>) -> bool {
        let Some(key) = self.profiles.key().and_then(crate::settings::book_preset_key) else { return false };
        self.profile_books = None;
        match self.settings.save_setting(&key, &id.map_or_else(|| "-".to_owned(), |id| id.to_string())) {
            Ok(()) => true,
            Err(e) => {
                self.error(e, Instant::now());
                false
            }
        }
    }

    /// The open book's preset. A book that had motion settings of its own
    /// (before presets) gets them as a preset named after it, once.
    fn book_preset_in_use(&mut self) -> Option<(u32, crate::settings::Preset)> {
        use crate::settings::{MotionProfile, Preset};
        let reading = self.profiles.key()?.to_owned();
        let key = crate::settings::book_preset_key(&reading)?;
        if let Some(value) = self.settings.setting(&key).ok().flatten() {
            let id = value.parse::<u32>().ok()?;
            return self.preset_list().into_iter().find(|(i, _)| *i == id);
        }
        let own_key = crate::settings::book_key(&reading)?;
        let profile = self.settings.setting(&own_key).ok().flatten().and_then(|v| MotionProfile::decode(&v))?;
        let g = self.globals();
        let preset = Preset { name: crate::settings::book_label(&own_key), profile, blend: g.tuning.blend,
            expression: g.tuning.expression, prompt: g.prompt, model: None, strength: None };
        let id = self.save_preset(None, &preset)?;
        crate::record(&self.log, &format!("作品の設定をプリセットに移しました: {}", preset.name));
        self.assign_preset(Some(id)).then_some((id, preset))
    }

    /// A book given AI values with 「この本」 (before presets) gets them, with
    /// the motion in effect, as a preset named after it, once.
    fn migrate_book_binding(&mut self) {
        if self.book_preset.is_some() {
            return;
        }
        let Some(binding) = self.current_tuning_key(1) else { return };
        let Some((tuning, make, prompt, _)) = self.settings.setting(&binding).ok().flatten().as_deref().and_then(decode_tuning_binding) else { return };
        let Some(reading) = self.profiles.key().map(str::to_owned) else { return };
        let Some(key) = crate::settings::book_preset_key(&reading) else { return };
        if !matches!(self.settings.setting(&key), Ok(None)) {
            return; // A preset or the global settings were chosen for it.
        }
        let mut profile = self.motion_profile;
        profile.ai_make = make.unwrap_or(profile.ai_make);
        let preset = crate::settings::Preset { name: crate::settings::book_label(&reading), profile, blend: tuning.blend,
            expression: tuning.expression, prompt, model: None, strength: None };
        let Some(id) = self.save_preset(None, &preset) else { return };
        if self.assign_preset(Some(id)) {
            crate::record(&self.log, &format!("本のAI設定をプリセットに移しました: {}", preset.name));
            self.apply_preset_choices(&preset);
            self.book_preset = Some((id, preset));
            self.apply_motion_profile(profile, false);
        }
    }

    /// The global AI and coloring choices (also while a preset is in effect).
    fn globals(&self) -> PresetGlobals {
        self.preset_globals.unwrap_or(PresetGlobals { tuning: self.ai_tuning_free, prompt: self.ai_prompt_active,
            model: self.platform.model(), strength: self.platform.strength() })
    }

    /// What 保存 would write for the open book's preset.
    fn current_preset(&self, name: String) -> crate::settings::Preset {
        crate::settings::Preset { name, profile: self.motion_profile, blend: self.ai_tuning_free.blend,
            expression: self.ai_tuning_free.expression, prompt: self.ai_prompt_active,
            model: Some(self.platform.model().setting_id().to_owned()), strength: Some(self.platform.strength()) }
    }

    /// The same for a preset already saved: a coloring model or strength it leaves to the
    /// global settings stays so unless changed, and so does a model this PC does not have.
    fn preset_now(&self, saved: &crate::settings::Preset) -> crate::settings::Preset {
        let mut now = self.current_preset(saved.name.clone());
        let g = self.globals();
        let here = saved.model.as_deref().is_some_and(|id| {
            crate::engine::Model::ALL.into_iter().any(|m| m.setting_id() == id && self.platform.model_available(m))
        });
        if !here && self.platform.model() == g.model {
            now.model = saved.model.clone();
        }
        if saved.strength.is_none() && self.platform.strength() == g.strength {
            now.strength = None;
        }
        now
    }

    fn preset_changed(&self) -> bool {
        self.book_preset.as_ref().is_some_and(|(_, saved)| self.preset_now(saved) != *saved)
    }

    /// A preset's AI and coloring choices in effect (the global ones are kept to put back).
    fn apply_preset_choices(&mut self, preset: &crate::settings::Preset) {
        let g = self.globals();
        self.preset_globals = Some(g);
        let model = preset.model.as_deref().and_then(|id| {
            crate::engine::Model::ALL.into_iter().find(|m| m.setting_id() == id && self.platform.model_available(*m))
        });
        self.set_choices(PresetGlobals {
            tuning: crate::ai_window::Tuning { blend: preset.blend, expression: preset.expression },
            prompt: preset.prompt,
            model: model.unwrap_or(g.model),
            strength: preset.strength.filter(|s| STRENGTHS.contains(s)).unwrap_or(g.strength),
        });
    }

    fn set_choices(&mut self, c: PresetGlobals) {
        let free = self.ai_binding_source.is_none();
        let ai_changed = free && (self.ai_prompt_active != c.prompt || self.ai_bound_expression != c.tuning.expression);
        self.ai_tuning_free = c.tuning;
        self.ai_prompt_active = c.prompt;
        if free {
            self.ai_tuning = c.tuning;
            self.ai_bound_expression = c.tuning.expression;
            self.ai_prompt_draft = c.prompt;
            crate::window::set_ai_blend(c.tuning.blend);
        }
        let mut redo = ai_changed && self.candidate.is_some();
        if c.model != self.platform.model() {
            self.platform.select_model(c.model);
            crate::record(&self.log, &format!("着色モデルを選択: {}", c.model.name()));
            redo = true;
        }
        if c.strength != self.platform.strength() {
            self.platform.set_strength(c.strength);
            redo = true;
        }
        if redo {
            self.last_motion_scene = None;
            self.invalidate("preset");
            self.platform.suspend_capture();
            self.next_capture = Instant::now();
        }
    }
    fn apply_motion_profile(&mut self, profile: crate::settings::MotionProfile, force: bool) {
        let previous = self.motion_profile;
        self.motion_profile = profile;
        let data = self.log.parent().unwrap().to_path_buf();
        let was_on = self.platform.motion_enabled();
        apply_profile_to(&mut self.platform, &self.qwen, &profile, crate::lite::installed(&data));
        if !force && previous == profile {
            return;
        }
        let analysis = previous.lite != profile.lite || previous.auto_engine != profile.auto_engine
            || previous.bob_options() != profile.bob_options()
            || previous.lite_options() != profile.lite_options();
        crate::record(&self.log, &format!("動きの設定 {}", profile.encode()));
        if previous.ai_few != profile.ai_few {
            // Made ready for the next page with the other choice.
            self.ai_ahead = None;
            self.ai_ahead_wait = None;
        }
        if previous.ai_make.comfy() != profile.ai_make.comfy() {
            self.place_changed();
        }
        if analysis || was_on != self.platform.motion_enabled() || previous.speed != profile.speed
            || previous.ai_fast17 != profile.ai_fast17 || previous.ai_few != profile.ai_few
            || previous.ai_loop != profile.ai_loop || previous.ai_draft_only != profile.ai_draft_only
            || previous.ai_make != profile.ai_make
            || previous.mode_sizes != profile.mode_sizes || previous.size != profile.size
        {
            self.last_motion_scene = None;
            if self.platform.motion_enabled() || was_on {
                self.invalidate("motion settings");
                // A still page sends no new frame by itself (the AI mode
                // switched in the settings window waited for the reader to repaint).
                self.platform.suspend_capture();
                self.next_capture = Instant::now();
            }
        }
    }
    fn save_motion_profile(&mut self, key: &str, profile: &crate::settings::MotionProfile) -> bool {
        match self.settings.save_setting(key, &profile.encode()) {
            Ok(()) => true,
            Err(e) => {
                self.error(e, Instant::now());
                false
            }
        }
    }
    fn handle_profile_change(&mut self, change: crate::settings_window::Change) {
        use crate::settings::GLOBAL_KEY;
        use crate::settings_window::Change;
        let book = self.profiles.key().and_then(crate::settings::book_preset_key);
        match change {
            Change::Language(i) => self.set_language(i),
            Change::ComfySharesGpu(on) => {
                self.comfy_shares_gpu = on;
                crate::ai_loop::set_comfy_shares_gpu(on);
                if let Err(e) = self.settings.save_setting("ai_comfy_this_gpu", if on { "1" } else { "0" }) {
                    self.error(e, Instant::now());
                }
            }
            Change::ComfyAddress(text) => {
                self.save_comfy_address(&text);
            }
            Change::ComfyCheck(text) => {
                if self.save_comfy_address(&text) {
                    let address = crate::comfy::connect_address(&self.comfy_address);
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::comfy::check(&address));
                    });
                    self.comfy_check = Some(rx);
                    self.comfy_status = crate::i18n::tr("確かめています…").into();
                }
            }
            Change::Welcome(choice) => self.welcomed(choice),
            Change::Theme(i) => {
                let Some(value) = crate::look::THEMES.get(i) else { return };
                if let Err(e) = self.settings.save_setting("ui_theme", value) {
                    self.error(e, Instant::now());
                }
                crate::look::set_theme(i);
                crate::settings_window::recolor();
            }
            Change::Position(x, y) => {
                if let Err(e) = self.settings.save_setting("settings_window_pos", &format!("{x},{y}")) {
                    self.error(e, Instant::now());
                }
            }
            Change::Height(h) => {
                if let Err(e) = self.settings.save_setting("settings_window_h", &h.to_string()) {
                    self.error(e, Instant::now());
                }
            }
            Change::Tab(tab) => {
                if let Err(e) = self.settings.save_setting("settings_window_tab", &tab.to_string()) {
                    self.error(e, Instant::now());
                }
            }
            Change::Profile(profile) => {
                let (a, b) = (self.motion_profile.lite_options(), profile.lite_options());
                if (a.face_score, a.body_score, a.face_in_body, a.head_up, a.auto_score) != (b.face_score, b.body_score, b.face_in_body, b.head_up, b.auto_score) {
                    // A detection slider moved: show where people are found, then fade.
                    self.judge_asked = Some(Instant::now());
                    self.judge_shown = None;
                }
                // With a preset the values wait for its 保存.
                if self.book_preset.is_some() || self.save_motion_profile(GLOBAL_KEY, &profile) {
                    self.apply_motion_profile(profile, false);
                }
            }
            Change::UsePreset(id) => {
                if self.assign_preset(id) {
                    self.load_motion_profile(true);
                }
            }
            Change::SavePreset => {
                if let Some((id, saved)) = self.book_preset.clone() {
                    let preset = self.preset_now(&saved);
                    if self.save_preset(Some(id), &preset).is_some() {
                        self.book_preset = Some((id, preset));
                    }
                }
            }
            Change::RevertPreset => self.load_motion_profile(true),
            Change::NewPreset(name) => {
                let preset = self.current_preset(name);
                // The open book uses it at once; its values are the ones in effect.
                if let Some(id) = self.save_preset(None, &preset) {
                    if self.assign_preset(Some(id)) {
                        self.load_motion_profile(true);
                    }
                }
            }
            Change::RenamePreset(name) => {
                if let Some((id, mut saved)) = self.book_preset.clone() {
                    saved.name = name;
                    if self.save_preset(Some(id), &saved).is_some() {
                        self.book_preset = Some((id, saved));
                    }
                }
            }
            Change::FastPack(on) => {
                let data = self.log.parent().unwrap().to_path_buf();
                self.fast_error = None;
                if on {
                    if self.fast_task.is_none() {
                        crate::record(&self.log, "AI生成の高速版を作り始めました");
                        self.fast_task = Some(crate::fast_pack::start(&data));
                    }
                } else {
                    match crate::fast_pack::undo(&data) {
                        Ok(()) => crate::record(&self.log, "AI生成の高速版を外しました"),
                        Err(e) => {
                            crate::record(&self.log, &format!("AI生成の高速版を外せませんでした: {e}"));
                            self.platform.notify(tr("AI生成が動いている間は元に戻せません。少し待ってからもう一度押してください。"));
                        }
                    }
                }
            }
            Change::DeletePreset => {
                if let Some((id, _)) = self.book_preset {
                    if let Err(e) = self.settings.delete_setting(&crate::settings::preset_key(id)) {
                        self.error(e, Instant::now());
                    }
                    self.presets = None;
                    self.profile_books = None;
                    self.load_motion_profile(true);
                }
            }
            Change::PickColors(on) => self.pick_colors(on),
            Change::RecordGif => self.start_gif(Take::Gif, false),
            Change::RecordWebp => self.start_gif(Take::Webp, false),
            Change::RecordMp4(i) => {
                if let Some(&seconds) = crate::gif_record::MP4_SECONDS.get(i) {
                    self.start_gif(Take::Mp4(seconds), false);
                }
            }
            Change::Mp4Length(i) => {
                let Some(seconds) = crate::gif_record::MP4_SECONDS.get(i) else { return };
                if let Err(e) = self.settings.save_setting("mp4_seconds", &seconds.to_string()) {
                    self.error(e, Instant::now());
                }
            }
            Change::RevealWanPack => {
                let dir = self.log.parent().unwrap().join(crate::ai_loop::Model::Wan13B.directory());
                if dir.is_dir() {
                    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
                }
            }
            Change::RevealGif => match &self.gif_path {
                Some(path) if path.exists() => crate::gif_record::reveal(path),
                _ => {
                    let dir = crate::gif_record::folder();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
                }
            },
            Change::PrefetchPages(i) => {
                let Some(&n) = PREFETCH_PAGES.get(i) else { return };
                if let Err(e) = self.settings.save_setting("prefetch_pages", &n.to_string()) {
                    self.error(e, Instant::now());
                }
                crate::record(&self.log, &format!("先読みページ数 {n}"));
                self.prefetch_pages = n;
                self.prefetch_queue.truncate(n);
                self.motion_queue.retain(|screen| screen.iter().all(|p| {
                    self.pages.as_ref().is_some_and(|pages| pages.next.iter().take(n).any(|q| q == p))
                }));
            }
            Change::OpenLog => {
                let _ = std::process::Command::new("notepad.exe").arg(&self.log).spawn();
            }
            Change::DeleteBook(key) => {
                // "-": the global settings, so an older per-book setting is not moved in again.
                if let Err(e) = self.settings.save_setting(&key, "-") {
                    self.error(e, Instant::now());
                }
                self.profile_books = None;
                if book.as_deref() == Some(key.as_str()) {
                    self.load_motion_profile(true);
                }
            }
            _ => {}
        }
    }
    /// From the settings window or the tray: saved, and the window and the
    /// tray come back in the new language.
    fn set_language(&mut self, i: usize) {
        let Some(value) = crate::i18n::SETTINGS.get(i) else { return };
        if let Err(e) = self.settings.save_setting("ui_language", value) {
            self.error(e, Instant::now());
        }
        self.language = i;
        crate::i18n::set(crate::i18n::choose(Some(value)));
        self.platform.set_language(i);
        crate::welcome::reopen(i);
        crate::comfy_window::reopen(&self.comfy_view());
        if crate::settings_window::hwnd() != 0 {
            crate::settings_window::close();
            let view = self.settings_view();
            crate::settings_window::open(view);
            self.settings_view_at = Instant::now();
            self.ai_pages_opened();
        }
    }
    fn settings_view(&mut self) -> crate::settings_window::View {
        use crate::engine::Model;
        let now = Instant::now();
        let data = self.log.parent().unwrap().to_path_buf();
        let presets = self.preset_list();
        if let Some(Ok(result)) = self.fast_task.as_ref().map(|t| t.done.try_recv()) {
            self.fast_task = None;
            crate::record(&self.log, &match &result {
                Ok(()) => "AI生成の高速版を作りました".to_owned(),
                Err(e) => format!("AI生成の高速版を作れませんでした: {e}"),
            });
            self.fast_error = result.err();
        }
        let fast = match (&self.fast_task, &self.fast_error) {
            (Some(t), _) => crate::fast_pack::Status::Making(t.progress.load(std::sync::atomic::Ordering::Relaxed)),
            (None, Some(e)) => crate::fast_pack::Status::Failed(e.clone()),
            _ => crate::fast_pack::status(&data),
        };
        if self.profile_books.is_none() {
            let names = self.settings.setting_names(crate::settings::BOOK_PRESET_PREFIX).unwrap_or_default();
            self.profile_books = Some(
                names
                    .into_iter()
                    .filter_map(|k| {
                        let id = self.settings.setting(&k).ok().flatten()?.parse::<u32>().ok()?;
                        let (_, p) = presets.iter().find(|(i, _)| *i == id)?;
                        let label = format!("{} → {}", crate::settings::book_label(&k), p.name);
                        Some((k, label))
                    })
                    .collect(),
            );
        }
        if now.duration_since(self.cache_bytes.1) > Duration::from_secs(3) {
            let size = |name: &str| std::fs::metadata(data.join(name)).map_or(0, |m| m.len());
            self.cache_bytes = (size("ComiColorMate.sqlite3") + size("ComiColorMate.sqlite3-wal"), now);
        }
        let book = self.book_profile_key().map(|k| crate::settings::book_label(&k));
        let modes = self.modes();
        let skip = self.profiles.skip();
        let lite = self.platform.motion_lite();
        let on = |b: bool| tr(if b { "オン" } else { "オフ" });
        let mut summary = trf(
            "いま: 着色{}・アニメ{}",
            &[&on(modes.color), &tr(if modes.motion { if lite { "オン（軽量）" } else { "オン（高品質）" } } else { "オフ" })],
        );
        if book.is_some() && (skip.color || skip.motion) {
            summary += tr("・この作品は例外あり");
        }
        crate::settings_window::View {
            book,
            presets: presets.into_iter().map(|(id, p)| (id, p.name)).collect(),
            preset: self.book_preset.as_ref().map(|(id, _)| *id),
            preset_changed: self.preset_changed(),
            skip_color: skip.color,
            skip_motion: skip.motion,
            summary,
            engine_lite: lite,
            books: self.profile_books.clone().unwrap_or_default(),
            profile: self.motion_profile,
            lite_ready: crate::lite::installed(&data),
            gpu_ready: self.platform.has_motion_pack(),
            ai_model: crate::ai_loop::Model::installed(&data),
            models: Model::ALL
                .iter()
                .map(|m| (m.name().to_owned(), self.platform.model_available(*m)))
                .collect(),
            model: Model::ALL.iter().position(|m| *m == self.platform.model()).unwrap_or(0),
            strengths: STRENGTHS.to_vec(),
            strength: STRENGTHS.iter().position(|s| *s == self.platform.strength()).unwrap_or(0),
            devices: self.platform.devices().iter().map(|d| d.name.clone()).collect(),
            device: self.platform.device_index(),
            web: self.platform.web(),
            generic: self.platform.generic_selected(),
            sana_fields: crate::engine::sana::FIELDS
                .iter()
                .map(|(name, options)| (name.to_string(), options.iter().map(|o| o.to_string()).collect()))
                .collect(),
            sana: self.platform.sana_options().0,
            sana_ready: self.platform.has_sana(),
            sana_selected: self.platform.model() == Model::Sana,
            installing: self.platform.installing(),
            install_progress: self.installer.as_ref().map(|(pack, _, t)| {
                let p = t.progress();
                (p.text(*pack == crate::installer::Pack::Motion), p.permille())
            }),
            cache_bytes: self.cache_bytes.0,
            fast,
            prefetch_pages: PREFETCH_PAGES.iter().position(|n| *n == self.prefetch_pages).unwrap_or(1),
            script_outdated: self.script_outdated,
            update: self.updates.view(self.update_busy()),
            can_clear_book: self.cache_clear.is_none() && self.cache_target.is_some(),
            cache_busy: self.cache_clear.is_some(),
            language: self.language,
            comfy_shares_gpu: self.comfy_shares_gpu,
            comfy_address: self.comfy_address.clone(),
            comfy_status: self.comfy_status(),
            theme: self.settings.setting("ui_theme").ok().flatten().and_then(|v| crate::look::THEMES.iter().position(|t| *t == v)).unwrap_or(0),
            position: self.settings.setting("settings_window_pos").ok().flatten().and_then(|v| {
                let (x, y) = v.split_once(',')?;
                Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
            }),
            height: self.settings.setting("settings_window_h").ok().flatten().and_then(|v| v.trim().parse().ok()),
            cache_message: self.cache_message.clone(),
            colors: self.colors_view(),
            mp4_length: self.mp4_length(),
            gif_busy: self.gif.is_some() || self.gif_wait.is_some(),
            gif_message: self.gif_message.clone(),
        }
    }
    /// Whether the open book's colors can be taken from the page on screen, and
    /// whether they already come from a chosen page.
    fn colors_view(&self) -> crate::settings_window::Colors {
        let Some((book, _)) = self.cache_target.as_ref().filter(|(book, _)| !book.starts_with("web:")) else {
            return Default::default();
        };
        crate::settings_window::Colors {
            can_pick: self.color_page.as_ref().is_some_and(|(b, _)| b == book),
            picked: self.settings.setting(&crate::jobs::picked_palette(book)).ok().flatten().is_some(),
            message: self.pick_message.clone(),
        }
    }
    /// "このページの色で読む": the open book follows the color page on screen from
    /// here on (true), or its cover and first color page again (false).
    fn pick_colors(&mut self, on: bool) {
        let Some((book, _)) = self.cache_target.clone() else { return };
        let name = crate::jobs::picked_palette(&book);
        let page = if on {
            let Some((_, page)) = self.color_page.as_ref().filter(|(b, _)| *b == book) else { return };
            let Some(palette) = crate::palette::Palette::learn(page) else {
                self.pick_message = tr("このページは色が少なく、基準にできません。別のカラーページで押してください。").into();
                return;
            };
            let text = format!("{}\n{}", scene::pixel_key(page.width, page.height, &page.rgb), palette.to_text());
            if let Err(e) = self.settings.save_setting(&name, &text) {
                self.error(e, Instant::now());
                return;
            }
            Some(Arc::clone(page))
        } else {
            if let Err(e) = self.settings.delete_setting(&name) {
                self.error(e, Instant::now());
                return;
            }
            None
        };
        crate::record(&self.log, if on { "このページの色を作品の基準にしました" } else { "選んだ色の基準をやめました" });
        self.pick_message.clear();
        self.worker.stop_color_jobs();
        self.worker.pick_colors(&book, page);
        // Show the page again in the new colors; ready-made animations hold the old ones.
        self.invalidate("colors");
        self.prefetch_queue.clear();
        self.platform.suspend_capture();
        self.next_capture = Instant::now();
    }
    /// Records the page on screen (colors and motion included) for a few
    /// seconds and saves a GIF, a WebP or an MP4. The colors are normally hidden from screen
    /// capture; they are shown to it only while this records, and the settings
    /// window is hidden from it instead.
    fn start_gif(&mut self, take: Take, by_key: bool) {
        if self.gif.is_some() || self.gif_wait.is_some() {
            return;
        }
        // The page had moved before and is shown at rest: show it anew first, and
        // record when it moves (see poll_gif).
        if !self.paused && self.platform.motion_enabled() && self.view.is_some()
            && self.candidate.as_ref().is_some_and(|c| c.motion_held)
        {
            self.last_motion_scene = None;
            self.invalidate("recording");
            self.platform.suspend_capture();
            self.next_capture = Instant::now();
            self.gif_wait = Some((take, by_key, Instant::now()));
            return;
        }
        self.record_gif(take, by_key);
        if self.gif.is_none() && by_key {
            crate::record(&self.log, "キーでの保存: 読んでいる画面なし");
            self.platform.answer(&self.gif_message);
        }
    }
    fn record_gif(&mut self, take: Take, by_key: bool) {
        let Some(v) = self.view.as_ref().filter(|_| !self.paused) else {
            self.gif_message = tr("読んでいる画面が見つかりません。漫画を手前に表示してから押してください。").into();
            return;
        };
        // Only the page: the window's own bars name the book, a browser's its address.
        let Some(page) = self.candidate.as_ref().map(|c| c.area) else {
            self.gif_message = tr("読んでいる画面が見つかりません。漫画を手前に表示してから押してください。").into();
            return;
        };
        let page = if v.kind.is_browser() {
            page
        } else {
            self.bars.page((v.hwnd, v.width, v.height), page, crate::browser::usual_bar(v.hwnd))
        };
        let area = (v.x + page.x as i32, v.y + page.y as i32, page.w, page.h);
        let window = (v.x, v.y, v.width, v.height);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        self.platform.set_recordable(true);
        crate::gif_record::exclude_from_capture(crate::settings_window::hwnd(), true);
        crate::gif_record::exclude_from_capture(crate::ai_window::hwnd(), true);
        crate::gif_record::exclude_from_capture(crate::welcome::hwnd(), true);
        crate::gif_record::exclude_from_capture(crate::comfy_window::hwnd(), true);
        match take {
            Take::Mp4(seconds) => crate::gif_record::start_mp4(area, seconds, stop.clone(), tx),
            Take::Gif | Take::Webp => crate::gif_record::start(area, take == Take::Webp, stop.clone(), tx),
        }
        let job = GifJob { rx, stop, window, capturing: true, take, by_key };
        self.gif_message = trf("録画中… {}/{}秒", &[&0, &job.seconds()]);
        crate::record(&self.log, &format!("{}録画開始 {}x{} {}秒", job.name(), area.2, area.3, job.seconds()));
        self.gif = Some(job);
    }
    /// The same from a key in NeeView (`--command=save-gif` and so on). Nobody
    /// may be looking at the settings window, so the file is shown in Explorer
    /// and a failure is told by the tray icon.
    fn save_by_key(&mut self, save: crate::window::Save) {
        self.start_gif(match save {
            crate::window::Save::Gif => Take::Gif,
            crate::window::Save::Webp => Take::Webp,
            crate::window::Save::Mp4 => Take::Mp4(crate::gif_record::MP4_SECONDS[self.mp4_length()]),
        }, true);
    }
    /// The chosen MP4 length (index in gif_record::MP4_SECONDS).
    fn mp4_length(&self) -> usize {
        self.settings.setting("mp4_seconds").ok().flatten()
            .and_then(|v| crate::gif_record::MP4_SECONDS.iter().position(|s| s.to_string() == v)).unwrap_or(0)
    }
    /// While a file is recorded the page does not rest for long: a motion that
    /// plays once, or rests between its rounds, starts again. Pressed on a page
    /// that had come to rest, saving found nothing moving.
    fn move_for_recording(&mut self) {
        let soon = Instant::now() + Duration::from_millis(500);
        if let Some(play) = &mut self.playback {
            if play.has_played {
                // At rest for good (it plays once, and waits for AI parts): all of it again.
                if !self.platform.motion_repeat() && play.start.elapsed() >= play.duration {
                    crate::panel_motion::schedule(&mut play.cues, crate::panel_motion::pace(self.platform.motion_pace()).0);
                    play.duration = play.cues.iter().map(|c| c.end()).max().unwrap_or_default();
                    play.start = soon;
                }
                play.start = play.start.min(soon);
            }
            return;
        }
        if !self.platform.motion_enabled() || self.paused {
            return;
        }
        // Finished AI parts, when this page has them.
        self.replay_ai_if_ready();
        if self.playback.is_some() {
            return;
        }
        let Some((_, mut play)) = self.played.take().filter(|(generation, _)| *generation == self.generation) else { return };
        for (i, cue) in std::mem::take(&mut play.pending) {
            if let Some(c) = play.cues.get_mut(i) {
                *c = cue;
            }
        }
        crate::panel_motion::schedule(&mut play.cues, crate::panel_motion::pace(self.platform.motion_pace()).0);
        if !self.platform.prepare_motion(&play.cues, &[]) {
            self.platform.finish_motion();
            return;
        }
        play.duration = play.cues.iter().map(|c| c.end()).max().unwrap_or_default();
        play.has_played = true;
        play.start = soon;
        self.playback = Some(play);
    }
    fn end_gif_capture(&mut self) {
        if let Some(job) = self.gif.as_mut().filter(|j| j.capturing) {
            job.capturing = false;
            self.platform.set_recordable(false);
            crate::gif_record::exclude_from_capture(crate::settings_window::hwnd(), false);
            crate::gif_record::exclude_from_capture(crate::ai_window::hwnd(), false);
            crate::gif_record::exclude_from_capture(crate::welcome::hwnd(), false);
            crate::gif_record::exclude_from_capture(crate::comfy_window::hwnd(), false);
        }
    }
    fn poll_gif(&mut self) {
        use crate::gif_record::Progress;
        if let Some((take, by_key, since)) = self.gif_wait {
            // Nothing found to move, or a page still being read: record what there is.
            if self.playback.is_some() || since.elapsed() > Duration::from_secs(5) {
                self.gif_wait = None;
                if let Some(c) = &mut self.candidate {
                    c.motion_held = false;
                }
                self.start_gif(take, by_key);
            }
        }
        if self.gif.as_ref().is_some_and(|j| j.capturing) {
            self.move_for_recording();
        }
        let Some(job) = &self.gif else { return };
        if job.capturing && self.view.as_ref().map(|v| (v.x, v.y, v.width, v.height)) != Some(job.window) {
            job.stop.store(true, std::sync::atomic::Ordering::Release);
        }
        let mut done = None;
        while let Ok(p) = self.gif.as_ref().unwrap().rx.try_recv() {
            match p {
                Progress::Recording(s) => {
                    self.gif_message = trf("録画中… {}/{}秒", &[&s, &self.gif.as_ref().unwrap().seconds()]);
                }
                Progress::Encoding => {
                    self.end_gif_capture();
                    self.gif_message = trf("{}を作成中…", &[&self.gif.as_ref().unwrap().name()]);
                }
                Progress::Done(result) => done = Some(result),
            }
        }
        if let Some(result) = done {
            self.end_gif_capture();
            let (kind, by_key) = self.gif.take().map_or(("GIF", false), |job| (job.name(), job.by_key));
            match result {
                Ok(path) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.gif_message = trf("保存しました: {}", &[&name]);
                    crate::record(&self.log, &format!("{kind}保存 {}", path.display()));
                    if by_key {
                        crate::gif_record::reveal(&path);
                    }
                    self.gif_path = Some(path);
                }
                Err(e) => {
                    self.gif_message = trf("{}を保存できませんでした: {}", &[&kind, &e]);
                    if by_key {
                        self.platform.answer(&self.gif_message);
                    }
                    crate::record(&self.log, &format!("{kind}保存失敗 {e}"));
                }
            }
        }
    }
    /// The faint meter at the reader's top right: the page on screen being
    /// colored and analysed (percent), and the pages left to color ahead.
    fn update_meter(&mut self) {
        use crate::meter::{Row, Stage, AHEAD, AI, COLOR, MOTION};
        let now = Instant::now();
        let (current, ahead) = self.worker.activity();
        let color = self.color_estimate.update(current && self.color_enabled && !self.paused, now);
        // Reading a screen ahead is shown on its own row, not as the page's motion.
        let reading_ahead = self.qwen.reading_ahead();
        let motion_replayed = self.ai_loop.as_ref().is_some_and(|run| run.generation == self.generation && run.replayed);
        let motion_busy = self.platform.motion_enabled() && !self.paused && !self.qwen.idle() && !self.qwen.exporting() && !reading_ahead && !motion_replayed;
        let motion = self.motion_estimate.update(motion_busy, now);
        if ahead {
            self.prefetch_seen = Some(now);
        }
        let mut rows = Vec::new();
        // Coloring -> motion -> AI loop of the page on screen: the strip on top, the
        // furthest stage reached as its number; kept a few seconds after all settle.
        let on_page = self.candidate.is_some() && !self.paused;
        let color_stage = if !self.color_enabled {
            Stage::Off
        } else if current {
            Stage::Active
        } else if on_page {
            Stage::Done
        } else {
            Stage::Waiting
        };
        let motion_stage = if !self.platform.motion_enabled() {
            Stage::Off
        } else if motion_busy {
            Stage::Active
        } else if self.playback.is_some() || self.candidate.as_ref().is_some_and(|c| c.scan_complete) {
            Stage::Done
        } else {
            Stage::Waiting
        };
        let mut ai_row = None;
        let ai_stage = if !self.platform.motion_enabled() || !self.motion_profile.ai_loop || self.motion_profile.ai_draft_only {
            Stage::Off
        } else {
            match self.ai_loop.as_ref().filter(|r| r.generation == self.generation) {
                None if self.candidate.as_ref().is_some_and(|c| c.scan_complete && c.waiting_cues.is_empty())
                    && self.playback.is_none() => Stage::Off,
                None => Stage::Waiting,
                Some(run) if run.finished => if run.done > 0 { Stage::Done } else { Stage::Off },
                Some(run) if run.job.is_none() => Stage::Off,
                Some(run) => {
                    ai_row = Some(Row::generation(run.job.as_ref().unwrap().progress()).with_total_parts(run.planned));
                    Stage::Active
                }
            }
        };
        let stages = [color_stage, motion_stage, ai_stage];
        // Hidden the moment every stage is done or off.
        if on_page && stages.iter().any(|s| matches!(s, Stage::Active | Stage::Waiting)) {
            let reached = stages.iter().rposition(|s| matches!(s, Stage::Active | Stage::Done)).map_or(0, |i| i + 1);
            rows.push(Row { color: AI, fraction: Some(0.), number: reached as u32, stages: Some(stages), parts: None, generation: false });
        }
        if let Some(f) = color {
            rows.push(Row { color: COLOR, fraction: Some(f), number: (f * 100.) as u32, stages: None, parts: None, generation: false });
        }
        if let Some(f) = motion {
            rows.push(Row { color: MOTION, fraction: Some(f), number: (f * 100.) as u32, stages: None, parts: None, generation: false });
        }
        rows.extend(ai_row);
        let left = self.prefetch_queue.len() + usize::from(ahead);
        if self.prefetch_seen.is_some_and(|t| now.duration_since(t) < Duration::from_millis(1500))
            && left > 0 && self.prefetch_total > 0
        {
            let total = self.prefetch_total.max(left);
            rows.push(Row { color: AHEAD, fraction: Some((total - left) as f32 / total as f32), number: left as u32, stages: None, parts: None, generation: false });
        }
        // Motion read ahead: busy with the screens left; "x" a few seconds after one was refused.
        const SKIP_SHOWN: Duration = Duration::from_secs(3);
        let recent = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) < SKIP_SHOWN);
        if reading_ahead && !self.paused {
            rows.push(Row { color: MOTION, fraction: None, number: (self.motion_queue.len() + 1) as u32, stages: None, parts: None, generation: false });
        } else if recent(self.ahead_skipped) && self.motion_queue.is_empty() {
            rows.push(Row { color: MOTION, fraction: Some(0.), number: crate::meter::SKIPPED, stages: None, parts: None, generation: false });
        }
        // A prebuild queue is not progress on the current view. Only
        // show a prebuild's percentage while its worker reports work.
        if let Some(run) = self.prebuild.as_ref().or(self.batch_sent.first()) {
            // ComfyUI's first number takes seconds: shown as busy until then.
            let progress = run.job.progress().filter(|p| *p >= 0.01);
            if progress.is_some() || run.job.remote && run.job.comes_first() {
                rows.push(Row::generation(progress));
            }
        } else if self.prebuild_queue.is_empty() && recent(self.prebuild_skipped) {
            rows.push(Row { color: AI, fraction: Some(0.), number: crate::meter::SKIPPED, stages: None, parts: None, generation: false });
        }
        // Nothing of ours but the colors may show in a GIF being recorded.
        let recording = self.gif.as_ref().is_some_and(|j| j.capturing);
        let target = self.view.as_ref()
            .filter(|v| !self.paused && !recording && crate::window::is_front(v.hwnd))
            .map(|v| (v.hwnd, v.x, v.y, v.width, v.height));
        let phase = (self.page_changed.elapsed().as_secs_f32() * 0.8).fract();
        crate::meter::show(target, &rows, phase);
        self.update_judge(now, target);
    }
    /// After a detection slider moves (either method), the page's faces and
    /// bodies appear for a few seconds with their scores, then fade out.
    fn update_judge(&mut self, now: Instant, target: Option<(isize, i32, i32, u32, u32)>) {
        let lite = self.qwen.adapter().is_some();
        let page = self.candidate.as_ref().map(|c| c.exact.as_str());
        let ready = self.judged.as_ref().is_some_and(|j| Some(j.exact.as_str()) == page);
        if let Some(asked) = self.judge_asked {
            if !lite || now.duration_since(asked) > Duration::from_secs(30) {
                self.judge_asked = None;
            } else if ready {
                self.judge_asked = None;
                self.judge_shown = Some(now);
            }
        }
        let opacity = self
            .judge_shown
            .filter(|_| lite && ready)
            .and_then(|t| crate::judge::opacity(now.duration_since(t).as_secs_f32()));
        if opacity.is_none() {
            self.judge_shown = None;
        }
        let o = self.motion_profile.lite_options();
        let limits = crate::judge::Limits { face_score: o.face_score, body_score: o.body_score, auto_score: o.auto_score };
        crate::judge::show(
            target.filter(|_| opacity.is_some()),
            self.judged.as_ref().map(|j| (j, limits)),
            opacity.unwrap_or(0.),
        );
    }
    fn change_strength(&mut self, strength: u8, redraw: bool) {
        let saved = if self.book_preset.is_some() {
            Ok(())
        } else {
            self.settings.save_setting("strength_percent", &strength.to_string())
        };
        match saved {
            Ok(()) => {
                self.platform.set_strength(strength);
                // Preblended surfaces bake strength into their pixels.
                // Re-present the cached page even for a direct menu command.
                if redraw {
                    self.invalidate("color strength");
                    if self.view.is_some() {
                        self.platform.suspend_capture(); // a still page gives no new frame
                    }
                    self.next_capture = Instant::now();
                }
                crate::record(&self.log, &format!("着色の濃さ {strength}%"));
            }
            Err(e) => self.error(e, Instant::now()),
        }
    }
    /// The first start's window is done with. A choice is for every book; closing
    /// the window leaves everything as it is.
    fn welcomed(&mut self, choice: Option<crate::welcome::Choice>) {
        if let Err(e) = self.settings.save_setting(crate::welcome::KEY, "0") {
            self.error(e, Instant::now());
        }
        let Some(crate::welcome::Choice { color, motion }) = choice else { return };
        if let Some(&strength) = color.checked_sub(1).and_then(|i| STRENGTHS.get(i)) {
            if strength != self.platform.strength() {
                self.change_strength(strength, true);
            }
        }
        if let Some(size) = motion.checked_sub(1) {
            let mut profile = self.motion_profile;
            profile.size = size as u8;
            self.handle_profile_change(crate::settings_window::Change::Profile(profile));
        }
        let modes = Modes { color: color > 0, motion: motion > 0 };
        match self.profiles.save(&self.settings, modes) {
            Ok(()) => self.apply_modes(self.profiles.effective()),
            Err(e) => self.error(e, Instant::now()),
        }
        crate::record(&self.log, &format!("初回の窓: 着色 {color}（0=オフ 1から濃さの順） 動き {motion}（0=オフ 1=控えめ 2=ふつう）"));
    }
    fn register_neeview(&mut self) {
        let data = self.log.parent().unwrap().to_path_buf();
        let Some(app) = data.parent() else { return };
        let script = app.join("tools").join("install-neeview.ps1");
        let ps = std::path::Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        use std::os::windows::process::CommandExt;
        let started = std::process::Command::new(ps)
            .args(["-NoLogo", "-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .args(["-Language", crate::app_update::lang_code()])
            .current_dir(app)
            .creation_flags(0x0800_0000)
            .spawn();
        if let Err(e) = started {
            self.error(trf("NeeView登録を開けませんでした: {}", &[&e]), Instant::now());
        }
    }
    fn uninstall(&mut self, pack: crate::installer::Pack) {
        use crate::installer::Pack;
        let data = self.log.parent().unwrap().to_path_buf();
        if pack == Pack::Motion {
            // Stop the Python worker before its files go away.
            self.qwen.configure(false, &self.platform.device().key, true);
            std::thread::sleep(Duration::from_millis(500));
        }
        if pack == Pack::AiLoop {
            self.replay_cache.0.clear();
            self.ai_ahead = None;
            self.ai_ahead_wait = None;
            // Stop every AI run before its files go away: the page's, the read-ahead
            // and the folder prebuild (installer::Pack::remove waits for the tool).
            self.export.stop_ai();
            self.ai_loop = None;
            self.prebuild = None;
            self.prebuild_queue.clear();
            self.batch_ready.clear();
            self.batch_sent.clear();
            if let Some(stop) = self.batch_scan_stop.take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.batch_pick = None;
            if let Some(b) = self.batch.take() {
                crate::record(&self.log, &format!("AI一括: 停止（AI生成補完パックを削除） 画面{}個作成", b.made));
                self.batch_message = trf("停止しました（{}画面を作り置き）", &[&b.made]);
            }
        }
        if pack == Pack::Sana && self.platform.model() == crate::engine::Model::Sana {
            self.platform.select_model(crate::engine::Model::ColorUnet);
            let _ = self.settings.save_setting("model", crate::engine::Model::ColorUnet.setting_id());
            self.invalidate("model");
        }
        let result = pack.remove(&data);
        self.platform.set_packs(Pack::Motion.ready(&data), Pack::Sana.ready(&data));
        if pack == Pack::Motion && !self.platform.has_motion_pack() && !self.motion_profile.auto_engine && !self.motion_profile.lite {
            let mut profile = self.motion_profile;
            profile.lite = true;
            self.handle_profile_change(crate::settings_window::Change::Profile(profile));
        }
        let profile = self.motion_profile;
        apply_profile_to(&mut self.platform, &self.qwen, &profile, crate::lite::installed(&data));
        match result {
            Ok(()) => {
                let info = trf("削除しました：{}", &[&pack.label()]);
                self.platform.status(&info);
                crate::record(&self.log, &info);
            }
            Err(e) => self.error(trf("{}（ComiColorMateを終了してからフォルダーを消してください）", &[&e]), Instant::now()),
        }
    }
    /// Where the AI parts are made changed: the running work is dropped, saved
    /// parts of the other place stay as they are.
    fn place_changed(&mut self) {
        crate::ai_loop::clear_warm_worker();
        self.ai_ahead = None;
        self.ai_ahead_wait = None;
        // No more pictures go to the place left. The folder's make-ahead has a place
        // of its own (set_batch_make).
        self.ai_loop = None;
        if self.prebuild.as_ref().is_some_and(|r| !r.screen.batch) {
            self.put_back_prebuild(true);
        }
    }

    /// ComfyUI is at another address now: what it was making is asked for there.
    fn address_changed(&mut self) {
        let address = crate::comfy::connect_address(&self.comfy_address);
        if crate::ai_loop::comfy() == address {
            return;
        }
        crate::record(&self.log, &format!("ComfyUIのアドレス: {address}"));
        crate::ai_loop::set_comfy(address);
        self.put_back_prebuild(true);
        self.put_back_batch();
        if self.page_make().comfy() {
            self.place_changed();
            if self.candidate.is_some() {
                self.last_motion_scene = None;
                self.invalidate("AI place");
                self.platform.suspend_capture(); // a still page gives no new frame
                self.next_capture = Instant::now();
            }
        }
    }

    /// Keeps the typed address if it can be one (or none: this PC's); false (and
    /// says why) if not.
    fn save_comfy_address(&mut self, text: &str) -> bool {
        let Some(address) = crate::comfy::kept_address(text) else {
            self.comfy_check = None;
            self.comfy_status = crate::i18n::tr("アドレスの形が違います（例: 127.0.0.1:8188）").into();
            return false;
        };
        if address != self.comfy_address {
            if let Err(e) = self.settings.save_setting("ai_comfy_address", &address) {
                self.error(e, Instant::now());
            }
            self.comfy_address = address;
            self.comfy_status.clear();
            self.comfy_check = None;
            self.address_changed();
        }
        true
    }

    /// The connection check's line in the settings window.
    fn comfy_status(&mut self) -> String {
        if let Some(Ok(result)) = self.comfy_check.as_ref().map(|c| c.try_recv()) {
            self.comfy_check = None;
            self.comfy_status = match result {
                Ok(server) => crate::i18n::trf("つながりました: {}", &[&server]),
                Err(e) => crate::i18n::trf("つながりません: {}", &[&e]),
            };
        }
        self.comfy_status.clone()
    }

    /// The page on screen is no longer the one worked on: nothing of it stays.
    fn invalidate(&mut self, reason: &str) {
        self.leave_page(reason);
        self.tint = None;
        self.end_scroll();
        self.platform.hide();
    }
    fn end_scroll(&mut self) {
        if let Some(s) = self.scroll.take() {
            crate::record(&self.log, &s.report("終わり"));
        }
    }
    /// As invalidate, but its colors stay on the screen: they go along with the scroll.
    fn leave_page(&mut self, reason: &str) {
        if matches!(reason, "clear cache" | "motion pack installed" | "model" | "device" | "colors" | "AI place") {
            self.replay_cache.0.clear();
            self.ai_ahead = None;
            self.ai_ahead_wait = None;
        }
        if self.candidate.is_some() {
            crate::record(
                &self.log,
                &format!("hide gen={} reason={reason}", self.generation),
            );
        }
        self.generation = self.generation.wrapping_add(1);
        self.ai_rerun = None;
        self.ai_saved_preview = None;
        self.ai_save_status = None;
        self.ai_binding_source = None;
        self.ai_bound_expression = self.ai_tuning_free.expression;
        self.ai_bound_make = None;
        self.ai_binding_make = None;
        self.ai_prompt_bound = None;
        self.ai_prompt_draft = self.ai_prompt_active;
        self.page_changed = Instant::now();
        self.ai_hold = (self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only).then_some(self.generation);
        // A stop begun on the last page must not push the next page's motion back (log: "8秒止めました").
        self.motion_frozen = None;
        self.fade_started = None;
        self.reference_fade = None;
        self.playback = None;
        self.platform.status(if self.color_enabled || self.qwen.adapter().is_some() {
            tr("待機中（ページを確認中）")
        } else {
            tr("着色・アニメーションは停止中")
        });
        self.candidate = None;
        self.worker.discard_unseen(self.generation);
        self.qwen.invalidate(self.generation);
    }
    fn error(&mut self, msg: String, now: Instant) {
        if self.last_err.as_ref().is_some_and(|(last, at)| {
            *last == msg && now.duration_since(*at) < Duration::from_secs(120)
        }) {
            return;
        }
        crate::record(&self.log, &msg);
        self.platform.status(&trf("エラー：{}", &[&msg]));
        self.platform.notify(&msg);
        self.last_err = Some((msg, now));
    }
    fn select_book(&mut self, v: &View, now: Instant) {
        let title_scope = scene::book_from_window_title(&v.title);
        let identity = if v.kind.is_browser() {
            Some(crate::browser::cache_scope(&v.title))
        } else if v.kind == crate::browser::ReaderKind::NeeView {
            scene::neeview_book(v.pid).filter(|key| {
                title_scope
                    .as_deref()
                    .is_none_or(|title| scene::matches_book_title(key, title))
            })
        } else {
            None
        };
        let title_changed = self.scope_title != v.title;
        self.scope_title = v.title.clone();
        let mut key = identity.or(title_scope).unwrap_or_else(|| {
            // Unknown windows can only share reference colors within their own title/session.
            // A changed browser tab/archive must not inherit another volume's palette.
            format!(
                "session:{}:{}:{}:{}",
                self.session_tag, v.pid, v.hwnd, v.title
            )
        });
        if key.is_empty() {
            key = self.session_tag.clone();
        }
        if key != self.book {
            self.invalidate("book");
            if self.view.is_some() {
                // A hook can arrive after the window has stopped delivering new frames.
                self.platform.suspend_capture();
            }
            self.next_capture = now;
            self.book = key;
        } else if title_changed {
            // The caption can precede the new pixels. Drop buffered frames and
            // the old layer before accepting another result for the new page.
            if v.kind != crate::browser::ReaderKind::Other {
                self.invalidate("page title");
                self.platform.restart_page_capture();
            }
            self.next_capture = now;
        }
        self.identity_check = now;
    }
    /// A new capture of a page whose colors are known: moves them along if it was
    /// scrolled. Gives the capture back if this is another change.
    fn follow_scroll(&mut self, v: &View, frame: crate::window::Frame, now: Instant) -> Option<crate::window::Frame> {
        use crate::scroll::{Gate, Pace};
        let stamp = self.platform.capture_stamp();
        let Some(base) = self.scroll.as_ref().map(|s| &s.base).or(self.tint.as_ref()).map(Arc::clone) else {
            return Some(frame);
        };
        let strip = base.strip(crate::browser::viewport(v));
        let (resting, before) = self.scroll.as_ref().map_or((true, base.area.y as i32 - strip.y as i32), |s| (!s.moving, s.found.at));
        if stamp == 0 || resting && base.still(&frame, strip, before) {
            return Some(frame);
        }
        let found = base.locate(&frame, strip).filter(|_| self.scroll.as_ref().is_none_or(|s| s.strip == strip));
        let Some(found) = found.filter(|f| !resting || f.at != before) else {
            if self.scroll.as_ref().is_some_and(|s| s.moving) {
                self.invalidate("scrolled away");
            }
            return Some(frame);
        };
        if resting {
            self.leave_page("scroll");
            self.tint = None;
        }
        if self.scroll.is_none() {
            // How long ago this began is not known: taken as one refresh.
            let mut pace = Pace::default();
            pace.seen(stamp - 166_667, before);
            crate::record(&self.log, &format!("スクロール 始まり {}px 画面から{}ms", found.at - before,
                (crate::window::clock_100ns() - stamp) / 10_000));
            self.scroll = Some(Scroll {
                base, strip, found: found.clone(), pace, gate: Gate::new(true), draw_ms: 3.,
                moving: true, moved: now, last: None, drawn: true, began: now, hidden: 0, delays: Vec::new(), rested: None,
            });
        }
        let s = self.scroll.as_mut().unwrap();
        if !s.moving {
            crate::record(&self.log, &format!("スクロール 再開 {}px 画面から{}ms ほかの変化{}", found.at - before,
                (crate::window::clock_100ns() - stamp) / 10_000, self.other_changes.len()));
        }
        s.moving = true;
        s.rested = None;
        if s.found.at != found.at {
            s.moved = now;
        }
        s.pace.seen(stamp, found.at);
        s.found = found;
        s.last = Some(frame);
        // Hidden colors are not drawn: how late they would be is known all the same.
        if !s.drawn {
            s.pace.drawn(late(stamp) + s.draw_ms);
        }
        let lag = s.pace.lag();
        let shown = s.gate.step(lag, now);
        self.draw_scroll(v, shown, Some(stamp));
        None
    }
    /// Lays the moved colors over the last capture, or takes them away.
    fn draw_scroll(&mut self, v: &View, shown: bool, stamp: Option<i64>) {
        let alpha = crate::window::strength_alpha(self.platform.strength());
        let Some(s) = &mut self.scroll else { return };
        if !shown {
            s.hidden += u32::from(s.drawn);
            if s.drawn {
                self.platform.clear_scrolled();
            }
            s.drawn = false;
            return;
        }
        let Some(frame) = &s.last else { return };
        let started = Instant::now();
        let result = self.platform.show_scrolled(v, s.strip, |out| s.base.compose(frame, s.strip, &s.found, alpha, out));
        s.drawn = true;
        if let Some(stamp) = stamp {
            let delay = late(stamp);
            s.draw_ms = started.elapsed().as_secs_f32() * 1000.;
            s.pace.drawn(delay);
            if s.delays.len() < 4096 {
                s.delays.push(delay);
            }
        }
        if let Err(e) = result {
            self.invalidate("scroll error");
            self.error(e, Instant::now());
        }
    }
    /// Between captures: colors taken away come back once the page is calm, and a page
    /// at rest is given out once, to be painted where the scroll brought in something new.
    fn poll_scroll(&mut self, v: &View, now: Instant) -> Option<crate::window::Frame> {
        let s = self.scroll.as_mut()?;
        let still = now.duration_since(s.moved);
        if !s.gate.shown() && still >= Duration::from_millis(40) && s.gate.step(0., now) {
            self.draw_scroll(v, true, None);
        }
        let s = self.scroll.as_mut()?;
        if s.moving && still >= crate::scroll::REST {
            s.moving = false;
            s.rested = Some(now);
            crate::record(&self.log, &s.report("止まる"));
            return s.last.clone();
        }
        None
    }
    fn track(&mut self, now: Instant) {
        let target = self.platform.view().filter(|v| self.select_profile(v, now));
        // The browser switch covers both features: with it off, ordinary
        // browser pages are neither captured, colored nor animated.
        let reader_allowed = target.as_ref().is_none_or(|v| self.platform.color_allowed(v));
        let color_allowed = self.color_enabled && reader_allowed;
        let motion_allowed = self.qwen.adapter().is_some() && reader_allowed;
        let active = (color_allowed || motion_allowed) && !self.paused;
        // Keep the menu tied to the displayed title even when both effects
        // are off. This only reads the reader identity, never the page pixels.
        if !active {
            if let Some(v) = target.as_ref().filter(|v| !self.platform.probing(v)) {
                if self.scope_title != v.title || now.duration_since(self.identity_check) >= ONE {
                    self.select_book(v, now);
                }
                self.remember_cache_target();
            }
        }
        let target = target.filter(|_| active);
        let Some(v) = target else {
            self.resting = None;
            if let Some(previous) = self.view.take() {
                let reason = if active {
                    self.platform.tracking_stop_reason(&previous)
                } else {
                    "disabled".into()
                };
                self.invalidate(&reason);
                self.platform.status(if active {
                    tr("待機中（リーダーを前面に）")
                } else if self.paused {
                    tr("一時停止中")
                } else {
                    tr("着色・アニメーションは停止中")
                });
                self.platform.suspend_capture();
            }
            return;
        };
        let neeview = v.kind == crate::browser::ReaderKind::NeeView;
        let geom_change = self.view.as_ref().is_none_or(|p| {
            p.pid != v.pid
                || p.hwnd != v.hwnd
                || (p.x, p.y, p.width, p.height) != (v.x, v.y, v.width, v.height)
        });
        if geom_change {
            self.invalidate("geometry");
            crate::record(
                &self.log,
                &format!(
                    "target hwnd={:#x} pid={} reader={:?} client=({}, {}) {}x{}",
                    v.hwnd, v.pid, v.kind, v.x, v.y, v.width, v.height
                ),
            );
            self.platform.suspend_capture();
            self.next_capture = now;
        }
        if geom_change
            || self.scope_title != v.title
            || now.duration_since(self.identity_check) >= ONE
        {
            self.select_book(&v, now);
        }
        self.view = Some(v.clone());
        if !self.platform.probing(&v) {
            self.remember_cache_target();
        }
        if let Some(plays) = self.plays_check.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            self.plays = self.plays_check.take().map(|(files, _)| files).filter(|_| plays);
            // Its page may have been taken up already; the next picture finds it known.
            if self.candidate.is_some() && self.known_to_play(&v) && self.gif.as_ref().is_none_or(|j| !j.capturing) {
                self.invalidate("playing");
                self.next_capture = now;
            }
        }
        self.check_title(&v, now);
        if let Some(mut rest) = self.resting.take() {
            if self.known_to_play(&v) {
                if rest.holds(v.hwnd, &v.title, self.pages_at.map(|t| now.duration_since(t))) {
                    self.resting = Some(rest);
                    return;
                }
                // Another window shows the same page, or another page is up unnamed.
                if rest.title != v.title {
                    self.plays = None;
                }
            }
        }
        if self.capture_resume.is_some_and(|resume| now < resume) {
            return;
        }
        self.capture_resume = None;
        if self.platform.probing(&v) && self.platform.probe_pending(v.hwnd) {
            return; // The manga detector is looking at this window.
        }
        // A page whose colors are known is watched for a scroll. Windows wakes the capture
        // when the page changes; while it does not, nothing is read.
        let watched = v.kind.is_browser() && (self.tint.is_some() || self.scroll.is_some())
            && self.platform.capture_name() == "WGC";
        let rested = self.poll_scroll(&v, now);
        let moving = self.scroll.as_ref().is_some_and(|s| s.moving);
        // A page at rest costs nothing however often it may be handed over, so the first
        // step of a scroll arrives at once. One that keeps changing (an advertisement)
        // is taken at the ordinary pace.
        let calm = self.other_changes.len() < 3
            || self.other_changes.back().is_some_and(|t| now.duration_since(*t) >= CHURN_WINDOW);
        self.platform.set_capture_pacing(if watched { WATCH } else { Duration::ZERO }, moving || watched && calm, moving);
        let came_to_rest = rested.is_some();
        if came_to_rest || moving || now >= self.next_capture {
            self.next_capture = now
                + Duration::from_millis(
                    if self.candidate.as_ref().is_some_and(|c| c.frame.is_none() && now >= c.inference_after) {
                        225
                    } else {
                        55
                    },
                );
            let capture = match rested {
                Some(frame) => Ok(Some(frame)),
                None => self.platform.poll_frame(&v, self.candidate.is_none() && self.scroll.is_none()),
            };
            if watched && matches!(capture, Ok(None)) {
                self.next_capture = now;
            }
            let capture = match capture {
                Ok(Some(frame)) if watched && !came_to_rest => match self.follow_scroll(&v, frame, now) {
                    Some(frame) => {
                        // A few are the end of the scroll itself (its bar fades out).
                        self.other_changes.push_back(now);
                        while self.other_changes.len() > 3 {
                            self.other_changes.pop_front();
                        }
                        if now.duration_since(self.other_changes[0]) > ONE && self.other_changes.len() == 3 {
                            self.other_changes.pop_front();
                        }
                        if calm {
                            self.next_capture = now;
                        }
                        Ok(Some(frame))
                    }
                    None => {
                        self.next_capture = now;
                        self.platform.set_capture_pacing(WATCH, true, true);
                        self.platform.request_frame(&v);
                        Ok(None)
                    }
                },
                other => other,
            };
            if let Some(reason) = self.platform.take_capture_fault() {
                self.worker.stop_color_jobs();
                self.invalidate("capture fault");
                self.platform.restart_page_capture();
                self.next_capture = now + Duration::from_secs(10);
                self.capture_resume = Some(self.next_capture);
                self.platform.status(tr("画面取り込みエラーのため10秒休止"));
                crate::record(&self.log, &format!("capture fault; suspending inference and prefetch for 10s: {reason}"));
                return;
            }
            match capture {
                Ok(Some(original)) => {
                    if !v.kind.is_browser() {
                        self.bars.learn((v.hwnd, original.width, original.height),
                            [false, true].map(|bottom| crate::layout::bar(&original, bottom)));
                    }
                    // Known from its file: no need to watch it change first.
                    if self.known_to_play(&v) && self.gif.as_ref().is_none_or(|j| !j.capturing) {
                        crate::record(&self.log, "動く画像のページなので、着色と動きを休む");
                        self.invalidate("playing");
                        self.platform.status(tr("待機中（動く画像のページなので休んでいます）"));
                        self.platform.suspend_capture();
                        self.playing = Playing::default();
                        self.resting = Some(Resting { window: v.hwnd, title: v.title.clone() });
                        return;
                    }
                    if self.playing.on {
                        let rows = self.bars.page((v.hwnd, original.width, original.height), Area::full(&original), 0);
                        if self.playing.goes_on(&v.title, crate::layout::print(&original, rows), now) {
                            self.next_capture = now + Playing::CHECK;
                            return;
                        }
                        crate::record(&self.log, "絵が止まったので、着色と動きを再開");
                    }
                    let (area, image, illustration) =
                        crate::browser::paper(&v, original, motion_allowed);
                    let info = scene::inspect(image.width, image.height, &image.rgb);
                    if self.platform.probing(&v) {
                        // An unknown program: only a page-sized, non-blank picture is
                        // worth asking the manga detector about.
                        let page_like = info.as_ref().is_some_and(|i| {
                            !i.blank
                                && u64::from(area.w) * u64::from(area.h) * 100
                                    >= 35 * u64::from(v.width) * u64::from(v.height)
                        });
                        if page_like && self.qwen.adapter().is_some() {
                            if !self.worker.idle() || !self.qwen.idle() {
                                return;
                            }
                            self.platform.start_probe(v.hwnd);
                            self.qwen.probe(v.hwnd as u64, Arc::new(image));
                        } else {
                            self.platform.finish_probe(v.hwnd, false);
                        }
                        if self.candidate.is_some() {
                            self.invalidate("probing");
                        }
                        return;
                    }
                    if let Some(info) = info {
                        let mut changed = self
                            .candidate
                            .as_ref()
                            .is_none_or(|c| c.area != area || !c.scene.same_view(&info));
                        let check_repaint = self.candidate.as_ref().is_some_and(|c| {
                            let age = now.duration_since(c.first_seen);
                            if c.frame.is_some() { age < REPAINT_WAIT } else { !c.redone && age < REPAINT_REDO }
                        });
                        let mut redone = false;
                        // Once the repaint window closes only a scene change needs a hash.
                        let exact = (changed || check_repaint)
                            .then(|| scene::pixel_key(image.width, image.height, &image.rgb));
                        if !changed {
                            if let (Some(c), Some(exact)) = (self.candidate.as_mut(), exact.as_ref()) {
                                if &c.exact != exact {
                                    if c.frame.is_some() {
                                        c.frame = Some(image);
                                        c.observed = now;
                                        c.exact.clone_from(exact);
                                        return;
                                    }
                                    changed = true;
                                    // An early cache lookup does not consume the
                                    // final-resize retry before inference starts.
                                    redone = now >= c.inference_after;
                                }
                            }
                        }
                        if changed && self.candidate.is_some() && self.platform.followed_by_probe(&v) {
                            // An unknown program confirmed once (a chat showing a manga
                            // picture) may show something else now: check each new page.
                            self.platform.forget_probe(v.hwnd);
                            self.invalidate("recheck");
                            return;
                        }
                        let recording = self.gif.as_ref().is_some_and(|j| j.capturing);
                        if changed && !v.kind.is_browser() && !recording && self.playing.changed(&v.title, now) {
                            crate::record(&self.log, "絵が動き続けている（GIFなど）ので、止まるまで着色と動きを休む");
                            self.invalidate("playing");
                            self.platform.status(tr("待機中（再生中の絵が止まるのを待っています）"));
                            self.next_capture = now + Playing::CHECK;
                            return;
                        }
                        if changed {
                            let transition = self.candidate.as_ref().is_some_and(|prev|
                                !prev.scene.blank && (prev.frame.is_some() || now < prev.inference_after));
                            if !info.blank && !redone && count_turn(neeview, transition,
                                self.recent_pages.back().map(|t| now.saturating_duration_since(*t))) {
                                self.recent_pages.push_back(now);
                            }
                            if came_to_rest {
                                self.leave_page("scroll at rest");
                            } else {
                                self.invalidate(if redone { "repaint" } else { "frame" });
                            }
                            if info.blank {
                                self.platform.status(tr("待機中（白紙）"));
                            }
                            crate::record(
                                &self.log,
                                &format!(
                                    "capture={} gen={} area={area:?} key={} blank={} color=L{} R{}",
                                    self.platform.capture_name(),
                                    self.generation,
                                    info.key,
                                    info.blank,
                                    info.left_color as u8,
                                    info.right_color as u8
                                ),
                            );
                            self.candidate = Some(Candidate {
                                illustration,
                                frame: Some(image),
                                observed: now,
                                inference_after: now,
                                first_seen: now,
                                exact: exact.expect("new pages and repaints have a pixel key"),
                                redone,
                                motion_after: None,
                                motion_paper: None,
                                pending_motion: None,
                    motion_held: false,
                                preview: None,
                                waiting_cues: Vec::new(),
                                scan_complete: false,
                                gauge_until: None,
                                area,
                                scene: info,
                                blocked: None,
                            });
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    self.invalidate("capture error");
                    self.next_capture = now + Duration::from_millis(800);
                    self.error(e, now);
                }
            }
        }
        if self.platform.capture_pending() {
            let poll_ms = if neeview && self.candidate.as_ref().is_none_or(|c| c.frame.is_some()) {
                12
            } else { 25 };
            self.next_capture = self.next_capture.min(now + Duration::from_millis(poll_ms));
        }
        self.platform.keep_above(&v);
        if self.scroll.as_ref().is_some_and(|s| s.moving) {
            self.poll_ai_loop(); // ends the one of the page as it was
            return; // The motion and the AI pictures wait until the page rests.
        }
        if came_to_rest && self.candidate.as_ref().is_none_or(|c| c.scene.blank) {
            self.end_scroll();
            self.platform.hide();
        }
        while self.recent_pages.front().is_some_and(|t| now.duration_since(*t) > CHURN_WINDOW) {
            self.recent_pages.pop_front();
        }
        if let Some(c) = self.candidate.as_mut() {
            let cached = c.frame.is_some()
                && color_allowed
                && self.worker.remembers(self.platform.model(), &self.book, &c.exact);
            let needs_color = color_allowed && c.frame.as_ref().is_some_and(|frame|
                crate::jobs::needs_color(self.platform.model(), &self.book, &c.scene, frame));
            let (dispatch, settle) = page_delays(neeview, self.recent_pages.len(), cached,
                motion_allowed && !needs_color);
            let (color_idle, motion_idle) = (self.worker.idle(), self.qwen.idle());
            let ready = c.frame.is_some() && now.duration_since(c.observed) >= dispatch;
            let memory_only = cached && needs_color && !motion_idle;
            let work = page_work(color_idle, motion_idle, ready,
                c.pending_motion.is_some(), memory_only);
            if ready && work == PageWork::Wait && c.blocked.is_none() {
                let reason = if !color_idle {
                    if self.worker.activity().1 { "先読み" } else { "着色" }
                } else {
                    "動き"
                };
                c.blocked = Some((now, reason));
            }
            if work == PageWork::StartPage {
                if let Some(frame) = c.frame.take() {
                    if !c.scene.blank {
                        c.inference_after = c.observed + settle;
                        if self.last_motion_scene.as_ref().is_some_and(|(book, page)| {
                            *book != self.book || !page.same_view(&c.scene)
                        }) {
                            self.last_motion_scene = None;
                        }
                        let waited = c.blocked.take().map_or(String::new(), |(since, why)|
                            format!(" waited={}ms({why})", now.duration_since(since).as_millis()));
                        crate::record(
                            &self.log,
                            &format!("submit gen={} settle={}ms dispatch={}ms{waited}{}", self.generation,
                                settle.as_millis(), dispatch.as_millis(),
                                if memory_only { " memory" } else { "" }),
                        );
                        let choice = self.platform.device().clone();
                        self.platform
                            .status(&trf("ページ処理中（{}）", &[&crate::i18n::tr_str(&choice.name)]));
                        let motion_enabled = motion_allowed
                            && (self.platform.motion_repeat() || self.last_motion_scene.is_none());
                        let frame = Arc::new(frame);
                        self.color_page = color_original(&self.book, &c.scene, &frame).map(|page| (self.book.clone(), page));
                        self.pick_message.clear();
                        if motion_enabled {
                            c.pending_motion = Some(Arc::clone(&frame));
                        }
                        c.motion_held = motion_allowed && !motion_enabled;
                        if needs_color {
                            self.worker.submit(Job {
                                model: self.platform.model(),
                                sana: self.platform.sana_options(),
                                motion_enabled,
                                device: choice.key,
                                generation: self.generation,
                                book: self.book.clone(),
                                exact: c.exact.clone(),
                                frame,
                                scene: c.scene.clone(),
                                view: self
                                    .pages
                                    .as_ref()
                                    .filter(|p| reader_pages(p, &v, &self.book))
                                    .map(|p| p.view.clone())
                                    .unwrap_or_default(),
                                upcoming: self
                                    .pages
                                    .as_ref()
                                    .filter(|p| reader_pages(p, &v, &self.book))
                                    .map(|p| p.next.clone())
                                    .unwrap_or_default(),
                                memory_only,
                            });
                        } else {
                            if motion_enabled {
                                c.motion_paper = Some(frame);
                            } else {
                                self.platform.status(tr("原稿の色を表示中"));
                            }
                            if let Some(s) = self.scroll.take() {
                                crate::record(&self.log, &s.report("原稿の色"));
                                self.platform.hide();
                            }
                        }
                    }
                }
            }
            // Animation-only pages already own the inference slot. Avoid
            // waiting an extra reader polling interval to dispatch them.
            if work == PageWork::StartMotion || (work == PageWork::StartPage && !needs_color) {
                if let Some(frame) = c.pending_motion.take() {
                    crate::record(&self.log, &format!("motion start gen={} color idle elapsed={}ms",
                        self.generation, c.first_seen.elapsed().as_millis()));
                    let corner = [frame.rgb[0], frame.rgb[1], frame.rgb[2]];
                    self.motion_screen = Some((frame.width, frame.height, corner, c.illustration));
                    // The view the screens off screen are drawn in: NeeView's whole width at the
                    // capture's height (the pages fill that height, or the capture is the page).
                    self.reader_view = Some((v.width.max(frame.width), c.area.x));
                    // As tall as the tallest capture in this view: a wide picture fit to the
                    // width shows lower than the pages fit to the height.
                    let wide = v.width.max(frame.width);
                    let tall = self.view_box.filter(|b| b.0 == wide).map_or(0, |b| b.1);
                    self.view_box = Some((wide, frame.height.max(tall)));
                    self.motion_capture = Some((self.generation, Arc::clone(&frame)));
                    if self.pages.as_ref().is_none_or(|p| !reader_pages(p, &v, &self.book)) {
                        if let Some(p) = restore_pages(&self.log, &self.book, &v, &frame, &mut self.pages_tried) {
                            self.plays = None;
                            self.plays_check = crate::prefetch::check_plays(&p.view);
                            self.pages = Some(p);
                        }
                    }
                    let views = self.pages.as_ref().filter(|p| reader_pages(p, &v, &self.book)).map(|p| p.view.clone()).unwrap_or_default();
                    let view = (v.width.max(frame.width), c.area.x);
                    self.qwen.submit_page(self.generation, frame, c.illustration, &c.exact,
                        &self.book, c.inference_after, views, view);
                }
            }
        }
        if let Some(started) = self.fade_started {
            let elapsed = started.elapsed();
            let duration = Duration::from_millis(self.platform.fade_time().millis());
            let progress = (elapsed.as_secs_f64() / duration.as_secs_f64()).min(1.0);
            let maximum = self.platform.color_fade_target();
            let alpha = (f64::from(maximum) * progress) as u8;
            match self.platform.set_opacity(alpha) {
                Ok(()) if elapsed >= duration => {
                    self.fade_started = None;
                    crate::record(
                        &self.log,
                        &format!(
                            "fade gen={} alpha={alpha} elapsed={}ms target={}ms strength={}%",
                            self.generation,
                            elapsed.as_millis(),
                            duration.as_millis(),
                            self.platform.strength()
                        ),
                    );
                }
                Ok(()) => {}
                Err(e) => {
                    self.invalidate("fade error");
                    self.error(e, now);
                }
            }
        }
        if let Some(start) = self.reference_fade {
            let remaining = 1.0 - start.elapsed().as_secs_f64() / 0.28;
            if remaining <= 0.0 {
                self.platform.hide();
                self.reference_fade = None;
            } else {
                let _ = self.platform.set_opacity((f64::from(crate::window::REFERENCE_ALPHA) * remaining) as u8);
            }
        }
        let generating = crate::gpu::lent_busy();
        let holding = self.ai_hold == Some(self.generation) && self.page_changed.elapsed() < AI_HOLD_MAX;
        if let Some(play) = &mut self.playback {
            let now = Instant::now();
            // While the AniSora tool generates the page stays on its last frame;
            // afterwards (also while its warm worker waits idle) the motion goes on from there.
            // A page with AI parts saved on it waits still for them rather than first
            // moving without them.
            if generating || holding {
                if self.motion_frozen.is_none() {
                    self.motion_frozen = Some(now);
                    crate::record(&self.log, if generating { "AIループ: 生成中は動きを止めます" } else { "AIループ: 保存済みのAIを待つ間は動きを止めます" });
                }
            } else if let Some(t) = self.motion_frozen.take() {
                play.start += now.duration_since(t);
                crate::record(&self.log, &format!("AIループ: 動きを再開（{:.0}秒止めました）", now.duration_since(t).as_secs_f32()));
            }
            let frozen = self.motion_frozen.is_some();
            let continuous = self.platform.motion_repeat()
                && self.platform.motion_pace() == crate::panel_motion::CONTINUOUS_PACE;
            for cue in &mut play.cues {
                cue.repeat = continuous.then(|| cue.loop_period());
            }
            if let Some(elapsed) = now.checked_duration_since(play.start).filter(|_| !frozen) {
                // Swap in fuller scenes whose panel has come to rest.
                let mut swapped = Vec::new();
                let pending = std::mem::take(&mut play.pending);
                for (index, mut cue) in pending {
                    if index < play.cues.len() && at_rest(&play.cues[index], elapsed) {
                        cue.delay = elapsed;
                        cue.repeat = continuous.then(|| cue.loop_period());
                        play.cues[index] = cue;
                        swapped.push(index);
                    } else {
                        play.pending.push((index, cue));
                    }
                }
                play.take_ai_lengths(self.platform.ai_lengths());
                if !swapped.is_empty() {
                    if !self.platform.prepare_motion(&play.cues, &swapped) {
                        crate::record(&self.log, "motion swap failed");
                    }
                }
                // Played once, the page waits for its AI parts, which take far longer to make than
                // it moves; it is not drawn meanwhile. Ending here stopped their making.
                let waits = !continuous && !self.platform.motion_repeat() && self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only;
                play.still = waits && play.has_played && elapsed >= play.duration + Duration::from_millis(500);
                let drawn = Instant::now();
                let large = self.view.as_ref().is_some_and(|v| big_view(v.width, v.height));
                self.platform.set_cpu_patch_pace(Duration::from_millis(motion_period(self.motion_profile.fps60, large)));
                self.platform.set_smooth_motion(self.motion_profile.fps60);
                if !play.still {
                    self.platform.draw_motion(&play.cues, elapsed, 1.);
                    record_gpu_motion_notes(&mut self.platform, &self.log);
                    motion_fps_sample(&self.log, self.platform.motion_frame_cost(), self.platform.motion_path(), drawn,
                        self.view.as_ref().map(|v| (v.width, v.height)));
                }
                if drawn.elapsed() >= Duration::from_millis(40) {
                    crate::record(
                        &self.log,
                        &format!("slow motion frame {}ms (warp {}ms) cues={}", drawn.elapsed().as_millis(),
                                 crate::window::last_warp_ms(), play.cues.len()),
                    );
                }
                if !continuous && elapsed >= play.duration
                    && (self.platform.motion_repeat()
                        || self.candidate.as_ref().is_some_and(|c| c.scan_complete))
                {
                    if !play.has_played {
                        crate::record(&self.log, &format!("motion end gen={}", self.generation));
                    }
                    if self.platform.motion_repeat() {
                        // On the first pass new results appear as soon as Qwen
                        // grounds them. Subsequent cycles use normal reading pace.
                        let (gap, rest) = crate::panel_motion::pace(self.platform.motion_pace());
                        crate::panel_motion::schedule(&mut play.cues, gap);
                        play.duration = play.cues.iter().map(|c| c.end()).max().unwrap_or_default();
                        play.has_played = true;
                        play.start = now + rest;
                    } else if waits {
                        play.has_played = true;
                    } else {
                        self.platform.finish_motion();
                        self.played = self.playback.take().map(|p| (self.generation, p));
                    }
                }
            }
        }
        self.poll_ai_loop();
        self.poll_ai_ahead();
        let mut motion_surface_ready = false;
        while let Ok(event) = self.worker.completed.try_recv() {
            let done = match event {
                WorkerEvent::Reference { generation, active } => {
                    if generation == self.generation {
                        if active {
                            self.reference_fade = None;
                            match self.platform.show_reference_border(&v) {
                                Ok(()) => self.platform.status(tr("カラー原稿の配色を取り込み中")),
                                Err(e) => crate::record(&self.log, &e),
                            }
                        } else {
                            self.reference_fade = Some(Instant::now());
                        }
                    }
                    continue;
                }
                WorkerEvent::Finished(done) => done,
            };
            if done.generation != self.generation {
                crate::record(
                    &self.log,
                    &format!("stale gen={} current={}", done.generation, self.generation),
                );
                continue;
            }
            match done.image {
                Ok(Some(mut image)) => {
                    if let Some(c) = &mut self.candidate {
                        let kept = self.scroll.take();
                        let shown = if let Some(s) = &kept {
                            crate::record(&self.log, &s.report("塗り足し"));
                            s.base.keep(s.strip, &s.found, c.area, &mut image);
                            self.platform.present_kept_region(&v, c.area.x, c.area.y, &image, &done.page)
                        } else {
                            self.platform.present_region(&v, c.area.x, c.area.y, &image, done.original.as_deref())
                        };
                        match shown {
                            Ok(()) => {
                                self.reference_fade = None;
                                let presented = Instant::now();
                                self.fade_started = kept.is_none().then_some(presented);
                                self.tint = v.kind.is_browser()
                                    .then(|| crate::scroll::Base::new(c.area, Arc::clone(&done.page), image)).flatten().map(Arc::new);
                                // Motion runs while the color fades in.
                                c.motion_after = Some(presented);
                                motion_surface_ready = true;
                                // A new base must never keep a replay composed for the old one.
                                if self.ai_loop.as_ref().is_some_and(|run| run.replayed) {
                                    self.ai_loop = None;
                                }
                                self.platform.status(&done.status);
                                crate::record(
                                    &self.log,
                                    &format!(
                                        "present gen={} alpha=0 elapsed={}ms strength={}% target_alpha={}",
                                        self.generation,
                                        c.observed.elapsed().as_millis(),
                                        self.platform.strength(),
                                        self.platform.color_fade_target()
                                    ),
                                );
                                // Motion that started on the original ink continues on the
                                // color: loading it cleared the patches, so rebuild them all.
                                if let Some(play) = &self.playback {
                                    let prepared = Instant::now();
                                    let ok = self.platform.prepare_motion(&play.cues, &[]);
                                    crate::record(
                                        &self.log,
                                        &format!("motion moved onto the color in {}ms", prepared.elapsed().as_millis()),
                                    );
                                    if !ok {
                                        self.platform.finish_motion();
                                        self.playback = None;
                                    }
                                }
                            }
                            Err(e) => self.error(e, now),
                        }
                    }
                }
                Ok(None) => {
                    if self.scroll.take().is_some() {
                        self.platform.hide();
                    }
                    if let Some(c) = &mut self.candidate {
                        c.motion_paper = done.original;
                    }
                    self.platform.status(&done.status);
                }
                Err(e) => {
                    self.reference_fade = None;
                    self.playback = None;
                    self.scroll = None;
                    self.platform.hide();
                    if let Some(c) = &mut self.candidate {
                        c.motion_paper = done.original;
                    }
                    self.error(e, now);
                }
            }
        }
        // Color pages may have just shown the reference-learning border. Let it
        // finish before installing the surface used for motion on the original ink.
        if self.reference_fade.is_none() {
            if let Some(c) = &mut self.candidate {
                if let Some(frame) = c.motion_paper.take() {
                    match self.platform.present_original_region(&v, c.area.x, c.area.y, &frame) {
                        Ok(()) => {
                            c.motion_after = Some(Instant::now());
                            motion_surface_ready = true;
                            self.platform.status(tr("原稿の色でアニメーション"));
                            crate::record(&self.log, &format!("present original gen={} motion", self.generation));
                        }
                        Err(e) => self.error(e, now),
                    }
                }
            }
        }
        if let Some(c) = &mut self.candidate {
            if c.gauge_until.is_some_and(|end| now >= end) {
                c.gauge_until = None;
                self.platform.set_motion_progress(None);
            }
        }
        if motion_surface_ready {
            // Resume a saved tuning before presenting even the first AI frame.
            if self.playback.is_none() { self.restore_tuning_binding(); }
            self.replay_ai_if_ready();
        }
        let replayed = self.ai_loop.as_ref().is_some_and(|run| run.generation == self.generation && run.replayed);
        while let Some(event) = self.qwen_held.pop_front().or_else(|| self.qwen.events.try_recv().ok()) {
            match event {
                crate::qwen::Event::Preview(gen, cue) if gen == self.generation && self.playback.is_none() => {
                    if let Some(c) = self.candidate.as_mut().filter(|c|
                        c.motion_after.is_some() && c.waiting_cues.is_empty() && c.preview.is_none())
                    {
                        if self.platform.prepare_motion(std::slice::from_ref(&cue), &[]) {
                            c.preview = Some(Preview { cue, start: Instant::now(), release: None });
                            crate::record(&self.log, &format!("motion preview gen={} elapsed={}ms",
                                self.generation, c.first_seen.elapsed().as_millis()));
                        }
                    }
                }
                crate::qwen::Event::Panel(gen, cue) if gen == self.generation && !replayed => {
                    if let Some(c) = &mut self.candidate {
                        c.waiting_cues.push(cue);
                    }
                }
                crate::qwen::Event::Ahead(screen) if screen.batch => self.batch_analyzed(screen),
                crate::qwen::Event::Ahead(screen) => {
                    if self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only
                        && self.ai_ahead.as_ref().is_none_or(|a| a.pages != screen.pages)
                    {
                        self.ai_ahead_wait = Some((screen.clone(), Instant::now()));
                    }
                    if self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only
                        && !self.prebuild_queue.iter().any(|q| q.pages == screen.pages)
                        && self.prebuild.as_ref().is_none_or(|r| r.screen.pages != screen.pages)
                    {
                        self.prebuild_queue.push_back(screen);
                        while self.prebuild_queue.len() > crate::prefetch::MAX_NEXT {
                            self.prebuild_queue.pop_front();
                        }
                    }
                }
                crate::qwen::Event::AheadSkipped(true) => self.batch_skipped(),
                crate::qwen::Event::Places(gen, places) if gen == self.generation => self.page_places = Some((gen, places)),
                crate::qwen::Event::AheadSkipped(false) => self.ahead_skipped = Some(Instant::now()),
                crate::qwen::Event::Probe(id, manga) => {
                    self.platform.finish_probe(id as isize, manga);
                    crate::record(
                        &self.log,
                        &format!("probe hwnd={id:#x} {}", if manga { "manga: following" } else { "not manga" }),
                    );
                    if manga {
                        self.next_capture = Instant::now();
                    }
                }
                crate::qwen::Event::Progress(gen, done, total) if gen == self.generation && !replayed => {
                    self.platform
                        .set_motion_progress(Some(done as f32 / total.max(1) as f32));
                }
                crate::qwen::Event::Complete(gen) if gen == self.generation && !replayed => {
                    if let Some(c) = &mut self.candidate {
                        c.scan_complete = true;
                        if self.platform.complete_motion_progress() {
                            c.gauge_until = Some(Instant::now() + Duration::from_millis(110));
                        }
                    }
                }
                crate::qwen::Event::Judged(judged) => {
                    let best = |v: &[(f32, [f32; 4])]| v.iter().map(|b| b.0).fold(0f32, f32::max);
                    crate::record(&self.log, &format!("動き: 検出 {}x{} 顔{}個（最高{:.2}） 体{}個（最高{:.2}）", judged.width, judged.height,
                        judged.faces.len(), best(&judged.faces), judged.bodies.len(), best(&judged.bodies)));
                    self.judged = Some(judged);
                }
                crate::qwen::Event::Failed(adapter, generation, error)
                    if !replayed && self.qwen.adapter() == Some(adapter) =>
                {
                    if generation.is_some_and(|gen| gen != self.generation) {
                        continue;
                    }
                    self.platform.set_motion_progress(None);
                    if let Some(c) = &mut self.candidate {
                        c.scan_complete = true;
                    }
                    self.error(trf("アニメーション：{}", &[&error]), now);
                }
                _ => {}
            }
        }
        self.arm_motion();
    }
    fn arm_motion(&mut self) {
        let Some(c) = &mut self.candidate else {
            return;
        };
        let Some(earliest_start) = c.motion_after else {
            return;
        };
        if let Some(preview) = &mut c.preview {
            let now = Instant::now();
            let elapsed = now.duration_since(preview.start);
            let resolved = !c.waiting_cues.is_empty() || c.scan_complete;
            let strength = preview.strength(now, resolved);
            // A result arriving in the same tick skips the preview entirely.
            if !(resolved && elapsed < Duration::from_millis(45)) && strength > 0.
                && elapsed < preview.cue.end()
            {
                self.platform.set_smooth_motion(self.motion_profile.fps60);
                self.platform.draw_motion(std::slice::from_ref(&preview.cue), elapsed, strength);
                return;
            }
            self.platform.finish_motion();
            c.preview = None;
        }
        if c.waiting_cues.is_empty() {
            return;
        }
        let play = self.playback.get_or_insert_with(|| Playback {
            cues: Vec::new(),
            duration: Duration::ZERO,
            start: earliest_start.max(Instant::now()),
            has_played: false,
            still: false,
            pending: Vec::new(),
        });
        let mut added = false;
        let mut replaced = Vec::new();
        let (gap, _) = crate::panel_motion::pace(self.platform.motion_pace());
        // Building a scene's patch takes time per pixel. A whole cached page at
        // once stalled the app for 40-73 ms, so each frame takes about this many
        // pixels of new scenes (at least one) and leaves the rest for the next.
        const PATCH_PIXELS_PER_FRAME: u64 = 1_200_000;
        let mut budget = 0u64;
        let mut take = 0;
        for cue in &c.waiting_cues {
            if take > 0 && budget >= PATCH_PIXELS_PER_FRAME {
                break;
            }
            let area = cue.effect.area();
            budget += u64::from(area.w) * u64::from(area.h);
            take += 1;
        }
        for mut cue in c.waiting_cues.drain(..take) {
            use crate::panel_motion::Kind;
            // A later, fuller scene of the same panel (with its lettering) replaces the first.
            if cue.effect.movement == Kind::Scene {
                if let Some(index) = play
                    .cues
                    .iter()
                    .position(|p| p.panel == cue.panel && p.effect.movement == Kind::Scene)
                {
                    let prev = &mut play.cues[index];
                    if prev.effect == cue.effect {
                        continue;
                    }
                    let elapsed = play.start.elapsed();
                    if at_rest(prev, elapsed) {
                        // Not started yet keeps its slot; otherwise it starts now (fading in).
                        cue.delay = if elapsed < prev.delay { prev.delay } else { elapsed };
                        *prev = cue;
                        replaced.push(index);
                        play.pending.retain(|(i, _)| *i != index);
                    } else {
                        play.pending.retain(|(i, _)| *i != index);
                        play.pending.push((index, cue));
                    }
                    continue;
                }
            }
            // Panel scenes always play: detected panel boxes of a page often
            // overlap (L-shaped or full-height boxes), and dropping one froze
            // a whole close-up. Where two scenes overlap the later one draws on top.
            if cue.effect.movement != Kind::Scene
                && play.cues.iter().any(|prev| {
                    prev.effect.movement != Kind::Scene
                        && crate::panel_motion::mostly_overlaps(prev.effect.area(), cue.effect.area())
                })
            {
                continue;
            }
            if self.platform.motion_repeat()
                && self.platform.motion_pace() == crate::panel_motion::CONTINUOUS_PACE
            {
                // Every panel starts at once (a later one when it arrives); their
                // different rests (Cue::loop_period) spread them apart afterwards.
                cue.delay = play.start.elapsed();
            } else if let Some(prev) = play.cues.last() {
                cue.delay = (prev.delay + gap).max(play.start.elapsed());
            }
            crate::record(
                &self.log,
                &format!(
                    "motion cue gen={} kind={} panel={:?} area={:?} delay={}ms duration={}ms",
                    self.generation,
                    cue.effect.kind(),
                    cue.panel,
                    cue.effect.area(),
                    cue.delay.as_millis(),
                    cue.effect.duration().as_millis()
                ),
            );
            play.duration = play.duration.max(cue.end());
            play.cues.push(cue);
            added = true;
        }
        if !replaced.is_empty() {
            play.duration = play.cues.iter().map(|c| c.end()).max().unwrap_or_default();
            added = true;
        }
        if added {
            let prepared = Instant::now();
            let ok = self.platform.prepare_motion(&play.cues, &replaced);
            if prepared.elapsed() >= Duration::from_millis(40) {
                crate::record(&self.log, &format!("slow prepare_motion {}ms", prepared.elapsed().as_millis()));
            }
            if ok {
                self.last_motion_scene = Some((self.book.clone(), c.scene.clone()));
                crate::record(
                    &self.log,
                    &format!(
                        "motion ready gen={} Qwen cues={} elapsed={}ms",
                        self.generation,
                        play.cues.len(),
                        c.first_seen.elapsed().as_millis()
                    ),
                );
            } else {
                self.platform.finish_motion();
                self.playback = None;
            }
        }
    }
    fn poll_install(&mut self, requested: Option<crate::installer::Pack>) {
        use crate::installer::Pack;
        let data = self.log.parent().unwrap();
        if let Some((pack, child, tracker)) = &mut self.installer {
            let ended = match child.try_wait() {
                Ok(Some(status)) => status.success(),
                Ok(None) => {
                    tracker.poll();
                    return;
                }
                Err(_) => false,
            };
            let pack = *pack;
            let _ = std::fs::remove_file(tracker.path());
            self.installer = None;
            self.platform.set_installing(None);
            let motion = Pack::Motion.ready(data);
            let sana = Pack::Sana.ready(data);
            let ready = match pack {
                Pack::Motion => motion,
                Pack::Sana => sana,
                Pack::AiLoop => Pack::AiLoop.ready(data),
            };
            if ended && ready && pack == Pack::AiLoop {
                self.replay_cache.0.clear();
                // The page on screen gets its AI loop now.
                self.ai_loop = None;
            }
            self.platform.set_packs(motion, sana);
            if ended && pack == Pack::Motion && motion {
                // "自動" switches to the GPU pack now.
                let profile = self.motion_profile;
                self.apply_motion_profile(profile, true);
            }
            if ended && pack == Pack::Motion && motion && self.platform.motion_enabled() {
                self.qwen.configure(true, &self.platform.device().key, self.platform.motion_lite());
                self.invalidate("motion pack installed");
                self.next_capture = Instant::now();
            }
            let info = if ended && ready {
                match pack {
                    Pack::Motion if self.motion_profile.auto_engine && !self.platform.motion_lite() => tr("導入完了。アニメは高品質（GPU）に切り替わりました。"),
                    Pack::Motion => tr("導入完了。設定の「動き」タブで方式を「自動」か「高品質（GPU）」にすると使えます。"),
                    Pack::Sana => tr("導入完了。設定の「着色」タブのモデルで選べます。"),
                    Pack::AiLoop => tr("導入完了。トレイメニューの「AI生成補完・作り置き…」の画面でオンにすると使えます。"),
                }
            } else {
                tr("導入できませんでした。空き容量と通信を確認して再度お試しください。（ComiColorMate-data/model-install.log）")
            };
            self.platform.notify(info);
            self.platform.status(info);
            crate::record(&self.log, info);
            return;
        }
        if let Some(pack) = requested {
            let tracker = crate::install_progress::Tracker::new(Pack::progress_file(data));
            match pack.start(data) {
                Ok(child) => {
                    self.installer = Some((pack, child, tracker));
                    self.platform.set_installing(Some(pack));
                    let info = trf("取得・展開中：{}。完了するとお知らせします。", &[&pack.label()]);
                    self.platform.notify(&info);
                    self.platform.status(&info);
                }
                Err(e) => self.error(trf("導入（{}）：{}", &[&pack.label(), &e]), Instant::now()),
            }
        }
    }
    /// NeeView turned a page: color the following pages ahead while idle.
    fn request_prefetch(&mut self, pages: crate::prefetch::Pages) {
        if self.view.as_ref().is_some_and(|v| pages.pid != 0 && v.pid != pages.pid) {
            return;
        }
        let name = |p: &String| p.rsplit(['\\', '/']).next().unwrap_or_default().to_owned();
        crate::record(
            &self.log,
            &format!(
                "pages pid={} view={:?} next={:?}",
                pages.pid,
                pages.view.iter().map(name).collect::<Vec<_>>(),
                pages.next.iter().map(name).collect::<Vec<_>>()
            ),
        );
        // A CLI notification can precede the next capture and its new book identity.
        // Retire the old view now; bind the new jobs to the confirmed reader at dispatch.
        if self.view.as_ref().is_some_and(|v| v.kind == crate::browser::ReaderKind::NeeView
            && (pages.pid == 0 || pages.pid == v.pid))
            && self.pages.as_ref().is_some_and(|p| p.book != pages.book || p.view != pages.view)
        {
            self.invalidate("CLI page change");
            self.platform.restart_page_capture();
            self.next_capture = Instant::now();
        }
        self.worker.prefetch(Vec::new());
        self.script_outdated = pages.version < crate::prefetch::SCRIPT_VERSION;
        let wanted: Vec<String> = pages.next.iter().take(self.prefetch_pages).cloned().collect();
        self.prefetch_queue = wanted.iter().cloned().collect();
        self.prefetch_total = self.prefetch_queue.len();
        // The next screens pair pages like the one on screen. Which side the
        // first page sits on is checked against the screen by the motion worker.
        // The cover can be single even in spread mode. During a back-turn,
        // the exact next two pages were just announced together by this reader.
        // Do not assume a spread solely because the current page is a cover.
        let per_screen = reader_ahead_span(&pages, self.pages.as_ref(), &wanted);
        self.motion_span = per_screen;
        self.motion_queue = wanted.chunks(per_screen).map(<[String]>::to_vec).collect();
        if let Some(data) = self.log.parent() {
            if let Err(e) = crate::prefetch::remember(&data.join("neeview-pages.txt"), &pages) {
                crate::record(&self.log, &format!("pages: 覚えられません（{e}）"));
            }
        }
        if self.pages.as_ref().is_none_or(|p| p.view != pages.view) {
            self.plays = None;
            self.resting = None;
            self.plays_check = crate::prefetch::check_plays(&pages.view);
        }
        self.pages_at = Some(Instant::now());
        self.pages = Some(pages);
    }
    /// Looks whether the page named by NeeView's title plays by itself, while NeeView has
    /// not named its pages.
    fn check_title(&mut self, v: &View, now: Instant) {
        // The book's path may come after its title.
        if self.titled.0.0 != v.title || self.titled.0.1 != self.book {
            self.titled = ((v.title.clone(), self.book.clone()), None, false);
            let named = self.pages.as_ref().is_some_and(|p| reader_pages(p, v, &self.book));
            if v.kind == crate::browser::ReaderKind::NeeView && !named {
                let mut books: Vec<String> = self.log.parent()
                    .map(|data| crate::prefetch::remembered(&data.join("neeview-pages.txt"))).unwrap_or_default()
                    .into_iter().filter(|p| pages_of_book(p, &self.book) && !p.book.is_empty()).map(|p| p.book).collect();
                // Two books of one name: which one is up is not known yet.
                if books.len() > 1 {
                    books.clear();
                }
                books.extend(self.book.strip_prefix("book:").filter(|b| Path::new(b).is_absolute()).map(str::to_owned));
                self.titled.1 = crate::prefetch::check_plays(&titled_files(&v.title, &books));
            }
        }
        if let Some(plays) = self.titled.1.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
            self.titled.1 = None;
            self.titled.2 = plays;
            if self.candidate.is_some() && self.known_to_play(v) && self.gif.as_ref().is_none_or(|j| !j.capturing) {
                self.invalidate("playing");
                self.next_capture = now;
            }
        }
    }
    /// Whether the reader shows a file known to play by itself.
    fn known_to_play(&self, v: &View) -> bool {
        self.titled.2 && self.titled.0.0 == v.title && self.titled.0.1 == self.book || self.plays.as_ref().is_some_and(|files| self.pages.as_ref().is_some_and(|p| p.view == *files && reader_pages(p, v, &self.book)))
    }
    /// Colors one page ahead only when nothing else uses the GPU: the view has been
    /// still for PREFETCH_QUIET, its page was submitted, and the color worker and the
    /// motion worker are both idle. Running these side by side once preceded a PC reset.
    /// A screen's motion is read after its pages are colored, before the next
    /// screen's colors, and never beside either worker's other work, nor while
    /// the page's AI loop is still in progress.
    fn feed_prefetch(&mut self, now: Instant) {
        const PREFETCH_QUIET: Duration = Duration::from_secs(2);
        let color_ok = self.color_enabled && self.platform.model() != crate::engine::Model::Sana;
        let motion_ok = self.platform.motion_enabled() && self.qwen.adapter().is_some() && self.motion_screen.is_some();
        // The page's AI parts wait for the whole page: nothing goes before it then.
        self.qwen.set_people_first(motion_ok && !self.motion_queue.is_empty() && !self.paused
            && (!self.motion_profile.ai_loop || self.motion_profile.ai_draft_only));
        if (self.prefetch_queue.is_empty() || !color_ok) && (self.motion_queue.is_empty() || !motion_ok)
            || self.paused
            || self.capture_resume.is_some()
            || self.ai_rerun == Some(self.generation)
            // A reader prebuild is given an exclusive chance to obtain its GPU
            // lease before additional distant color or motion jobs are submitted.
            // Made on another PC, they need none of it.
            || self.prebuild.as_ref().is_some_and(|r| !r.screen.batch && (!r.job.remote || self.comfy_shares_gpu))
            || now.duration_since(self.page_changed) < PREFETCH_QUIET
            || self.view.as_ref().is_none_or(|v| self.pages.as_ref().is_none_or(|p| !reader_pages(p, v, &self.book)))
            || self.candidate.as_ref().is_none_or(|c| c.frame.is_some() || c.pending_motion.is_some() || c.scene.blank)
            || !self.worker.idle()
            || !self.qwen.free()
            || self.ai_loop.as_ref().is_some_and(|r| r.job.as_ref().is_some_and(|j| !j.remote || self.comfy_shares_gpu) && !r.finished)
            // The page's own AI first: it starts once the page's motion is in.
            || (self.motion_profile.ai_loop && !self.motion_profile.ai_draft_only && self.playback.is_some()
                && self.ai_loop.as_ref().is_none_or(|r| r.generation != self.generation)
                && now.duration_since(self.page_changed) < Duration::from_secs(30))
        {
            return;
        }
        let motion_due = self.motion_queue.front()
            .is_some_and(|screen| !color_ok || !screen.iter().any(|p| self.prefetch_queue.contains(p)));
        if motion_ok && motion_due {
            if let (Some(pages), Some((_, height, background, illustration))) =
                (self.motion_queue.pop_front(), self.motion_screen)
            {
                // Drawn in the reader's whole view (cut to the pages by the worker).
                let width = self.view_box.map_or(height, |v| v.0);
                self.qwen.ahead(crate::qwen::Ahead {
                    generation: self.generation,
                    book: self.book.clone(),
                    pages,
                    shown: self.pages.as_ref().map(|p| p.view.clone()).unwrap_or_default(),
                    width,
                    height,
                    background,
                    illustration,
                    batch: false,
                });
            }
            return;
        }
        if !color_ok {
            return;
        }
        if let Some(page) = self.prefetch_queue.pop_front() {
            self.worker.prefetch(vec![crate::jobs::Prefetch {
                page,
                model: self.platform.model(),
                device: self.platform.device().key.clone(),
                book: self.book.clone(),
            }]);
        }
    }
    fn remember_cache_target(&mut self) {
        if self.book.is_empty() || self.scope_title.trim().is_empty() {
            self.cache_target = None;
        } else if self.cache_target.as_ref().is_none_or(|(book, title)|
            book != &self.book || title != &self.scope_title)
        {
            self.cache_target = Some((self.book.clone(), self.scope_title.clone()));
        }
    }
    fn request_cache_clear(&mut self, all: bool, confirmed: bool) {
        if self.cache_clear.is_some() { return; }
        // Snapshot the target before showing a modal dialog: the tray itself
        // already took focus from the last reader.
        let (book, title) = if all {
            (None, None)
        } else {
            let Some((book, title)) = self.cache_target.as_ref() else { return };
            (Some(book.clone()), Some(title.as_str()))
        };
        // The settings window asks for "all" itself and clears one book
        // at once (its owner asked for no question there).
        if !confirmed && !self.platform.confirm_cache_clear(title) {
            return;
        }
        self.cache_quiet = confirmed;
        self.cache_message = tr(if all { "すべての保存データを消しています…" } else { "この作品の保存データを消しています…" }).to_owned();
        self.worker.stop_color_jobs();
        self.invalidate("clear cache");
        self.qwen.forget_cache();
        self.last_motion_scene = None;
        self.prefetch_queue.clear();
        self.motion_queue.clear();
        self.platform.suspend_capture();
        self.platform.status(tr("キャッシュを削除中"));
        self.cache_clear = Some(CacheClear::Draining(book));
    }
    fn poll_cache_clear(&mut self) {
        use std::sync::mpsc::TryRecvError;
        match &self.cache_clear {
            None => return,
            Some(CacheClear::Draining(book)) => {
                // No pending motion write can land after this barrier. The
                // color thread also serializes the deletion with JPEG saves.
                if self.qwen.idle() {
                    self.cache_clear = Some(CacheClear::Deleting(self.worker.clear_cache(book.clone())));
                }
                return;
            }
            Some(CacheClear::Deleting(rx)) => {
                let result = match rx.try_recv() {
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => Err(tr("処理が中断されました。").to_string()),
                    Ok(result) => result,
                };
                let text = match &result {
                    Ok(None) => tr("着色・アニメのキャッシュを削除しました。").to_owned(),
                    Ok(Some(e)) => trf("削除しました。空き領域は再利用されます。\n容量の回収を完了できませんでした。{}", &[e]),
                    Err(e) => trf("キャッシュを削除できませんでした。\n{}", &[e]),
                };
                self.platform.status(&text);
                self.cache_message = match &result {
                    Ok(None) => tr("消しました。").to_owned(),
                    Ok(Some(e)) => trf("消しました（容量の回収はできませんでした: {}）。", &[e]),
                    Err(e) => trf("消せませんでした: {}", &[e]),
                };
                if !self.cache_quiet {
                    self.platform.cache_notice(&text);
                }
            }
        }
        self.cache_clear = None;
        self.next_capture = Instant::now();
    }
    fn run(&mut self) {
        let mut closing = false;
        // When the last frame started, so playback keeps its pace when a frame
        // itself takes a while (a fixed sleep after a 45 ms frame halved the rate).
        let mut tick = Instant::now();
        loop {
            self.platform.set_can_clear_title(self.cache_clear.is_none() && self.cache_target.is_some());
            let events = self.platform.poll(self.color_enabled);
            self.platform.follow_compare_key(self.view.as_ref());
            let mut caller_gone = !closing && self.platform.caller_exited();
            let batch_on = self.batch.is_some() || self.batch_pick.is_some() || self.export.running();
            let unread = self.export.unread(crate::settings_window::hwnd() != 0, caller_gone);
            let told = unread != crate::export_job::Unread::No;
            // A restarted reader takes over (looked for every 2 s while the batch runs).
            if caller_gone && (!(batch_on || told) || self.caller_checked.elapsed() >= Duration::from_secs(2)) {
                self.caller_checked = Instant::now();
                if self.platform.rewatch_caller() {
                    crate::record(&self.log, "呼び出し元のアプリが起動し直したので、そちらに合わせて続ける");
                    self.caller_told = false;
                    caller_gone = false;
                }
            }
            // The folder prebuild goes on without the reader (the AI window stays open).
            if caller_gone && batch_on {
                if !self.caller_told {
                    crate::record(&self.log, "呼び出し元のアプリが終了したが、作り置きか書き出しの途中なので続ける（終わったら終了）");
                    self.caller_told = true;
                }
                caller_gone = false;
            }
            // Nor does an export's error go away with the app before it was read.
            if unread == crate::export_job::Unread::Show {
                crate::record(&self.log, "書き出しがエラーで止まったので、書き出しの画面に理由を出しておく（閉じるまで終了しない）");
                self.open_export_window();
            }
            if told {
                caller_gone = false;
            }
            if !closing && (events.quit || caller_gone) {
                if !events.quit {
                    crate::record(&self.log, if self.caller_told { "AIの作り置きが終わり、呼び出し元のアプリも終了しているので終了" } else { "呼び出し元のアプリが終了したので終了" });
                }
                closing = true;
            }
            if closing {
                if self.cache_clear.is_none() { break; }
                self.poll_cache_clear();
                std::thread::sleep(Duration::from_millis(35));
                continue;
            }
            self.poll_install(events.install);
            if self.poll_update(events.update) {
                crate::record(&self.log, "更新のため終了");
                closing = true;
                continue;
            }
            if events.open_update {
                self.open_update_page();
            }
            if let Some(pack) = events.uninstall {
                self.uninstall(pack);
            }
            if events.register_neeview {
                self.register_neeview();
            }
            for change in events.profile {
                self.handle_profile_change(change);
            }
            if events.prebuild_folder {
                self.open_ai_window();
            }
            if events.export_book {
                self.open_export_window();
            }
            if events.toggle_settings_at_start {
                let on = !self.platform.settings_at_start();
                match self.settings.save_setting("settings_at_start", if on { "1" } else { "0" }) {
                    Ok(()) => self.platform.set_settings_at_start(on),
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if events.open_settings {
                if self.cache_clear.is_none() {
                    self.cache_message.clear();
                }
                let view = self.settings_view();
                crate::settings_window::open(view);
                self.settings_view_at = Instant::now();
                self.ai_pages_opened();
            } else if crate::settings_window::hwnd() != 0
                && Instant::now().duration_since(self.settings_view_at) > Duration::from_millis(200)
            {
                let view = self.settings_view();
                crate::settings_window::refresh(&view);
                self.settings_view_at = Instant::now();
            }
            if let Some(save) = events.save {
                self.save_by_key(save);
            }
            self.poll_gif();
            self.update_meter();
            if let Some(i) = events.language {
                self.set_language(i);
            }
            if let Some(all) = events.clear_cache {
                self.request_cache_clear(all, events.clear_cache_confirmed);
            }
            if events.menu_closed {
                self.invalidate("tray menu");
                self.platform.suspend_capture();
                self.next_capture = Instant::now();
            }
            if let Some(choice) = events.device {
                if self.platform.device().key != choice.key {
                    match self.settings.save_setting("device", &choice.key) {
                        Ok(()) => {
                            self.platform.select_device(&choice.key);
                            // "自動" may switch between light and GPU with the device.
                            let profile = self.motion_profile;
                            self.apply_motion_profile(profile, true);
                            self.qwen.configure(self.platform.motion_enabled(), &choice.key, self.platform.motion_lite());
                            crate::rife::set_device(&choice.key);
                            self.invalidate("device");
                            self.platform.suspend_capture();
                            self.next_capture = Instant::now();
                            crate::record(
                                &self.log,
                                &format!("推論デバイスを選択: {}", choice.name),
                            );
                        }
                        Err(e) => self.error(e, Instant::now()),
                    }
                }
            }
            if let Some(model) = events.model {
                if model != self.platform.model() {
                    let saved = if self.book_preset.is_some() { Ok(()) } else { self.settings.save_setting("model", model.setting_id()) };
                    match saved {
                        Ok(()) => {
                            self.platform.select_model(model);
                            self.invalidate("model");
                            self.platform.suspend_capture();
                            self.next_capture = Instant::now();
                            crate::record(
                                &self.log,
                                &format!("着色モデルを選択: {}", model.name()),
                            );
                        }
                        Err(e) => self.error(e, Instant::now()),
                    }
                }
            }
            if let Some(fade) = events.fade.filter(|f| *f != self.platform.fade_time()) {
                match self
                    .settings
                    .save_setting("fade_ms", &fade.millis().to_string())
                {
                    Ok(()) => {
                        self.platform.set_fade_time(fade);
                        crate::record(&self.log, &format!("フェード時間を選択 {}", fade.label()));
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            // `--command=on|off|toggle`: pause or resume the whole app.
            let paused = events.set_paused.unwrap_or(self.paused ^ events.toggle_paused);
            if paused != self.paused {
                self.paused = paused;
                crate::record(&self.log, if paused { "一時停止" } else { "再開" });
                if paused {
                    self.platform.status(tr("一時停止中"));
                } else {
                    self.next_capture = Instant::now();
                }
            }
            // Menu, hotkey and `--command` (absolute or toggled): for every
            // book. Turning one on also drops the open book's opt-out of it.
            let (color_now, motion_now) = (self.color_enabled, self.platform.motion_enabled());
            let color = events.set_color.unwrap_or(color_now ^ events.toggle);
            let motion = events.set_motion.unwrap_or(motion_now ^ events.toggle_motion);
            if events.skip_color.is_some() || events.skip_motion.is_some() {
                let now = Instant::now();
                let mut skip = self.profiles.skip();
                skip.color = events.skip_color.unwrap_or(skip.color);
                skip.motion = events.skip_motion.unwrap_or(skip.motion);
                match self.profiles.save_skip(&self.settings, skip) {
                    Ok(()) => self.apply_modes(self.profiles.effective()),
                    Err(e) => self.error(e, now),
                }
            } else if color != color_now || motion != motion_now {
                // Hotkeys can arrive immediately after switching books. A tray
                // menu may own focus, in which case keep the last reader title.
                let now = Instant::now();
                let selected = self.platform.view().is_none_or(|v| self.select_profile(&v, now));
                if selected {
                    let mut global = self.profiles.defaults();
                    let mut skip = self.profiles.skip();
                    if color != color_now {
                        global.color = color;
                        skip.color &= !color;
                    }
                    if motion != motion_now {
                        global.motion = motion;
                        skip.motion &= !motion;
                    }
                    let saved = self.profiles.save(&self.settings, global).and_then(|()| {
                        if skip != self.profiles.skip() { self.profiles.save_skip(&self.settings, skip) } else { Ok(()) }
                    });
                    match saved {
                        Ok(()) => {
                            let modes = self.profiles.effective();
                            self.apply_modes(modes);
                            let on = |b: bool| tr(if b { "オン" } else { "オフ" });
                            let status = trf("着色：{}　アニメーション：{}", &[&on(modes.color), &on(modes.motion)]);
                            self.platform.notify(&status);
                            crate::record(&self.log, &status);
                        }
                        Err(e) => self.error(e, now),
                    }
                }
            }
            if events.toggle_motion_repeat {
                let repeat = !self.platform.motion_repeat();
                match self
                    .settings
                    .save_setting("motion_repeat", if repeat { "1" } else { "0" })
                {
                    Ok(()) => {
                        self.platform.set_motion_repeat(repeat);
                        if repeat && self.platform.motion_enabled() && self.playback.is_none() {
                            self.invalidate("motion repeat on");
                            self.next_capture = Instant::now();
                        } else if !repeat
                            && self
                                .playback
                                .as_ref()
                                .is_some_and(|p| p.has_played && Instant::now() < p.start)
                        {
                            self.platform.finish_motion();
                            self.playback = None;
                        }
                        crate::record(
                            &self.log,
                            &format!(
                                "コマの動きをリピート {}",
                                if repeat { "オン" } else { "オフ" }
                            ),
                        );
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if events.toggle_head_bob || events.toggle_shaft_bob || events.toggle_hip_bob {
                let previous = (
                    self.platform.head_bob_aggressive(),
                    self.platform.shaft_bob_aggressive(),
                    self.platform.hip_bob_aggressive(),
                );
                let (mut head, mut shaft, mut hip) = previous;
                for (toggle, key, value) in [
                    (events.toggle_head_bob, "head_bob_aggressive", &mut head),
                    (events.toggle_shaft_bob, "shaft_bob_aggressive", &mut shaft),
                    (events.toggle_hip_bob, "hip_bob_aggressive", &mut hip),
                ] {
                    if !toggle {
                        continue;
                    }
                    let on = !*value;
                    match self.settings.save_setting(key, if on { "1" } else { "0" }) {
                        Ok(()) => {
                            *value = on;
                            crate::record(&self.log, &format!("{key} {}", if on { "オン" } else { "オフ" }));
                        }
                        Err(e) => self.error(e, Instant::now()),
                    }
                }
                if (head, shaft, hip) != previous {
                    self.platform.set_head_bob_aggressive(head);
                    self.platform.set_shaft_bob_aggressive(shaft);
                    self.platform.set_hip_bob_aggressive(hip);
                    self.qwen.set_bob_options(head, shaft, hip);
                    // A setting change should replay even if repeat is disabled.
                    self.last_motion_scene = None;
                    if self.platform.motion_enabled() {
                        self.invalidate("motion detection settings");
                        self.next_capture = Instant::now();
                    }
                }
            }
            if let Some(pace) = events.pace.filter(|p| *p != self.platform.motion_pace()) {
                match self.settings.save_setting("motion_pace", &pace.to_string()) {
                    Ok(()) => {
                        self.platform.set_motion_pace(pace);
                        crate::record(
                            &self.log,
                            &format!(
                                "繰り返し頻度 {}",
                                crate::panel_motion::PACES[usize::from(pace)].0
                            ),
                        );
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if let Some(size) = events.size.filter(|s| *s != self.platform.motion_size()) {
                match self.settings.save_setting("motion_size", &size.to_string()) {
                    Ok(()) => {
                        self.platform.set_motion_size(size);
                        crate::record(
                            &self.log,
                            &format!("動きの大きさ {}", crate::panel_motion::SIZES[usize::from(size)].0),
                        );
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if let Some(strength) = events.strength.filter(|s| *s != self.platform.strength()) {
                self.change_strength(strength, !events.menu_closed);
            }
            if let Some((field, id)) = events.sana_option {
                let mut options = self.platform.sana_options();
                options.0[field] = id;
                match self.settings.save_setting("sana_options", &options.key()) {
                    Ok(()) => {
                        self.platform.set_sana_options(options);
                        if self.platform.model() == crate::engine::Model::Sana
                            && !events.menu_closed
                        {
                            self.invalidate("Sana options");
                            self.next_capture = Instant::now();
                        }
                        crate::record(&self.log, &format!("Sana 設定 {}", options.key()));
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if events.toggle_web {
                let on = !self.platform.web();
                match self
                    .settings
                    .save_setting("web", if on { "1" } else { "0" })
                {
                    Ok(()) => {
                        self.platform.set_web(on);
                        self.invalidate("browser mode");
                        self.platform.suspend_capture();
                        self.next_capture = Instant::now();
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if events.generic {
                if self.platform.select_foreground() {
                    if let Err(e) = self.settings.save_setting("viewer_apps", &self.platform.viewer_setting()) {
                        self.error(e, Instant::now());
                    }
                }
                self.invalidate("manual target");
                self.next_capture = Instant::now();
            }
            // A resume and a page change can arrive in the same poll. Use the
            // newly applied pause, model and color settings to schedule this page.
            if let Some(pages) = events.pages.as_deref().and_then(crate::prefetch::Pages::parse) {
                self.request_prefetch(pages);
            }
            if self.cache_clear.is_some() {
                self.poll_cache_clear();
                std::thread::sleep(Duration::from_millis(35));
                continue;
            }
            self.track(Instant::now());
            // Off screen AI work goes on with no reader to follow (closed or minimized):
            // track() returns early then.
            self.poll_batch_events();
            self.poll_ai_prebuild();
            self.poll_batch();
            self.poll_export();
            self.poll_ai_window();
            self.feed_prefetch(Instant::now());
            let moving = self.scroll.as_ref().is_some_and(|s| s.moving);
            let pause = Duration::from_millis(
                if moving || self.scroll.as_ref().is_some_and(|s| !s.gate.shown()) {
                    15
                } else if self.candidate.as_ref().is_some_and(|c| c.preview.is_some()) {
                    24
                } else if self.fade_started.is_some() || self.reference_fade.is_some() {
                    15
                } else if self
                    .playback
                    .as_ref()
                    .is_some_and(|p| Instant::now() >= p.start && !p.still)
                {
                    if self.platform.gpu_motion_active() {
                        // The GPU frame waits for the screen itself (window_gpu.rs).
                        1
                    } else {
                        let large = self.view.as_ref().is_some_and(|v| big_view(v.width, v.height));
                        let period = motion_period(self.motion_profile.fps60, large);
                        let spent = u64::try_from(tick.elapsed().as_millis()).unwrap_or(u64::MAX);
                        period.saturating_sub(spent).max(4)
                    }
                } else if self.view.as_ref().is_some_and(|v| v.kind == crate::browser::ReaderKind::NeeView)
                    && self.platform.capture_pending() && self.candidate.as_ref().is_none_or(|c| c.frame.is_some()) {
                    12
                } else if self.view.is_some() {
                    35
                } else {
                    180
                },
            );
            if (self.tint.is_some() || self.scroll.is_some()) && self.platform.capture_name() == "WGC" {
                self.platform.wait_frame(pause);
            } else {
                std::thread::sleep(pause);
            }
            tick = Instant::now();
        }
        self.platform.hide();
    }
}
pub fn run(data: &Path, runtime: PathBuf) -> Result<(), String> {
    crate::rife::set_runtime(&runtime);
    let compare_display = std::env::args().any(|a| a == "--verify-display");
    let fresh = !data.join("ComiColorMate.sqlite3").exists();
    let settings = crate::store::Store::open(&data.join("ComiColorMate.sqlite3"))?;
    let welcome = crate::welcome::due(
        fresh,
        std::env::args().any(|a| a.starts_with("--only=")),
        settings.setting(crate::welcome::KEY)?.as_deref(),
    );
    if welcome {
        settings.save_setting(crate::welcome::KEY, "1")?;
    }
    let key = settings
        .setting("device")?
        .unwrap_or_else(|| crate::gpu::AUTO.into());
    let selected = settings.setting("model")?;
    let has_sana = crate::engine::sana::installed(&runtime);
    let has_int8 = crate::engine::Model::int8_file(&runtime).is_file();
    let has_light = crate::engine::Model::light_installed(&runtime);
    let model = crate::engine::Model::ALL
        .into_iter()
        .find(|m| {
            Some(m.setting_id()) == selected.as_deref()
                && (*m != crate::engine::Model::Int8 || has_int8)
                && (*m != crate::engine::Model::Sana || has_sana)
                && (*m != crate::engine::Model::LightV6 || has_light)
        })
        .unwrap_or(crate::engine::Model::ColorUnet);
    let web = settings.setting("web")?.as_deref() != Some("0");
    // v0.4.0: the fade is fixed at 0.375 s.
    let fade = FadeTime::Standard;
    let strength = settings
        .setting("strength_percent")?
        .and_then(|v| v.parse().ok())
        .filter(|v| STRENGTHS.contains(v))
        .unwrap_or(45);
    let sana = settings
        .setting("sana_options")?
        .and_then(|v| crate::engine::sana::Options::parse(&v))
        .unwrap_or_default();
    let defaults = Profiles::load_defaults(&settings)?;
    let language = settings.setting("ui_language")?.unwrap_or_default();
    let theme = settings.setting("ui_theme")?.unwrap_or_default();
    crate::look::set_theme(crate::look::THEMES.iter().position(|t| *t == theme).unwrap_or(0));
    crate::i18n::set(crate::i18n::choose(Some(&language)));
    // Before anything is started: undoing a half-done update ends this process.
    let recovery = crate::app_update::recover_at_start(data, &settings, &data.join("ComiColorMate.log"));
    if recovery == crate::app_update::Recovery::Quit {
        return Ok(());
    }
    let mut platform = Platform::new(
        compare_display,
        &key,
        model,
        has_int8,
        has_light,
        web,
        fade,
        strength,
        has_sana,
        sana,
        defaults.motion,
        settings.setting("motion_repeat")?.as_deref() != Some("0"),
    )?;
    platform.set_language(crate::i18n::SETTINGS.iter().position(|s| *s == language).unwrap_or(0));
    platform.set_motion_pace(
        settings
            .setting("motion_pace")?
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| usize::from(*v) < crate::panel_motion::PACES.len())
            .unwrap_or(crate::panel_motion::DEFAULT_PACE),
    );
    platform.set_motion_size(
        settings
            .setting("motion_size")?
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| usize::from(*v) < crate::panel_motion::SIZES.len())
            .unwrap_or(crate::panel_motion::DEFAULT_SIZE),
    );
    platform.set_head_bob_aggressive(settings.setting("head_bob_aggressive")?.as_deref() == Some("1"));
    platform.set_shaft_bob_aggressive(settings.setting("shaft_bob_aggressive")?.as_deref() == Some("1"));
    platform.set_hip_bob_aggressive(settings.setting("hip_bob_aggressive")?.as_deref() == Some("1"));
    platform.set_packs(crate::installer::Pack::Motion.ready(data),has_sana);
    platform.load_viewer_setting(&settings.setting("viewer_apps")?.unwrap_or_default());
    platform.set_settings_at_start(settings.setting("settings_at_start")?.as_deref() == Some("1"));
    if let Some(only) = std::env::args().find_map(|a| a.strip_prefix("--only=").map(str::to_owned)) {
        // Started from another program's script (main.rs start_with); not saved.
        crate::record(&data.join("ComiColorMate.log"), &format!("{only} だけを対象に起動（--only）"));
        platform.set_only_exe(Some(only));
        if let Some(pid) = std::env::args().find_map(|a| a.strip_prefix("--caller-pid=").and_then(|p| p.parse().ok())) {
            platform.watch_caller(pid);
        }
    }
    let mut profiles = Profiles::new(defaults);
    let initial = match platform.view() {
        Some(view) => profiles.select(&settings, view.kind, &view.title)?.unwrap_or(defaults),
        None => defaults,
    };
    platform.set_motion_enabled(initial.motion);
    let log = data.join("ComiColorMate.log");
    crate::record(
        &log,
        &format!(
            "起動 / 推論設定: {} / {} / フェード {} / 濃さ {strength}% / コマの動き {} / リピート {}",
            platform.device().name,
            model.name(),
            fade.label(),
            if platform.motion_enabled() { "オン" } else { "オフ" },
            if platform.motion_repeat() { "オン" } else { "オフ" }
        ),
    );
    let worker = Worker::start(runtime, data.join("ComiColorMate.sqlite3"), log.clone())?;
    let qwen = crate::qwen::Worker::new(data)?;
    // Where the AI parts were made while that was a setting of its own: before
    // anything kept from then is read.
    crate::settings::set_old_place(settings.setting("ai_place").ok().flatten().as_deref() == Some("comfy"));
    let motion_profile = load_global_profile(&settings, data, &platform)?;
    let ai_binding_salt = match settings.setting("ai_tuning_salt_v1")?.and_then(|s| s.parse::<u64>().ok()) {
        Some(n) => n,
        None => {
            use std::hash::{BuildHasher, Hasher};
            let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
            settings.save_setting("ai_tuning_salt_v1", &n.to_string())?;
            n
        }
    };
    let ai_prompt_active = settings.setting("ai_prompt_default_v1")?.as_deref()
        .and_then(|id| u64::from_str_radix(id, 16).ok());
    let ai_tuning_free = settings.setting("ai_tuning_free").ok().flatten().as_deref()
        .and_then(crate::ai_window::Tuning::decode).unwrap_or_default();
    apply_profile_to(&mut platform, &qwen, &motion_profile, crate::lite::installed(data));
    let now = Instant::now();
    let session_tag = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    );
    let prefetch_pages = settings.setting("prefetch_pages").ok().flatten()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| PREFETCH_PAGES.contains(n))
        .unwrap_or(4);
    let comfy_shares_gpu = settings.setting("ai_comfy_this_gpu").ok().flatten().as_deref() == Some("1");
    crate::ai_loop::set_comfy_shares_gpu(comfy_shares_gpu);
    // "" until one is typed: the field shows its hint.
    let comfy_address = settings.setting("ai_comfy_address").ok().flatten()
        .and_then(|a| crate::comfy::kept_address(&a))
        .unwrap_or_default();
    crate::ai_loop::set_comfy(crate::comfy::connect_address(&comfy_address));
    crate::ai_loop::set_comfy_seed(settings.setting("ai_comfy_seed").ok().flatten().and_then(|s| s.parse().ok()).unwrap_or(0));
    let no_update_check = std::env::args().any(|a| a == "--no-update-check");
    let mut updates = crate::app_update::Updates::new(data, &log, &settings, no_update_check);
    if recovery == crate::app_update::Recovery::GaveUp {
        updates.gave_up();
    }
    let mut app = Reader {
        updates,
        cache_clear: None,
        cache_quiet: false,
        language: crate::i18n::SETTINGS.iter().position(|s| *s == language).unwrap_or(0),
        cache_message: String::new(),
        gif: None,
        gif_wait: None,
        gif_message: String::new(),
        bars: Bars::default(),
        playing: Playing::default(),
        plays: None,
        plays_check: None,
        titled: Default::default(),
        resting: None,
        pages_at: None,
        gif_path: None,
        installer: None,
        settings,
        platform,
        worker,
        qwen,
        color_enabled: initial.color,
        profiles,
        view: None,
        book: String::new(),
        identity_check: now,
        session_tag,
        scope_title: String::new(),
        cache_target: None,
        color_page: None,
        tint: None,
        scroll: None,
        other_changes: std::collections::VecDeque::new(),
        pick_message: String::new(),
        pages: None,
        pages_tried: None,
        prefetch_queue: Default::default(),
        motion_queue: Default::default(),
        motion_span: 1,
        motion_screen: None,
        motion_capture: None,
        page_places: None,
        ai_wait_logged: 0,
        prefetch_pages,
        script_outdated: false,
        comfy_shares_gpu,
        comfy_address,
        comfy_check: None,
        comfy_status: String::new(),
        page_changed: Instant::now(),
        capture_resume: None,
        candidate: None,
        generation: 0,
        fade_started: None,
        reference_fade: None,
        playback: None,
        played: None,
        ai_loop: None,
        replay_cache: ReplayCache::default(),
        ai_rerun: None,
        ai_shown: None,
        ai_typed: None,
        ai_rerun_expression: 0,
        ai_last_rerun: None,
        comfy_note: String::new(),
        comfy_view_at: now,
        ai_saved_preview: None,
        ai_save_task: None,
        ai_save_status: None,
        ai_tuning: ai_tuning_free,
        ai_tuning_free,
        ai_binding_salt,
        ai_binding_source: None,
        ai_bound_expression: ai_tuning_free.expression,
        ai_bound_make: None,
        ai_menu_make: None,
        ai_draft_kept: None,
        ai_binding_make: None,
        ai_prompt_active,
        ai_prompt_bound: None,
        ai_prompt_draft: ai_prompt_active,
        ai_prompt_task: None,
        ai_prompt_status: None,
        ai_prompt_import: None,
        prebuild_queue: Default::default(),
        prebuild: None,
        ahead_skipped: None,
        prebuild_skipped: None,
        batch: None,
        batch_ready: Default::default(),
        batch_sent: Vec::new(),
        batch_pick: None,
        view_box: None,
        reader_view: None,
        batch_prefs: None,
        batch_message: String::new(),
        export: Default::default(),
            export_lending: None,
        ai_view_at: Instant::now(),
        caller_told: false,
        caller_checked: Instant::now(),
        qwen_held: std::collections::VecDeque::new(),
        batch_scan_stop: None,
        ai_card: None,
        last_motion_scene: None,
        motion_profile,
        book_preset: None,
        preset_globals: None,
        presets: None,
        fast_task: None,
        fast_error: None,
        profile_loaded_for: None,
        profile_books: None,
        settings_view_at: now,
        color_estimate: crate::meter::Estimate::new(4.),
        motion_estimate: crate::meter::Estimate::new(3.),
        judged: None,
        judge_asked: None,
        judge_shown: None,
        prefetch_total: 0,
        prefetch_seen: None,
        cache_bytes: (0, now - Duration::from_secs(60)),
        paused: false,
        motion_frozen: None,
        ai_hold: None,
        ai_ahead: None,
        ai_ahead_wait: None,
        recent_pages: std::collections::VecDeque::new(),
        log,
        next_capture: now,
        last_err: None,
    };
    app.load_motion_profile(true);
    if let Some(tab) = app.settings.setting("settings_window_tab").ok().flatten().and_then(|v| v.trim().parse().ok()) {
        crate::settings_window::start_tab(tab);
    }
    if app.platform.settings_at_start() {
        let view = app.settings_view();
        crate::settings_window::open(view);
        app.settings_view_at = Instant::now();
        app.ai_pages_opened();
    }
    if welcome {
        crate::welcome::open(app.language);
    } else {
        app.platform
            .notify(tr("NeeViewや対応ブラウザを前面にすると、作品ごとの設定で着色やアニメーションを表示します。"));
    }
    let data_dir = data.to_path_buf();
    let log = app.log.clone();
    std::thread::spawn(move || {
        crate::fast_pack::clean(&data_dir);
        if let Err(e) = crate::fast_pack::refresh(&data_dir) {
            crate::record(&log, &format!("高速版のグラフ更新: {e}"));
        }
    });
    if recovery == crate::app_update::Recovery::GaveUp {
        app.platform.notify(crate::app_update::not_recovered());
    }
    // Started: a waiting updater keeps this version.
    crate::update::write_ok(data);
    app.run();
    crate::record(&app.log, "終了");
    Ok(())
}

/// A colored browser page being scrolled, or at rest until its new part is painted.
struct Scroll {
    base: Arc<crate::scroll::Base>,
    strip: Area,
    found: crate::scroll::Found,
    pace: crate::scroll::Pace,
    gate: crate::scroll::Gate,
    moving: bool,
    moved: Instant,
    last: Option<crate::window::Frame>,
    drawn: bool,
    began: Instant,
    rested: Option<Instant>,
    /// What laying the colors over a capture took last.
    draw_ms: f32,
    /// Times the colors were taken away, and how late each picture was (ms), for the log.
    hidden: u32,
    delays: Vec<f32>,
}
/// How long after its capture (100 ns) a picture finished now is on the screen, in ms:
/// the compositor shows it with the next refresh (measured: about 17 ms in all where
/// the picture itself is ready at once).
fn late(stamp: i64) -> f32 {
    (crate::window::clock_100ns() - stamp) as f32 / 10_000. + 20.
}
impl Scroll {
    fn report(&self, what: &str) -> String {
        let mut delays = self.delays.clone();
        delays.sort_by(f32::total_cmp);
        let at = |part: usize| delays.get(delays.len() * part / 10).copied().unwrap_or(0.);
        format!("スクロール {what} {}ms 位置{} 描画{}回 遅れ中央{:.0} 9割{:.0}ms 消した回数{} 色{}", self.began.elapsed().as_millis(),
            self.found.at, delays.len(), at(5), at(9), self.hidden, if self.drawn { "あり" } else { "なし" })
    }
}

/// Whether a view is big enough for its frames to take long (1920x1080 is).
pub(crate) fn big_view(width: u32, height: u32) -> bool {
    u64::from(width) * u64::from(height) > 2_000_000
}
/// Milliseconds from one motion frame to the next. Big views stay slower however
/// quickly their frames are made: painting them loads the GPU, and the graphics
/// driver stopped answering once with a 2707x1683 view at the faster pace.
pub(crate) fn motion_period(fps60: bool, large: bool) -> u64 {
    match (fps60, large) {
        (true, false) => 16,
        (true, true) => 24,
        (false, false) => 33,
        (false, true) => 40,
    }
}
/// The page itself when it is in color from the start: the colored half of a
/// spread with one color page. None for black and white, blank and web pages.
fn color_original(book: &str, info: &scene::Scene, frame: &Arc<Frame>) -> Option<Arc<Frame>> {
    if book.starts_with("web:") || info.blank {
        return None;
    }
    let wide = frame.width as f64 / frame.height as f64 >= 1.14;
    if wide && info.left_color != info.right_color {
        let half = crate::layout::halves(frame)[usize::from(!info.left_color)].extract(frame);
        return scene::inspect(half.width, half.height, &half.rgb).is_some_and(|s| s.is_color).then(|| Arc::new(half));
    }
    info.is_color.then(|| Arc::clone(frame))
}
fn next_preset_id(presets: &[u32], named: &[u32]) -> u32 {
    presets.iter().chain(named).max().map_or(1, |id| id.saturating_add(1))
}

fn reader_ahead_span(now: &crate::prefetch::Pages, previous: Option<&crate::prefetch::Pages>, next: &[String]) -> usize {
    if now.view.len() == 1 && previous.is_some_and(|p| {
        now.pid != 0 && now.pid == p.pid && now.book == p.book
            && p.view.len() == 2 && next.starts_with(&p.view)
    }) { 2 } else { now.view.len().clamp(1, 2) }
}

fn is_immediate_ahead(next: &[String], view_count: usize, candidate: &[String]) -> bool {
    let n = view_count.clamp(1, 2).min(next.len());
    n != 0 && (candidate == &next[..n]
        || (n == 2 && candidate.len() == 2 && candidate[0] == next[1] && candidate[1] == next[0]))
}

/// How many pages before a screen's first page, when all of it is still to come.
fn pages_to_come(next: &[String], screen: &[String]) -> Option<usize> {
    let at: Option<Vec<usize>> = screen.iter().map(|p| next.iter().position(|n| n == p)).collect();
    at?.into_iter().min()
}

#[cfg(test)]
mod scheduling_tests {
    #[test]
    fn a_folders_screens_are_sent_side_by_side_only_to_another_gpu() {
        use super::{batch_reads_on, screen_time, BATCH_SENT};
        assert!((0..BATCH_SENT).all(|sent| batch_reads_on(true, 0, sent, false)));
        assert!(!batch_reads_on(true, 0, BATCH_SENT, false), "enough are waiting there");
        assert!(!batch_reads_on(true, 1, 0, false), "one read is to be sent first");
        assert!(!batch_reads_on(true, 0, 0, true), "the reader's own comes first");
        // On this PC's GPU one after the other, as before.
        assert!(batch_reads_on(false, 0, 0, false) && !batch_reads_on(false, 0, 1, false) && !batch_reads_on(false, 0, 0, true));
        // Two screens begun together and done 20 and 30 seconds later took 30 in all.
        let t = std::time::Instant::now();
        let at = |s| t + std::time::Duration::from_secs(s);
        assert_eq!((screen_time(t, None, at(20)) + screen_time(t, Some(at(20)), at(30))).as_secs(), 30);
        // A pause between two screens is not counted.
        assert_eq!(screen_time(at(100), Some(at(20)), at(130)).as_secs(), 30);
    }

    #[test]
    fn only_pages_to_come_are_made_while_reading() {
        let next: Vec<String> = ["p3", "p4", "p5"].map(Into::into).into();
        let screen = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
        assert_eq!(super::pages_to_come(&next, &screen(&["p3"])), Some(0));
        assert_eq!(super::pages_to_come(&next, &screen(&["p5", "p4"])), Some(1));
        assert_eq!(super::pages_to_come(&next, &screen(&["p2", "p3"])), None);
        assert_eq!(super::pages_to_come(&next, &[]), None);
    }

    #[test]
    fn a_new_preset_never_takes_a_number_a_book_still_names() {
        assert_eq!(super::next_preset_id(&[], &[]), 1);
        assert_eq!(super::next_preset_id(&[1, 2], &[1, 2, 2]), 3);
        // Preset 3 was deleted; a book on it goes on with the global settings.
        assert_eq!(super::next_preset_id(&[1, 2], &[3]), 4);
    }

    #[test]
    fn a_big_view_keeps_its_slower_pace() {
        use super::{big_view, motion_period};
        assert!(!big_view(1000, 2000) && big_view(1920, 1080) && big_view(3840, 2160));
        assert_eq!((motion_period(false, false), motion_period(true, false)), (33, 16));
        assert_eq!((motion_period(false, true), motion_period(true, true)), (40, 24));
    }

    #[test]
    fn only_pages_in_color_from_the_start_can_be_chosen_for_the_colors() {
        use std::sync::Arc;
        let page = |w: u32, h: u32, color: &dyn Fn(u32) -> [u8; 3]| {
            Arc::new(crate::window::Frame { width: w, height: h, rgb: (0..w * h).flat_map(|i| color(i % w)).collect() })
        };
        let pick = |book: &str, f: &Arc<crate::window::Frame>| {
            super::color_original(book, &crate::scene::inspect(f.width, f.height, &f.rgb).unwrap(), f)
        };
        let (pink, gray) = ([235u8, 110, 160], [120u8; 3]);
        let stripes = |x: u32, c: [u8; 3]| if x / 10 % 2 == 0 { c } else { [250; 3] };
        let color = page(120, 160, &|x| stripes(x, pink));
        assert!(Arc::ptr_eq(&pick("book:a", &color).unwrap(), &color));
        assert!(pick("web:a", &color).is_none());
        assert!(pick("book:a", &page(120, 160, &|x| stripes(x, gray))).is_none());
        // A spread with one color page gives that page only.
        for left in [true, false] {
            let spread = page(240, 160, &|x| stripes(x, if (x < 120) == left { pink } else { gray }));
            let half = pick("book:a", &spread).unwrap();
            assert!(half.width <= 125 && half.height == 160, "{}", half.width);
            assert!(crate::palette::Palette::learn(&half).is_some());
        }
    }

    #[test]
    fn local_bindings_have_no_title_and_separate_books_and_pages() {
        let b = super::tuning_key(123, r"book:M:\private\volume.cbz", None);
        let p = super::tuning_key(123, r"book:M:\private\volume.cbz", Some("p1"));
        assert!(!b.contains("private") && !p.contains("volume"));
        assert_ne!(b, p);
        assert_ne!(p, super::tuning_key(123, r"book:M:\private\volume.cbz", Some("p2")));
        assert_ne!(p, super::tuning_key(456, r"book:M:\private\volume.cbz", Some("p1")));
    }
    #[test]
    fn returning_to_exact_view_reuses_shared_frames_but_off_never_reads_them() {
        use super::{use_ai_replay, ReplayCache, ReplayKey, ReplayScreen, Area};
        use crate::settings::MotionProfile;
        let on = MotionProfile { ai_loop: true, ai_draft_only: false, ..Default::default() };
        let off = MotionProfile { ai_loop: false, ..on };
        let area = Area { x: 5, y: 2, w: 8, h: 8 };
        let key = || ReplayKey { book: "sample".into(), exact: "page pixels".into(), area, profile: on, expression: 0, prompt: None, saved: None, recipe: String::new() };
        let part = crate::ai_loop::Part {
            cue: 0, area, rect: (0, 0, 8, 8), frame_ms: 80,
            frames: vec![vec![33; 8 * 8 * 4]].into(), shown: std::time::Instant::now(),
            eyes: Vec::new(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false,
        };
        let mut cache = ReplayCache::default();
        cache.remember(ReplayScreen { key: key(), base: 12, cues: Vec::new(), parts: vec![part.clone()], bytes: 0 });
        let on_enabled = use_ai_replay(&on, true, false);
        assert!(on_enabled);
        let hit = cache.get(on_enabled, &key(), || 12).unwrap();
        assert!(std::sync::Arc::ptr_eq(&hit.parts[0].frames, &part.frames));
        assert!(cache.get(use_ai_replay(&off, true, false), &key(), || panic!("OFF must not hash a frame")).is_none());
        assert!(cache.get(on_enabled, &key(), || 13).is_none()); // Same page, different base colors/pixels.
        let other_size = ReplayKey { area: Area { w: 7, ..area }, ..key() };
        assert!(cache.get(on_enabled, &other_size, || panic!("wrong size must not hash a frame")).is_none());
        let other_book = ReplayKey { book: "other".into(), ..key() };
        assert!(cache.get(on_enabled, &other_book, || panic!("wrong book must not hash a frame")).is_none());
        let other_mode = ReplayKey { profile: MotionProfile { ai_make: AiMake::LocalFaces, ..on }, ..key() };
        assert!(cache.get(on_enabled, &other_mode, || panic!("wrong mode must not hash a frame")).is_none());
        for i in 0..8 {
            cache.remember(ReplayScreen { key: ReplayKey { exact: format!("page {i}"), ..key() },
                base: 12, cues: Vec::new(), parts: vec![part.clone()], bytes: 0 });
        }
        assert_eq!(cache.0.len(), ReplayCache::SCREENS);
        assert!(cache.get(on_enabled, &key(), || panic!("old entry must be dropped")).is_none());
    }
    #[test]
    fn one_page_cover_only_inherits_a_spread_observed_as_exactly_next() {
        use crate::prefetch::Pages;
        let now = Pages { pid: 10, book: "b.zip".into(), version: 2, view: vec!["cover".into()], next: vec!["p2".into(), "p3".into(), "p4".into()] };
        let pair = |pid, book: &str, view: &[&str]| Pages { pid, book: book.into(), version: 2, view: view.iter().map(|p| (*p).to_owned()).collect(), next: vec![] };
        assert_eq!(super::reader_ahead_span(&now, Some(&pair(10, "b.zip", &["p2", "p3"])), &now.next), 2);
        assert_eq!(super::reader_ahead_span(&now, Some(&pair(11, "b.zip", &["p2", "p3"])), &now.next), 1);
        assert_eq!(super::reader_ahead_span(&now, Some(&pair(10, "c.zip", &["p2", "p3"])), &now.next), 1);
        assert_eq!(super::reader_ahead_span(&now, Some(&pair(10, "b.zip", &["p3", "p4"])), &now.next), 1);
        assert_eq!(super::reader_ahead_span(&now, None, &now.next), 1);
    }
    #[test]
    fn foreground_identity_uses_only_the_complete_immediate_next_screen() {
        let names = ["book/p2", "book/p3", "book/p4", "book/p5"].map(str::to_owned);
        assert!(super::is_immediate_ahead(&names, 1, &names[..1]));
        assert!(super::is_immediate_ahead(&names, 2, &names[..2]));
        assert!(super::is_immediate_ahead(&names, 2, &[names[1].clone(), names[0].clone()]));
        assert!(!super::is_immediate_ahead(&names, 2, &[names[1].clone(), names[1].clone()]));
        assert!(!super::is_immediate_ahead(&names, 2, &names[..1]));
        assert!(!super::is_immediate_ahead(&names, 2, &names[2..]));
        assert!(!super::is_immediate_ahead(&names, 1, &["other/p2".into()]));
        assert!(!super::is_immediate_ahead(&[], 1, &[]));
        assert!(super::is_immediate_ahead(&names[..1], 2, &names[..1]));
    }

    use super::*;
    #[test]
    fn temporary_motion_releases_once_without_extending_the_handoff() {
        let t = Instant::now();
        let panel = Area { x: 0, y: 0, w: 200, h: 200 };
        let cue = crate::panel_motion::Cue::grounded(panel, panel, "bob").unwrap();
        let mut preview = Preview { cue, start: t, release: None };
        assert_eq!(preview.strength(t, false), 0.55);
        let resolved = t + Duration::from_millis(190);
        assert_eq!(preview.strength(resolved, true), 0.55);
        let half = preview.strength(resolved + Duration::from_millis(32), true);
        assert!(half > 0.25 && half < 0.30);
        assert_eq!(preview.strength(resolved + Duration::from_millis(66), true), 0.);
    }
    #[test]
    fn a_colour_page_is_one_picture_whatever_is_beside_it() {
        use crate::qwen::Place;
        let a = |x, y, w, h| Area { x, y, w, h };
        let cue = |p: Area| {
            let scene = crate::panel_motion::Scene::parse("P calm 0 0 48 32 1 1 ff ff 24 16 100 0", 48, 32).unwrap();
            crate::panel_motion::Cue::grounded(p, a(p.x, p.y, 48, 32), "sway").unwrap().with_scene(Some(Arc::new(scene)))
        };
        // On a screen with margins: a picture on the right, three panels on the left.
        let (left, right) = (a(100, 0, 1200, 1680), a(1300, 0, 1200, 1680));
        let picture = cue(a(1302, 2, 1190, 1670));
        let comic = [cue(a(110, 10, 1100, 500)), cue(a(110, 560, 1100, 500)), cue(a(110, 1110, 1100, 500))];
        let place = |area, color| Place { area, color };
        let mut both = vec![picture.clone()];
        both.extend(comic.iter().cloned());
        assert_eq!(whole_cues(&both, &[place(left, true), place(right, true)], true, 2590, 1680), [true, false, false, false]);
        assert_eq!(whole_cues(&both, &[place(left, true), place(right, false)], true, 2590, 1680), [false; 4], "a black and white page");
        assert_eq!(whole_cues(&both[..1], &[place(right, true)], false, 2590, 1680), [true], "alone, the margins do not count");
        // Two pictures side by side: each is one, also when their panels touch.
        let two = [picture, cue(a(102, 2, 1190, 1670))];
        assert_eq!(whole_cues(&two, &[place(left, true), place(right, true)], true, 2590, 1680), [true, true]);
        assert_eq!(whole_cues(&two[1..], &[place(left, false), place(right, true)], true, 2590, 1680), [false]);
        // Files unknown: the screen, as before.
        assert_eq!(whole_cues(&both, &[], true, 2590, 1680), [false; 4]);
        assert_eq!(whole_cues(&two, &[], true, 2590, 1680), [true, true]);
        assert_eq!(whole_cues(&two, &[], false, 2590, 1680), [false, false]);
    }
    #[test]
    fn a_wide_cg_split_into_two_touching_panels_is_one_picture() {
        let a = |x, y, w, h| Area { x, y, w, h };
        // Overlapping halves of one CG, and halves 4 px apart.
        assert!(one_picture(&[a(1176, 0, 1435, 1685), a(0, 0, 1951, 1682)], 2615, 1707));
        assert!(one_picture(&[a(1682, 1, 932, 1678), a(2, 0, 1676, 1679)], 2615, 1681));
        assert!(one_picture(&[a(34, 1, 2413, 1675)], 2615, 1679));
        // Two pages with a gutter, one page of a spread, a paneled page.
        assert!(!one_picture(&[a(1588, 1, 937, 1676), a(0, 1, 1507, 1676)], 2525, 1677));
        assert!(!one_picture(&[a(1307, 0, 1151, 1678)], 2615, 1681));
        assert!(!one_picture(&[a(0, 0, 900, 900), a(905, 0, 900, 900), a(0, 905, 1805, 700)], 1805, 1605));
    }
    #[test]
    fn intermediate_neeview_frames_do_not_count_as_separate_turns() {
        let age = Some(Duration::from_millis(111));
        assert!(!count_turn(true, true, age));
        assert!(count_turn(true, false, age));
        assert!(count_turn(false, true, age));
        assert!(count_turn(true, true, Some(TURN_TRANSITION)));
        assert!(count_turn(true, true, None));
    }

    #[test]
    fn cached_motion_can_replay_early_but_churn_still_blocks_inference() {
        assert_eq!(page_delays(true, 1, false, true), (REPLAY_CHECK, NEEVIEW_SETTLE));
        assert_eq!(page_delays(true, 4, false, true), (REPLAY_CHECK, CHURN_SETTLE));
        assert_eq!(page_delays(false, 4, false, true), (CHURN_SETTLE, CHURN_SETTLE));
        assert_eq!(page_delays(true, 4, false, false), (CHURN_SETTLE, CHURN_SETTLE));
        assert_eq!(page_delays(false, 1, false, true), (SETTLE, SETTLE));
    }

    #[test]
    fn rapid_turns_wait_for_stillness_even_on_a_color_cache_hit() {
        assert_eq!(page_settle(1, true), Duration::ZERO);
        assert_eq!(page_settle(1, false), SETTLE);
        for cached in [false, true] {
            assert_eq!(page_settle(3, cached), CHURN_SETTLE);
        }
    }

    #[test]
    fn an_old_native_call_blocks_both_work_types_until_it_finishes() {
        for page_ready in [false, true] {
            for motion_waiting in [false, true] {
                for (color_idle, motion_idle) in [(false, true), (true, false), (false, false)] {
                    assert_eq!(page_work(color_idle, motion_idle, page_ready, motion_waiting, false), PageWork::Wait);
                }
            }
        }
        assert_eq!(page_work(true, true, true, false, false), PageWork::StartPage);
        assert_eq!(page_work(true, true, false, true, false), PageWork::StartMotion);
        assert_eq!(page_work(true, true, false, false, false), PageWork::Wait);
    }

    #[test]
    fn a_page_in_memory_does_not_wait_for_motion() {
        assert_eq!(page_work(true, false, true, false, true), PageWork::StartPage);
        // Motion still waits for its own worker; the color worker still blocks.
        assert_eq!(page_work(true, false, false, true, true), PageWork::Wait);
        assert_eq!(page_work(false, false, true, false, true), PageWork::Wait);
        assert_eq!(page_work(false, true, true, false, true), PageWork::Wait);
    }

    /// Finding a page in a rar or 7z book can take many seconds, and this runs where
    /// the overlay, the tray and the keys are served.
    #[test]
    fn remembered_pages_of_a_packed_book_are_not_read_on_the_main_loop() {
        let page = image::RgbImage::from_fn(160, 100, |x, y| image::Rgb([(x * 7) as u8, (y * 9) as u8, (x + y) as u8]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(page.clone())
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageOutputFormat::Png).unwrap();
        let Some((dir, packed)) = crate::tar_archive::tests::make_7z("restore-pages", &[("1.png", &png)]) else { return };
        let shown = crate::prefetch::render(200, 100, [0; 3], &[&crate::window::Frame { width: 160, height: 100, rgb: page.into_raw() }]);
        let view = View { hwnd: 1, pid: 123, x: 0, y: 0, width: 200, height: 100,
            title: String::new(), kind: crate::browser::ReaderKind::NeeView };
        for (book, read) in [(dir.join("src"), true), (packed, false)] {
            let pages = crate::prefetch::Pages { book: book.display().to_string(),
                view: vec![book.join("1.png").display().to_string()], ..Default::default() };
            crate::prefetch::remember(&dir.join("neeview-pages.txt"), &pages).unwrap();
            let found = super::restore_pages(&dir.join("test.log"), &format!("book:{}", book.display()), &view, &shown, &mut None);
            assert_eq!(found.is_some(), read, "{}", book.display());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cli_prefetch_belongs_to_the_active_neeview_process_and_book() {
        use crate::browser::ReaderKind;
        let mut view = View { hwnd: 1, pid: 123, x: 0, y: 0, width: 800, height: 600,
            title: String::new(), kind: ReaderKind::NeeView };
        let pages = crate::prefetch::Pages { pid: 123, book: "D:/Books/A.cbz".into(),
            ..Default::default() };
        assert!(reader_pages(&pages, &view, r"book:d:\books\a.cbz"));
        assert!(reader_pages(&pages, &view, "title:a.cbz"));
        assert!(!reader_pages(&pages, &view, "book:d:/books/b.cbz"));
        view.pid = 321;
        assert!(!reader_pages(&pages, &view, "title:a.cbz"));
        view.pid = 123;
        view.kind = ReaderKind::Chrome;
        assert!(!reader_pages(&pages, &view, "title:a.cbz"));
    }
    #[test]
    fn a_page_that_plays_by_itself_is_left_alone_until_it_is_still() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut p = Playing::default();
        // A GIF at about 8 changes a second.
        let began = (0..40).map(|i| i * 120).find(|ms| p.changed("a.gif", at(*ms)));
        assert_eq!(began, Some(2040));
        assert!((1..20).all(|i| p.goes_on("a.gif", i, at(2040 + 250 * i))));
        assert!(p.goes_on("a.gif", 19, at(2040 + 250 * 19 + 900)));
        assert!(!p.goes_on("a.gif", 19, at(2040 + 250 * 19 + 1000)), "still again");
        // Turning pages quickly, or a change now and then, is reading.
        assert!((0..60).all(|i| !p.changed(&format!("page {}", i / 4), at(9000 + i * 100))));
        assert!((0..20).all(|i| !p.changed("a.zip", at(30000 + i * 800))));
        // The next page ends it at once.
        assert!((0..40).any(|i| p.changed("b.gif", at(60000 + i * 100))));
        assert!(!p.goes_on("c.jpg", 1, at(64000)));
    }
    #[test]
    fn the_first_page_is_named_by_the_title() {
        let books = ["Z:\\b.zip".to_owned()];
        assert_eq!(titled_files("b.zip (3/9) - 003.webp", &books), ["Z:\\b.zip\\003.webp"]);
        // A name with the same dash in it: one of them is the file.
        assert_eq!(titled_files("b (3/9) - a - 3.gif", &books), ["Z:\\b.zip\\a - 3.gif", "Z:\\b.zip\\3.gif"]);
        assert_eq!(titled_files("b (8 / 99) - 8.webp | 9.webp", &books), ["Z:\\b.zip\\8.webp", "Z:\\b.zip\\9.webp"]);
        assert!(titled_files("b.zip", &books).is_empty() && titled_files("b - 3.gif", &[]).is_empty());
    }
    #[test]
    fn a_window_left_alone_is_looked_at_again_when_another_page_is_up() {
        let mut rest = Resting { window: 1, title: "a (1/9)".into() };
        let ago = |ms| Some(Duration::from_millis(ms));
        assert!(rest.holds(1, "a (1/9)", ago(60_000)));
        assert!(!rest.holds(2, "a (1/9)", ago(60_000)), "another window");
        // The title follows the pages NeeView just named.
        assert!(rest.holds(1, "a (2/9)", ago(300)) && rest.holds(1, "a (2/9)", ago(9_000)));
        // Another book's cover, not named.
        assert!(!rest.holds(1, "b (1/20)", ago(9_000)));
        assert!(!rest.holds(1, "b (1/20)", None));
    }

    #[test]
    fn a_playing_page_is_told_from_a_still_one_without_the_bars() {
        let f = |bar: u8, page: u8| crate::window::Frame { width: 5, height: 7, rgb: [vec![bar; 15], vec![9; 74], vec![page], vec![bar; 15]].concat() };
        let rows = Area { x: 0, y: 1, w: 5, h: 5 };
        assert_eq!(crate::layout::print(&f(1, 2), rows), crate::layout::print(&f(3, 2), rows));
        assert_ne!(crate::layout::print(&f(1, 2), rows), crate::layout::print(&f(1, 4), rows));
    }
    #[test]
    fn a_recording_leaves_out_the_readers_bars() {
        let window = (7, 2590, 1731);
        let whole = Area { x: 0, y: 0, w: 2590, h: 1731 };
        let page = Area { x: 0, y: 31, w: 2590, h: 1674 };
        let mut bars = Bars::default();
        assert_eq!(bars.page(window, whole, 32), Area { x: 0, y: 32, w: 2590, h: 1667 }, "nothing known yet");
        bars.learn(window, [Some(50), Some(26)]);
        bars.learn(window, [Some(31), Some(40)]);
        bars.learn(window, [None, None]);
        assert_eq!(bars.page(window, whole, 32), page, "a page whose detection took the whole window");
        assert_eq!(bars.page(window, page, 32), page);
        let single = Area { x: 700, y: 60, w: 1190, h: 1600 };
        assert_eq!(bars.page(window, single, 32), single);
        // Full screen: no bars.
        let full = (7, 2590, 1800);
        bars.learn(full, [Some(0), Some(0)]);
        assert_eq!(bars.page(full, Area { h: 1800, ..whole }, 32), Area { h: 1800, ..whole });
    }
}

/// What the page on screen is recorded as.
#[derive(Clone, Copy, PartialEq)]
enum Take {
    Gif,
    Webp,
    /// This many seconds.
    Mp4(u32),
}

struct GifJob {
    rx: std::sync::mpsc::Receiver<crate::gif_record::Progress>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The reader's window; a recording ends when it changes.
    window: (i32, i32, u32, u32),
    /// Still taking pictures (the colors are visible to capture meanwhile).
    capturing: bool,
    take: Take,
    /// Started by a command and not in the settings window.
    by_key: bool,
}
impl GifJob {
    fn seconds(&self) -> u32 {
        if let Take::Mp4(seconds) = self.take { seconds } else { crate::gif_record::SECONDS }
    }
    fn name(&self) -> &'static str {
        match self.take {
            Take::Gif => "GIF",
            Take::Webp => "WebP",
            Take::Mp4(_) => "MP4",
        }
    }
}
