//! One resident motion analysis (light: CPU, high quality: DirectML). Each request contains a single original comic panel.
use crate::{
    layout::Area,
    panel_motion::{Cue, Scene, Shape},
    panels,
    window::Frame,
};
use std::collections::VecDeque;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};

pub enum Event {
    /// Transient first breath. Not a completed panel or a cache entry.
    Preview(u64, Cue),
    Panel(u64, Cue),
    /// Steps done and total while the page's motion is being prepared.
    Progress(u64, u32, u32),
    Complete(u64),
    Failed(u64, Option<u64>, String),
    /// Whether an unknown program's window shows manga (id, verdict).
    Probe(u64, bool),
    /// The light analysis's raw faces and bodies for a page.
    Judged(crate::judge::Judged),
    /// A screen read ahead whose motion is ready (for the AI prebuild).
    Ahead(AheadScreen),
    /// A screen not read ahead (its files cannot be drawn like the screen), for the meter;
    /// true: a screen of the folder prebuild.
    AheadSkipped(bool),
    /// Where the page files sit on the screen of this generation, when they are known.
    Places(u64, Vec<Place>),
}

/// Where a page file sits on the screen, and whether it is a colour picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub area: Area,
    pub color: bool,
}

/// A line of `fallbacks` for the log: a model that left DirectML, or news of the NPU.
fn fallback_line(f: &str) -> String {
    if f.starts_with("NPU") {
        format!("アニメ解析: {f}")
    } else {
        format!("アニメ解析: DirectMLで動かないためCPUで実行 {f}")
    }
}

/// The places of the pages on the screen, from their cut, their `parts` of it
/// (page_parts) and `colors`, in the same order.
fn placed(cut: (u32, u32, u32, u32), parts: &[Area], colors: &[bool]) -> Vec<Place> {
    match colors {
        [color] => vec![Place { area: Area { x: cut.0, y: cut.1, w: cut.2, h: cut.3 }, color: *color }],
        _ if parts.len() == colors.len() => parts.iter().zip(colors)
            .map(|(a, &color)| Place { area: Area { x: a.x + cut.0, y: a.y + cut.1, ..*a }, color }).collect(),
        _ => Vec::new(),
    }
}

fn color_page(f: &Frame) -> bool {
    crate::scene::inspect(f.width, f.height, &f.rgb).is_some_and(|i| i.is_color)
}

/// A screen read ahead from its page files with its motion ready: the files in
/// screen order (left to right), the capture it was drawn for, and its cues as
/// the screen would play them.
#[derive(Clone)]
pub struct AheadScreen {
    pub pages: Vec<String>,
    pub width: u32,
    pub height: u32,
    pub background: [u8; 3],
    pub illustration: bool,
    pub cues: Vec<Cue>,
    /// Asked by the folder prebuild (Ahead::batch).
    pub batch: bool,
    /// Where its pages sit on the screen.
    pub places: Vec<Place>,
}

/// A plan's cues as the app keeps them on screen: a later scene of a panel
/// replaces the earlier one; other moves overlapping an earlier one are dropped.
fn ahead_cues(plan: &Plan) -> Vec<Cue> {
    use crate::panel_motion::Kind;
    let (tx, rx) = mpsc::channel();
    plan.replay(0, &tx);
    drop(tx);
    let mut cues: Vec<Cue> = Vec::new();
    for event in rx {
        let Event::Panel(_, cue) = event else { continue };
        if cue.effect.movement == Kind::Scene {
            if let Some(i) = cues.iter().position(|p| p.panel == cue.panel && p.effect.movement == Kind::Scene) {
                cues[i] = cue;
                continue;
            }
        } else if cues.iter().any(|p| p.effect.movement != Kind::Scene && crate::panel_motion::mostly_overlaps(p.effect.area(), cue.effect.area())) {
            continue;
        }
        cues.push(cue);
    }
    cues
}

/// A page with those beside it in its book: NeeView's path and the page's size.
pub type BookPage = (String, (u32, u32));

/// The kinds of motion of these cues, for the log.
pub fn kinds(cues: &[Cue]) -> String {
    let names: Vec<_> = cues.iter().map(|c| match &c.effect.scene {
        Some(s) => s.puppets.iter().map(|p| format!("{:?}{}", p.kind, p.also.map_or(String::new(), |a| format!("+{a:?}"))))
            .chain(s.decals.iter().map(|d| format!("{:?}", d.kind))).collect::<Vec<_>>().join(","),
        None => c.effect.kind().to_owned(),
    }).collect();
    if names.is_empty() { "なし".into() } else { names.join(" / ") }
}

/// One page to analyse on its own for the book export. Nothing is saved, cached,
/// shown or taken from what the screen's analysis keeps.
struct Solo {
    frame: Arc<Frame>,
    adapter: u64,
    choices: Choices,
    reply: mpsc::Sender<Result<Vec<Cue>, SoloError>>,
}

#[derive(Debug, PartialEq)]
pub enum SoloError {
    /// A page turn or a settings change got in the way: ask again.
    Interrupted,
    /// The analysis cannot start.
    Load(String),
    Page(String),
}

/// The analysis choices a page is read with.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Choices {
    head: bool,
    hip: bool,
    shaft: bool,
    lite: crate::lite::Options,
}

/// The export's way into the analysis worker, one page at a time. It reads every
/// page with the choices in force when it was made, whatever book is read
/// meanwhile. Dropping it says the export is over.
pub struct Analyzer {
    control: Arc<Control>,
    choices: Choices,
}

impl Analyzer {
    /// The motion the reader saved for the first page, alone or in a spread with one of
    /// `beside`, in the page's own pixels; whether it was a spread.
    pub fn saved(&self, store: &crate::store::Store, lite: bool, page: &BookPage, beside: &[BookPage]) -> Option<(Vec<Cue>, bool)> {
        let Choices { head, hip, shaft, lite: options } = self.choices;
        let variant = plan_variant(head, shaft, hip, options);
        let aspect = |p: &BookPage| f64::from(p.1 .0) / f64::from(p.1 .1.max(1));
        // The files on screen from left to right, how far right the page starts and how
        // wide it all is, both in heights.
        let mut views = vec![(vec![page.0.clone()], 0., aspect(page))];
        for other in beside {
            let wide = aspect(page) + aspect(other);
            views.push((vec![page.0.clone(), other.0.clone()], 0., wide));
            views.push((vec![other.0.clone(), page.0.clone()], aspect(other), wide));
        }
        let ends: Vec<String> = views.iter().map(|v| cut_key(&v.0, 0)["pagecut-0-".len()..].to_owned()).collect();
        for key in store.cut_motions(&ends, &variant).ok()? {
            let Some(view) = ends.iter().position(|e| key.ends_with(e.as_str())).map(|i| &views[i]) else { continue };
            let Some(height) = cut_height(&key) else { continue };
            let Some(data) = store.peek_motion(&key, &variant).ok().flatten() else { continue };
            let wide = (view.2 * f64::from(height)).ceil() as u32 + 8;
            let Some(plan) = Plan::decode(&String::from_utf8_lossy(&data), key, if lite { LITE } else { 0 }, wide, height + 4)
                .filter(|plan| plan.finished() && plan.reusable_across_rasters()) else { continue };
            let seen = (view.1 * f64::from(height), 0., aspect(page) * f64::from(height), f64::from(height));
            let here = |c: &Cue| {
                let area = c.effect.area();
                let (x, right) = (f64::from(area.x), f64::from(area.x + area.w));
                right.min(seen.0 + seen.2) - x.max(seen.0) > crate::panel_motion::over_edge(seen.2)
            };
            // One picture over both pages is on each of them, and read anew for each alone.
            let cues: Option<Vec<Cue>> = ahead_cues(&plan).iter().filter(|c| here(c)).map(|c| c.onto(seen, page.1)).collect();
            if let Some(cues) = cues {
                return Some((cues, view.0.len() > 1));
            }
        }
        None
    }

    /// How large the reader's view is, from its last saved page (none: a usual one).
    pub fn usual_view(store: &crate::store::Store) -> (u32, u32) {
        let height = store.cut_motions(&[], "*").ok().and_then(|keys| cut_height(keys.first()?)).unwrap_or(1600);
        (height * 16 / 10, height)
    }

    /// `lite` picks the bundled CPU analysis, else the GPU pack on device `key`,
    /// as for the pages on screen.
    pub fn submit(&self, frame: Arc<Frame>, lite: bool, key: &str) -> mpsc::Receiver<Result<Vec<Cue>, SoloError>> {
        let (reply, answer) = mpsc::channel();
        let adapter = if lite { Some(LITE) } else { crate::gpu::inference_luid(key) };
        match adapter {
            Some(adapter) => {
                let mut state = self.control.state.lock().unwrap();
                state.solo = Some(Solo { frame, adapter, choices: self.choices, reply });
                state.solo_over = false;
                self.control.changed.notify_one();
            }
            None => {
                let _ = reply.send(Err(SoloError::Load(crate::i18n::tr("解析に使うGPUが見つかりません。").into())));
            }
        }
        answer
    }

    /// The waiting page is not wanted any more.
    pub fn withdraw(&self) {
        self.control.state.lock().unwrap().solo = None;
    }
}

impl Drop for Analyzer {
    fn drop(&mut self) {
        let mut state = self.control.state.lock().unwrap();
        state.solo = None;
        state.solo_over = true;
        self.control.changed.notify_one();
    }
}

/// A screen NeeView will show next, analysed from its page files while the
/// GPU is idle. When it comes on screen, the reading is used at once.
#[derive(Clone)]
pub struct Ahead {
    pub generation: u64,
    pub book: String,
    /// Page files in NeeView's order. Which side the first one sits on is
    /// learned by drawing the screen on display from `shown`.
    pub pages: Vec<String>,
    /// The page files on screen now, in NeeView's order.
    pub shown: Vec<String>,
    /// The capture the current page was analysed in, which the next one shares.
    pub width: u32,
    pub height: u32,
    pub background: [u8; 3],
    pub illustration: bool,
    /// A screen of the folder prebuild (P3): `pages` already left to right, nothing
    /// saved to the database, no reading direction learned.
    pub batch: bool,
}

/// A reading of a screen not yet shown. One left unfinished by a page turn
/// keeps the screen it was drawn as, to go on from its characters.
struct Ready {
    key: String,
    /// Its page files in screen order (cut_key at height 0).
    files: String,
    frame: Option<Arc<Frame>>,
    sketch: Vec<u8>,
    /// The sketch cells on the pages (see `prefetch::page_cells`).
    cells: Vec<bool>,
    width: u32,
    height: u32,
    variant: String,
    adapter: u64,
    plan: Plan,
    /// Where its pages' cut (the frame analysed) sits on the screen.
    at: (u32, u32),
    /// Where each page sits on that cut (page_parts).
    parts: Vec<Area>,
    places: Vec<Place>,
}

impl Ready {
    /// Whether it is the page on screen: the same files, cut a pixel or two apart
    /// at most (as for saved plans). A capture is often a pixel wider than the pages drawn.
    fn shows(&self, files: &str, width: u32, height: u32) -> bool {
        self.files == files && self.width.abs_diff(width) <= 2 && self.height.abs_diff(height) <= 2
    }

    /// Its plan for a page of that size; None when a panel would not fit on it.
    fn plan_for(&self, key: &str, width: u32, height: u32) -> Option<Plan> {
        if (self.width, self.height) == (width, height) {
            return Some(Plan { page_key: key.to_owned(), persisted: false, saved_faces: false, ..self.plan.clone() });
        }
        let mut plan = Plan::decode(&self.plan.encode(), key.to_owned(), self.adapter, width, height)?;
        plan.persisted = false;
        plan.saved_faces = false;
        Some(plan)
    }
}

/// A plan's cues as the screen plays them, from the pages' cut at `at` on it.
fn moved_cues(plan: &Plan, at: (u32, u32)) -> Vec<Cue> {
    ahead_cues(plan).into_iter().map(|c| c.moved(at.0, at.1)).collect()
}

/// The longest the page on screen waits for its files in a rar or 7z book.
const CUT_LIMIT: Duration = Duration::from_secs(2);

/// Where NeeView's page files sit on a screen: laid out as NeeView does
/// (prefetch::page_union) and checked by drawing them against the screen (either
/// order, on the pages only). None keeps the whole screen: files that
/// do not load or do not match (zoomed or scrolled, another reader). What shows in
/// the margins (the desktop behind a see-through background) then no longer changes
/// the analysis, and the screens drawn off screen (read-ahead, folder prebuild) are
/// analysed on the same cut (NOTES P3b hits).
/// Reading the files ends when `wanted` says no.
fn page_cut(frame: &Frame, views: &[String], loader: &mut crate::prefetch::Loader, wanted: &dyn Fn() -> bool) -> Result<Option<((u32, u32, u32, u32), Vec<String>, Vec<Area>, Vec<Place>)>, f64> {
    if views.is_empty() || views.len() > 2 {
        return Ok(None);
    }
    let Ok(files) = views.iter().map(|p| loader.load_while(p, wanted)).collect::<Result<Vec<Frame>, _>>() else {
        return Ok(None);
    };
    let refs: Vec<&Frame> = files.iter().collect();
    // Found on the capture, wherever NeeView put them (prefetch::locate).
    let (order, rects) = crate::prefetch::locate(frame, &refs)?;
    let x0 = rects.iter().map(|r| r.0).fold(f64::MAX, f64::min);
    let y0 = rects.iter().map(|r| r.1).fold(f64::MAX, f64::min);
    let x1 = rects.iter().map(|r| r.0 + r.2).fold(0., f64::max);
    let y1 = rects.iter().map(|r| r.1 + r.3).fold(0., f64::max);
    let cut = (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
    let parts = page_parts(&rects, cut);
    let colors: Vec<bool> = order.iter().map(|&i| color_page(&files[i])).collect();
    let places = placed(cut, &parts, &colors);
    Ok(Some((cut, order.iter().map(|&i| views[i].clone()).collect(), parts, places)))
}

/// Where the two page files of a spread sit on their cut; none for one file, which is
/// one picture even when it is as wide as a spread.
fn page_parts(rects: &[(f64, f64, f64, f64)], cut: (u32, u32, u32, u32)) -> Vec<Area> {
    if rects.len() < 2 {
        return Vec::new();
    }
    let within = |v: f64, from: u32, size: u32| (v - f64::from(from)).round().clamp(0., f64::from(size)) as u32;
    let parts: Vec<Area> = rects.iter().map(|&(x, y, w, h)| {
        let (x0, x1) = (within(x, cut.0, cut.2), within(x + w, cut.0, cut.2));
        let (y0, y1) = (within(y, cut.1, cut.3), within(y + h, cut.1, cut.3));
        Area { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) }
    }).collect();
    if parts.iter().all(|a| a.w >= 16 && a.h >= 16) { parts } else { Vec::new() }
}

/// Whether the screen shows more than the pages.
fn has_margin(frame: &Frame, cut: (u32, u32, u32, u32)) -> bool {
    cut.2 + 4 < frame.width || cut.3 + 4 < frame.height
}

/// The events of a page analysed on its pages' cut, put back onto the whole screen:
/// cues and the detector's boxes move by the cut's corner; the boxes get the
/// screen's size and pixel key (the app matches them to the screen by it).
fn moved_back(out: mpsc::Sender<Event>, at: (u32, u32), full: (u32, u32), exact: String) -> (mpsc::Sender<Event>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<Event>();
    let handle = std::thread::spawn(move || {
        for event in rx {
            let event = match event {
                Event::Preview(g, c) => Event::Preview(g, c.moved(at.0, at.1)),
                Event::Panel(g, c) => Event::Panel(g, c.moved(at.0, at.1)),
                Event::Judged(mut j) => {
                    let (dx, dy) = (at.0 as f32, at.1 as f32);
                    for (_, b) in j.faces.iter_mut().chain(j.bodies.iter_mut()) {
                        b[0] += dx;
                        b[1] += dy;
                        b[2] += dx;
                        b[3] += dy;
                    }
                    (j.width, j.height) = full;
                    j.exact = exact.clone();
                    Event::Judged(j)
                }
                other => other,
            };
            if out.send(event).is_err() {
                break;
            }
        }
    });
    (tx, handle)
}

/// The record key of a page cut by its files (screen order) and height: the same pages
/// at the same size share a motion plan whatever the capture's pixels (NeeView's
/// resampling, a screen read ahead or prebuilt from the files).
fn cut_key(files: &[String], height: u32) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for f in files {
        f.replace('/', "\\").to_lowercase().hash(&mut h);
    }
    format!("pagecut-{height}-{:016x}", h.finish())
}

fn cut_height(key: &str) -> Option<u32> {
    key.strip_prefix("pagecut-")?.split('-').next()?.parse().ok().filter(|h| (100..=20_000).contains(h))
}

/// The variant a page's plan is saved under.
fn plan_variant(head: bool, shaft: bool, hip: bool, lite: crate::lite::Options) -> String {
    format!("{}{}{}", motion_variant(head, shaft, hip), lite.tag(), if hip { "-hb2" } else { "" })
}

/// The record key of a screen read ahead: its book, files and capture size.
fn ahead_key(ahead: &Ahead) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&ahead.book, &ahead.pages, ahead.width, ahead.height, ahead.background).hash(&mut h);
    format!("ahead-{}x{}-{:016x}", ahead.width, ahead.height, h.finish())
}

#[derive(Clone)]
struct Page {
    book: String,
    /// Cached scenes can play while NeeView settles. Only native inference
    /// has to wait for this deadline, including cold model startup.
    inference_after: Instant,
    exact: String,
    illustration: bool,
    shaft_bob_aggressive: bool,
    /// The light analysis's values for this page's book.
    lite: crate::lite::Options,
    generation: u64,
    frame: Arc<Frame>,
    /// NeeView's page files on this screen (empty: unknown); the motion is analysed
    /// on the pages' cut when they match the screen (page_cut).
    views: Vec<String>,
    /// Where each page file sits on `frame` when it shows two (page_parts): each is
    /// analysed on its own.
    parts: Vec<Area>,
    /// The reader's view width and where the capture starts in it (prefetch::render_in).
    view: (u32, u32),
    /// The second half of a page whose people move already (State::rest).
    rest: bool,
}

#[derive(Default)]
struct State {
    adapter: Option<u64>,
    /// Read held objects with the readier v30 rules (tray "head_bob aggressive").
    head_bob_aggressive: bool,
    shaft_bob_aggressive: bool,
    hip_bob_aggressive: bool,
    lite: crate::lite::Options,
    revision: u64,
    generation: u64,
    pending: Option<Page>,
    /// A screen to read ahead; dropped whenever a page arrives.
    ahead: Option<Ahead>,
    /// On a GPU that also draws the screen, expressions and lettering take 5 to 10 s of a
    /// spread. While another screen waits to be read ahead (`people_first`, told by the
    /// app), a page stops once its people move; the next screen's people are read, then
    /// this rest of the page, then the next screen's. Turned to early, the next page
    /// moves at once.
    people_first: bool,
    /// The page to go on with, at the latest at this time.
    rest: Option<(Page, Instant)>,
    /// The next screen's people had their turn.
    rest_due: bool,
    /// The next screen, its people read.
    ahead_rest: Option<Ahead>,
    solo: Option<Solo>,
    /// The export that asked for `solo` pages is over.
    solo_over: bool,
    /// The work in hand is an export's page (meaningful while busy).
    solving: bool,
    forget: bool,
    probe: Option<(u64, Arc<Frame>)>,
    /// Includes starting and tearing down the inference process.
    busy: bool,
    /// The work in hand is a screen read ahead (meaningful while busy).
    reading_ahead: bool,
    /// Drop the inference session from the GPU (AniSora AI loop); answered when done.
    release: Option<std::sync::mpsc::Sender<()>>,
    closed: bool,
}

impl State {
    fn drop_rest(&mut self) {
        self.rest = None;
        self.ahead_rest = None;
    }
    /// The page's rest is next: nothing to read ahead came, or it has been.
    fn rest_next(&self) -> bool {
        self.rest.as_ref().is_some_and(|(_, until)| self.rest_due || self.ahead.is_none() && (!self.people_first || Instant::now() >= *until))
    }
    /// The screen read ahead can go on.
    fn ahead_rest_next(&self) -> bool {
        self.rest.is_none() && self.ahead.is_none() && self.ahead_rest.is_some()
    }
}

struct Control {
    state: Mutex<State>,
    changed: Condvar,
    #[allow(dead_code)]
    cancel_name: String,
    cancel: OwnedHandle,
}

impl Control {
    fn wait_for_inference(&self, page: &Page, revision: u64) -> bool {
        let mut s = self.state.lock().unwrap();
        while !s.closed && !s.forget && s.generation == page.generation && s.revision == revision {
            let remaining = page.inference_after.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return true;
            }
            s = self.changed.wait_timeout(s, remaining).unwrap().0;
        }
        false
    }
    /// Leaves the rest of this page for after the next screen's people. False: go on.
    fn put_off(&self, page: &Page, revision: u64) -> bool {
        const LATEST: Duration = Duration::from_secs(4);
        let mut s = self.state.lock().unwrap();
        if page.rest || !s.people_first || s.closed || s.forget || s.revision != revision || s.generation != page.generation
            || s.pending.is_some() || s.release.is_some()
        {
            return false;
        }
        s.rest = Some((Page { rest: true, ..page.clone() }, Instant::now() + LATEST));
        s.rest_due = false;
        true
    }
    fn page_waits(&self) -> bool {
        self.state.lock().unwrap().rest.is_some()
    }
    fn signal_cancel(&self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.cancel.as_raw_handle()));
        }
    }
    fn current(&self, revision: u64) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed && state.revision == revision
    }
    /// Clears a cancellation left by a page turn before a probe; probes are short.
    fn begin_probe(&self, revision: u64) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed
            && state.revision == revision
            && unsafe { ResetEvent(HANDLE(self.cancel.as_raw_handle())).is_ok() }
    }
    /// The page turned or the settings changed (does not clear cancellation).
    fn stale(&self, revision: u64, generation: u64) -> bool {
        let state = self.state.lock().unwrap();
        state.closed || state.revision != revision || state.generation != generation
    }
    /// Reading page files for this page or screen still has a use.
    fn wanted(&self, revision: u64, generation: u64) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed && !state.forget && state.revision == revision && state.generation == generation && state.pending.is_none()
    }
    fn begin_panel(&self, revision: u64, generation: u64) -> bool {
        let state = self.state.lock().unwrap();
        if state.closed || state.revision != revision || state.generation != generation {
            return false;
        }
        // Hold the same mutex as invalidate so a page turn cannot be lost
        // between checking the generation and clearing cancellation.
        unsafe { ResetEvent(HANDLE(self.cancel.as_raw_handle())).is_ok() }
    }
}

pub struct Worker {
    control: Arc<Control>,
    thread: Option<thread::JoinHandle<()>>,
    pub events: mpsc::Receiver<Event>,
}

impl Worker {
    pub fn new(data: &Path) -> Result<Self, String> {
        let cancel_name = format!("Local\\ComiColorMate.QwenCancel.{}", std::process::id());
        let event = unsafe { CreateEventW(None, true, false, &HSTRING::from(&cancel_name)) }
            .map_err(|e| e.to_string())?;
        let control = Arc::new(Control {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            cancel_name,
            cancel: unsafe { OwnedHandle::from_raw_handle(event.0) },
        });
        let worker_control = Arc::clone(&control);
        let (output, events) = mpsc::channel();
        let data = data.to_owned();
        let thread = thread::Builder::new()
            .name("qwen-panel-reader".into())
            .spawn(move || supervise(&data, worker_control, output))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            control,
            thread: Some(thread),
            events,
        })
    }

    /// `lite` picks the bundled CPU analysis; otherwise the GPU pack runs on
    /// the inference device `key`.
    pub fn configure(&self, enabled: bool, key: &str, lite: bool) {
        let adapter = if lite { enabled.then_some(LITE) } else { enabled.then(|| crate::gpu::inference_luid(key)).flatten() };
        let mut state = self.control.state.lock().unwrap();
        if state.adapter != adapter {
            state.adapter = adapter;
            state.revision = state.revision.wrapping_add(1);
            state.pending = None;
            state.ahead = None;
            state.drop_rest();
            state.busy = true;
            self.control.signal_cancel();
            self.control.changed.notify_one();
        }
    }

    /// Publish all tray choices under one lock. Only changes to launch
    /// arguments invalidate the session. The shaft option travels with each page.
    pub fn set_bob_options(&self, head: bool, shaft: bool, hip: bool) {
        let mut state = self.control.state.lock().unwrap();
        let restart = state.head_bob_aggressive != head || state.hip_bob_aggressive != hip;
        if !restart && state.shaft_bob_aggressive == shaft {
            return;
        }
        state.head_bob_aggressive = head;
        state.shaft_bob_aggressive = shaft;
        state.hip_bob_aggressive = hip;
        state.pending = None;
        state.drop_rest();
        self.control.signal_cancel();
        if restart {
            state.revision = state.revision.wrapping_add(1);
            state.busy = true;
            self.control.changed.notify_one();
        }
    }

    /// The light analysis's values; they travel with each page.
    pub fn set_lite_options(&self, options: crate::lite::Options) {
        let mut state = self.control.state.lock().unwrap();
        if state.lite != options {
            // Both modes take the values with each page; no restart.
            state.lite = options;
            state.pending = None;
            state.drop_rest();
            self.control.signal_cancel();
        }
    }

    pub fn adapter(&self) -> Option<u64> {
        self.control.state.lock().unwrap().adapter
    }

    /// Nothing is being processed or waiting.
    pub fn idle(&self) -> bool {
        self.free() && self.control.state.lock().unwrap().rest.is_none()
    }

    /// As `idle`, but a page may wait for a screen to be read ahead (State::rest).
    pub fn free(&self) -> bool {
        let state = self.control.state.lock().unwrap();
        !state.busy && !state.forget && state.pending.is_none() && state.probe.is_none() && state.ahead.is_none() && state.release.is_none()
            && state.solo.is_none() && state.ahead_rest.is_none()
    }

    /// Whether another screen waits to be read ahead (State::people_first).
    pub fn set_people_first(&self, on: bool) {
        let mut state = self.control.state.lock().unwrap();
        if state.people_first != on {
            state.people_first = on;
            self.control.changed.notify_one();
        }
    }

    /// The only work is a page of a book export.
    pub fn exporting(&self) -> bool {
        let state = self.control.state.lock().unwrap();
        (if state.busy { state.solving } else { state.solo.is_some() })
            && state.pending.is_none() && state.probe.is_none() && state.ahead.is_none()
    }

    /// The analysis choices now in force, for what a result depends on.
    pub fn analysis_tag(&self) -> String {
        let state = self.control.state.lock().unwrap();
        let bobs = [state.head_bob_aggressive, state.shaft_bob_aggressive, state.hip_bob_aggressive].map(u8::from);
        format!("{}{}{}{}", bobs[0], bobs[1], bobs[2], state.lite.tag())
    }

    pub fn analyzer(&self) -> Analyzer {
        let state = self.control.state.lock().unwrap();
        let choices = Choices { head: state.head_bob_aggressive, hip: state.hip_bob_aggressive, shaft: state.shaft_bob_aggressive, lite: state.lite };
        Analyzer { control: Arc::clone(&self.control), choices }
    }

    /// A screen is being read ahead (not the page on screen).
    pub fn reading_ahead(&self) -> bool {
        let state = self.control.state.lock().unwrap();
        state.busy && state.reading_ahead
    }

    /// Ends the inference session (its models leave the GPU); the receiver
    /// gets () when it is gone. The next page starts it again.
    pub fn release_gpu(&self) -> std::sync::mpsc::Receiver<()> {
        let (done, rx) = std::sync::mpsc::channel();
        let mut state = self.control.state.lock().unwrap();
        state.release = Some(done);
        self.control.changed.notify_one();
        rx
    }

    /// Reads a screen ahead while nothing else runs. A page turn cancels it.
    pub fn ahead(&self, ahead: Ahead) {
        let mut state = self.control.state.lock().unwrap();
        if state.adapter.is_some() && state.generation == ahead.generation && state.pending.is_none() {
            state.ahead = Some(ahead);
            self.control.changed.notify_one();
        }
    }

    /// Called after invalidation. idle() stays false through the last save
    /// and until the worker has dropped the decoded (possibly partial) plans.
    pub fn forget_cache(&self) {
        let mut state = self.control.state.lock().unwrap();
        state.forget = true;
        state.pending = None;
        state.ahead = None;
        state.drop_rest();
        state.probe = None;
        self.control.signal_cancel();
        self.control.changed.notify_one();
    }

    #[cfg(test)]
    fn submit(&self, generation: u64, frame: Arc<Frame>, illustration: bool, exact: &str) {
        self.submit_page(generation, frame, illustration, exact, "test", Instant::now(), Vec::new(), (0, 0));
    }

    pub fn submit_page(&self, generation: u64, frame: Arc<Frame>, illustration: bool, exact: &str,
                       book: &str, inference_after: Instant, views: Vec<String>, view: (u32, u32)) {
        let mut state = self.control.state.lock().unwrap();
        if state.adapter.is_some() && state.generation == generation {
            state.pending = Some(Page {
                book: book.to_owned(),
                inference_after,
                exact: exact.to_owned(),
                generation, frame, illustration, shaft_bob_aggressive: state.shaft_bob_aggressive,
                lite: state.lite,
                views,
                parts: Vec::new(),
                view,
                rest: false,
            });
            self.control.changed.notify_one();
        }
    }

    /// Asks the worker whether a frame shows manga; answered by Event::Probe.
    pub fn probe(&self, id: u64, frame: Arc<Frame>) {
        let mut state = self.control.state.lock().unwrap();
        if state.adapter.is_some() {
            state.probe = Some((id, frame));
            self.control.changed.notify_one();
        }
    }

    pub fn invalidate(&self, generation: u64) {
        let mut state = self.control.state.lock().unwrap();
        state.generation = generation;
        state.pending = None;
        state.ahead = None;
        state.drop_rest();
        self.control.signal_cancel();
        self.control.changed.notify_one();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        {
            let mut state = self.control.state.lock().unwrap();
            state.closed = true;
            state.pending = None;
            self.control.signal_cancel();
            self.control.changed.notify_one();
        }
        // A model call can't be interrupted (a light page's CPU reading takes
        // seconds, a stuck DirectML call may never return), so closing waits
        // briefly and then lets the process end with the thread still inside it.
        if let Some(thread) = self.thread.take() {
            let until = Instant::now() + Duration::from_secs(2);
            while !thread.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

/// Sentinel adapter for the bundled CPU analysis (no GPU, no Python).
pub const LITE: u64 = u64::MAX;

/// The resident analysis behind the line protocol. Both modes run the same
/// Rust analysis: the light mode with the bundled small models on the CPU,
/// the high-quality mode with the GPU pack's full-size models on DirectML
/// (each model falls back to the CPU on its own).
struct Session(Box<crate::lite::LiteSession>);

impl Session {
    fn launch(data: &Path, adapter: u64, head_bob_aggressive: bool, hip_bob_aggressive: bool,
              lite: crate::lite::Options) -> Result<Self, String> {
        let session = if adapter == LITE {
            crate::lite::LiteSession::launch(data, head_bob_aggressive, hip_bob_aggressive, lite)?
        } else {
            let device = match crate::gpu::adapter_index(adapter) {
                Some(index) => ccm_motion_ort::Device::Dml(index),
                None => ccm_motion_ort::Device::Cpu,
            };
            crate::lite::LiteSession::launch_gpu(data, device, head_bob_aggressive, hip_bob_aggressive, lite)?
        };
        Ok(Self(Box::new(session)))
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
    /// The people are read on a GPU that also draws the screen, the rest on the CPU.
    fn shares_gpu(&self) -> bool {
        self.0.shares_gpu()
    }
    /// Models that left DirectML for the CPU since the last call.
    fn fallbacks(&mut self) -> Vec<String> {
        self.0.take_fallbacks()
    }
    fn reply(&mut self, control: &Control, revision: u64, _timeout: Duration) -> Result<String, String> {
        if !control.current(revision) {
            return Err("Qwen設定変更".into());
        }
        self.0.reply()
    }
    fn request(&mut self, _frame: &Frame, panel: Area, mode: &str) -> Result<(), String> {
        self.0.request(panel, mode)
    }
    /// The page call reads everything; panel requests only look it up.
    fn answers_whole_page(&self) -> bool {
        true
    }
    // The high-quality mode reads everything with the page; the light mode
    // reads expressions and lettering after the people have started moving.
    fn letters_ready(&mut self, _control: &Control, _revision: u64) -> Result<bool, String> {
        Ok(self.0.letters_ready())
    }
    /// False when a page turn ended it; the page keeps its characters.
    fn letters(&mut self, control: &Control, revision: u64, generation: u64) -> Result<bool, String> {
        if !control.current(revision) {
            return Err("Qwen設定変更".into());
        }
        self.0.letters(&|| control.stale(revision, generation))
    }
    fn probe(&mut self, frame: &Frame) -> Result<(), String> {
        self.0.probe(frame)
    }
    fn take_notes(&mut self) -> Vec<String> {
        self.0.take_notes()
    }

    fn take_judged(&mut self, exact: &str) -> Option<crate::judge::Judged> {
        self.0.take_judged().map(|(width, height, faces, bodies)| crate::judge::Judged {
            exact: exact.to_owned(),
            width,
            height,
            faces,
            bodies,
        })
    }
    fn page(&mut self, page: &Page) -> Result<(), String> {
        self.0.set_options(page.lite);
        self.0.page(&page.frame, &page.parts, page.shaft_bob_aggressive)
    }
}

#[derive(Clone)]
struct Hit {
    area: Area,
    kind: String,
    shape: Option<Arc<Shape>>,
    scene: Option<Arc<Scene>>,
}

fn parse_hit(line: &str, panel: Area) -> Result<Option<Hit>, String> {
    let bad = || crate::i18n::tr("アニメ解析の応答または領域が不正です").to_owned();
    if line == "NONE" {
        return Ok(None);
    }
    let fields: Vec<_> = line.split_ascii_whitespace().collect();
    // Onomatopoeia cues append the lettering's coverage: cols rows hex.
    let (kind, x, y, w, h, shape) = match fields.as_slice() {
        ["CUE", kind, x, y, w, h] => (*kind, *x, *y, *w, *h, None),
        ["CUE", kind, x, y, w, h, cols, rows, hex] => {
            let shape = Shape::parse(cols, rows, hex).ok_or_else(bad)?;
            (*kind, *x, *y, *w, *h, Some(Arc::new(shape)))
        }
        _ => return Err(bad()),
    };
    let n = |s: &str| s.parse::<u32>().map_err(|_| bad());
    let (x, y, w, h) = (n(x)?, n(y)?, n(w)?, n(h)?);
    if w == 0
        || h == 0
        || x.checked_add(w).is_none_or(|r| r > panel.w)
        || y.checked_add(h).is_none_or(|b| b > panel.h)
    {
        return Err(bad());
    }
    let area = Area {
        x: panel.x + x,
        y: panel.y + y,
        w,
        h,
    };
    if Cue::grounded(panel, area, kind).is_none() {
        return Err(bad());
    }
    Ok(Some(Hit {
        area,
        kind: kind.to_string(),
        shape,
        scene: None,
    }))
}

/// The worker may ground several disjoint areas of one panel, separated by ';'.
fn parse_hits(line: &str, panel: Area) -> Result<Vec<Hit>, String> {
    if line == "NONE" {
        return Ok(Vec::new());
    }
    if let Some(rest) = line.strip_prefix("SCENE ") {
        return parse_scene(rest, panel).map(|hit| vec![hit]);
    }
    line.split(';')
        .map(|part| {
            parse_hit(part.trim(), panel)?.ok_or_else(|| crate::i18n::tr("アニメ解析の応答または領域が不正です").to_owned())
        })
        .collect()
}

/// `x y w h | part | part ...`, the area relative to the panel.
fn parse_scene(rest: &str, panel: Area) -> Result<Hit, String> {
    let bad = || crate::i18n::tr("アニメ解析のシーン応答が不正です").to_owned();
    let (head, spec) = rest.split_once('|').ok_or_else(bad)?;
    let fields: Vec<_> = head.split_ascii_whitespace().collect();
    let [x, y, w, h] = fields.as_slice() else {
        return Err(bad());
    };
    let n = |s: &str| s.parse::<u32>().map_err(|_| bad());
    let (x, y, w, h) = (n(x)?, n(y)?, n(w)?, n(h)?);
    if w < 3
        || h < 3
        || x.checked_add(w).is_none_or(|r| r > panel.w)
        || y.checked_add(h).is_none_or(|b| b > panel.h)
    {
        return Err(bad());
    }
    let scene = Scene::parse(spec, w, h).ok_or_else(bad)?;
    Ok(Hit {
        area: Area {
            x: panel.x + x,
            y: panel.y + y,
            w,
            h,
        },
        kind: "scene".into(),
        shape: None,
        scene: Some(Arc::new(scene)),
    })
}

#[derive(Clone)]
struct Plan {
    page_key: String,
    adapter: u64,
    panels: Vec<Area>,
    // Prefixes, including explicit negative answers. Returning to a partially
    // read page resumes at the first unfinished panel of the unfinished pass.
    faces: Vec<Vec<Hit>>,
    /// Panel scenes again once the page's lettering is known.
    finals: Vec<Vec<Hit>>,
    answers: Vec<Vec<Hit>>,
    /// The worker's replies, "<pass> <panel> <line>", to save finished plans.
    replies: Vec<String>,
    /// Kept false after a failed write so the in-memory result can be saved on the next visit.
    persisted: bool,
    /// The characters of every panel are saved (a page left before its
    /// lettering came back still shows them at once and resumes the rest).
    saved_faces: bool,
    /// Made by the bundled light analysis. Saved with a "LITE" first line,
    /// which the GPU pack treats as a miss and replaces with its own result.
    lite: bool,
}

/// Memory, partial scans and SQLite use the same three independent switches.
/// v51: scenes carry face boxes ("F" parts) for the AI loop's blink.
/// v53: each page of a spread is analysed on its own.
/// v56: a page taller than wide is read beside itself (rtdetr::doubled), and unsure
/// people once more in its halves.
/// v57: an "F" part says how sure the detector is of the face ("s82"; "s0" for one only
/// guessed from its body): ComfyUI drew mouths where only a guess was.
/// v52: an "F" part may end in "tears" / "sweat" / "tears+sweat" (tagger, any expression).
fn motion_variant(head: bool, shaft: bool, hip: bool) -> &'static str {
    if hip {
        return match (head, shaft) {
            (false, false) => "motion-v59-hip",
            (true, false) => "motion-v59-head-hip",
            (false, true) => "motion-v59-shaft-hip",
            (true, true) => "motion-v59-head-shaft-hip",
        };
    }
    match (head, shaft) {
        (false, false) => "motion-v59",
        (true, false) => "motion-v59-head",
        (false, true) => "motion-v59-shaft",
        (true, true) => "motion-v59-head-shaft",
    }
}

/// Recover only a missing axis. Keep the new layout, masks and timing.
/// Older plans may contain only FACES if the reader turned early.
fn recover_axis<'a>(line: &str, hits: &[Hit], panel: Area, previous: impl FnOnce() -> Option<&'a Plan>) -> Option<String> {
    use crate::panel_motion::Kind;
    let [hit] = hits else { return None };
    let scene = hit.scene.as_ref()?;
    let missing = |p: &crate::panel_motion::Puppet| {
        p.kind == Kind::IceBar && p.stick.is_none() && p.body.is_empty()
    };
    if !scene.puppets.iter().any(missing) {
        return None;
    }
    let old = previous()?;
    let panel_index = old.panels.iter().position(|&p| p == panel)?;
    let [first] = old.faces.get(panel_index)?.as_slice() else { return None };
    let old_scene = first.scene.as_ref()?;
    let mut fields: Vec<_> = line.split('|').map(str::trim).collect();
    let mut changes = Vec::new();
    let mut blocked = vec![false; scene.decals.len()];
    let indices = fields.iter().enumerate().filter_map(|(i, s)| s.starts_with("P ").then_some(i));
    for (p, index) in scene.puppets.iter().zip(indices) {
        if !missing(p) {
            continue;
        }
        let x = hit.area.x + p.rect.x;
        let y = hit.area.y + p.rect.y;
        let mut candidates = old_scene.puppets.iter().filter(|q| {
            q.kind == Kind::IceBar && q.stick.is_some() && q.body.is_empty()
                && (first.area.x + q.rect.x).abs_diff(x) <= 4
                && (first.area.y + q.rect.y).abs_diff(y) <= 4
                && q.rect.w.abs_diff(p.rect.w) <= 4
                && q.rect.h.abs_diff(p.rect.h) <= 64
        });
        let Some(q) = candidates.next() else { continue };
        if candidates.next().is_some() {
            continue; // Ambiguous overlapping objects.
        }
        let stick = q.stick?;
        let dx = i64::from(first.area.x + q.rect.x) - i64::from(x);
        let dy = i64::from(first.area.y + q.rect.y) - i64::from(y);
        let local = |(u, v): (i32, i32)| (i64::from(u) + dx, i64::from(v) + dy);
        let (a, b) = local(stick.mouth);
        let (c, d) = local(stick.tip);
        // StickGuard already clips a distant tip to the new drawable bounds.
        // Check that the joint is inside and that the original tip was valid.
        if (0..i64::from(p.rect.w)).contains(&a) && (0..i64::from(p.rect.h)).contains(&b)
            && (0..i64::from(q.rect.w)).contains(&i64::from(stick.tip.0))
            && (0..i64::from(q.rect.h)).contains(&i64::from(stick.tip.1))
        {
            changes.push((index, format!("{} {a} {b} {c} {d} {}", fields[index], stick.radius)));
            // A restored axis was not available to the worker when it
            // selected the final stickers. Exclude only those crossing
            // its swept bounds, clipped to this puppet in scene coordinates.
            let length = ((c - a) as f64).hypot((d - b) as f64);
            let travel = (length * 0.28).min(f64::from(p.scale) * 0.24);
            let pad = 2 * (i64::from(stick.radius) + 2) + travel.ceil() as i64;
            let overlaps = |x: u32, w: u32, origin: u32, size: u32, u: i64, v: i64| {
                let start = i64::from(x) - i64::from(origin);
                start < (u.max(v) + pad).min(i64::from(size)) && start + i64::from(w) > (u.min(v) - pad).max(0)
            };
            for (skip, decal) in blocked.iter_mut().zip(&scene.decals) {
                let r = decal.rect;
                *skip |= overlaps(r.x, r.w, p.rect.x, p.rect.w, a, c)
                    && overlaps(r.y, r.h, p.rect.y, p.rect.h, b, d);
            }
        }
    }
    if changes.is_empty() { return None; }
    for (index, part) in &changes {
        fields[*index] = part;
    }
    let mut blocked = blocked.into_iter();
    fields.retain(|part| !part.starts_with("S ") || !blocked.next().unwrap_or(false));
    Some(fields.join(" | "))
}

impl Plan {
    fn finished(&self) -> bool {
        !self.panels.is_empty()
            && self.faces.len() == self.panels.len()
            && self.finals.len() == self.panels.len()
            && self.answers.len() == self.panels.len()
    }

    // A negative belongs only to the exact raster. Off-screen rendering can
    // miss subjects that were detected on the actual spread (and vice versa).
    fn reusable_across_rasters(&self) -> bool {
        !self.finished() || self.faces.iter().chain(&self.finals).chain(&self.answers).any(|hits| !hits.is_empty())
    }

    /// Takes away the motion of a subject no detector found.
    fn drop_idle(&mut self) {
        let reply = self.replies.iter_mut().find(|r| r.strip_prefix("F 0 ").is_some_and(crate::illustration::is_idle));
        if let (Some(reply), Some(faces)) = (reply, self.faces.first_mut()) {
            *reply = "F 0 NONE".into();
            faces.clear();
            self.persisted = false;
        }
    }

    fn visible_scene(&self, index: usize) -> &[Hit] {
        self.finals.get(index).filter(|hits| !hits.is_empty())
            .unwrap_or(&self.faces[index])
    }

    fn replay(&self, generation: u64, out: &mpsc::Sender<Event>) {
        // Interrupted in-memory scans can have just a prefix of the faces.
        // The lettering and answer passes can be shorter still.
        for (i, &panel) in self.panels.iter().take(self.faces.len()).enumerate() {
            emit(out, generation, i, panel, self.visible_scene(i));
            if let Some(answers) = self.answers.get(i) {
                emit(out, generation, i, panel, answers);
            }
        }
    }

    /// One panel without any motion: marked in the record, so that `decode` can tell it
    /// from the ones saved by mistake before 2026-12-22.
    fn still(&self) -> bool {
        self.panels.len() == 1 && !self.replies.is_empty() && self.replies.iter().all(|l| l.ends_with(" NONE"))
    }

    fn encode(&self) -> String {
        let panels: Vec<_> = self
            .panels
            .iter()
            .map(|p| format!("{} {} {} {}", p.x, p.y, p.w, p.h))
            .collect();
        let mut out = if self.lite { "LITE\n".to_owned() } else { String::new() };
        if self.still() {
            out += "STILL\n";
        }
        out += &format!("PANELS {}\n", panels.join(";"));
        for reply in &self.replies {
            out += reply;
            out.push('\n');
        }
        out
    }

    /// A plan saved by `encode`, finished or with every panel's characters;
    /// None if anything does not parse.
    fn decode(text: &str, page_key: String, adapter: u64, width: u32, height: u32) -> Option<Self> {
        // The GPU pack prefers its own reading; the light mode accepts both.
        let (text, lite) = match text.strip_prefix("LITE\n") {
            Some(rest) if adapter == LITE => (rest, true),
            Some(_) => return None,
            None => (text, false),
        };
        // The old worker recorded both ice bars and straws as "P straw".
        // Reinspect only those pages; other v17 motion plans are still current.
        if text.contains("| P straw ") {
            return None;
        }
        let (text, still) = text.strip_prefix("STILL\n").map_or((text, false), |rest| (rest, true));
        let mut lines = text.lines();
        let panels = parse_panels(lines.next()?.strip_prefix("PANELS ")?, width, height)?;
        // Saved before one picture's overlapping halves became one panel (NOTES
        // 2026-12-19): only those pages are read again.
        if overlapping_halves(&panels, width, height).is_some() {
            return None;
        }
        // Until 2026-12-22 only the app merged such halves, and the worker had no answer
        // for the union: those wide pages were saved as one panel without any motion.
        if let [one] = panels.as_slice() {
            let wide = u64::from(width) * 10 >= u64::from(height) * 13
                && u64::from(one.w) * u64::from(one.h) * 100 >= u64::from(width) * u64::from(height) * 60;
            if wide && !still && lines.clone().all(|l| l.ends_with(" NONE")) {
                return None;
            }
        }
        let mut plan = Plan {
            page_key,
            adapter,
            faces: Vec::new(),
            finals: Vec::new(),
            answers: Vec::new(),
            replies: Vec::new(),
            persisted: true,
            saved_faces: true,
            lite,
            panels,
        };
        for line in lines {
            let mut parts = line.splitn(3, ' ');
            let (pass, index, reply) = (parts.next()?, parts.next()?, parts.next()?);
            let index: usize = index.parse().ok()?;
            let hits = parse_hits(reply, *plan.panels.get(index)?).ok()?;
            let list = match pass {
                "F" => &mut plan.faces,
                "L" => &mut plan.finals,
                "A" => &mut plan.answers,
                _ => return None,
            };
            if list.len() != index {
                return None;
            }
            list.push(hits);
            plan.replies.push(line.to_owned());
        }
        // A partial record is resumed by scan() and saved again when finished.
        plan.persisted = plan.finished();
        (plan.persisted || (!plan.panels.is_empty() && plan.faces.len() == plan.panels.len())).then_some(plan)
    }
}

/// Panels from the worker's page detector: `x y w h; x y w h ...` in reading order.
fn page_panels(reply: &str, frame: &Frame) -> Option<Vec<Area>> {
    let list = reply.strip_prefix("PAGE")?.trim();
    parse_panels(list, frame.width, frame.height)
        .filter(|panels| panels.iter().all(|p| p.w >= 16 && p.h >= 16))
}

fn parse_panels(list: &str, width: u32, height: u32) -> Option<Vec<Area>> {
    if list.is_empty() {
        return Some(Vec::new());
    }
    list.split(';')
        .map(|part| {
            let v: Vec<u32> = part
                .split_ascii_whitespace()
                .map(|n| n.parse().ok())
                .collect::<Option<_>>()?;
            let [x, y, w, h] = v.as_slice() else {
                return None;
            };
            (*w > 0 && *h > 0 && x.checked_add(*w)? <= width && y.checked_add(*h)? <= height).then_some(Area {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
            })
        })
        .collect()
}

/// Two panels that are one picture split by the detector (NOTES 2026-12-19: a wide
/// picture as halves overlapping by 238 px, its face found in both): they overlap by
/// more than a sliver (mostly_overlaps), less than 80 % of the smaller is in the other
/// (an inset panel is all in) and together they cover 60 % of the page. Then their union.
fn overlapping_halves(panels: &[Area], page_w: u32, page_h: u32) -> Option<Area> {
    let [a, b] = panels else { return None };
    let w = (a.x + a.w).min(b.x + b.w).saturating_sub(a.x.max(b.x));
    let h = (a.y + a.h).min(b.y + b.h).saturating_sub(a.y.max(b.y));
    let smaller = (u64::from(a.w) * u64::from(a.h)).min(u64::from(b.w) * u64::from(b.h));
    if !crate::panel_motion::mostly_overlaps(*a, *b) || u64::from(w) * u64::from(h) * 100 >= smaller * 80 {
        return None;
    }
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = ((a.x + a.w).max(b.x + b.w).min(page_w), (a.y + a.h).max(b.y + b.h).min(page_h));
    let one = Area { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) };
    (u64::from(one.w) * u64::from(one.h) * 100 >= u64::from(page_w) * u64::from(page_h) * 60).then_some(one)
}

fn reading_panels(frame: &Frame) -> Vec<Area> {
    let boxes = panels::detect(frame);
    let size = |a: &Area| u64::from(a.w) * u64::from(a.h);
    // Gutter detection can return a containing page as well as its actual panels.
    // Keep the individual panels in the detector's established reading order.
    let mut out: Vec<_> = boxes
        .iter()
        .filter(|parent| {
            !boxes.iter().any(|child| {
                let w = (parent.x + parent.w)
                    .min(child.x + child.w)
                    .saturating_sub(parent.x.max(child.x));
                let h = (parent.y + parent.h)
                    .min(child.y + child.h)
                    .saturating_sub(parent.y.max(child.y));
                size(child) < size(parent) && u64::from(w) * u64::from(h) * 100 >= size(child) * 96
            })
        })
        .copied()
        .collect();
    if out.is_empty() {
        out.push(Area::full(frame));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn ask(
    session: &mut Session,
    control: &Control,
    revision: u64,
    page: &Page,
    panel: Area,
    mode: &str,
    index: usize,
    log: &Path,
    out: &mpsc::Sender<Event>,
) -> Result<Option<(Vec<Hit>, String)>, String> {
    session.request(&page.frame, panel, mode)?;
    let mut line = session.reply(control, revision, Duration::from_secs(120))?;
    if let Some(preview) = line.strip_prefix("PREVIEW ").filter(|_| mode == "FACES") {
        if let Ok(hits) = parse_hits(preview, panel) {
            if let [hit] = hits.as_slice() {
                if let Some(cue) = Cue::grounded(panel, hit.area, &hit.kind) {
                    let mut cue = cue.with_scene(hit.scene.clone());
                    cue.panel_index = index;
                    let _ = out.send(Event::Preview(page.generation, cue));
                }
            }
        }
        // Drain the real reply even on cancellation, keeping the pipe aligned.
        line = session.reply(control, revision, Duration::from_secs(120))?;
    }
    if line == "CANCELLED" {
        return Ok(None);
    }
    let hits = parse_hits(&line, panel)?;
    crate::record(
        log,
        &format!(
            "Qwen gen={} {mode} panel={} rect={panel:?} {}",
            page.generation,
            index + 1,
            // Scene replies carry rig weights; log only their outline.
            if line.len() > 160 {
                format!(
                    "{}... ({} bytes, {} parts)",
                    line.chars().take(120).collect::<String>(),
                    line.len(),
                    line.matches('|').count()
                )
            } else {
                line.clone()
            }
        ),
    );
    Ok(Some((hits, line)))
}

fn emit(out: &mpsc::Sender<Event>, generation: u64, index: usize, panel: Area, hits: &[Hit]) {
    for hit in hits {
        if let Some(cue) = Cue::grounded(panel, hit.area, &hit.kind) {
            let mut cue = cue.with_shape(hit.shape.clone()).with_scene(hit.scene.clone());
            cue.panel_index = index;
            let _ = out.send(Event::Panel(generation, cue));
        }
    }
}

/// The places read on their own on a screen, right page first: its two pages, or all of it.
fn places(frame: &Frame, parts: &[Area]) -> Vec<Area> {
    if parts.len() < 2 {
        return vec![Area::full(frame)];
    }
    let mut parts = parts.to_vec();
    parts.sort_by_key(|a| std::cmp::Reverse(a.x));
    parts
}

/// The panels of the page at `at`, of those `detected` on the screen; what the page
/// beside it has does not count. And the percentage they cover, when that is too little.
fn panels_at(frame: &Frame, at: Area, detected: &[Area], illustration: bool) -> (Vec<Area>, Option<u64>) {
    let size = |list: &[Area]| -> u64 { list.iter().map(|a| u64::from(a.w) * u64::from(a.h)).sum() };
    let page = size(&[at]).max(1);
    let here: Vec<Area> = detected.iter().copied()
        .filter(|a| (at.x..at.x + at.w).contains(&(a.x + a.w / 2)) && (at.y..at.y + at.h).contains(&(a.y + a.h / 2)))
        .collect();
    // A few small boxes (a barcode, a logo) on a page shown edge to edge, such as a
    // cover alone, are no panels: the fallbacks below see the whole page.
    let few = (!here.is_empty() && size(&here) * 10 < page).then(|| size(&here) * 100 / page);
    if !here.is_empty() && few.is_none() {
        return (here, None);
    }
    if illustration {
        return (vec![at], few);
    }
    // Gutters are only looked for where the detector could not find panels. They may
    // find the same small box (a cover alone): then the whole page.
    let found: Vec<Area> = if at == Area::full(frame) {
        reading_panels(frame)
    } else {
        reading_panels(&at.extract(frame)).into_iter().map(|a| Area { x: a.x + at.x, y: a.y + at.y, ..a }).collect()
    };
    (if size(&found) * 10 < page { vec![at] } else { found }, few)
}

/// Filed apart from a reading of the same screen as one picture (its files unknown then).
const PER_PAGE: &str = "-pages";

fn screen_key(exact: &str, parts: &[Area]) -> String {
    if parts.len() < 2 { exact.to_owned() } else { format!("{exact}{PER_PAGE}") }
}
fn scan(
    page: &Page,
    plan: &mut Plan,
    session: &mut Session,
    control: &Control,
    revision: u64,
    out: &mpsc::Sender<Event>,
    log: &Path,
    previous: impl FnOnce() -> Option<Plan>,
    // Asked once the people move: whether the rest is for later.
    later: &dyn Fn() -> bool,
) -> Result<(), String> {
    let generation = page.generation;
    // Only read the old SQLite record on a miss, at most once across both passes.
    let previous = std::cell::LazyCell::new(previous);
    let request = |session: &mut Session, panel, mode: &str, index| -> Result<Option<(Vec<Hit>, String)>, String> {
        let Some((hits, line)) = ask(session, control, revision, page, panel, mode, index, log, out)? else {
            return Ok(None);
        };
        if let Some(fixed) = recover_axis(&line, &hits, panel, || previous.as_ref()) {
            if let Ok(restored) = parse_hits(&fixed, panel) {
                crate::record(log, &format!("motion axis restored gen={generation} panel={} pass={mode}", index + 1));
                return Ok(Some((restored, fixed)));
            }
        }
        Ok(Some((hits, line)))
    };
    let progress = |plan: &Plan| {
        let total = 3 * plan.panels.len();
        let done = plan.faces.len() + plan.finals.len() + plan.answers.len();
        if done < total {
            let _ = out.send(Event::Progress(generation, done as u32, total as u32));
        }
    };
    progress(plan);
    // The analysis reads the whole page in one call; the per-panel requests
    // after it only look its answers up. Once it has run, finish the plan even
    // if the page turned meanwhile, so a return to the page (or the next
    // generation of the same page) reuses it instead of reading it again.
    // The light mode's later full reading (expressions, lettering) still stops
    // on a page turn; see pass 1b.
    let mut analysed = false;
    if plan.panels.is_empty() || plan.faces.len() < plan.panels.len() || plan.finals.len() < plan.panels.len() {
        if !control.begin_panel(revision, generation) {
            return Ok(());
        }
        session.page(page)?;
        for note in session.take_notes() {
            crate::record(log, &format!("動き: {note} gen={generation}"));
        }
        if let Some(judged) = session.take_judged(&page.exact) {
            let _ = out.send(Event::Judged(judged));
        }
        let reply = session.reply(control, revision, Duration::from_secs(120))?;
        if reply == "CANCELLED" {
            return Ok(());
        }
        analysed = session.answers_whole_page();
        let detected = page_panels(&reply, &page.frame)
            .ok_or_else(|| crate::i18n::trf("アニメ解析のページ応答が不正です: {}", &[&reply]))?;
        // The page detector finds panels that gutter analysis of the screen misses.
        if plan.panels.is_empty() {
            for at in places(&page.frame, &page.parts) {
                let (mut found, few) = panels_at(&page.frame, at, &detected, page.illustration);
                if let Some(percent) = few {
                    crate::record(log, &format!("動き: コマがページの{percent}%だけなので見つからない扱い gen={generation}"));
                }
                plan.panels.append(&mut found);
            }
            if let Some(one) = overlapping_halves(&plan.panels, page.frame.width, page.frame.height) {
                crate::record(log, &format!("動き: 重なった2コマを1コマにしました（1枚絵） gen={generation}"));
                plan.panels = vec![one];
            }
            crate::record(
                log,
                &format!("Qwen gen={generation} panels={} shaft_bob_aggressive={}", plan.panels.len(), page.shaft_bob_aggressive),
            );
            progress(plan);
        }
    }
    // Pass 1: the characters of each panel, as early as possible. Once the
    // slower lettering detector finishes, the panels already shown get their
    // onomatopoeia at once instead of after the last panel.
    let mut letters = false;
    for (i, &panel) in plan.panels.iter().enumerate() {
        if !(analysed || control.begin_panel(revision, generation)) {
            return Ok(());
        }
        if i == plan.faces.len() {
            let Some((mut hits, mut line)) = request(session, panel, "FACES", i)?
            else {
                return Ok(());
            };
            if hits.is_empty() && page.illustration && places(&page.frame, &page.parts).contains(&panel) {
                if let Some(idle) = crate::illustration::idle_scene(&panel.extract(&page.frame)) {
                    hits = parse_hits(&idle, panel)?;
                    line = idle;
                    crate::record(log, &format!("illustration idle gen={generation}"));
                }
            }
            plan.faces.push(hits);
            plan.replies.push(format!("F {i} {line}"));
            progress(plan);
            emit(out, generation, i, panel, plan.visible_scene(i));
        }
        if !letters && plan.finals.len() <= i {
            letters = session.letters_ready(control, revision)?;
            if letters {
                for (j, &done) in plan.panels[..=i].iter().enumerate().skip(plan.finals.len()) {
                    if !(analysed || control.begin_panel(revision, generation)) {
                        return Ok(());
                    }
                    let Some((hits, line)) =
                        request(session, done, "FINAL", j)?
                    else {
                        return Ok(());
                    };
                    emit(out, generation, j, done, &hits);
                    plan.finals.push(hits);
                    plan.replies.push(format!("L {j} {line}"));
                    progress(plan);
                }
            }
        }
    }
    // Pass 1b: the remaining panels' onomatopoeia.
    if plan.finals.len() < plan.panels.len() && !letters {
        // The light mode's full reading is real work: a turned page stops here
        // and keeps the characters found so far.
        if later() {
            return Ok(());
        }
        if !control.begin_panel(revision, generation) || !session.letters(control, revision, generation)? {
            return Ok(());
        }
        for note in session.take_notes() {
            crate::record(log, &format!("動き: {note} gen={generation}"));
        }
    }
    for (i, &panel) in plan.panels.iter().enumerate() {
        if !(analysed || control.begin_panel(revision, generation)) {
            return Ok(());
        }
        if i == plan.finals.len() {
            let Some((hits, line)) = request(session, panel, "FINAL", i)?
            else {
                return Ok(());
            };
            emit(out, generation, i, panel, &hits);
            plan.finals.push(hits);
            plan.replies.push(format!("L {i} {line}"));
            progress(plan);
        }
    }
    // Pass 2: the reader only looks at panels with nothing else moving.
    for (i, &panel) in plan.panels.iter().enumerate() {
        if !(analysed || control.begin_panel(revision, generation)) {
            return Ok(());
        }
        if i == plan.answers.len() {
            let hits = if READ_PANELS && plan.faces[i].is_empty() && plan.finals[i].is_empty() {
                let Some((hits, line)) =
                    ask(session, control, revision, page, panel, "PANEL", i, log, out)?
                else {
                    return Ok(());
                };
                plan.replies.push(format!("A {i} {line}"));
                hits
            } else {
                plan.replies.push(format!("A {i} NONE"));
                Vec::new()
            };
            plan.answers.push(hits);
            progress(plan);
            emit(out, generation, i, panel, &plan.answers[i]);
        }
    }
    crate::record(
        log,
        &format!(
            "Qwen complete gen={generation} panels={} breathe={} hits={}",
            plan.panels.len(),
            plan.faces.iter().map(Vec::len).sum::<usize>(),
            plan.answers.iter().map(Vec::len).sum::<usize>()
        ),
    );
    Ok(())
}

/// The cues of one page on its own, in its pixels, as the screen would play them.
fn read_solo(session: &mut Option<Session>, data: &Path, control: &Control, revision: u64, generation: u64, solo: &Solo,
             log: &Path) -> Result<Vec<Cue>, SoloError> {
    let Choices { head, hip, shaft, lite } = solo.choices;
    let failed = |e: String| {
        crate::record(log, &format!("書き出し: ページの動きを解析できません: {e}"));
        if ccm_motion_ort::device_lost(&e) {
            SoloError::Load(crate::i18n::tr("GPUがリセットされたため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。").into())
        } else {
            SoloError::Page(e)
        }
    };
    let worker = match session {
        Some(worker) => worker,
        None => {
            let started = Session::launch(data, solo.adapter, head, hip, lite).and_then(|mut fresh| {
                if fresh.reply(control, revision, Duration::from_secs(180))? != "READY" {
                    return Err(crate::i18n::tr("アニメ解析の起動応答が不正です").into());
                }
                Ok(fresh)
            });
            match started {
                Ok(fresh) => session.insert(fresh),
                Err(_) if !control.current(revision) => return Err(SoloError::Interrupted),
                Err(e) => return Err(SoloError::Load(e)),
            }
        }
    };
    let page = Page {
        book: String::new(),
        inference_after: Instant::now(),
        exact: "export".into(),
        generation,
        frame: Arc::clone(&solo.frame),
        illustration: false,
        shaft_bob_aggressive: shaft,
        lite,
        views: Vec::new(),
        parts: Vec::new(),
        view: (solo.frame.width, 0),
        rest: false,
    };
    let mut plan = Plan {
        page_key: page.exact.clone(),
        adapter: solo.adapter,
        panels: Vec::new(),
        faces: Vec::new(),
        finals: Vec::new(),
        answers: Vec::new(),
        replies: Vec::new(),
        persisted: false,
        saved_faces: false,
        lite: solo.adapter == LITE,
    };
    // Nothing of it reaches the display.
    let (sink, _) = mpsc::channel();
    let scanned = scan(&page, &mut plan, worker, control, revision, &sink, log, || None, &|| false);
    match scanned {
        Ok(()) if plan.finished() => Ok(ahead_cues(&plan)),
        Ok(()) => Err(SoloError::Interrupted),
        Err(e) => {
            *session = None;
            if control.current(revision) { Err(failed(e)) } else { Err(SoloError::Interrupted) }
        }
    }
}

/// Whether pass 2 asks the reader about panels with nothing else moving.
/// Off: it found a motion in 3 of 56 distinct answers ("Still.", "A cup of
/// coffee sits on a saucer."), and with it off the worker never loads Qwen
/// (about 10 GB of committed memory and 1.5-2 s of GPU time per panel).
const READ_PANELS: bool = false;

fn supervise(data: &Path, control: Arc<Control>, out: mpsc::Sender<Event>) {
    let log = data.join("ComiColorMate.log");
    let mut revision = 0;
    let mut session = None;
    // The export's analysis when the screen's runs elsewhere (or not at all).
    let mut solo_session: Option<Session> = None;
    // The device and the choices the export's own session was started with.
    let mut solo_started = None;
    let mut cache = VecDeque::<(String, Plan)>::new();
    // Finished plans persist across launches; the cache is optional.
    let database = data.join("ComiColorMate.sqlite3");
    let mut store = None;
    // Screens read ahead from NeeView's page files, newest first.
    let mut ready = VecDeque::<Ready>::new();
    let mut loader = crate::prefetch::Loader::default();
    // The last screen handed in for display, to check how page files map onto it.
    let mut screen: Option<(u64, Arc<Frame>, (u32, u32))> = None;
    // Per book and capture size: Some(true) when the first page of a spread sits
    // on the right, None when drawn files do not match the screen (no reading ahead).
    let mut sides: Option<((String, u32, u32), Option<bool>)> = None;
    // NeeView's page height, from the last page cut with room beside it (fit to the
    // height): the folder prebuild draws its pages this tall, as they will be shown.
    let mut page_height: Option<u32> = None;
    loop {
        let mut state = control.state.lock().unwrap();
        // Publish idle only while actually waiting. A pending configuration
        // change must first dispose of the old child and all of its GPU work.
        state.busy = false;
        while !state.closed && !state.forget && state.revision == revision && state.pending.is_none() && state.probe.is_none()
            && state.ahead.is_none() && state.release.is_none() && state.solo.is_none() && !state.solo_over
            && !state.rest_next() && !state.ahead_rest_next()
        {
            let left = state.rest.as_ref().map(|(_, until)| until.saturating_duration_since(Instant::now()));
            state = match left {
                Some(left) => control.changed.wait_timeout(state, left).unwrap().0,
                None => control.changed.wait(state).unwrap(),
            };
        }
        if state.closed {
            break;
        }
        if let Some(done) = state.release.take() {
            state.busy = true;
            drop(state);
            session = None;
            solo_session = None;
            let _ = done.send(());
            continue;
        }
        if std::mem::take(&mut state.solo_over) {
            state.busy = true;
            drop(state);
            solo_session = None;
            continue;
        }
        let adapter = state.adapter;
        let head_bob_aggressive = state.head_bob_aggressive;
        let hip_bob_aggressive = state.hip_bob_aggressive;
        let lite_options = state.lite;
        let changed = revision != state.revision;
        let forget = std::mem::take(&mut state.forget);
        revision = state.revision;
        let mut page = state.pending.take();
        if page.is_some() {
            state.drop_rest();
        } else if state.rest_next() {
            page = state.rest.take().map(|(p, _)| p);
        }
        if let Some(p) = page.as_ref() {
            screen = Some((p.generation, p.frame.clone(), p.view));
        }
        // A screen to read ahead waits for the page's rest; a new page drops it.
        let ahead = match page.as_ref() {
            Some(p) if p.rest => None,
            Some(_) => { state.ahead = None; None }
            None if state.ahead.is_none() && state.rest.is_none() => state.ahead_rest.take(),
            None => state.ahead.take(),
        };
        if ahead.is_some() {
            state.rest_due = true;
        }
        let shaft_bob_aggressive = state.shaft_bob_aggressive;
        let probe = state.probe.take();
        // An export's page runs when nothing for the screen waits.
        let solo = if page.is_none() && ahead.is_none() && probe.is_none() { state.solo.take() } else { None };
        state.busy = true;
        state.reading_ahead = ahead.is_some();
        state.solving = solo.is_some();
        drop(state);
        // The GPU may be lent to the AniSora AI loop: wait for it to come back.
        crate::gpu::wait_returned();
        if changed {
            session = None;
            solo_session = None;
        }
        if changed || forget {
            // No stale RAM replay after a purge. Keep the GPU session warm.
            cache.clear();
            ready.clear();
            sides = None;
        }
        if let Some(solo) = solo {
            let generation = control.state.lock().unwrap().generation;
            // The screen's session when it uses the same device and was started with the
            // same choices, else one of the export's own.
            let Choices { head, hip, lite, .. } = solo.choices;
            let shared = adapter == Some(solo.adapter) && (head, hip, lite) == (head_bob_aggressive, hip_bob_aggressive, lite_options);
            let wanted = (solo.adapter, head, hip, lite.tag());
            if shared || solo_started.as_ref() != Some(&wanted) {
                solo_session = None;
                solo_started = Some(wanted);
            }
            let slot = if shared { &mut session } else { &mut solo_session };
            let reply = read_solo(slot, data, &control, revision, generation, &solo, &log);
            let _ = solo.reply.send(reply);
            continue;
        }
        let Some(adapter) = adapter else { continue };
        let mut page = page;
        let mut back = None;
        // As it came, for its second half (State::rest).
        let whole = page.clone();
        // The page's files and height on screen (cut_key).
        let mut alias: Option<(Vec<String>, u32)> = None;
        if let Some(p) = page.as_mut() {
            let started = Instant::now();
            // The page on screen waits for this: with a rar or 7z book that takes
            // longer, the whole screen is analysed.
            let cut = page_cut(&p.frame, &p.views, &mut loader,
                &|| started.elapsed() < CUT_LIMIT && control.wanted(revision, p.generation));
            match cut {
                // The whole screen is the cut; it is still filed by its pages.
                Ok(Some((cut, files, parts, places))) if !has_margin(&p.frame, cut) => {
                    let _ = out.send(Event::Places(p.generation, places));
                    alias = Some((files, cut.3));
                    p.parts = parts.into_iter().map(|a| Area { x: a.x + cut.0, y: a.y + cut.1, ..a }).collect();
                }
                Ok(Some((cut, files, parts, places))) => {
                    let _ = out.send(Event::Places(p.generation, places));
                    p.parts = parts;
                    if cut.2 + 4 < p.frame.width {
                        page_height = Some(cut.3);
                    }
                    alias = Some((files, cut.3));
                    let frame = Arc::new(crate::prefetch::crop(&p.frame, cut));
                    crate::record(&log, &format!("動き: ページ部分で解析 {}x{} → {}x{} 位置({},{}) {}ms gen={}",
                        p.frame.width, p.frame.height, cut.2, cut.3, cut.0, cut.1, started.elapsed().as_millis(), p.generation));
                    back = Some(moved_back(out.clone(), (cut.0, cut.1), (p.frame.width, p.frame.height), p.exact.clone()));
                    p.exact = crate::scene::pixel_key(frame.width, frame.height, &frame.rgb);
                    p.frame = frame;
                }
                Ok(None) if p.views.is_empty() || !control.wanted(revision, p.generation) => {}
                Ok(None) => crate::record(&log, &format!("動き: 画面全体で解析（ページのファイルを読めないか時間切れ、{}枚） gen={}", p.views.len(), p.generation)),
                Err(d) if d < 256. => crate::record(&log, &format!("動き: 画面全体で解析（ページのファイルが画面に見つからない 差 平均{d:.1}、上限{}） gen={}",
                    crate::prefetch::LOCATE_LIMIT, p.generation)),
                Err(_) => crate::record(&log, &format!("動き: 画面全体で解析（ページのファイルが画面より大きい） gen={}", p.generation)),
            }
        }
        // Events of a cut page go through `back` (moved onto the whole screen), in order.
        let out = back.as_ref().map_or(&out, |(tx, _)| tx);
        let request_generation = page.as_ref().map(|p| p.generation);
        let result = (|| -> Result<(), String> {
            let launch = || -> Result<Session, String> {
                let mut fresh = Session::launch(data, adapter, head_bob_aggressive, hip_bob_aggressive, lite_options)?;
                crate::record(
                    &log,
                    &format!("Qwen 起動 {} luid={adapter:#x}", fresh.describe()),
                );
                // A page turn cannot cancel DirectML model initialization.
                // Keep the GPU reserved until READY, then check the generation.
                if fresh.reply(&control, revision, Duration::from_secs(180))? != "READY" {
                    return Err(crate::i18n::tr("アニメ解析の起動応答が不正です").into());
                }
                crate::record(&log, &format!("Qwen 準備完了 luid={adapter:#x}"));
                for f in fresh.fallbacks() {
                    crate::record(&log, &fallback_line(&f));
                }
                Ok(fresh)
            };
            if let Some((id, frame)) = probe {
                if session.is_none() {
                    session = Some(launch()?);
                }
                let worker = session.as_mut().unwrap();
                if control.begin_probe(revision) {
                    worker.probe(&frame)?;
                    let reply = worker.reply(&control, revision, Duration::from_secs(30))?;
                    let manga = probe_verdict(&reply);
                    crate::record(&log, &format!("probe id={id:#x} {reply} manga={manga}"));
                    let _ = out.send(Event::Probe(id, manga));
                }
            }
            if let Some(mut ahead) = ahead {
                if !control.begin_panel(revision, ahead.generation) {
                    return Ok(());
                }
                let as_asked = ahead.clone();
                // The prebuild's pages as tall as NeeView shows pages (its view's height
                // counts bars that come and go).
                if let Some(h) = page_height.filter(|&h| ahead.batch && h <= ahead.height) {
                    ahead.height = h;
                }
                let generation = ahead.generation;
                let wanted = || control.wanted(revision, generation);
                let lite = lite_options;
                let base = motion_variant(head_bob_aggressive, shaft_bob_aggressive, hip_bob_aggressive);
                let variant = format!("{base}{}{}", lite.tag(), if hip_bob_aggressive { "-hb2" } else { "" });
                let side = (ahead.book.clone(), ahead.width, ahead.height);
                // The folder prebuild gives its pages left to right already.
                let known = if ahead.batch { Some(Some(false)) } else { sides.as_ref().filter(|(k, _)| *k == side).map(|(_, v)| *v) };
                let right_first = match known {
                    Some(v) => v,
                    None => {
                        // Draw the screen on display from its files: which order matches
                        // tells the reading direction, and no match means drawn screens
                        // would not match either (margins, zoom, a cover shown alone).
                        // Same view: as wide as the screen read ahead is drawn and as tall.
                        let Some((_, shown, _)) = screen.as_ref()
                            .filter(|(g, f, v)| *g == ahead.generation && v.0 == ahead.width && f.height == ahead.height)
                        else {
                            return Ok(());
                        };
                        let mut files = Vec::new();
                        for p in &ahead.shown {
                            match loader.load_while(p, &wanted) {
                                Ok(frame) => files.push(frame),
                                Err(_) => return Ok(()),
                            }
                        }
                        if files.is_empty() || files.len() > 2 || files.iter().any(|f| (files.len() > 1 && f.width > f.height)
                            || crate::scene::inspect(f.width, f.height, &f.rgb).is_none_or(|i| i.blank))
                        {
                            // A wide file paired with another page is an ambiguous layout.
                            return Ok(());
                        }
                        // Found on the capture wherever NeeView put them (prefetch::locate): the
                        // first file on the right means right to left.
                        let refs: Vec<&Frame> = files.iter().collect();
                        let found = crate::prefetch::locate_for_read_ahead(shown, &refs);
                        let decided = found.as_ref().ok().map(|order| order.first() == Some(&1));
                        crate::record(&log, &match (decided, &found) {
                            (Some(_), _) if files.len() == 1 => "動き: 先読みできる画面（ページが画面に見つかった）".to_owned(),
                            (Some(true), _) => "動き: 先読みの並び 右から左".to_owned(),
                            (Some(false), _) => "動き: 先読みの並び 左から右".to_owned(),
                            (None, Err(d)) => format!("動き: 先読みしない（ページのファイルが画面に見つからない 差 平均{d:.1}、上限{}）",
                                                      crate::prefetch::LOCATE_LIMIT),
                            (None, Ok(_)) => String::new(),
                        });
                        if files.len() == 2 {
                            sides = Some((side, decided));
                        }
                        // One page on screen shows neither direction; ask again on a spread.
                        decided.map(|right_first| right_first || files.len() == 1)
                    }
                };
                let Some(right_first) = right_first else {
                    let _ = out.send(Event::AheadSkipped(ahead.batch));
                    return Ok(());
                };
                if right_first {
                    ahead.pages.reverse();
                }
                // "-cut": analysed on the pages' cut (plans before were in screen pixels).
                let key = format!("{}-cut", ahead_key(&ahead));
                let names: Vec<_> = ahead.pages.iter().map(|p| p.rsplit(['\\', '/']).next().unwrap_or_default()).collect();
                let earlier = ready.iter().position(|r| r.key == key && r.variant == variant && r.adapter == adapter);
                if earlier.is_some_and(|i| ready[i].plan.finished()) {
                    return Ok(());
                }
                let started = Instant::now();
                // A screen left unfinished goes on from its characters.
                let (frame, sketch, cells, plan, at, parts, places) = match earlier.and_then(|i| ready.remove(i)) {
                    Some(Ready { frame: Some(frame), sketch, cells, plan, at, parts, places, .. }) => {
                        crate::record(&log, &format!("動き: 先読み解析を再開 {names:?}"));
                        (frame, sketch, cells, Some(plan), at, parts, places)
                    }
                    _ => {
                        // Nothing is colored or moved on a picture that plays by itself.
                        if ahead.pages.iter().any(|p| loader.plays(p)) {
                            crate::record(&log, &format!("動き: 先読みしない {names:?}: 動く画像"));
                            let _ = out.send(Event::AheadSkipped(ahead.batch));
                            return Ok(());
                        }
                        let mut files = Vec::new();
                        for p in &ahead.pages {
                            match loader.load_while(p, &wanted) {
                                Ok(frame) => files.push(frame),
                                Err(_) if !wanted() => return Ok(()),
                                Err(e) => {
                                    crate::record(&log, &format!("動き: 先読みしない {names:?}: {e}"));
                                    let _ = out.send(Event::AheadSkipped(ahead.batch));
                                    return Ok(());
                                }
                            }
                        }
                        // A single landscape file is a complete screen, just like a batch spread.
                        if files.iter().any(|f| (!ahead.batch && files.len() > 1 && f.width > f.height)
                            || crate::scene::inspect(f.width, f.height, &f.rgb).is_none_or(|i| i.blank))
                        {
                            crate::record(&log, &format!("動き: 先読みしない {names:?}: 見開きの画像か白紙"));
                            let _ = out.send(Event::AheadSkipped(ahead.batch));
                            return Ok(());
                        }
                        let refs: Vec<&Frame> = files.iter().collect();
                        // Drawn whole, then cut to the pages like the screen shown (page_cut).
                        let cut = crate::prefetch::page_union(ahead.width, ahead.height, &refs);
                        let frame = crate::prefetch::crop(&crate::prefetch::render(ahead.width, ahead.height, ahead.background, &refs), cut);
                        let cells = crate::prefetch::page_cells(frame.width, frame.height, &refs);
                        let at = (cut.0, cut.1);
                        let parts = page_parts(&crate::prefetch::page_rects(ahead.width, ahead.height, &refs), cut);
                        let places = placed(cut, &parts, &files.iter().map(color_page).collect::<Vec<_>>());
                        drop(files);
                        let sketch = crate::prefetch::sketch(&frame);
                        if store.is_none() {
                            store = crate::store::Store::open(&database).ok();
                        }
                        let by_cut = cut_key(&ahead.pages, frame.height);
                        // The pages' plan first, as on display (one plan for both, one set of drafts).
                        let saved = store.as_ref().and_then(|s| [&by_cut, &key].into_iter().find_map(|id| {
                            let data = s.motion(id, &variant).ok().flatten()?;
                            Plan::decode(std::str::from_utf8(&data).ok()?, key.clone(), adapter, frame.width, frame.height)
                                .filter(Plan::finished).filter(Plan::reusable_across_rasters)
                        }));
                        if let Some(plan) = saved {
                            crate::record(&log, &format!("動き: 先読み（保存から） {names:?} panels={}", plan.panels.len()));
                            let _ = out.send(Event::Ahead(AheadScreen { pages: ahead.pages.clone(), width: ahead.width, height: ahead.height,
                                background: ahead.background, illustration: ahead.illustration, cues: moved_cues(&plan, at), batch: ahead.batch, places: places.clone() }));
                            ready.push_front(Ready { key, files: cut_key(&ahead.pages, 0), frame: None, sketch, cells, width: frame.width, height: frame.height,
                                                     variant, adapter, plan, at, parts, places });
                            ready.truncate(crate::prefetch::MAX_NEXT);
                            return Ok(());
                        }
                        crate::record(&log, &format!("動き: 先読み解析を開始 {names:?}"));
                        (Arc::new(frame), sketch, cells, None, at, parts, places)
                    }
                };
                if session.is_none() {
                    session = Some(launch()?);
                }
                let worker = session.as_mut().unwrap();
                let page = Page {
                    book: ahead.book.clone(),
                    inference_after: Instant::now(),
                    exact: key.clone(),
                    illustration: ahead.illustration,
                    shaft_bob_aggressive,
                    lite,
                    generation: ahead.generation,
                    frame: frame.clone(),
                    views: Vec::new(),
                    parts: parts.clone(),
                    view: (frame.width, 0),
                    rest: false,
                };
                let mut plan = plan.unwrap_or_else(|| Plan {
                    page_key: key.clone(),
                    adapter,
                    panels: Vec::new(),
                    faces: Vec::new(),
                    finals: Vec::new(),
                    answers: Vec::new(),
                    replies: Vec::new(),
                    persisted: false,
                    saved_faces: false,
                    lite: adapter == LITE,
                });
                // Nothing of a screen not yet shown reaches the display.
                let (sink, _) = mpsc::channel();
                scan(&page, &mut plan, worker, &control, revision, &sink, &log, || None, &|| control.page_waits())?;
                let finished = plan.finished();
                if finished {
                    if let Some(s) = store.as_ref() {
                        // Prebuilt screens only by their pages (found when shown at this size).
                        let by_cut = cut_key(&ahead.pages, frame.height);
                        if plan.reusable_across_rasters() {
                            let _ = s.put_motion(&by_cut, &variant, plan.encode().as_bytes());
                        }
                        if !ahead.batch && s.put_motion(&key, &variant, plan.encode().as_bytes()).is_ok() {
                            let _ = s.track_motion(&ahead.book, &key);
                        }
                    }
                    crate::record(&log, &format!("動き: 先読み解析 完了 {names:?} panels={} {:.2}秒",
                                                 plan.panels.len(), started.elapsed().as_secs_f64()));
                    let _ = out.send(Event::Ahead(AheadScreen { pages: ahead.pages.clone(), width: ahead.width, height: ahead.height,
                        background: ahead.background, illustration: ahead.illustration, cues: moved_cues(&plan, at), batch: ahead.batch, places: places.clone() }));
                } else if !plan.panels.is_empty() && plan.faces.len() == plan.panels.len() && !control.stale(revision, generation) {
                    crate::record(&log, &format!("動き: 先読み 体の動きまで（残りは表示中のページのあと） {names:?} {:.2}秒",
                                                 started.elapsed().as_secs_f64()));
                    let mut state = control.state.lock().unwrap();
                    if state.generation == generation && state.revision == revision && state.pending.is_none() {
                        state.ahead_rest = Some(as_asked);
                    }
                } else if !plan.panels.is_empty() && plan.faces.len() == plan.panels.len() {
                    crate::record(&log, &format!("動き: 先読み解析を中断（ページが変わった・体の動きまで済み） {names:?} {:.2}秒",
                                                 started.elapsed().as_secs_f64()));
                } else {
                    crate::record(&log, &format!("動き: 先読み解析を中断（ページが変わった） {names:?}"));
                    return Ok(());
                }
                // The folder prebuild's screens would push the reader's own read-ahead out.
                if ahead.batch {
                    return Ok(());
                }
                ready.push_front(Ready {
                    key,
                    files: cut_key(&ahead.pages, 0),
                    width: frame.width,
                    height: frame.height,
                    sketch,
                    cells,
                    frame: (!finished).then_some(frame),
                    variant,
                    adapter,
                    plan,
                    at,
                    parts,
                    places,
                });
                ready.truncate(crate::prefetch::MAX_NEXT);
                // Unfinished screens hold their drawn screen (about 13 MB each): keep a few.
                let mut unfinished = 0;
                ready.retain(|r| r.frame.is_none() || { unfinished += 1; unfinished <= 4 });
                return Ok(());
            }
            let Some(page) = page else {
                // Start the models only for a probe or an uncached page, after
                // the scheduler has granted this worker the GPU.
                return Ok(());
            };
            if !control.begin_panel(revision, page.generation) {
                return Ok(());
            }
            // Changed light values make results of their own; the defaults
            // share the GPU pack's record (its reading wins when present).
            // Both modes share the values and the record; a GPU reading
            // wins over a light one when both exist (see Plan::decode).
            // "-hb2": hip_bob moves every detected body (up and down unless it
            // lies), so readings made before that are not reused.
            let variant = plan_variant(head_bob_aggressive, page.shaft_bob_aggressive, hip_bob_aggressive, page.lite);
            let variant = variant.as_str();
            let key = screen_key(&page.exact, &page.parts);
            let mut sign: Option<Vec<u8>> = None;
            let mut nearest: Option<(f32, u8)> = None;
            // An unfinished screen read ahead goes on in the screen it was drawn as.
            let mut drawn: Option<(Arc<Frame>, Vec<Area>)> = None;
            if store.is_none() {
                match crate::store::Store::open(&database) {
                    Ok(opened) => store = Some(opened),
                    Err(error) => crate::record(&log, &format!("動きキャッシュを開けません: {error}")),
                }
            }
            let mut plan = if let Some(i) = cache
                .iter()
                .position(|(tag, p)| tag == variant && p.page_key == key && p.adapter == adapter)
            {
                let (_, mut plan) = cache.remove(i).unwrap();
                if plan.persisted {
                    plan.persisted = store.as_ref().is_some_and(|s| s.touch_motion(&key, variant).unwrap_or(false));
                }
                crate::record(
                    &log,
                    &format!(
                        "動き: {}（メモリ） gen={} panels={}+{}/{} variant={variant}",
                        if plan.finished() { "保存から表示" } else { "途中から再開" },
                        page.generation,
                        plan.faces.len(),
                        plan.answers.len(),
                        plan.panels.len()
                    ),
                );
                plan
            } else if let Some((plan, from)) = {
                let usable = |data: Vec<u8>| Plan::decode(&String::from_utf8_lossy(&data), key.clone(), adapter,
                                                           page.frame.width, page.frame.height)
                    // A GPU reading left unfinished has the GPU's panels; the light
                    // mode reads the page again rather than mixing the two.
                    .filter(|plan| adapter != LITE || plan.lite || plan.finished());
                let exact = store.as_ref().and_then(|s| s.motion(&key, variant).ok().flatten()).and_then(usable);
                // The same pages at this height or a pixel or two off (the cut found a pixel
                // apart): saved from another capture or made off screen.
                let by_cut = || {
                    let (files, h) = alias.as_ref()?;
                    let s = store.as_ref()?;
                    [0i64, -1, 1, -2, 2].iter().find_map(|d| {
                        let plan = s.motion(&cut_key(files, (i64::from(*h) + d) as u32), variant).ok().flatten().and_then(usable)?;
                        plan.reusable_across_rasters().then(|| (plan, format!("同じページの保存・高さの差{d}")))
                    })
                };
                // The pages' plan first: the folder prebuild made its AI parts from it, and a
                // plan of this capture alone (another reading, other panels) gave other
                // drafts that found none of them (1746221976693: 1 panel vs 2, NOTES 2026-12-19).
                match by_cut().or_else(|| exact.map(|plan| (plan, "ディスク".to_owned()))) {
                    Some(found) => Some(found),
                    None => {
                        // The reader may resample a page a little differently on return.
                        let sig = sign.get_or_insert_with(|| crate::scene::signature(
                            page.frame.width, page.frame.height, &page.frame.rgb)).clone();
                        let mut best: Option<(f32, u8)> = None;
                        let mut hit = None;
                        if let Some(s) = store.as_ref() {
                            let mut found: Vec<_> = s.similar_pages(&page.book, &key).unwrap_or_default()
                                .into_iter()
                                .filter(|(other, _)| other.ends_with(PER_PAGE) == (page.parts.len() > 1))
                                .filter_map(|(other, saved)| {
                                    let d = crate::scene::sign_distance(&sig, &saved)?;
                                    if best.is_none_or(|b| d.0 < b.0) { best = Some(d); }
                                    crate::scene::near(d).then_some((d, other))
                                })
                                .collect();
                            found.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
                            for (d, other) in found {
                                if let Some(plan) = s.motion(&other, variant).ok().flatten().and_then(usable).filter(Plan::reusable_across_rasters) {
                                    hit = Some((plan, format!("ほぼ同じ画面の保存・差 平均{:.1}/最大{}", d.0, d.1)));
                                    break;
                                }
                            }
                        }
                        if hit.is_none() {
                            // A screen read ahead from the page's own files.
                            let own = alias.as_ref().map(|(files, _)| cut_key(files, 0)).and_then(|files| {
                                let (w, h) = (page.frame.width, page.frame.height);
                                ready.iter().enumerate()
                                    .filter(|(_, r)| r.shows(&files, w, h) && r.variant == variant && r.adapter == adapter && r.plan.reusable_across_rasters())
                                    .find_map(|(i, r)| Some((i, r.plan_for(&key, w, h)?)))
                            });
                            if let Some((i, plan)) = own {
                                drawn = ready.remove(i).and_then(|r| Some((r.frame?, r.parts)));
                                hit = Some((plan, "先読み・同じページ".to_owned()));
                            }
                        }
                        if hit.is_none() {
                            // Or from files that look like the screen.
                            let sketch = crate::prefetch::sketch(&page.frame);
                            let closest = ready.iter().enumerate()
                                .filter(|(_, r)| r.width == page.frame.width && r.height == page.frame.height && r.plan.reusable_across_rasters()
                                    && r.variant == variant && r.adapter == adapter)
                                .map(|(i, r)| (i, crate::prefetch::sketch_distance_on(&sketch, &r.sketch, &r.cells)))
                                .min_by(|a, b| a.1.total_cmp(&b.1));
                            if let Some((i, d)) = closest.filter(|(_, d)| *d <= crate::prefetch::SKETCH_LIMIT) {
                                let found = ready.remove(i).unwrap();
                                drawn = found.frame.map(|f| (f, found.parts));
                                let mut plan = found.plan;
                                plan.page_key = key.clone();
                                plan.persisted = false;
                                plan.saved_faces = false;
                                hit = Some((plan, format!("先読み・差 平均{d:.1}")));
                            } else if let Some((_, d)) = closest {
                                crate::record(&log, &format!("動き: 先読みと画面が合わない（差 平均{d:.1}、上限{}）",
                                                             crate::prefetch::SKETCH_LIMIT));
                            }
                        }
                        if hit.is_none() {
                            nearest = best;
                        }
                        hit
                    }
                }
            } {
                let state = if plan.finished() { "保存から表示" } else { "途中まで保存から再開" };
                crate::record(
                    &log,
                    &format!("動き: {state}（{from}） gen={} panels={} variant={variant} page={key}",
                             page.generation, plan.panels.len()),
                );
                plan
            } else {
                let others = store.as_ref().and_then(|s| s.motion_variants(&key).ok()).unwrap_or_default();
                let reason = if !others.is_empty() {
                    format!("この画面は別の設定でだけ保存済み（{}）。しきい値・自動・大きさ・方式などを変えると別の保存になります",
                            others.join("・"))
                } else if let Some(d) = nearest {
                    format!("この画面の保存なし。一番近い保存画面との差は平均{:.1}・最大{}（同じページとみなすのは平均1.5・最大12まで）", d.0, d.1)
                } else {
                    "この画面の保存なし（同じ作品・同じ大きさの保存画面もなし）".to_owned()
                };
                crate::record(&log, &format!("動き: 新しく解析（{reason}） gen={} variant={variant} page={key}", page.generation));
                Plan {
                    page_key: key,
                    adapter,
                    panels: Vec::new(),
                    faces: Vec::new(),
                    finals: Vec::new(),
                    answers: Vec::new(),
                    replies: Vec::new(),
                    persisted: false,
                    saved_faces: false,
                    lite: adapter == LITE,
                }
            };
            // Saved while a form or the whole page was still taken for a picture.
            if page.book.starts_with("web:") && !page.illustration {
                plan.drop_idle();
            }
            // A negative plan from an earlier version (or another reader) may
            // have missed a non-human subject. Keep one record per raster.
            if page.illustration && page.parts.len() < 2 && plan.finished()
                && plan.faces.iter().chain(&plan.finals).chain(&plan.answers).all(Vec::is_empty)
            {
                if let Some(idle) = crate::illustration::idle_scene(&page.frame) {
                    let panel = Area::full(&page.frame);
                    plan.faces = vec![parse_hits(&idle, panel)?];
                    plan.panels = vec![panel];
                    plan.finals = vec![Vec::new()];
                    plan.answers = vec![Vec::new()];
                    plan.replies = vec![format!("F 0 {idle}"), "L 0 NONE".into(), "A 0 NONE".into()];
                    plan.persisted = false;
                }
            }
            // Show saved scenes before model startup or lettering. A resumed
            // scan only emits newly computed results and progress updates.
            // Its second half: they are on screen already.
            if !page.rest {
                plan.replay(page.generation, &out);
            }
            if plan.saved_faces || plan.persisted {
                if let Some(s) = store.as_ref() {
                    if let Err(e) = s.track_motion(&page.book, &plan.page_key) {
                        crate::record(&log, &format!("動きの作品情報を保存できません: {e}"));
                    }
                }
            }
            let status = if plan.finished() {
                Ok(())
            } else if !control.wait_for_inference(&page, revision) {
                // The page turned during the CPU-only cache lookup period.
                // Do not start DirectML, even if this is the first page.
                Ok(())
            } else {
                if session.is_none() {
                    session = Some(launch()?);
                }
                let worker = session.as_mut().unwrap();
                let aside = worker.shares_gpu();
                let old_key = plan.page_key.clone();
                let page = match drawn.take() {
                    Some((frame, parts)) => Page { frame, parts, ..page.clone() },
                    None => page.clone(),
                };
                scan(&page, &mut plan, worker, &control, revision, &out, &log, || {
                    // Old scans cannot supply geometry for the new independent option.
                    if adapter == LITE || !page.shaft_bob_aggressive || hip_bob_aggressive || !page.lite.auto_tag().is_empty() {
                        return None;
                    }
                    let old_variant = if head_bob_aggressive { "motion-v32-aggressive" } else { "motion-v32" };
                    let bytes = store.as_ref()?.peek_motion(&old_key, old_variant).ok()??;
                    Plan::decode(std::str::from_utf8(&bytes).ok()?, old_key, adapter, page.frame.width, page.frame.height)
                }, &|| aside && whole.as_ref().is_some_and(|p| control.put_off(p, revision)))
            };
            if let Some(worker) = session.as_mut() {
                for f in worker.fallbacks() {
                    crate::record(&log, &fallback_line(&f));
                }
            }
            // Left before the lettering finished: keep the characters already found.
            if status.is_ok() && !plan.finished() && !plan.saved_faces
                && !plan.panels.is_empty() && plan.faces.len() == plan.panels.len()
            {
                if let Some(s) = store.as_ref() {
                    if s.put_motion(&plan.page_key, variant, plan.encode().as_bytes()).is_ok() {
                        plan.saved_faces = true;
                        let sig = sign.get_or_insert_with(|| crate::scene::signature(
                            page.frame.width, page.frame.height, &page.frame.rgb));
                        let _ = s.put_sign(&page.book, &plan.page_key, sig);
                        if let Err(e) = s.track_motion(&page.book, &plan.page_key) {
                            crate::record(&log, &format!("動きの作品情報を保存できません: {e}"));
                        }
                        crate::record(&log, &format!("動きを途中まで保存 gen={} panels={}", page.generation, plan.panels.len()));
                    }
                }
            }
            if status.is_ok() && plan.finished() {
                // Filed by its pages too (cut_key), when not there yet.
                if let (Some((files, h)), Some(s)) = (alias.as_ref(), store.as_ref()) {
                    let by_cut = cut_key(files, *h);
                    let existing = s.peek_motion(&by_cut, variant).ok().flatten().and_then(|raw|
                        Plan::decode(std::str::from_utf8(&raw).ok()?, String::new(), adapter, page.frame.width, page.frame.height));
                    if plan.reusable_across_rasters() && !existing.is_some_and(|p| p.reusable_across_rasters()) {
                        let _ = s.put_motion(&by_cut, variant, plan.encode().as_bytes());
                    }
                }
                let saved = if plan.persisted {
                    Ok(())
                } else {
                    store.as_ref().ok_or_else(|| crate::i18n::tr("SQLiteを開けません").to_owned())
                        .and_then(|s| {
                            s.put_motion(&plan.page_key, variant, plan.encode().as_bytes())?;
                            let sig = sign.get_or_insert_with(|| crate::scene::signature(
                                page.frame.width, page.frame.height, &page.frame.rgb));
                            if let Err(e) = s.put_sign(&page.book, &plan.page_key, sig) {
                                crate::record(&log, &format!("画面の目印を保存できません: {e}"));
                            }
                            s.track_motion(&page.book, &plan.page_key)
                        })
                };
                match saved {
                    Ok(()) => {
                        plan.persisted = true;
                        let _ = out.send(Event::Complete(page.generation));
                    }
                    Err(error) => {
                        let detail = crate::i18n::trf("動きの保存に失敗しました。再表示時に保存を再試行します：{}", &[&error]);
                        crate::record(&log, &detail);
                        let _ = out.send(Event::Failed(adapter, Some(page.generation), detail));
                    }
                }
            }
            // Finished plans already live in SQLite. Keep the latest one hot,
            // alongside a few interrupted scans for quick page-back navigation.
            if plan.persisted {
                cache.retain(|(_, p)| !p.persisted);
            }
            if !plan.panels.is_empty() {
                cache.push_front((variant.to_owned(), plan));
                // Unfinished readings of pages left early, for paging back.
                cache.truncate(32);
            }
            status
        })();
        if let Err(mut error) = result {
            session = None;
            if ccm_motion_ort::device_lost(&error) {
                // The GPU was reset (driver timeout, sleep, update). The models
                // stay on DirectML: the next page opens a new session instead of
                // finishing the full-size models on the CPU.
                crate::record(&log, &format!("動き: GPUが失われたので解析を中止（次のページでGPUを作り直す） {error}"));
                error = crate::i18n::tr("GPUがリセットされたため、このページの動きの解析を止めました。次のページからGPUで解析し直します").into();
            }
            if control.current(revision) {
                crate::record(&log, &format!("Qwen エラー: {error}"));
                let _ = out.send(Event::Failed(adapter, request_generation, error));
            }
        }
        // A cut page's events all reach the app before the next request's.
        if let Some((tx, handle)) = back {
            drop(tx);
            let _ = handle.join();
        }
    }
}

/// "PROBE panels faces bodies": manga shows panels, or a figure with a face.
fn probe_verdict(reply: &str) -> bool {
    let counts: Vec<u32> = reply
        .strip_prefix("PROBE ")
        .map(|r| r.split_ascii_whitespace().filter_map(|n| n.parse().ok()).collect())
        .unwrap_or_default();
    matches!(counts.as_slice(), [panels, faces, bodies] if *panels >= 2 || (*faces >= 1 && *bodies >= 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene;
    use std::fs;

    #[test]
    fn a_saved_motion_without_a_detected_subject_can_be_dropped() {
        let read = |reply: &str| {
            let text = format!("PANELS 0 0 64 64\nF 0 {reply}\nL 0 NONE\nA 0 NONE\n");
            Plan::decode(&text, "k".into(), 1, 64, 64).unwrap()
        };
        let mut idle = read("SCENE 0 0 64 64 | P calm 0 0 64 64 2 1 ffff ff00 32 32 100 0");
        assert!(!idle.faces[0].is_empty());
        idle.drop_idle();
        assert!(idle.faces[0].is_empty() && idle.finished() && !idle.persisted);
        assert!(Plan::decode(&idle.encode(), "k".into(), 1, 64, 64).unwrap().faces[0].is_empty());
        let mut person = read("SCENE 0 0 64 64 | P calm 0 0 64 64 2 1 ffff ff80 30 58 100 0");
        person.drop_idle();
        assert!(!person.faces[0].is_empty() && person.persisted);
    }

    #[test]
    fn a_page_keeps_its_panels_whatever_is_beside_it() {
        let a = |x, y, w, h| Area { x, y, w, h };
        let mut screen = Frame { width: 800, height: 600, rgb: vec![255; 800 * 600 * 3] };
        for (i, px) in screen.rgb.chunks_exact_mut(3).enumerate() {
            let (x, y) = (i % 800, i / 800);
            if x >= 400 { px.fill((x * 7 + y * 3) as u8); }
        }
        let parts = [a(0, 0, 400, 600), a(400, 0, 400, 600)];
        assert_eq!(places(&screen, &parts), [parts[1], parts[0]], "the right page first");
        assert_eq!(places(&screen, &[]), [Area::full(&screen)]);
        // A small box alone is no panel, and not either beside a full page.
        let small = a(20, 20, 100, 100);
        let alone = Frame { width: 400, height: 600, rgb: parts[0].extract(&screen).rgb };
        let (single, few) = panels_at(&alone, Area::full(&alone), &[small], false);
        assert_eq!(few, Some(4));
        assert_eq!(panels_at(&screen, parts[0], &[small, parts[1]], false), (single, few));
        assert_eq!(panels_at(&screen, parts[1], &[small, parts[1]], false), (vec![parts[1]], None));
        assert_eq!(panels_at(&screen, parts[1], &[small], true), (vec![parts[1]], None), "a picture without panels");
        // One picture's plan is not taken for the two pages'.
        assert_eq!(screen_key("k", &[]), "k");
        assert_ne!(screen_key("k", &parts), "k");
    }
    #[test]
    fn overlapping_halves_of_one_picture_become_one_panel() {
        let a = |x, y, w, h| Area { x, y, w, h };
        // The picture of NOTES 2026-12-19, and the halves of app.rs's one_picture test.
        assert_eq!(overlapping_halves(&[a(1072, 1, 1309, 1682), a(1, 1, 1309, 1681)], 2382, 1684), Some(a(1, 1, 2380, 1682)));
        assert_eq!(overlapping_halves(&[a(1176, 0, 1435, 1685), a(0, 0, 1951, 1682)], 2615, 1707), Some(a(0, 0, 2611, 1685)));
        // Panels apart or a few pixels over, an inset panel, three panels, a small pair.
        assert_eq!(overlapping_halves(&[a(1588, 1, 937, 1676), a(0, 1, 1507, 1676)], 2525, 1677), None);
        assert_eq!(overlapping_halves(&[a(0, 0, 905, 900), a(900, 0, 900, 900)], 1800, 900), None);
        assert_eq!(overlapping_halves(&[a(0, 0, 1000, 1000), a(600, 600, 300, 300)], 1000, 1000), None);
        assert_eq!(overlapping_halves(&[a(0, 0, 600, 900), a(400, 0, 600, 900), a(0, 900, 1000, 100)], 1000, 1000), None);
        assert_eq!(overlapping_halves(&[a(0, 0, 300, 300), a(200, 0, 300, 300)], 1000, 1000), None);
        // A plan saved with such halves is read again; panels apart are kept.
        let saved = |panels: &str| format!("PANELS {panels}\nF 0 NONE\nF 1 NONE\nL 0 NONE\nL 1 NONE\nA 0 NONE\nA 1 NONE\n");
        assert!(Plan::decode(&saved("1072 1 1309 1682;1 1 1309 1681"), "k".into(), 1, 2382, 1684).is_none());
        assert!(Plan::decode(&saved("1588 1 937 1676;0 1 1507 1676"), "k".into(), 1, 2525, 1677).is_some());
        // A wide page saved as one merged panel without any motion is read again; with a motion it is kept.
        let one = |w: u32| format!("PANELS 1 0 {w} 1680\nF 0 NONE\nL 0 NONE\nA 0 NONE\n");
        assert!(Plan::decode(&one(2690), "k".into(), 1, 2692, 1683).is_none());
        assert!(Plan::decode(&one(1190), "k".into(), 1, 1200, 1683).is_some());
        // Read since then and really without motion: kept, not read again at every visit.
        let plan = Plan::decode(&format!("STILL\n{}", one(2690)), "k".into(), 1, 2692, 1683).unwrap();
        let again = Plan::decode(&plan.encode(), "k".into(), 1, 2692, 1683).unwrap();
        assert!(again.persisted && again.replies == plan.replies);
    }

    #[test]
    fn a_page_cut_is_filed_by_its_files_and_height() {
        let a = cut_key(&["Z:/Book/A.jpg".into()], 1684);
        assert_eq!(a, cut_key(&["z:\\book\\a.jpg".into()], 1684));
        assert_ne!(a, cut_key(&["Z:/Book/A.jpg".into()], 1715));
        let pair = |x: &str, y: &str| cut_key(&[x.into(), y.into()], 1684);
        assert_ne!(pair("a.jpg", "b.jpg"), pair("b.jpg", "a.jpg"));
        assert!(a.starts_with("pagecut-1684-"));
    }

    #[test]
    fn a_page_read_ahead_in_part_serves_the_same_files_a_pixel_wider() {
        let files = cut_key(&["b/2.png".into()], 0);
        let plan = Plan::decode("PANELS 10 10 890 600\nF 0 NONE\n", "ahead".into(), 5, 904, 1309).unwrap();
        assert!(!plan.finished() && plan.faces.len() == 1);
        let ready = Ready { key: "ahead".into(), files: files.clone(), frame: None, sketch: Vec::new(), cells: Vec::new(), width: 904, height: 1309,
            variant: "v".into(), adapter: 5, plan, at: (398, 0), parts: Vec::new(), places: Vec::new() };
        assert!(ready.shows(&files, 904, 1309) && ready.shows(&files, 905, 1309));
        assert!(!ready.shows(&files, 907, 1309), "another size");
        assert!(!ready.shows(&cut_key(&["b/3.png".into()], 0), 904, 1309), "another page");
        for width in [904, 905] {
            let plan = ready.plan_for("shown", width, 1309).unwrap();
            assert_eq!((plan.page_key.as_str(), plan.panels.len(), plan.faces.len()), ("shown", 1, 1));
            assert!(!plan.finished() && !plan.persisted && !plan.saved_faces, "saved again under the page on screen");
        }
        assert!(ready.plan_for("shown", 899, 1309).is_none(), "the panel does not fit");
    }

    #[test]
    fn the_rest_of_a_page_waits_for_the_next_screens_people_and_not_longer() {
        let page = || Page { book: "b".into(), inference_after: Instant::now(), exact: "e".into(), illustration: false, shaft_bob_aggressive: false,
            lite: Default::default(), generation: 7, frame: Arc::new(Frame { width: 1, height: 1, rgb: vec![0; 3] }), views: Vec::new(),
            parts: Vec::new(), view: (1, 0), rest: false };
        let ahead = || Ahead { generation: 7, book: "b".into(), pages: Vec::new(), shown: Vec::new(), width: 1, height: 1, background: [0; 3],
            illustration: false, batch: false };
        let later = Instant::now() + Duration::from_secs(60);
        let mut s = State { generation: 7, people_first: true, rest: Some((page(), later)), ..Default::default() };
        assert!(!s.rest_next(), "a screen to read ahead is about to come");
        s.ahead = Some(ahead());
        assert!(!s.rest_next() && !s.ahead_rest_next(), "it goes first");
        // Its people are read (supervise): the page on screen, then the other's rest.
        s.ahead = None;
        s.rest_due = true;
        s.ahead_rest = Some(ahead());
        assert!(s.rest_next() && !s.ahead_rest_next());
        s.rest = None;
        assert!(!s.rest_next() && s.ahead_rest_next());
        // Nothing comes to be read ahead, or not in time.
        let s = State { people_first: false, rest: Some((page(), later)), ..Default::default() };
        assert!(s.rest_next());
        let mut s = State { people_first: true, rest: Some((page(), Instant::now())), ahead_rest: Some(ahead()), ..Default::default() };
        assert!(s.rest_next());
        s.drop_rest();
        assert!(!s.rest_next() && !s.ahead_rest_next(), "a page turn drops both");
    }

    #[test]
    fn enabling_motion_does_not_start_a_model_until_work_is_requested() {
        // A file in place of the data directory guarantees that any attempted
        // launch fails. No adapter, pack or reader window is required.
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let worker = Worker::new(&missing).unwrap();
        {
            let mut state = worker.control.state.lock().unwrap();
            state.adapter = Some(7);
            state.revision += 1;
            state.busy = true;
            worker.control.changed.notify_one();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while !worker.idle() {
            assert!(Instant::now() < deadline, "configuration did not finish");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(worker.events.try_recv(), Err(mpsc::TryRecvError::Empty)));
        worker.probe(1, Arc::new(Frame { width: 1, height: 1, rgb: vec![0; 3] }));
        assert!(matches!(worker.events.recv_timeout(Duration::from_secs(3)),
                         Ok(Event::Failed(7, None, _))));
    }

    #[test]
    fn probes_accept_panels_or_a_figure_with_a_face() {
        assert!(probe_verdict("PROBE 12 20 31"));
        assert!(probe_verdict("PROBE 0 1 1"));
        assert!(!probe_verdict("PROBE 1 0 0"));
        assert!(!probe_verdict("PROBE 0 1 0"));
        assert!(!probe_verdict("PROBE 0 0 0"));
        assert!(!probe_verdict("CANCELLED"));
    }

    #[test]
    fn cached_panel_keeps_each_facial_reaction_and_its_timing() {
        use crate::panel_motion::Kind;
        let scene = "SCENE 0 0 30 10 | P twitch 0 0 10 10 1 1 ff ff 5 8 100 0 | P shy 10 0 10 10 1 1 ff ff 5 8 120 250 | P laugh 20 0 10 10 1 1 ff ff 5 8 160 500";
        let record = format!("PANELS 0 0 30 10\nF 0 {scene}\nL 0 {scene}\nA 0 NONE\n");
        let decode = |text: &str| Plan::decode(text, "k".into(), 1, 30, 10).unwrap();
        let plan = decode(&decode(&record).encode());
        let rigs = &plan.finals[0][0].scene.as_ref().unwrap().puppets;
        let cues: Vec<_> = rigs.iter().map(|rig| (rig.kind, rig.delay.as_millis())).collect();
        assert_eq!(cues, [(Kind::Twitch, 0), (Kind::Shy, 250), (Kind::Laugh, 500)]);
    }

    #[test]
    fn only_old_ambiguous_mouth_prop_plans_require_rescanning() {
        let scene = "SCENE 0 0 20 20 | P straw 0 0 20 20 1 1 ff ff 4 8 100 0 4 6 18 12 2";
        let slide = "SCENE 0 0 20 20 | P slide_bar 0 0 20 20 1 1 ff ff 4 8 100 0 4 6 18 12 2";
        let decode = |text: &str| Plan::decode(text, "k".into(), 1, 20, 20);
        let partial = format!("PANELS 0 0 20 20\nF 0 {scene}\n");
        let finished = format!("PANELS 0 0 20 20\nF 0 NONE\nL 0 {scene}\nA 0 NONE\n");
        for record in [partial, finished] {
            assert!(decode(&record).is_none());
            for (wire, kind) in [("ice_bar", crate::panel_motion::Kind::IceBar), ("sip", crate::panel_motion::Kind::Straw)] {
                let plan = decode(&record.replace("P straw ", &format!("P {wire} "))).unwrap();
                assert_eq!(plan.visible_scene(0)[0].scene.as_ref().unwrap().puppets[0].kind, kind);
                assert_eq!(decode(&plan.encode()).unwrap().encode(), plan.encode());
            }
        }
        // A bar cut by the panel edge is planned as slide_bar and round-trips.
        let slid = decode(&format!("PANELS 0 0 20 20\nF 0 NONE\nL 0 {slide}\nA 0 NONE\n")).unwrap();
        assert_eq!(slid.visible_scene(0)[0].scene.as_ref().unwrap().puppets[0].kind,
                   crate::panel_motion::Kind::SlideBar);
        assert_eq!(decode(&slid.encode()).unwrap().encode(), slid.encode());
        assert!(decode("PANELS 0 0 20 20\nF 0 NONE\n").is_some());
    }

    #[test]
    fn missing_axis_can_use_matching_partial_plan_without_replacing_lettering() {
        let old = "PANELS 20 0 120 220\nF 0 SCENE 2 80 104 136 | P ice_bar 0 0 104 136 1 1 ff 00 51 0 200 0 48 43 51 125 6\n";
        let plan = Plan::decode(old, "same".into(), 1, 140, 220).unwrap();
        let panel = plan.panels[0];
        let current = "SCENE 0 0 120 220 | P ice_bar 2 81 104 136 1 1 e3 00 51 0 200 0 | S hop 0 2 8 4 2 1 c 150";
        let hits = parse_hits(current, panel).unwrap();
        let fixed = recover_axis(current, &hits, panel, || Some(&plan)).unwrap();
        assert_eq!(fixed, current.replace("200 0 |", "200 0 48 42 51 124 6 |"));
        let mixed = format!("{current} | S shake 45 135 20 24 2 1 c 350 | S hop 98 105 8 4 2 1 c 550");
        let with_sounds = parse_hits(&mixed, panel).unwrap();
        let restored = recover_axis(&mixed, &with_sounds, panel, || Some(&plan)).unwrap();
        assert_eq!(restored, format!("{fixed} | S hop 98 105 8 4 2 1 c 550"));
        let complete = parse_hits(&fixed, panel).unwrap();
        assert!(recover_axis(&fixed, &complete, panel, || panic!("new geometry must win")).is_none());
        assert!(recover_axis(current, &hits, Area { x: 21, ..panel }, || Some(&plan)).is_none());
        assert!(recover_axis(current, &hits, panel, || None).is_none());
        let face = Plan::decode(&old.replace("ff 00", "ff 01"), "same".into(), 1, 140, 220).unwrap();
        assert!(recover_axis(current, &hits, panel, || Some(&face)).is_none());
    }

    #[test]
    fn an_export_takes_the_motion_read_on_screen_alone_or_in_a_spread() {
        let dir = std::env::temp_dir().join(format!("ccm-export-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::store::Store::open(&dir.join("ComiColorMate.sqlite3")).unwrap();
        let worker = Worker::new(&dir).unwrap();
        let choices = Choices { head: true, hip: true, shaft: true, lite: Default::default() };
        let mut analyzer = worker.analyzer();
        analyzer.choices = choices;
        let variant = plan_variant(true, true, true, choices.lite);
        // The left page (100x200) and the right one (150x200), shown 400 px high.
        let (left, right) = (("b\\2.png".to_owned(), (100, 200)), ("b\\1.png".to_owned(), (150, 200)));
        let mask = "f".repeat(32);
        let plan = format!("PANELS 10 10 180 380;210 10 280 380\nF 0 SCENE 0 0 160 200 | P hip_bob 0 100 160 100 4 4 {mask} {mask} 80 0 200 0\nF 1 NONE\nL 0 SCENE 0 0 160 200 | P hip_bob 0 100 160 100 4 4 {mask} {mask} 80 0 200 0\nL 1 NONE\nA 0 NONE\nA 1 NONE\n");
        store.put_motion(&cut_key(&[left.0.clone(), right.0.clone()], 400), &variant, plan.as_bytes()).unwrap();
        assert!(analyzer.saved(&store, true, &left, &[]).is_none(), "never shown alone");
        let (cues, spread) = analyzer.saved(&store, true, &left, std::slice::from_ref(&right)).unwrap();
        assert!(spread && cues.len() == 1);
        let area = cues[0].effect.area();
        assert_eq!((area.x, area.y, area.w, area.h), (5, 5, 80, 100));
        let scene = cues[0].effect.scene.as_ref().unwrap();
        assert_eq!((scene.puppets[0].rect.y, scene.puppets[0].rect.h, scene.puppets[0].pivot.0, scene.unit), (50, 50, 40, 500));
        // The other page has none, and that is known too.
        assert_eq!(analyzer.saved(&store, true, &right, std::slice::from_ref(&left)).unwrap(), (Vec::new(), true));
        assert_eq!(Analyzer::usual_view(&store), (640, 400));
        // One picture over both is nobody's: each page is read anew.
        let both = format!("PANELS 0 0 500 400\nF 0 SCENE 100 0 380 200 | P hip_bob 0 0 380 200 4 4 {mask} {mask} 80 0 200 0\nL 0 SCENE 100 0 380 200 | P hip_bob 0 0 380 200 4 4 {mask} {mask} 80 0 200 0\nA 0 NONE\n");
        store.put_motion(&cut_key(&[left.0.clone(), right.0.clone()], 400), &variant, both.as_bytes()).unwrap();
        assert!(analyzer.saved(&store, true, &left, std::slice::from_ref(&right)).is_none());
        assert!(analyzer.saved(&store, true, &right, std::slice::from_ref(&left)).is_none());
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_spread_alias_cannot_mask_the_screen_analysis() {
        let read = |reply: &str| Plan::decode(
            &format!("PANELS 0 0 2178 1684\nF 0 {reply}\nL 0 NONE\nA 0 NONE\n"),
            "spread".into(), 1, 2178, 1684).unwrap();
        let alias = read("NONE");
        let exact = read("SCENE 0 0 8 4 | S hop 0 0 8 4 2 1 c 150");
        assert!(alias.finished() && !alias.reusable_across_rasters());
        assert!(exact.reusable_across_rasters());
        let chosen = Some(alias).filter(Plan::reusable_across_rasters).unwrap_or(exact);
        assert!(!ahead_cues(&chosen).is_empty());
    }

    #[test]
    fn finished_plans_round_trip_through_the_motion_cache() {
        let panel = Area { x: 10, y: 20, w: 100, h: 80 };
        let scene = "SCENE 0 0 8 4 | S hop 0 0 8 4 2 1 c 150";
        let plan = Plan {
            page_key: "k".into(),
            adapter: 1,
            panels: vec![panel],
            faces: vec![Vec::new()],
            finals: vec![parse_hits(scene, panel).unwrap()],
            answers: vec![Vec::new()],
            replies: vec!["F 0 NONE".into(), format!("L 0 {scene}"), "A 0 NONE".into()],
            persisted: false,
            saved_faces: false,
            lite: false,
        };
        let decode = |data: &str| Plan::decode(data, "k".into(), 1, 128, 128);
        let back = decode(&plan.encode()).unwrap();
        assert_eq!(back.panels, vec![panel]);
        assert_eq!(back.finals[0].len(), 1);
        assert!(back.finished());
        // A record with every panel's characters resumes; it is not finished.
        let partial = decode("PANELS 1 2 30 40\nF 0 NONE\n").unwrap();
        assert!(!partial.finished() && !partial.persisted && partial.saved_faces);
        // Records missing characters, or malformed, are ignored.
        assert!(decode("PANELS 1 2 30 40;50 2 30 40\nF 0 NONE\n").is_none());
        assert!(decode("PANELS 1 2 30 40\nF 1 NONE\n").is_none());
        assert!(decode("PANELS 1 2 30 40\nL 0 NONE\nA 0 NONE\n").is_none());
        assert!(decode("PANELS 4294967290 2 30 40\nF 0 NONE\nL 0 NONE\nA 0 NONE\n").is_none());
    }

    #[test]
    fn interrupted_replay_uses_only_available_results_in_reading_order() {
        let data = "PANELS 0 0 100 80;0 80 100 80;0 160 100 80\nF 0 CUE sway 0 0 10 10\nF 1 CUE bob 2 3 10 10\nF 2 NONE\nL 0 CUE hop 0 0 10 10\nA 0 CUE sway 20 20 10 10\n";
        let mut plan = Plan::decode(data, "k".into(), 1, 100, 240).unwrap();
        assert!(!plan.finished());
        // A memory-only plan may also be missing the last panel's first pass.
        plan.faces.pop();
        let (out, input) = mpsc::channel();
        plan.replay(9, &out);
        let cues: Vec<_> = input.try_iter().map(|event| match event {
            Event::Panel(9, cue) => (cue.panel_index, cue.effect.kind()),
            _ => panic!("only cached cues should replay"),
        }).collect();
        assert_eq!(cues, [(0, "hop"), (0, "sway"), (1, "bob")]);
    }

    #[test]
    fn early_replay_and_clear_across_both_workers() {
        let dir = std::env::temp_dir().join(format!("comicolormate-clear-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let frame = Arc::new(Frame { width: 100, height: 80, rgb: vec![0; 100 * 80 * 3] });
        let key = scene::pixel_key(frame.width, frame.height, &frame.rgb);
        let path = dir.join("ComiColorMate.sqlite3");
        let db = crate::store::Store::open(&path).unwrap();
        let variant = motion_variant(false, false, false);
        let plan = b"PANELS 0 0 100 80\nF 0 CUE bob 2 3 10 10\nL 0 NONE\nA 0 NONE\n";
        db.put_motion(&key, variant, plan).unwrap();
        db.put_motion("other", variant, plan).unwrap();
        db.track_motion("book:b", "other").unwrap();
        db.save_setting("test", "keep").unwrap();
        let colors = crate::jobs::Worker::start(dir.clone(), path, dir.join("test.log")).unwrap();
        let worker = Worker::new(&dir).unwrap();
        worker.control.state.lock().unwrap().adapter = Some(7);
        let wait_idle = |worker: &Worker| {
            let until = Instant::now() + Duration::from_secs(3);
            while !worker.idle() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let timeout = Duration::from_secs(3);
        let later = Instant::now() + Duration::from_secs(30);
        worker.submit_page(0, frame.clone(), false, &key, "book:a", later, Vec::new(), (0, 0));
        assert!(matches!(worker.events.recv_timeout(timeout), Ok(Event::Panel(0, _))));
        assert!(matches!(worker.events.recv_timeout(timeout), Ok(Event::Complete(0))));
        worker.invalidate(1);
        worker.forget_cache();
        wait_idle(&worker);
        assert_eq!(colors.clear_cache(Some("book:a".into())).recv_timeout(timeout).unwrap(), Ok(None));
        assert!(db.motion(&key, variant).unwrap().is_none());
        assert!(db.motion("other", variant).unwrap().is_some());
        // A miss must wait, then cancel without trying to load a model.
        worker.submit_page(1, frame.clone(), false, &key, "book:a", later, Vec::new(), (0, 0));
        assert!(matches!(worker.events.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout)));
        worker.invalidate(2);
        wait_idle(&worker);
        worker.submit(2, frame, false, &key);
        assert!(matches!(worker.events.recv_timeout(timeout), Ok(Event::Failed(7, Some(2), _))));
        wait_idle(&worker);
        assert_eq!(colors.clear_cache(None).recv_timeout(timeout).unwrap(), Ok(None));
        assert!(db.motion("other", variant).unwrap().is_none());
        assert_eq!(db.setting("test").unwrap().as_deref(), Some("keep"));
        drop(worker);
        drop(colors);
        drop(db);
        for _ in 0..40 {
            if fs::remove_dir_all(&dir).is_ok() { return; }
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reading_a_packed_book_for_motion_ends_with_the_page() {
        let page = image::RgbImage::from_fn(160, 100, |x, y| image::Rgb([(x * 7) as u8, (y * 9) as u8, (x + y) as u8]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(page.clone())
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageOutputFormat::Png).unwrap();
        let Some((dir, book)) = crate::tar_archive::tests::make_7z("motion-cut", &[("1.png", &png)]) else { return };
        let files = vec![book.join("1.png").display().to_string()];
        let shown = crate::prefetch::render(200, 100, [0; 3], &[&Frame { width: 160, height: 100, rgb: page.into_raw() }]);
        let cut = |wanted: &dyn Fn() -> bool| page_cut(&shown, &files, &mut crate::prefetch::Loader::default(), wanted).unwrap();
        assert_eq!(cut(&|| true).unwrap().0, (20, 0, 160, 100));
        assert!(cut(&|| false).is_none());
        fs::remove_dir_all(dir).unwrap();

        let event = unsafe { CreateEventW(None, true, false, None) }.unwrap();
        let control = Arc::new(Control {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            cancel_name: String::new(),
            cancel: unsafe { OwnedHandle::from_raw_handle(event.0) },
        });
        let worker = Worker { control: Arc::clone(&control), thread: None, events: mpsc::channel().1 };
        assert!(control.wanted(0, 0) && !control.wanted(1, 0));
        worker.invalidate(1);
        assert!(!control.wanted(0, 0) && control.wanted(0, 1), "a page turn ends the reading");
        drop(worker);
        assert!(!control.wanted(0, 1), "so does closing");
    }

    #[test]
    fn a_spread_replays_the_screen_and_repairs_an_empty_page_record() {
        let dir = std::env::temp_dir().join(format!("ccm-spread-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("spread.png");
        let page = image::RgbImage::from_fn(160, 100, |x, y|
            image::Rgb([(x * 7) as u8, (y * 9) as u8, (x + y) as u8]));
        page.save(&path).unwrap();
        let files = vec![path.to_string_lossy().into_owned()];
        let frame = Frame { width: 160, height: 100, rgb: page.into_raw() };
        let shown = Arc::new(crate::prefetch::render(200, 100, [0; 3], &[&frame]));
        let (cut, _, _, _) = page_cut(&shown, &files, &mut crate::prefetch::Loader::default(), &|| true).unwrap().unwrap();
        assert_eq!(cut, (20, 0, 160, 100));
        let exact = scene::pixel_key(160, 100, &crate::prefetch::crop(&shown, cut).rgb);
        let alias = cut_key(&files, 100);
        let db = crate::store::Store::open(&dir.join("ComiColorMate.sqlite3")).unwrap();
        let variant = motion_variant(false, false, false);
        let positive = b"PANELS 0 0 160 100\nF 0 CUE bob 2 3 10 10\nL 0 NONE\nA 0 NONE\n";
        db.put_motion(&exact, variant, positive).unwrap();
        db.put_motion(&alias, variant, b"PANELS 0 0 160 100\nF 0 NONE\nL 0 NONE\nA 0 NONE\n").unwrap();
        let worker = Worker::new(&dir).unwrap();
        worker.control.state.lock().unwrap().adapter = Some(7);
        worker.submit_page(0, shown, false, "shown", "book", Instant::now(), files, (200, 0));
        let receive = || worker.events.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(receive(), Event::Places(0, p) if p.len() == 1 && p[0].area == Area { x: 20, y: 0, w: 160, h: 100 }));
        assert!(matches!(receive(), Event::Panel(0, c) if c.panel.x == 20));
        assert!(matches!(receive(), Event::Complete(0)));
        assert_eq!(db.peek_motion(&alias, variant).unwrap().unwrap(), positive);
        drop(worker);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn partial_cache_replays_before_even_a_failed_model_launch() {
        let dir = std::env::temp_dir().join(format!("comicolormate-replay-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let frame = Arc::new(Frame { width: 100, height: 80, rgb: vec![0; 100 * 80 * 3] });
        let key = scene::pixel_key(frame.width, frame.height, &frame.rgb);
        let db = crate::store::Store::open(&dir.join("ComiColorMate.sqlite3")).unwrap();
        db.put_motion(&key, motion_variant(false, false, false), b"PANELS 0 0 100 80\nF 0 CUE bob 2 3 10 10\n").unwrap();
        drop(db);
        // No model pack in this directory. The saved cue must arrive first.
        let worker = Worker::new(&dir).unwrap();
        worker.control.state.lock().unwrap().adapter = Some(7);
        worker.submit(0, frame, false, &key);
        let receive = || worker.events.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(receive(), Event::Panel(0, cue) if cue.effect.kind() == "bob"));
        assert!(matches!(receive(), Event::Failed(7, Some(0), _)));
        drop(worker);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shaft_switch_keeps_session_and_separates_cached_results_on_the_same_page() {
        let dir = std::env::temp_dir().join(format!("comicolormate-options-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let frame = Arc::new(Frame { width: 100, height: 80, rgb: vec![0; 100 * 80 * 3] });
        let key = scene::pixel_key(frame.width, frame.height, &frame.rgb);
        let db = crate::store::Store::open(&dir.join("ComiColorMate.sqlite3")).unwrap();
        let variants = [(false, false, "bob"), (false, true, "hop"), (true, true, "sway"), (true, false, "bob")];
        let tags: std::collections::HashSet<_> = variants.iter().map(|&(h, s, _)| motion_variant(h, s, false)).collect();
        assert_eq!(tags.len(), 4);
        for (head, shaft, kind) in variants {
            let plan = format!("PANELS 0 0 100 80\nF 0 CUE {kind} 2 3 10 10\nL 0 NONE\nA 0 NONE\n");
            db.put_motion(&key, motion_variant(head, shaft, false), plan.as_bytes()).unwrap();
        }
        drop(db);
        let worker = Worker::new(&dir).unwrap();
        worker.control.state.lock().unwrap().adapter = Some(7);
        for (i, (head, shaft, expected)) in variants.into_iter().chain(variants).enumerate() {
            let generation = i as u64 + 1;
            let revision = worker.control.state.lock().unwrap().revision;
            worker.set_bob_options(head, shaft, false);
            if i % 2 == 1 {
                assert_eq!(worker.control.state.lock().unwrap().revision, revision);
            }
            worker.invalidate(generation);
            worker.submit(generation, Arc::clone(&frame), false, &key);
            let receive = || worker.events.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(matches!(receive(), Event::Panel(g, cue) if g == generation && cue.effect.kind() == expected));
            assert!(matches!(receive(), Event::Complete(g) if g == generation));
        }
        drop(worker);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hip_switch_is_independent_and_keeps_saved_results_separate() {
        let dir = std::env::temp_dir().join(format!("comicolormate-hip-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let frame = Arc::new(Frame { width: 100, height: 80, rgb: vec![0; 100 * 80 * 3] });
        let key = scene::pixel_key(frame.width, frame.height, &frame.rgb);
        let db = crate::store::Store::open(&dir.join("ComiColorMate.sqlite3")).unwrap();
        assert_eq!(db.setting("hip_bob_aggressive").unwrap(), None);
        let variants: Vec<_> = (0..8).map(|bits| (bits & 4 != 0, bits & 2 != 0, bits & 1 != 0)).collect();
        let tags: std::collections::HashSet<_> = variants.iter().map(|&(h, s, p)| motion_variant(h, s, p)).collect();
        assert_eq!(tags.len(), 8);
        assert_eq!(motion_variant(false, false, false), "motion-v59");
        assert_eq!(motion_variant(true, false, false), "motion-v59-head");
        assert_eq!(motion_variant(false, false, true), "motion-v59-hip");
        assert_eq!(motion_variant(true, false, true), "motion-v59-head-hip");
        assert_eq!(motion_variant(false, true, false), "motion-v59-shaft");
        assert_eq!(motion_variant(true, true, false), "motion-v59-head-shaft");
        assert_eq!(motion_variant(false, true, true), "motion-v59-shaft-hip");
        assert_eq!(motion_variant(true, true, true), "motion-v59-head-shaft-hip");
        for &(head, shaft, hip) in &variants {
            let kind = if hip { "hop" } else { "bob" };
            let plan = format!("PANELS 0 0 100 80\nF 0 CUE {kind} 2 3 10 10\nL 0 NONE\nA 0 NONE\n");
            // Saved as the worker looks them up: hip_bob readings carry "-hb2" (fbb3629).
            let variant = format!("{}{}", motion_variant(head, shaft, hip), if hip { "-hb2" } else { "" });
            db.put_motion(&key, &variant, plan.as_bytes()).unwrap();
        }
        let worker = Worker::new(&dir).unwrap();
        {
            let mut state = worker.control.state.lock().unwrap();
            assert!(!state.hip_bob_aggressive);
            state.adapter = Some(7);
        }
        for (i, &(head, shaft, hip)) in variants.iter().chain(variants.iter().rev()).enumerate() {
            let (revision, previous) = {
                let state = worker.control.state.lock().unwrap();
                (state.revision, (state.head_bob_aggressive, state.hip_bob_aggressive))
            };
            worker.set_bob_options(head, shaft, hip);
            {
                let state = worker.control.state.lock().unwrap();
                assert_eq!(state.revision, revision + u64::from(previous != (head, hip)));
                assert_eq!(
                    (state.head_bob_aggressive, state.shaft_bob_aggressive, state.hip_bob_aggressive),
                    (head, shaft, hip)
                );
            }
            db.save_setting("hip_bob_aggressive", if hip { "1" } else { "0" }).unwrap();
            let reopened = crate::store::Store::open(&dir.join("ComiColorMate.sqlite3")).unwrap();
            assert_eq!(reopened.setting("hip_bob_aggressive").unwrap().as_deref(), Some(if hip { "1" } else { "0" }));
            let generation = i as u64 + 1;
            worker.invalidate(generation);
            worker.submit(generation, Arc::clone(&frame), false, &key);
            let expected = if hip { "hop" } else { "bob" };
            let receive = || worker.events.recv_timeout(Duration::from_secs(3)).unwrap();
            let got = receive();
            let seen = match &got {
                Event::Panel(g, cue) => format!("Panel({g}, {})", cue.effect.kind()),
                Event::Complete(g) => format!("Complete({g})"),
                Event::Preview(g, cue) => format!("Preview({g}, {})", cue.effect.kind()),
                Event::Progress(g, a, b) => format!("Progress({g}, {a}/{b})"),
                Event::Failed(g, _, e) => format!("Failed({g}, {e})"),
                Event::Probe(g, v) => format!("Probe({g}, {v})"),
                Event::Judged(_) => "Judged".to_owned(),
                Event::Ahead(_) => "Ahead".to_owned(),
                Event::AheadSkipped(_) => "AheadSkipped".to_owned(),
                Event::Places(..) => "Places".to_owned(),
            };
            assert!(matches!(got, Event::Panel(g, ref cue) if g == generation && cue.effect.kind() == expected), "step {i} gen {generation} head {head} shaft {shaft} hip {hip}: expected Panel({generation}, {expected}), got {seen}");
            assert!(matches!(receive(), Event::Complete(g) if g == generation));
        }
        drop(worker);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn completed_page_replays_only_its_final_cues_in_reading_order() {
        let data = "PANELS 0 0 100 80;0 80 100 80\nF 0 CUE sway 0 0 10 10\nF 1 CUE bob 2 3 10 10\nL 0 CUE hop 0 0 10 10\nL 1 NONE\nA 0 NONE\nA 1 NONE\n";
        let plan = Plan::decode(data, "k".into(), 1, 100, 160).unwrap();
        let (out, input) = mpsc::channel();
        plan.replay(7, &out);
        let cues: Vec<_> = input.try_iter().map(|event| match event {
            Event::Panel(7, cue) => (cue.panel.y, cue.effect.kind()),
            _ => panic!("cached plans must never show progress or stale generations"),
        }).collect();
        assert_eq!(cues, [(0, "hop"), (80, "bob")]);
    }
}
