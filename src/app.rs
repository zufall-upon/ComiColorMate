use crate::{
    jobs::{Job, Worker, WorkerEvent},
    layout::Area,
    profile::{Modes, Profiles},
    scene,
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

#[derive(Debug, PartialEq, Eq)]
enum PageWork { Wait, StartPage, StartMotion }

// All inference requests originate on the reader thread. A worker stays busy until
// its in-flight native call has actually returned, including after a page turn.
fn page_work(color_idle: bool, motion_idle: bool, ready: bool, motion_waiting: bool) -> PageWork {
    if !color_idle || !motion_idle {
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

fn count_turn(neeview: bool, same_turn: bool, elapsed: Option<Duration>) -> bool {
    // A CLI page event, new title or submitted page breaks this group.
    // Do not slide the deadline on every transition frame.
    !(neeview && same_turn && elapsed.is_some_and(|age| age < TURN_TRANSITION))
}

fn reader_pages(pages: &crate::prefetch::Pages, view: &View, book: &str) -> bool {
    if view.kind != crate::browser::ReaderKind::NeeView || (pages.pid != 0 && pages.pid != view.pid) {
        return false;
    }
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

    fn from_setting(saved: Option<&str>) -> Self {
        let ms = saved.and_then(|s| s.parse::<u64>().ok());
        Self::ALL
            .into_iter()
            .find(|f| Some(f.millis()) == ms)
            .unwrap_or(Self::Standard)
    }

    pub fn label(self) -> String {
        format!("0.{ms:03}秒 / 0.{ms:03} s", ms = self.millis())
    }
}

pub const STRENGTHS: [u8; 3] = [45, 80, 100];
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
    preview: Option<Preview>,
    waiting_cues: Vec<crate::panel_motion::Cue>,
    scan_complete: bool,
    gauge_until: Option<Instant>,
    area: Area,
    scene: scene::Scene,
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
struct Playback {
    cues: Vec<crate::panel_motion::Cue>,
    duration: Duration,
    start: Instant,
    has_played: bool,
    /// Fuller scenes waiting for their panel to come to rest: swapping a
    /// scene mid-movement made the panel jump.
    pending: Vec<(usize, crate::panel_motion::Cue)>,
}

/// Whether a cue is at rest at `elapsed`: not started, finished, or between loops.
fn at_rest(cue: &crate::panel_motion::Cue, elapsed: Duration) -> bool {
    let Some(local) = elapsed.checked_sub(cue.delay) else {
        return true;
    };
    let duration = cue.effect.duration();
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
    installer: Option<(crate::installer::Pack, std::process::Child)>,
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
    candidate: Option<Candidate>,
    generation: u64,
    fade_started: Option<Instant>,
    reference_fade: Option<Instant>,
    playback: Option<Playback>,
    last_motion_scene: Option<(String, scene::Scene)>,
    /// Paused by `--command=off` / `toggle`: nothing is captured or shown,
    /// and every book keeps its modes. Not saved.
    paused: bool,
    /// Page appearances, including pages turned before inference could start.
    recent_pages: std::collections::VecDeque<Instant>,
    /// The latest page list from NeeView's OnPageChanged script.
    pages: Option<crate::prefetch::Pages>,
    /// Pages to color ahead, handed to the worker one at a time while the GPU is idle.
    prefetch_queue: std::collections::VecDeque<String>,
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
        self.qwen.configure(self.platform.motion_enabled(), &self.platform.device().key);
        self.last_motion_scene = None;
        self.invalidate("reader modes");
        self.next_capture = Instant::now();
    }
    fn select_profile(&mut self, view: &View, now: Instant) -> bool {
        match self.profiles.select(&self.settings, view.kind, &view.title) {
            Ok(Some(modes)) => {
                self.apply_modes(modes);
                true
            }
            Ok(None) => true,
            Err(e) => {
                self.error(e, now);
                false
            }
        }
    }
    fn invalidate(&mut self, reason: &str) {
        if self.candidate.is_some() {
            crate::record(
                &self.log,
                &format!("hide gen={} reason={reason}", self.generation),
            );
        }
        self.generation = self.generation.wrapping_add(1);
        self.page_changed = Instant::now();
        self.platform.hide();
        self.fade_started = None;
        self.reference_fade = None;
        self.playback = None;
        self.platform.status(if self.color_enabled || self.qwen.adapter().is_some() {
            "待機中 / Waiting（ページを確認中 / checking the page）"
        } else {
            "着色・アニメーションは停止中 / Color and animation are off"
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
        self.platform.status(&format!("エラー / Error：{msg}"));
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
            if let Some(previous) = self.view.take() {
                let reason = if active {
                    self.platform.tracking_stop_reason(&previous)
                } else {
                    "disabled".into()
                };
                self.invalidate(&reason);
                self.platform.status(if active {
                    "待機中 / Waiting（リーダーを前面に / bring a reader to the front）"
                } else if self.paused {
                    "一時停止中 / Paused"
                } else {
                    "着色・アニメーションは停止中 / Color and animation are off"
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
        if self.capture_resume.is_some_and(|resume| now < resume) {
            return;
        }
        self.capture_resume = None;
        if self.platform.probing(&v) && self.platform.probe_pending(v.hwnd) {
            return; // The manga detector is looking at this window.
        }
        if now >= self.next_capture {
            self.next_capture = now
                + Duration::from_millis(
                    if self.candidate.as_ref().is_some_and(|c| c.frame.is_none() && now >= c.inference_after) {
                        225
                    } else {
                        55
                    },
                );
            let capture = self.platform.poll_frame(&v, self.candidate.is_none());
            if let Some(reason) = self.platform.take_capture_fault() {
                self.worker.stop_color_jobs();
                self.invalidate("capture fault");
                self.platform.restart_page_capture();
                self.next_capture = now + Duration::from_secs(10);
                self.capture_resume = Some(self.next_capture);
                self.platform.status("画面取り込みエラーのため10秒休止 / Capture error, waiting 10 seconds");
                crate::record(&self.log, &format!("capture fault; suspending inference and prefetch for 10s: {reason}"));
                return;
            }
            match capture {
                Ok(Some(original)) => {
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
                        if changed {
                            let transition = self.candidate.as_ref().is_some_and(|prev|
                                !prev.scene.blank && (prev.frame.is_some() || now < prev.inference_after));
                            if !info.blank && !redone && count_turn(neeview, transition,
                                self.recent_pages.back().map(|t| now.saturating_duration_since(*t))) {
                                self.recent_pages.push_back(now);
                            }
                            self.invalidate(if redone { "repaint" } else { "frame" });
                            if info.blank {
                                self.platform.status("待機中 / Waiting（白紙 / blank page）");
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
                                preview: None,
                                waiting_cues: Vec::new(),
                                scan_complete: false,
                                gauge_until: None,
                                area,
                                scene: info,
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
            let work = page_work(self.worker.idle(), self.qwen.idle(),
                c.frame.is_some() && now.duration_since(c.observed) >= dispatch,
                c.pending_motion.is_some());
            if work == PageWork::StartPage {
                if let Some(frame) = c.frame.take() {
                    if !c.scene.blank {
                        c.inference_after = c.observed + settle;
                        if self.last_motion_scene.as_ref().is_some_and(|(book, page)| {
                            *book != self.book || !page.same_view(&c.scene)
                        }) {
                            self.last_motion_scene = None;
                        }
                        crate::record(
                            &self.log,
                            &format!("submit gen={} settle={}ms dispatch={}ms", self.generation,
                                settle.as_millis(), dispatch.as_millis()),
                        );
                        let choice = self.platform.device().clone();
                        self.platform
                            .status(&format!("ページ処理中 / Processing（{}）", choice.name));
                        let motion_enabled = motion_allowed
                            && (self.platform.motion_repeat() || self.last_motion_scene.is_none());
                        let frame = Arc::new(frame);
                        if motion_enabled {
                            c.pending_motion = Some(Arc::clone(&frame));
                        }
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
                            });
                        } else if motion_enabled {
                            c.motion_paper = Some(frame);
                        } else {
                            self.platform.status("原稿の色を表示中 / Showing the original colors");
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
                    self.qwen.submit_page(self.generation, frame, c.illustration, &c.exact,
                        &self.book, c.inference_after);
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
        if let Some(play) = &mut self.playback {
            let now = Instant::now();
            let continuous = self.platform.motion_repeat()
                && self.platform.motion_pace() == crate::panel_motion::CONTINUOUS_PACE;
            for cue in &mut play.cues {
                cue.repeat = continuous.then(|| cue.loop_period());
            }
            if let Some(elapsed) = now.checked_duration_since(play.start) {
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
                if !swapped.is_empty() {
                    play.duration = play.cues.iter().map(|c| c.end()).max().unwrap_or_default();
                    if !self.platform.prepare_motion(&play.cues, &swapped) {
                        crate::record(&self.log, "motion swap failed");
                    }
                }
                let drawn = Instant::now();
                self.platform.draw_motion(&play.cues, elapsed, 1.);
                if drawn.elapsed() >= Duration::from_millis(40) {
                    crate::record(
                        &self.log,
                        &format!("slow motion frame {}ms cues={}", drawn.elapsed().as_millis(), play.cues.len()),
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
                    } else {
                        self.platform.finish_motion();
                        self.playback = None;
                    }
                }
            }
        }
        while let Ok(event) = self.worker.completed.try_recv() {
            let done = match event {
                WorkerEvent::Reference { generation, active } => {
                    if generation == self.generation {
                        if active {
                            self.reference_fade = None;
                            match self.platform.show_reference_border(&v) {
                                Ok(()) => self.platform.status("カラー原稿の配色を取り込み中 / Learning colors from a color page"),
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
                Ok(Some(image)) => {
                    if let Some(c) = &mut self.candidate {
                        match self.platform.present_region(
                            &v,
                            c.area.x,
                            c.area.y,
                            &image,
                            done.original.as_deref(),
                        ) {
                            Ok(()) => {
                                self.reference_fade = None;
                                let presented = Instant::now();
                                self.fade_started = Some(presented);
                                // Motion runs while the color fades in.
                                c.motion_after = Some(presented);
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
                    if let Some(c) = &mut self.candidate {
                        c.motion_paper = done.original;
                    }
                    self.platform.status(&done.status);
                }
                Err(e) => {
                    self.reference_fade = None;
                    self.playback = None;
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
                            self.platform.status("原稿の色でアニメーション / Animating the original page");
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
        while let Ok(event) = self.qwen.events.try_recv() {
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
                crate::qwen::Event::Panel(gen, cue) if gen == self.generation => {
                    if let Some(c) = &mut self.candidate {
                        c.waiting_cues.push(cue);
                    }
                }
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
                crate::qwen::Event::Progress(gen, done, total) if gen == self.generation => {
                    self.platform
                        .set_motion_progress(Some(done as f32 / total.max(1) as f32));
                }
                crate::qwen::Event::Complete(gen) if gen == self.generation => {
                    if let Some(c) = &mut self.candidate {
                        c.scan_complete = true;
                        if self.platform.complete_motion_progress() {
                            c.gauge_until = Some(Instant::now() + Duration::from_millis(110));
                        }
                    }
                }
                crate::qwen::Event::Failed(adapter, generation, error)
                    if self.qwen.adapter() == Some(adapter) =>
                {
                    if generation.is_some_and(|gen| gen != self.generation) {
                        continue;
                    }
                    self.platform.set_motion_progress(None);
                    if let Some(c) = &mut self.candidate {
                        c.scan_complete = true;
                    }
                    self.error(format!("Qwen：{error}"), now);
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
        if let Some((pack, child)) = &mut self.installer {
            let ended = match child.try_wait() {
                Ok(Some(status)) => status.success(),
                Ok(None) => return,
                Err(_) => false,
            };
            let pack = *pack;
            self.installer = None;
            self.platform.set_installing(None);
            let motion = Pack::Motion.ready(data);
            let sana = Pack::Sana.ready(data);
            let ready = match pack {
                Pack::Motion => motion,
                Pack::Sana => sana,
            };
            self.platform.set_packs(motion, sana);
            if ended && pack == Pack::Motion && motion && self.platform.motion_enabled() {
                self.qwen.configure(true, &self.platform.device().key);
                self.invalidate("motion pack installed");
                self.next_capture = Instant::now();
            }
            let info = if ended && ready {
                match pack {
                    Pack::Motion => "導入完了。「推論デバイス」でGPUを選び、「アニメーション」をオンにしてください。 / Installed. Choose a GPU in Inference device, then turn on Animation.",
                    Pack::Sana => "導入完了。「着色モデル」→「Sana Manga Coloring」→「このモデルを使う」で選べます。 / Installed. Choose Coloring model > Sana Manga Coloring > Use this model.",
                }
            } else {
                "導入できませんでした。空き容量と通信を確認して再度お試しください。 / Installation failed. Check free space and the connection, then try again. (ComiColorMate-data/model-install.log)"
            };
            self.platform.notify(info);
            self.platform.status(info);
            crate::record(&self.log, info);
            return;
        }
        if let Some(pack) = requested {
            match pack.start(data) {
                Ok(child) => {
                    self.installer = Some((pack, child));
                    self.platform.set_installing(Some(pack));
                    let info = format!(
                        "取得・展開中 / Downloading：{}。完了するとお知らせします。 / You will be notified when it is done.",
                        pack.label()
                    );
                    self.platform.notify(&info);
                    self.platform.status(&info);
                }
                Err(e) => self.error(format!("導入 / Install（{}）：{e}", pack.label()), Instant::now()),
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
        self.prefetch_queue = pages.next.iter().cloned().collect();
        self.pages = Some(pages);
    }
    /// Colors one page ahead only when nothing else uses the GPU: the view has been
    /// still for PREFETCH_QUIET, its page was submitted, and the color worker and the
    /// motion worker are both idle. Running these side by side once preceded a PC reset.
    fn feed_prefetch(&mut self, now: Instant) {
        const PREFETCH_QUIET: Duration = Duration::from_secs(2);
        if self.prefetch_queue.is_empty()
            || !self.color_enabled
            || self.paused
            || self.capture_resume.is_some()
            || self.platform.model() == crate::engine::Model::Sana
            || now.duration_since(self.page_changed) < PREFETCH_QUIET
            || self.view.as_ref().is_none_or(|v| self.pages.as_ref().is_none_or(|p| !reader_pages(p, v, &self.book)))
            || self.candidate.as_ref().is_none_or(|c| c.frame.is_some() || c.pending_motion.is_some() || c.scene.blank)
            || !self.worker.idle()
            || !self.qwen.idle()
        {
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
    fn request_cache_clear(&mut self, all: bool) {
        if self.cache_clear.is_some() { return; }
        // Snapshot the target before showing a modal dialog: the tray itself
        // already took focus from the last reader.
        let (book, title) = if all {
            (None, None)
        } else {
            let Some((book, title)) = self.cache_target.as_ref() else { return };
            (Some(book.clone()), Some(title.as_str()))
        };
        if !self.platform.confirm_cache_clear(title) {
            return;
        }
        self.worker.stop_color_jobs();
        self.invalidate("clear cache");
        self.qwen.forget_cache();
        self.last_motion_scene = None;
        self.prefetch_queue.clear();
        self.platform.suspend_capture();
        self.platform.status("キャッシュを削除中 / Clearing cache");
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
                    Err(TryRecvError::Disconnected) => Err("処理が中断されました。".to_string()),
                    Ok(result) => result,
                };
                let text = match result {
                    Ok(None) => "着色・アニメのキャッシュを削除しました。 / Cache cleared.".to_owned(),
                    Ok(Some(e)) => format!("削除しました。空き領域は再利用されます。 / Cache cleared.\n容量の回収を完了できませんでした。{e}"),
                    Err(e) => format!("キャッシュを削除できませんでした。 / Clear failed.\n{e}"),
                };
                self.platform.status(&text);
                self.platform.cache_notice(&text);
            }
        }
        self.cache_clear = None;
        self.next_capture = Instant::now();
    }
    fn run(&mut self) {
        let mut closing = false;
        loop {
            self.platform.set_can_clear_title(self.cache_clear.is_none() && self.cache_target.is_some());
            let events = self.platform.poll(self.color_enabled);
            if !closing && (events.quit || self.platform.caller_exited()) {
                if !events.quit {
                    crate::record(&self.log, "呼び出し元のアプリが終了したので終了");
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
            if let Some(all) = events.clear_cache {
                self.request_cache_clear(all);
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
                            self.qwen.configure(self.platform.motion_enabled(), &choice.key);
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
                    match self.settings.save_setting("model", model.id()) {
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
                    self.platform.status("一時停止中 / Paused");
                } else {
                    self.next_capture = Instant::now();
                }
            }
            // Menu, hotkey and `--command` (absolute or toggled) settings per book.
            let (color_now, motion_now) = (self.color_enabled, self.platform.motion_enabled());
            let color = events.set_color.unwrap_or(color_now ^ events.toggle);
            let motion = events.set_motion.unwrap_or(motion_now ^ events.toggle_motion);
            if color != color_now || motion != motion_now {
                // Hotkeys can arrive immediately after switching books. A tray
                // menu may own focus, in which case keep the last reader title.
                let now = Instant::now();
                let selected = self.platform.view().is_none_or(|v| self.select_profile(&v, now));
                if selected {
                    let modes = Modes { color, motion };
                    match self.profiles.save(&self.settings, modes) {
                        Ok(()) => {
                            self.apply_modes(modes);
                            let status = format!("着色 / Color：{}　アニメーション / Animation：{}",
                                if modes.color { "オン / On" } else { "オフ / Off" },
                                if modes.motion { "オン / On" } else { "オフ / Off" });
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
                match self
                    .settings
                    .save_setting("strength_percent", &strength.to_string())
                {
                    Ok(()) => {
                        self.platform.set_strength(strength);
                        // Preblended surfaces bake strength into their pixels.
                        // Re-present the cached page even for a direct menu command.
                        if !events.menu_closed {
                            self.invalidate("color strength");
                            self.next_capture = Instant::now();
                        }
                        crate::record(&self.log, &format!("着色の濃さ {strength}%"));
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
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
            self.feed_prefetch(Instant::now());
            std::thread::sleep(Duration::from_millis(
                if self.candidate.as_ref().is_some_and(|c| c.preview.is_some()) {
                    24
                } else if self.fade_started.is_some() || self.reference_fade.is_some() {
                    15
                } else if self
                    .playback
                    .as_ref()
                    .is_some_and(|p| Instant::now() >= p.start)
                {
                    if self.view.as_ref().is_some_and(|v| u64::from(v.width) * u64::from(v.height) > 2_000_000) { 40 } else { 24 }
                } else if self.view.as_ref().is_some_and(|v| v.kind == crate::browser::ReaderKind::NeeView)
                    && self.platform.capture_pending() && self.candidate.as_ref().is_none_or(|c| c.frame.is_some()) {
                    12
                } else if self.view.is_some() {
                    35
                } else {
                    180
                },
            ));
        }
        self.platform.hide();
    }
}
pub fn run(data: &Path, runtime: PathBuf) -> Result<(), String> {
    let compare_display = std::env::args().any(|a| a == "--verify-display");
    let settings = crate::store::Store::open(&data.join("ComiColorMate.sqlite3"))?;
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
            Some(m.id()) == selected.as_deref()
                && (*m != crate::engine::Model::Int8 || has_int8)
                && (*m != crate::engine::Model::Sana || has_sana)
                && (*m != crate::engine::Model::LightV6 || has_light)
        })
        .unwrap_or(crate::engine::Model::ColorUnet);
    let web = settings.setting("web")?.as_deref() != Some("0");
    let fade = FadeTime::from_setting(settings.setting("fade_ms")?.as_deref());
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
    qwen.set_bob_options(
        platform.head_bob_aggressive(),
        platform.shaft_bob_aggressive(),
        platform.hip_bob_aggressive(),
    );
    qwen.configure(platform.motion_enabled(), &platform.device().key);
    let now = Instant::now();
    let session_tag = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    );
    let mut app = Reader {
        cache_clear: None,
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
        pages: None,
        prefetch_queue: Default::default(),
        page_changed: Instant::now(),
        capture_resume: None,
        candidate: None,
        generation: 0,
        fade_started: None,
        reference_fade: None,
        playback: None,
        last_motion_scene: None,
        paused: false,
        recent_pages: std::collections::VecDeque::new(),
        log,
        next_capture: now,
        last_err: None,
    };
    app.platform
        .notify("NeeViewや対応ブラウザを前面にすると、作品ごとの設定で着色やアニメーションを表示します。 / Bring NeeView or a supported browser to the front to color and animate it with each book's settings.");
    app.run();
    Ok(())
}

#[cfg(test)]
mod scheduling_tests {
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
                    assert_eq!(page_work(color_idle, motion_idle, page_ready, motion_waiting), PageWork::Wait);
                }
            }
        }
        assert_eq!(page_work(true, true, true, false), PageWork::StartPage);
        assert_eq!(page_work(true, true, false, true), PageWork::StartMotion);
        assert_eq!(page_work(true, true, false, false), PageWork::Wait);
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
}
