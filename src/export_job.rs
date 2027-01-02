//! The book export on the settings window: its choices, the thread that runs
//! `export::run`, coloring through the
//! worker and motion through the reader's analysis. Saved colors are only read;
//! colors an export has to work out itself stay in its work folder.

use crate::export::{self, AiParts, Analyze, Colorize, Counts, Fault, Output, Pages, Shown, Source, Summary};
use crate::i18n::{tr, trf};
use crate::jobs::{ExportError, ExportReply, ExportRequest, ExportWork, Exporter};
use crate::qwen::{Analyzer, BookPage, SoloError};
use crate::settings::AiMake;
use crate::{engine::Model, engine::MODEL_ID, layout, palette::Palette, panel_motion::Cue, panel_motion::Tuning, scene, store::Store, window::Frame};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Larger pages go out with the light motion alone: the AI parts of a page are
/// held in memory at its own size.
const MAX_AI_PIXELS: u64 = 12_000_000;

/// The setting that holds what the user chose for a page's AI motion, in the form of
/// the one for the screen, named by the page's file.
pub fn page_choice_key(salt: u64, page: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (salt, page.replace('/', "\\").to_lowercase()).hash(&mut h);
    format!("ai_tuning_binding_v1_file_{:016x}", h.finish())
}

/// How many choices there are for the motion (`View::motion`).
const MOTIONS: usize = 2 + AiMake::ALL.len();

/// Changes with every change of a page's choices.
pub const PAGE_CHOICES: &str = "ai_page_choices";

/// The user's AI choices as they were when the export started.
#[derive(Clone)]
pub struct AiChoice {
    pub model: crate::ai_loop::Model,
    pub exe: PathBuf,
    pub make: AiMake,
    pub gentle: bool,
    pub fast17: bool,
    pub expression: u8,
    pub prompt: Option<crate::ai_prompt::Context>,
    /// Saved parts are not used but made anew, and replaced.
    pub redo: bool,
    /// The motion the user chose for the page ("このページに保存").
    pub saved: Option<u64>,
    /// Look up each page's own choices, named with this salt (`page_choice_key`).
    pub pages: Option<u64>,
}

/// What the export's AI run and the app tell each other about the GPU: the app
/// lends it as it does for the make-ahead.
#[derive(Default)]
pub struct AiGpu {
    /// The tool waits for the GPU.
    want: AtomicBool,
    /// An AI run of the export is alive: a lease lent meanwhile is its own.
    busy: AtomicBool,
    lease: Mutex<Option<crate::gpu::Lease>>,
}

impl AiGpu {
    /// The run is over: nothing is wanted, and a lease not taken goes back.
    fn rest(&self) {
        let mut slot = self.lease.lock().unwrap();
        self.want.store(false, Ordering::Release);
        self.busy.store(false, Ordering::Release);
        slot.take();
    }
}

pub struct Params {
    pub source: PathBuf,
    pub output: Output,
    /// Pages with motion become animations.
    pub motion: bool,
    /// The reader's analysis: the bundled CPU one, else the GPU pack; and its choices.
    pub lite: bool,
    pub analysis: String,
    pub quality: u8,
    pub limit: u64,
    pub model: Model,
    pub device: String,
    pub sana: crate::engine::sana::Options,
    /// The color strength the reader shows pages with (percent).
    pub strength: u8,
    /// AI parts are baked in too (with `motion`).
    pub ai: Option<AiChoice>,
    /// Speed, size and AI playback of the motion, as when the export started.
    pub tuning: Tuning,
    pub db: PathBuf,
    /// The reader's view, once it showed a page.
    pub view: Option<(u32, u32)>,
    pub log: PathBuf,
    /// Holds the work folders of unfinished exports.
    pub work: PathBuf,
    /// Where the results go; beside each book where none was chosen.
    pub to: Option<PathBuf>,
}

/// What a folder of books came to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Shelf {
    made: usize,
    /// Left alone: their results were there already.
    there: usize,
    failed: usize,
}

/// How an export ended, and what it left last.
#[derive(Debug)]
struct Ended {
    counts: Counts,
    path: PathBuf,
    /// For a folder of books.
    shelf: Option<Shelf>,
}

/// Books in a row that fail this way end a folder's export: the trouble is not the books'.
const BOOKS_FAILED_IN_A_ROW: usize = 2;

enum Event {
    /// The book begun, of how many, in a folder of books.
    Book(usize, usize, String),
    Counts(Counts),
    /// AI parts of the page in work: how many are there, how many it should have.
    Ai(usize, usize),
    Done(Result<Ended, Fault>),
}

/// The running export. Dropping it stops it.
struct Task {
    events: mpsc::Receiver<Event>,
    stop: Arc<AtomicBool>,
    /// Set by the app while the GPU is free for an export.
    gate: Arc<AtomicBool>,
    ai: Arc<AiGpu>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Time to remove a result half written; a page being decoded is not waited for.
        let Some(thread) = self.thread.take() else { return };
        for _ in 0..200 {
            if thread.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn start(mut params: Params, exporter: Exporter, analyzer: Analyzer) -> Result<Task, String> {
    let (tx, events) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(AtomicBool::new(false));
    let ai = Arc::new(AiGpu::default());
    let (stopped, open, shared) = (Arc::clone(&stop), Arc::clone(&gate), Arc::clone(&ai));
    let thread = std::thread::Builder::new()
        .name("book-export".into())
        .spawn(move || {
            // The AI drafts and the animations are drawn on this thread and its own.
            let _fixed = params.tuning.apply();
            let report = |done, planned| {
                let _ = tx.send(Event::Ai(done, planned));
            };
            let chosen = params.source.clone();
            let log = params.log.clone();
            let (to, output) = (params.to.clone(), params.output);
            let done = each_book(&chosen, to.as_deref(), output, &stopped, &log, &|event| drop(tx.send(event)), &mut |book| {
                params.source = book.to_owned();
                // Held through the book: a rar or 7z one is unpacked once then.
                let mut source = opened(&params, &stopped)?;
                let gpu = Gpu { params: &params, exporter: exporter.clone(), stop: &stopped, gate: &open };
                let motion: Option<Box<dyn Analyze + '_>> = params.motion.then(|| {
                    let ai = params.ai.as_ref().map(|choice| AiRun::new(&params, choice, &shared, &report));
                    let store = Store::open(&params.db).ok();
                    let view = params.view.or_else(|| store.as_ref().map(Analyzer::usual_view));
                    let reading = Reading { analyzer: &analyzer, lite: params.lite, device: params.device.clone(), stop: &stopped, gate: &open, ai, view, pages: BookPages::new(&params.source), store, log: Some(&params.log) };
                    Box::new(reading) as Box<dyn Analyze + '_>
                });
                run(&params, &mut source, gpu, motion, &stopped, &mut |counts| {
                    let _ = tx.send(Event::Counts(counts));
                })
            });
            let _ = tx.send(Event::Done(done));
        })
        .map_err(|e| e.to_string())?;
    Ok(Task { events, stop, gate, ai, thread: Some(thread) })
}

/// The params' book, opened for the export.
fn opened(params: &Params, stop: &AtomicBool) -> Result<Source, Fault> {
    let mut source = Source::open_while(&params.source, &|| !stop.load(Ordering::Acquire))
        .map_err(|e| if stop.load(Ordering::Acquire) { Fault::Stopped } else { Fault::Page(e) })?;
    source.to = params.to.clone();
    Ok(source)
}

/// Exports the chosen book, or every book of the chosen folder by `make`: one that
/// cannot be read (`Fault::Page`) is left out, one whose result is there is not made again.
fn each_book(
    chosen: &Path,
    to: Option<&Path>,
    output: Output,
    stop: &AtomicBool,
    log: &Path,
    tell: &dyn Fn(Event),
    make: &mut dyn FnMut(&Path) -> Result<Summary, Fault>,
) -> Result<Ended, Fault> {
    let books = export::books(chosen);
    if books.first().is_some_and(|b| b == chosen) {
        return make(chosen).map(|s| Ended { counts: s.counts, path: s.path, shelf: None });
    }
    // Looked up before the first is made: two books of one name both get a result.
    let there: Vec<bool> = books.iter().map(|b| export::made_before(b, to, output)).collect();
    let mut shelf = Shelf { there: there.iter().filter(|t| **t).count(), ..Shelf::default() };
    let mut ended = Ended { counts: Counts::default(), path: to.unwrap_or(chosen).to_owned(), shelf: None };
    let (mut in_a_row, mut last) = (0, None);
    for (at, book) in books.iter().enumerate().filter(|(at, _)| !there[*at]) {
        if stop.load(Ordering::Acquire) {
            return Err(Fault::Stopped);
        }
        tell(Event::Book(at + 1, books.len(), book.file_name().unwrap_or_default().to_string_lossy().into_owned()));
        match make(book) {
            Ok(summary) => {
                shelf.made += 1;
                in_a_row = 0;
                crate::record(log, &format!("書き出し: {}/{}冊目 完了 {}", at + 1, books.len(), counted(&summary.counts)));
                (ended.counts, ended.path) = (summary.counts, summary.path);
            }
            // After a GPU error the next book's AI could hang the GPU again.
            Err(end @ (Fault::Stopped | Fault::Ai(_))) => return Err(end),
            Err(Fault::Page(e)) => {
                shelf.failed += 1;
                crate::record(log, &format!("書き出し: {}/{}冊目 読めません {e}", at + 1, books.len()));
                last = Some(e);
            }
            Err(Fault::Colorizer(e) | Fault::Fatal(e)) => {
                shelf.failed += 1;
                in_a_row += 1;
                crate::record(log, &format!("書き出し: {}/{}冊目 エラー {e}", at + 1, books.len()));
                if in_a_row >= BOOKS_FAILED_IN_A_ROW {
                    return Err(Fault::Fatal(e));
                }
                last = Some(e);
            }
        }
    }
    match last.filter(|_| shelf.made + shelf.there == 0) {
        Some(e) => Err(Fault::Fatal(e)),
        None => Ok(Ended { shelf: Some(shelf), ..ended }),
    }
}

/// What the colorizing model does for an export.
trait Paint {
    fn reference(&mut self, page: Arc<Frame>) -> Result<Vec<u8>, Fault>;
    fn paint(&mut self, page: Arc<Frame>, info: &scene::Scene, reference: Option<Arc<Vec<u8>>>) -> Result<Frame, Fault>;
}

struct Gpu<'a> {
    params: &'a Params,
    exporter: Exporter,
    stop: &'a AtomicBool,
    gate: &'a AtomicBool,
}

impl Gpu<'_> {
    fn ask(&self, work: impl Fn() -> ExportWork) -> Result<ExportReply, Fault> {
        let stopped = || self.stop.load(Ordering::Acquire);
        let gone = || Fault::Fatal("the coloring worker is gone".into());
        loop {
            wait_turn(self.stop, self.gate)?;
            let (reply, answer) = mpsc::channel();
            self.exporter.submit(ExportRequest {
                model: self.params.model,
                device: self.params.device.clone(),
                sana: self.params.sana,
                work: work(),
                reply,
            });
            let result = loop {
                match answer.recv_timeout(Duration::from_millis(50)) {
                    Ok(result) => break result,
                    Err(mpsc::RecvTimeoutError::Timeout) if stopped() => {
                        self.exporter.withdraw();
                        return Err(Fault::Stopped);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(gone()),
                }
            };
            match result {
                Ok(reply) => return Ok(reply),
                Err(ExportError::Interrupted) => std::thread::sleep(Duration::from_millis(200)),
                Err(ExportError::Load(e)) => return Err(Fault::Fatal(e)),
                Err(ExportError::Page(e)) => return Err(Fault::Colorizer(e)),
            }
        }
    }
}

impl Paint for Gpu<'_> {
    fn reference(&mut self, page: Arc<Frame>) -> Result<Vec<u8>, Fault> {
        match self.ask(|| ExportWork::Reference(Arc::clone(&page)))? {
            ExportReply::Reference(data) => Ok(data),
            ExportReply::Painted(_) => Err(Fault::Fatal("unexpected reply".into())),
        }
    }
    fn paint(&mut self, page: Arc<Frame>, info: &scene::Scene, reference: Option<Arc<Vec<u8>>>) -> Result<Frame, Fault> {
        let reply = self.ask(|| ExportWork::Paint { page: Arc::clone(&page), info: info.clone(), reference: reference.clone() })?;
        match reply {
            ExportReply::Painted(frame) => Ok(frame),
            ExportReply::Reference(_) => Err(Fault::Fatal("unexpected reply".into())),
        }
    }
}

/// Waits while the GPU is not free for the export (reading comes first).
fn wait_turn(stop: &AtomicBool, gate: &AtomicBool) -> Result<(), Fault> {
    while !gate.load(Ordering::Acquire) {
        if stop.load(Ordering::Acquire) {
            return Err(Fault::Stopped);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if stop.load(Ordering::Acquire) {
        return Err(Fault::Stopped);
    }
    Ok(())
}

/// The reading analysis of the viewer, one export page at a time through its worker.
struct Reading<'a> {
    analyzer: &'a Analyzer,
    lite: bool,
    device: String,
    stop: &'a AtomicBool,
    gate: &'a AtomicBool,
    ai: Option<AiRun<'a>>,
    /// The size of the reader's view; pages are analysed as large as they are shown there.
    view: Option<(u32, u32)>,
    pages: BookPages,
    /// Where the reader keeps the motion it read.
    store: Option<Store>,
    log: Option<&'a Path>,
}

/// The book's page names in order, to find the spreads a page was read in.
struct BookPages {
    book: PathBuf,
    names: Vec<String>,
    /// A rar or 7z book's pages unpacked, in the same order, and what keeps them there.
    unpacked: Option<(Vec<PathBuf>, Source)>,
    loader: crate::prefetch::Loader,
}

impl BookPages {
    fn new(book: &Path) -> Self {
        let source = Source::open(book).ok();
        let names = source.as_ref().map(Source::names).unwrap_or_default();
        let unpacked = source.and_then(|s| Some((s.unpacked_files()?, s)));
        Self { book: book.to_owned(), names, unpacked, loader: Default::default() }
    }

    /// The page and those before and after it, as the reader names them.
    fn around(&mut self, name: &str, size: (u32, u32)) -> (BookPage, Vec<BookPage>) {
        let path = |n: &str| self.book.join(n).to_string_lossy().replace('/', "\\");
        let own = (path(name), size);
        let at = self.names.iter().position(|n| n == name);
        let beside: Vec<(String, String)> = at.into_iter().flat_map(|i| [i.checked_sub(1), Some(i + 1)]).flatten().filter_map(|i| {
            let named = path(self.names.get(i)?);
            let file = self.unpacked.as_ref().and_then(|(files, _)| files.get(i)).map_or_else(|| named.clone(), |f| f.display().to_string());
            Some((named, file))
        }).collect();
        let beside = beside.into_iter().filter_map(|(named, file)| self.loader.dimensions(&file).ok().map(|size| (named, size))).collect();
        (own, beside)
    }
}

/// How long a page is tried again while ComfyUI cannot be used: a tunnel or the server
/// comes back by itself, and an export of hours ended at one connection timed out
/// (2027-01-02 10:31).
const COMFY_PATIENCE: Duration = Duration::from_secs(300);
/// Before each of those tries; the last one again and again.
const COMFY_WAITS: [Duration; 4] = [Duration::from_secs(5), Duration::from_secs(10), Duration::from_secs(20), Duration::from_secs(30)];

/// `work` until it gives something (None: to be tried again), for `patience` after its
/// first failure. None: it never did. `told` hears the seconds before the next try.
fn persist<T>(stop: &AtomicBool, patience: Duration, waits: &[Duration], told: &dyn Fn(u64), mut work: impl FnMut() -> Result<Option<T>, Fault>) -> Result<Option<T>, Fault> {
    let mut since = None;
    let mut waits = waits.iter().copied();
    let mut wait = Duration::ZERO;
    loop {
        if let Some(done) = work()? {
            return Ok(Some(done));
        }
        wait = waits.next().unwrap_or(wait);
        let until = Instant::now() + wait;
        if until > *since.get_or_insert_with(Instant::now) + patience {
            return Ok(None);
        }
        told(wait.as_secs());
        while Instant::now() < until {
            if stop.load(Ordering::Acquire) {
                return Err(Fault::Stopped);
            }
            std::thread::sleep(Duration::from_millis(50).min(wait));
        }
    }
}

/// AI parts for the moving pages of an export, one page at a time.
struct AiRun<'a> {
    choice: &'a AiChoice,
    /// The app's data folder.
    data: PathBuf,
    db: &'a Path,
    book: &'a Path,
    gpu: &'a AiGpu,
    log: &'a Path,
    report: &'a dyn Fn(usize, usize),
}

impl<'a> AiRun<'a> {
    fn new(params: &'a Params, choice: &'a AiChoice, gpu: &'a AiGpu, report: &'a dyn Fn(usize, usize)) -> Self {
        let data = params.db.parent().map(Path::to_path_buf).unwrap_or_default();
        Self { choice, data, db: &params.db, book: &params.source, gpu, log: &params.log, report }
    }

    /// The choices for one page, with how strongly its parts show if that is its own.
    fn page_choice(&self, page: &Path) -> (AiChoice, Option<u8>) {
        let mut choice = self.choice.clone();
        let own = choice.pages.and_then(|salt| {
            let value = Store::open(self.db).ok()?.setting(&page_choice_key(salt, &page.to_string_lossy())).ok()??;
            crate::app::page_tuning_binding(&self.data, &value)
        });
        let Some((tuning, make, prompt, saved)) = own else { return (choice, None) };
        choice.make = make.unwrap_or(choice.make);
        choice.expression = tuning.expression;
        choice.prompt = prompt.and_then(|id| crate::ai_prompt::context(&self.data, id, choice.make));
        choice.saved = saved;
        (choice, Some(tuning.blend))
    }

    /// The parts of the page, drawn from the page as it goes out: saved ones,
    /// else made by the AI tool while the reader leaves the GPU free.
    fn parts(&self, page: &Shown, cues: &[Cue], stop: &AtomicBool, gate: &AtomicBool) -> Result<AiParts, Fault> {
        let (width, height) = (page.drawn.width, page.drawn.height);
        let panels: Vec<_> = cues.iter().filter(|c| c.effect.scene.is_some()).map(|c| c.panel).collect();
        if panels.is_empty() {
            return Ok(AiParts::default());
        }
        if u64::from(width) * u64::from(height) > MAX_AI_PIXELS {
            crate::record(self.log, &format!("書き出し AI: ページが大きいので軽い動きだけにします（{width}x{height}）"));
            return Ok(AiParts::default());
        }
        let told = |seconds| crate::record(self.log, &format!("書き出し AI: ComfyUIを使えないので、{seconds}秒後に {} をやり直します", page.name));
        let made = persist(stop, COMFY_PATIENCE, &COMFY_WAITS, &told, || self.try_parts(page, cues, &panels, stop, gate))?;
        made.ok_or_else(|| Fault::Ai(tr("ComfyUIで作れなかったため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。").into()))
    }

    /// The same, once. None: ComfyUI could not be used, for no reason that stays.
    fn try_parts(&self, page: &Shown, cues: &[Cue], panels: &[crate::layout::Area], stop: &AtomicBool, gate: &AtomicBool) -> Result<Option<AiParts>, Fault> {
        let (width, height) = (page.drawn.width, page.drawn.height);
        // Drafting is heavy too: not while the reader is busy.
        wait_turn(stop, gate)?;
        let path = self.book.join(page.name);
        let (mut choice, blend) = self.page_choice(&path);
        if !choice.make.comfy() && self.choice.make.comfy() && (crate::ai_loop::Model::available(&self.data, &mut None, choice.make).is_err() || crate::ai_loop::local_exe(&self.data).is_none()) {
            // Chosen for this page, but this PC cannot: never sent elsewhere instead.
            crate::record(self.log, &format!("書き出し AI: {} は「このPC」で作るページですが、このPCでは作れないので軽い動きにします", page.name));
            return Ok(Some(AiParts { planned: panels.len(), ..AiParts::default() }));
        }
        let whole = vec![page.color_picture && crate::app::one_picture(panels, width, height); cues.len()];
        let bgra: Vec<u8> = page.drawn.rgb.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let variant = choice.model.variant(choice.make, choice.fast17);
        let chosen = choice.saved.map(|id| crate::ai_loop::chosen_variant(&self.data, variant, choice.make, id));
        let keep = crate::ai_loop::Keep::new(&path, page.original, choice.redo, chosen);
        let tuned = crate::ai_loop::tuned_variant(variant, choice.make, crate::ai_loop::strength(&self.data, choice.make, choice.expression), choice.prompt.as_ref(), &crate::ai_loop::comfy_tag(&self.data, choice.make));
        // With none made that way yet, where the others sit, as on screen.
        let places = [tuned.as_str(), variant].iter().map(|v| keep.rects(&self.data, v)).find(|p| !p.is_empty()).unwrap_or_default();
        let drafts = crate::window::ai_drafts_from(&bgra, width, height, cues, &whole, choice.make, choice.expression, self.data.clone(), None, places);
        let job = crate::ai_loop::export(self.data.clone(), choice.model, choice.make, choice.exe.clone(), choice.model.gpu_duty(choice.gentle), drafts, choice.fast17, choice.expression, choice.prompt.clone(), keep);
        self.gpu.busy.store(true, Ordering::Release);
        let collected = self.collect(&job, stop, gate);
        // Dropping the job stops its tool.
        let (failed, remote, problem) = (job.gpu_failed(), job.remote, job.problem());
        drop(job);
        self.gpu.rest();
        let collected = collected?;
        if collected.parts.len() < collected.planned {
            // Named, so that this page alone can be exported again and replaced.
            crate::record(self.log, &format!("書き出し AI: {} のAIパーツは {}/{} だけです", page.name, collected.parts.len(), collected.planned));
        }
        if failed && remote {
            // A node or a model it lacks does not come by waiting.
            return problem.map_or(Ok(None), |problem| Err(Fault::Ai(problem)));
        }
        if failed {
            return Err(Fault::Ai(tr("GPUのエラーのため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。").into()));
        }
        Ok(Some(AiParts { blend, ..collected }))
    }

    fn collect(&self, job: &crate::ai_loop::Job, stop: &AtomicBool, gate: &AtomicBool) -> Result<AiParts, Fault> {
        use crate::ai_loop::Event as Made;
        let lost = || Fault::Page("the AI run ended unexpectedly".into());
        let (mut parts, mut planned, mut finished) = (Vec::new(), None, false);
        loop {
            if stop.load(Ordering::Acquire) {
                return Err(Fault::Stopped);
            }
            job.set_gpu_free(gate.load(Ordering::Acquire));
            self.gpu.want.store(job.wants_gpu(), Ordering::Release);
            if let Some(lease) = self.gpu.lease.lock().unwrap().take() {
                job.grant(lease);
            }
            match job.events.recv_timeout(Duration::from_millis(50)) {
                Ok(Made::Planned(n)) => {
                    planned = Some(n);
                    (self.report)(0, n);
                }
                Ok(Made::Part(part) | Made::CachedPart(part)) => {
                    parts.push(part);
                    (self.report)(parts.len(), planned.unwrap_or(parts.len()));
                }
                Ok(Made::Log(line)) => crate::record(self.log, &line.replacen("AIループ:", "書き出し AI:", 1)),
                // RIFE's motion follows the parts: a page is written with it, or without
                // it where RIFE is not installed (Settled comes at once then).
                Ok(Made::Motion { frames, flows, times }) => with_motion(&mut parts, &frames, &flows, &times),
                Ok(Made::Finished) => finished = true,
                Ok(Made::Settled) => break,
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                // An early end sends Finished alone.
                Err(mpsc::RecvTimeoutError::Disconnected) if finished => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(lost()),
            }
        }
        let planned = planned.ok_or_else(lost)?;
        Ok(AiParts { parts, planned, blend: None })
    }
}

/// Gives RIFE's motion to the part with these very frames.
fn with_motion(parts: &mut [crate::ai_loop::Part], frames: &Arc<[Vec<u8>]>, flows: &Arc<[crate::interp::Flow]>, times: &Arc<[f32]>) {
    for part in parts.iter_mut().filter(|p| Arc::ptr_eq(&p.frames, frames)) {
        part.take_motion(flows.clone(), times.clone(), false);
    }
}

impl Analyze for Reading<'_> {
    fn parts(&mut self, page: &Shown, cues: &[Cue]) -> Result<AiParts, Fault> {
        match &self.ai {
            Some(ai) => ai.parts(page, cues, self.stop, self.gate),
            None => Ok(AiParts::default()),
        }
    }

    fn cues(&mut self, name: &str, page: Arc<Frame>) -> Result<Vec<Cue>, Fault> {
        let size = (page.width, page.height);
        let say = |how: &str, cues: &[Cue], log: Option<&Path>| {
            if let Some(log) = log {
                crate::record(log, &format!("書き出し: {name} の動き {how}: {}", crate::qwen::kinds(cues)));
            }
        };
        if let Some(store) = &self.store {
            let (own, beside) = self.pages.around(name, size);
            if let Some((cues, spread)) = self.analyzer.saved(store, self.lite, &own, &beside) {
                say(if spread { "読書中の保存（見開き）" } else { "読書中の保存" }, &cues, self.log);
                return Ok(cues);
            }
        }
        // What is found, and how far it moves, depends on how large the page is: as in
        // the reader.
        let shown = match self.view {
            Some(view) => Arc::new(crate::prefetch::as_shown(&page, view)),
            None => page,
        };
        let cues = self.read(&shown)?;
        let seen = (0., 0., f64::from(shown.width), f64::from(shown.height));
        let cues: Vec<Cue> = cues.iter().filter_map(|c| c.onto(seen, size)).collect();
        say(&format!("新しく解析（{}x{}）", shown.width, shown.height), &cues, self.log);
        Ok(cues)
    }
}

impl Reading<'_> {
    fn read(&mut self, page: &Arc<Frame>) -> Result<Vec<Cue>, Fault> {
        let stopped = || self.stop.load(Ordering::Acquire);
        loop {
            wait_turn(self.stop, self.gate)?;
            let answer = self.analyzer.submit(Arc::clone(page), self.lite, &self.device);
            let result = loop {
                match answer.recv_timeout(Duration::from_millis(50)) {
                    Ok(result) => break result,
                    Err(mpsc::RecvTimeoutError::Timeout) if stopped() => {
                        self.analyzer.withdraw();
                        return Err(Fault::Stopped);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    // Put aside by the worker (a settings change): ask again.
                    Err(mpsc::RecvTimeoutError::Disconnected) => break Err(SoloError::Interrupted),
                }
            };
            match result {
                Ok(cues) => return Ok(cues),
                Err(SoloError::Interrupted) => std::thread::sleep(Duration::from_millis(200)),
                Err(SoloError::Load(e)) => return Err(Fault::Fatal(e)),
                Err(SoloError::Page(e)) => return Err(Fault::Page(e)),
            }
        }
    }
}
/// The names the reader may have saved this book's colors under: its path (with
/// the NeeView script) or its title.
fn book_key(store: &Store, path: &Path) -> String {
    let own = format!("book:{}", path.display());
    let title = format!("title:{}", path.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
    for wanted in [&own, &title] {
        for prefix in ["picked-palette:", "cover-palette:"] {
            let found = store
                .setting_names(prefix)
                .unwrap_or_default()
                .into_iter()
                .find(|n| n.strip_prefix(prefix).is_some_and(|key| key.to_lowercase() == wanted.to_lowercase()));
            if let Some(name) = found {
                return name[prefix.len()..].to_owned();
            }
        }
    }
    match store.reference_key(&title) {
        Ok(Some(_)) if store.reference_key(&own).ok().flatten().is_none() => title,
        _ => own,
    }
}

/// The colors a book is exported in.
struct Colors {
    palette: Option<Palette>,
    reference: Option<Arc<Vec<u8>>>,
    /// How far the cover color match goes (less when ColorUNet painted with the cover).
    strength: f32,
}

impl Colors {
    fn load(work: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(work.join("colors.txt")).ok()?;
        let mut lines = text.lines();
        let strength = lines.next()?.parse().ok()?;
        let palette = match lines.next()? {
            "-" => None,
            text => Some(Palette::from_text(text)?),
        };
        let reference = match lines.next()? {
            "-" => None,
            length => {
                let data = std::fs::read(work.join("reference.bin")).ok()?;
                if data.len().to_string() != length {
                    return None;
                }
                Some(Arc::new(data))
            }
        };
        Some(Self { palette, reference, strength })
    }

    fn save(&self, work: &Path) -> std::io::Result<()> {
        if let Some(data) = &self.reference {
            std::fs::write(work.join("reference.bin"), data.as_slice())?;
        }
        let palette = self.palette.as_ref().map_or_else(|| "-".to_owned(), Palette::to_text);
        let reference = self.reference.as_ref().map_or_else(|| "-".to_owned(), |d| d.len().to_string());
        std::fs::write(work.join("colors.txt"), format!("{}\n{palette}\n{reference}\n", self.strength))
    }
}

/// The book's first page in color, as the reader would learn from it.
fn first_color_page(path: &Path, stop: &AtomicBool) -> Result<Option<Frame>, Fault> {
    let Ok(mut source) = Source::open(path) else { return Ok(None) };
    for index in 0..source.len() {
        if stop.load(Ordering::Acquire) {
            return Err(Fault::Stopped);
        }
        let Ok(Ok(Some(page))) = source.read(index).map(|bytes| export::decode_page(&bytes)) else {
            continue;
        };
        let Some(info) = scene::inspect(page.width, page.height, &page.rgb) else {
            continue;
        };
        let wide = f64::from(page.width) / f64::from(page.height) >= 1.14;
        let page = if wide && info.left_color != info.right_color {
            layout::halves(&page)[if info.left_color { 0 } else { 1 }].extract(&page)
        } else if info.is_color {
            page
        } else {
            continue;
        };
        if scene::inspect(page.width, page.height, &page.rgb).is_some_and(|i| i.reference_eligible) && Palette::learn(&page).is_some() {
            return Ok(Some(page));
        }
    }
    Ok(None)
}

/// The reader's order of preference: the page the reader chose, the cover
/// file, what was learned from a color page, the first color page of the book.
fn resolve_colors(params: &Params, paint: &mut dyn Paint, stop: &AtomicBool) -> Result<Colors, Fault> {
    let store = Store::open(&params.db).map_err(Fault::Fatal)?;
    let key = book_key(&store, &params.source);
    let setting = |name: &str| -> Option<(String, Palette)> {
        let value = store.setting(name).ok().flatten()?;
        let (from, text) = value.split_once('\n')?;
        Some((from.to_owned(), Palette::from_text(text)?))
    };
    let picked = setting(&crate::jobs::picked_palette(&key));
    let saved = setting(&format!("cover-palette:{key}"));
    let cover_saved = saved.as_ref().is_some_and(|(from, _)| from.starts_with("cover:"));
    let unet = params.model == Model::ColorUnet;
    let reference_key = |name: &str| store.reference_key(name).ok().flatten().filter(|k| k.starts_with(&format!("{MODEL_ID}:")));
    let picked_name = crate::jobs::picked_reference(&key);
    let own_picked = unet && picked.is_some() && reference_key(&picked_name).is_some();
    let book_reference = reference_key(&key);
    let cover_reference = book_reference.as_ref().is_some_and(|k| k.starts_with(&format!("{MODEL_ID}:cover:")));
    let need_cover = (picked.is_none() && !cover_saved) || (unet && !own_picked && !cover_reference);
    let cover = if need_cover {
        crate::cover::candidate(&format!("book:{}", params.source.display()), &|| !stop.load(Ordering::Acquire))
            .unwrap_or_else(|e| {
                crate::record(&params.log, &format!("書き出し: 表紙を読み出せません: {e}"));
                None
            })
    } else {
        None
    };
    let mut first: Option<Option<Frame>> = None;
    let first_page = |first: &mut Option<Option<Frame>>| -> Result<Option<Frame>, Fault> {
        if first.is_none() {
            *first = Some(first_color_page(&params.source, stop)?);
        }
        Ok(first.clone().unwrap_or_default())
    };
    let mut palette = picked.as_ref().map(|(_, p)| p.clone());
    if palette.is_none() && cover_saved {
        palette = saved.as_ref().map(|(_, p)| p.clone());
    }
    palette = palette
        .or_else(|| cover.as_ref().and_then(Palette::learn))
        .or_else(|| saved.as_ref().map(|(_, p)| p.clone()));
    if palette.is_none() {
        palette = first_page(&mut first)?.as_ref().and_then(Palette::learn);
    }
    let mut reference = None;
    if unet {
        let stored = |name: &str| store.reference(name).map_err(Fault::Fatal);
        if own_picked {
            reference = stored(&picked_name)?;
        } else if cover_reference {
            reference = stored(&key)?;
        } else {
            let page = match cover {
                Some(cover) => Some(cover),
                None if book_reference.is_some() => None,
                None => first_page(&mut first)?,
            };
            if let Some(page) = page {
                match paint.reference(Arc::new(page)) {
                    Ok(data) => reference = Some(data),
                    Err(Fault::Colorizer(e)) => crate::record(&params.log, &format!("書き出し: 表紙の参照を作れません: {e}")),
                    Err(other) => return Err(other),
                }
            }
            if reference.is_none() && book_reference.is_some() {
                reference = stored(&key)?;
            }
        }
    }
    let strength = if unet && (picked.is_none() || own_picked) { 0.6 } else { 1.0 };
    Ok(Colors { palette, reference: reference.map(Arc::new), strength })
}

/// Colors pages in the book's colors, worked out at the first page that needs them.
struct BookColors<'a, P> {
    params: &'a Params,
    paint: P,
    stop: &'a AtomicBool,
    work: PathBuf,
    colors: Option<Colors>,
}

impl<P: Paint> Colorize for BookColors<'_, P> {
    fn colorize(&mut self, page: Arc<Frame>, info: &scene::Scene) -> Result<Frame, Fault> {
        if self.colors.is_none() {
            let colors = match Colors::load(&self.work) {
                Some(colors) => colors,
                None => {
                    let colors = resolve_colors(self.params, &mut self.paint, self.stop)?;
                    colors.save(&self.work).map_err(|e| Fault::Fatal(e.to_string()))?;
                    colors
                }
            };
            self.colors = Some(colors);
        }
        let colors = self.colors.as_ref().unwrap();
        let mut result = self.paint.paint(Arc::clone(&page), info, colors.reference.clone())?;
        if let Some(palette) = &colors.palette {
            let wide = f64::from(page.width) / f64::from(page.height) >= 1.14;
            let area = if wide && info.left_color != info.right_color {
                layout::halves(&page)[if info.left_color { 1 } else { 0 }]
            } else {
                layout::Area::full(&page)
            };
            palette.apply(&mut result, area, colors.strength);
        }
        if self.params.strength < 100 {
            let on = u32::from(self.params.strength);
            for (color, &original) in result.rgb.iter_mut().zip(&page.rgb) {
                *color = ((u32::from(*color) * on + u32::from(original) * (100 - on) + 50) / 100) as u8;
            }
        }
        Ok(result)
    }
}

/// Everything that decides the pages' content, besides the book itself. A newly
/// chosen color page starts the export over; where the pages go does not.
fn recipe(params: &Params) -> Result<String, String> {
    let store = Store::open(&params.db)?;
    let picked = store.setting(&crate::jobs::picked_palette(&book_key(&store, &params.source)))?;
    let model = if params.model == Model::Sana {
        format!("{}-{}", params.model.id(), params.sana.key())
    } else {
        params.model.id().to_owned()
    };
    // The analysis and AI choices decide animated pages only.
    let mut motion = if params.motion { params.analysis.clone() } else { "still".into() };
    if let Some(ai) = params.ai.as_ref().filter(|_| params.motion) {
        let prompt = ai.prompt.as_ref().map_or(0, |p| p.id);
        let t = &params.tuning;
        // Left out for all parts: an export stopped before there was a choice goes on.
        if t.ai_few {
            motion += " few";
        }
        // Left out for the other parts too, so their unfinished exports go on.
        if ai.make.hq() {
            motion += " hq";
        }
        if ai.make.act() {
            motion += " act";
        }
        // As for the place set before it was part of the choice.
        if ai.make.comfy() != crate::settings::old_place() {
            motion += if ai.make.comfy() { " comfy" } else { " pc" };
        }
        // ComfyUI's recipe, where the user changed it.
        motion += &crate::ai_loop::comfy_tag(params.db.parent().unwrap_or(Path::new("")), ai.make);
        motion.push_str(&format!(
            " ai-{}-f{}-e{}-p{prompt:016x}-b{}-x{}-w{}{}-c{}",
            ai.model.id(), u8::from(ai.make.faces()), ai.expression, t.ai_blend, u8::from(t.ai_fast), u8::from(ai.fast17), if ai.redo { "-anew" } else { "" },
            store.setting(PAGE_CHOICES)?.unwrap_or_default()
        ));
    }
    Ok(format!(
        "pages-7 {model} s{} q{} l{} {motion}\n{}",
        params.strength,
        params.quality,
        params.limit,
        picked.unwrap_or_default()
    ))
}

fn run<P: Paint>(
    params: &Params,
    source: &mut Source,
    paint: P,
    motion: Option<Box<dyn Analyze + '_>>,
    stop: &AtomicBool,
    told: &mut dyn FnMut(Counts),
) -> Result<Summary, Fault> {
    let work = export::work_folder(&params.work, &params.source);
    let colorize = BookColors { params, paint, stop, work: work.clone(), colors: None };
    let mut render = Pages { colorize, quality: params.quality, limit: params.limit, motion, stop, unanalyzed: 0, ai_failures: 0 };
    let recipe = recipe(params).map_err(Fault::Fatal)?;
    export::run(source, params.output, &work, &recipe, &mut render, stop, told)
}

/// The counts for the log.
fn counted(c: &Counts) -> String {
    format!(
        "{}/{} 着色{} 動き{} そのまま{} 失敗{} 上限超え{} 上限で静止画{} 解析できず静止画{} AI入り{} AI失敗{}",
        c.done, c.total, c.colored, c.moving, c.kept, c.failed, c.over_limit, c.held_still, c.unanalyzed, c.ai, c.ai_missed
    )
}

/// What the window says about a finished export.
fn finished_text(name: &str, c: &Counts) -> String {
    let mut text = trf("完了: {}\n全{}ページ: 着色{}・そのまま{}・失敗{}", &[&name, &c.total, &c.colored, &c.kept, &c.failed]);
    for (count, label) in [
        (c.moving, "・動くページ{}"),
        (c.ai, "・AI入り{}"),
        (c.ai_missed, "・AI生成に失敗{}"),
        (c.over_limit, "・上限超え{}"),
        (c.held_still, "・上限で静止画{}"),
        (c.unanalyzed, "・解析できず静止画{}"),
    ] {
        if count > 0 {
            text.push_str(&trf(label, &[&count]));
        }
    }
    text
}

/// How a folder of books went, for the screen.
fn shelf_text(shelf: Shelf) -> String {
    let mut text = trf("完了: {}冊を書き出しました", &[&shelf.made]);
    for (count, label) in [(shelf.there, "・もうある{}冊はそのまま"), (shelf.failed, "・書き出せなかった本{}冊（ログに理由）")] {
        if count > 0 {
            text.push_str(&trf(label, &[&count]));
        }
    }
    text
}

/// What `View::output` stands for.
const OUTPUTS: [Output; 3] = [Output::Book, Output::Files, Output::Cbz];

/// The export's part of the settings window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub source: String,
    /// Where the pickers open: the folder used last, else the reader's book's.
    pub folders: [String; 2],
    /// Where the results go; empty: beside the book.
    pub to: String,
    /// The book of a folder of books that is being made.
    pub book: String,
    /// 0 one .zip, 1 a folder of page files, 2 one .cbz.
    pub output: usize,
    pub quality: usize,
    pub limit: usize,
    /// 0 none, 1 the light motion, from 2 on with AI parts too (`AiMake::ALL`).
    pub motion: usize,
    pub running: bool,
    /// Per mille.
    pub progress: u16,
    pub status: String,
    /// There is a finished result to show in Explorer.
    pub finished: bool,
}

impl View {
    /// Looked up when a picker opens only: a drive that is gone can take long.
    pub fn folder(&self) -> String {
        self.folders.iter().find(|f| Path::new(f).is_dir()).cloned().unwrap_or_default()
    }
}

/// The motion (`View::motion`) with AI parts of this kind.
pub fn motion_with(make: AiMake) -> usize {
    2 + make.index()
}

/// The motion kept in the settings as `code`. 2 and 3 are from before the place was
/// part of the choice: the faces, and body and faces, at the higher quality while that
/// was read with (`hq`).
fn motion_of(code: usize, old_place: bool, hq: bool) -> Option<usize> {
    match code {
        0 | 1 => Some(code),
        2 | 3 => Some(motion_with(AiMake::from_parts(old_place, code == 2, hq))),
        _ => AiMake::from_code(code).map(motion_with),
    }
}

/// See `Panel::unread`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    No,
    /// The export's screen is to be opened now.
    Show,
    Yes,
}

/// The choices (kept in the settings) and the export running.
#[derive(Default)]
pub struct Panel {
    loaded: bool,
    source: String,
    /// The folder a book was last picked in; else the reader's book's.
    folder: String,
    near: String,
    /// The folder for the results, until the app ends; None: beside the book.
    to: Option<PathBuf>,
    /// The book being made, of how many, in a folder of books.
    book: Option<(usize, usize, String)>,
    output: usize,
    quality: usize,
    limit: usize,
    motion: usize,
    /// No motion was chosen yet: it follows the reader's.
    motion_open: bool,
    task: Option<Task>,
    stopping: bool,
    counts: Counts,
    message: String,
    /// The last export ended with an error, and whether the window that says so was open since.
    failed: bool,
    told: bool,
    result: Option<PathBuf>,
    /// The running export's AI: seconds a part takes (None: no AI), parts of
    /// the page in work, pages that waited in the work folder, and the time the
    /// export has had the GPU since.
    part_seconds: Option<f32>,
    page_ai: Option<(usize, usize)>,
    reused: Option<usize>,
    active: Duration,
    ticked: Option<Instant>,
}

impl Panel {
    /// The choices as last used; with no book chosen yet, the one being read, and
    /// with no motion chosen yet, `shown`: the one that is read with. `make`: what the
    /// reader's AI is set to, on or off.
    pub fn load(&mut self, store: &Store, reading: &str, shown: usize, make: AiMake) {
        self.load_with(store, reading, shown, make, crate::settings::old_place());
    }

    fn load_with(&mut self, store: &Store, reading: &str, shown: usize, make: AiMake, old_place: bool) {
        let number = |key: &str, default: usize, count: usize| {
            store.setting(key).ok().flatten().and_then(|v| v.parse().ok()).filter(|&v| v < count).unwrap_or(default)
        };
        if !self.loaded {
            self.loaded = true;
            self.source = store.setting("export_source").ok().flatten().unwrap_or_default();
            self.folder = store.setting("export_folder").ok().flatten().unwrap_or_default();
            self.output = number("export_output", 0, OUTPUTS.len());
            self.quality = number("export_quality", export::FIRST_QUALITY, export::QUALITIES.len());
            self.limit = number("export_limit", 0, export::LIMITS.len());
            let kept = store.setting("export_motion").ok().flatten().and_then(|v| v.parse().ok());
            let motion = kept.and_then(|code| motion_of(code, old_place, make.hq()));
            self.motion_open = motion.is_none();
            self.motion = motion.unwrap_or(0);
        }
        if self.motion_open && self.task.is_none() {
            self.motion = shown.min(MOTIONS - 1);
        }
        if let Some(folder) = reading.strip_prefix("book:").and_then(|p| Path::new(p).parent()) {
            self.near = folder.display().to_string();
        }
        if self.source.is_empty() {
            if let Some(path) = reading.strip_prefix("book:").map(Path::new) {
                if path.is_dir() || (path.is_file() && export::book_file(path)) {
                    self.source = path.display().to_string();
                }
            }
        }
    }

    pub fn choose_source(&mut self, store: &Store, source: String) -> Result<(), String> {
        if self.task.is_some() {
            return Ok(());
        }
        store.save_setting("export_source", &source)?;
        if let Some(folder) = Path::new(&source).parent() {
            self.folder = folder.display().to_string();
            store.save_setting("export_folder", &self.folder)?;
        }
        self.source = source;
        self.message.clear();
        self.result = None;
        self.counts = Counts::default();
        Ok(())
    }

    /// The folder the results go to; None: beside the book.
    pub fn choose_target(&mut self, folder: Option<PathBuf>) {
        if self.task.is_none() {
            self.to = folder;
        }
    }

    pub fn choose(&mut self, store: &Store, key: &str, value: usize) -> Result<(), String> {
        if self.task.is_some() {
            return Ok(());
        }
        let (field, count) = match key {
            "export_output" => (&mut self.output, OUTPUTS.len()),
            "export_quality" => (&mut self.quality, export::QUALITIES.len()),
            "export_motion" => {
                self.motion_open = false;
                (&mut self.motion, MOTIONS)
            }
            _ => (&mut self.limit, export::LIMITS.len()),
        };
        *field = value.min(count - 1);
        let kept = match self.make().filter(|_| key == "export_motion") {
            Some(make) => make.code(),
            None => value.min(count - 1),
        };
        store.save_setting(key, &kept.to_string())
    }

    pub fn running(&self) -> bool {
        self.task.is_some()
    }

    /// The next export bakes AI parts in: the app says which, or why it cannot.
    pub fn wants_ai(&self) -> bool {
        self.make().is_some()
    }

    /// What they are and where they are made.
    pub fn make(&self) -> Option<AiMake> {
        AiMake::ALL.get(self.motion.checked_sub(2)?).copied()
    }

    /// The AI tool of the running export waits for the GPU.
    pub fn ai_wants_gpu(&self) -> bool {
        !self.stopping && self.task.as_ref().is_some_and(|t| t.ai.want.load(Ordering::Acquire))
    }

    /// An AI run of the export is alive: the GPU lent out is its own.
    pub fn ai_busy(&self) -> bool {
        self.task.as_ref().is_some_and(|t| t.ai.busy.load(Ordering::Acquire))
    }

    /// The app's models are off the GPU. A run already over gives it back at once.
    pub fn grant_gpu(&self, lease: crate::gpu::Lease) {
        if let Some(task) = &self.task {
            let mut slot = task.ai.lease.lock().unwrap();
            if task.ai.busy.load(Ordering::Acquire) {
                *slot = Some(lease);
            }
        }
    }

    /// The parameters' choices are filled in; the app adds what it knows.
    pub fn begin(&mut self, store: &Store, mut params: Params, exporter: Exporter, analyzer: Analyzer) {
        if self.task.is_some() || self.source.is_empty() {
            return;
        }
        // The suggested book is remembered once it is used.
        let _ = store.save_setting("export_source", &self.source);
        params.source = PathBuf::from(&self.source);
        params.to = self.to.clone();
        params.output = OUTPUTS[self.output];
        self.book = None;
        params.motion = self.motion >= 1;
        if !self.wants_ai() {
            params.ai = None;
        }
        self.part_seconds = params.ai.as_ref().map(|ai| ai.model.part_seconds(ai.make.faces(), ai.gentle, ai.fast17));
        self.page_ai = None;
        self.reused = None;
        self.active = Duration::ZERO;
        self.ticked = None;
        params.quality = export::QUALITIES[self.quality];
        params.limit = export::LIMITS[self.limit];
        self.counts = Counts::default();
        self.result = None;
        (self.failed, self.told) = (false, false);
        self.stopping = false;
        crate::record(&params.log, &format!("書き出し: 開始 画質{} 上限{} 動き{}", params.quality, params.limit, params.motion));
        match start(params, exporter, analyzer) {
            Ok(task) => {
                self.task = Some(task);
                self.message.clear();
            }
            Err(e) => self.message = trf("書き出せませんでした: {}", &[&e]),
        }
    }

    pub fn stop(&mut self) {
        if let Some(task) = &self.task {
            task.stop.store(true, Ordering::Release);
            self.stopping = true;
        }
    }

    /// Whether an error that ended the export is still to be read, so that the app does not
    /// end with it unseen. `open`: the window is open; `alone`: the reader has ended, and
    /// only that window can tell. Closing the window means it was read.
    pub fn unread(&mut self, open: bool, alone: bool) -> Unread {
        if !self.failed {
            return Unread::No;
        }
        match (open, self.told) {
            (_, false) if alone => {
                self.told = true;
                Unread::Show
            }
            (false, true) => {
                self.failed = false;
                Unread::No
            }
            (open, _) => {
                self.told |= open;
                Unread::Yes
            }
        }
    }

    /// Stops an export that bakes AI parts in (the AI pack is going away).
    pub fn stop_ai(&mut self) {
        if self.part_seconds.is_some() {
            self.stop();
        }
    }

    /// Says why the export cannot start.
    pub fn refuse(&mut self, why: &str) {
        if self.task.is_none() {
            self.message = why.to_owned();
            self.result = None;
        }
    }

    /// `free`: the GPU may color an export page now.
    pub fn poll(&mut self, free: bool, log: &Path) {
        let Some(task) = &self.task else { return };
        task.gate.store(free, Ordering::Release);
        let now = Instant::now();
        if let Some(last) = self.ticked.replace(now).filter(|_| free) {
            self.active += now - last;
        }
        loop {
            let done = match task.events.try_recv() {
                Ok(Event::Counts(counts)) => {
                    self.reused.get_or_insert(counts.done);
                    if counts.done != self.counts.done {
                        self.page_ai = None;
                    }
                    self.counts = counts;
                    continue;
                }
                Ok(Event::Book(at, of, name)) => {
                    self.book = Some((at, of, name));
                    self.counts = Counts::default();
                    (self.page_ai, self.reused, self.active) = (None, None, Duration::ZERO);
                    continue;
                }
                Ok(Event::Ai(done, planned)) => {
                    self.page_ai = Some((done, planned));
                    continue;
                }
                Ok(Event::Done(done)) => done,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(Fault::Fatal("the export ended unexpectedly".into())),
            };
            let (total, made) = (self.counts.total, self.counts.done);
            match done {
                Ok(Ended { path, shelf: Some(shelf), .. }) => {
                    self.message = shelf_text(shelf);
                    crate::record(log, &format!("書き出し: フォルダー完了 {shelf:?}"));
                    self.result = Some(path);
                }
                Ok(ended) => {
                    let name = ended.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.message = finished_text(&name, &ended.counts);
                    crate::record(log, &format!("書き出し: 完了 {}", counted(&ended.counts)));
                    self.result = Some(ended.path);
                }
                Err(Fault::Stopped) => {
                    self.message = trf("中止しました（{}/{}ページ済み）。もう一度「書き出す」を押すと続きから作ります。", &[&made, &total]);
                    crate::record(log, &format!("書き出し: 中止 {}", counted(&self.counts)));
                }
                Err(Fault::Page(e) | Fault::Colorizer(e) | Fault::Ai(e) | Fault::Fatal(e)) => {
                    self.message = trf("書き出せませんでした: {}", &[&crate::i18n::tr_str(&e)]);
                    crate::record(log, &format!("書き出し: エラー {made}/{total} {e}"));
                    self.failed = true;
                }
            }
            break;
        }
        self.task = None;
        self.stopping = false;
        self.book = None;
    }

    pub fn result(&self) -> Option<&Path> {
        self.result.as_deref()
    }

    /// Minutes an AI export may still take: from the pages made so far, else
    /// (true) for the parts of the page in work alone.
    fn minutes_left(&self) -> Option<(bool, u64)> {
        let per_part = self.part_seconds?;
        let Counts { total, done, .. } = self.counts;
        let made = done.saturating_sub(self.reused.unwrap_or(done));
        let (page_only, seconds) = if made > 0 && !self.active.is_zero() {
            (false, self.active.as_secs_f64() / made as f64 * total.saturating_sub(done) as f64)
        } else {
            let (parts, planned) = self.page_ai.filter(|(parts, planned)| parts < planned)?;
            (true, (planned - parts) as f64 * f64::from(per_part))
        };
        Some((page_only, (seconds / 60.).ceil().max(1.) as u64))
    }

    /// `waiting`: why no page can be colored right now.
    pub fn view(&self, waiting: Option<&str>) -> View {
        let Counts { total, done, .. } = self.counts;
        let status = match &self.task {
            Some(_) if self.stopping => tr("中止しています…").to_owned(),
            Some(_) => {
                let mut text = trf("書き出し中: {}/{}ページ", &[&done, &total]);
                if let Some((at, of, _)) = &self.book {
                    text.insert_str(0, &trf("{}/{}冊目・", &[at, of]));
                }
                if let Some((parts, planned)) = self.page_ai {
                    text.push_str(&trf("・このページのAI {}/{}", &[&parts, &planned]));
                }
                // The status has room for three lines: why it waits comes first.
                if let Some(why) = waiting {
                    text.push('\n');
                    text.push_str(why);
                } else if let Some((page_only, minutes)) = self.minutes_left() {
                    text.push('\n');
                    let label = match (page_only, &self.book) {
                        (true, _) => "このページのAIは残り約{}分（目安）",
                        (false, None) => "残り約{}分（目安）",
                        (false, Some(_)) => "この本は残り約{}分（目安）",
                    };
                    text.push_str(&trf(label, &[&minutes]));
                }
                text
            }
            None => self.message.clone(),
        };
        View {
            source: self.source.clone(),
            folders: [self.folder.clone(), self.near.clone()],
            to: self.to.as_ref().map(|t| t.display().to_string()).unwrap_or_default(),
            book: self.book.as_ref().map(|(.., name)| name.clone()).unwrap_or_default(),
            output: self.output,
            quality: self.quality,
            limit: self.limit,
            motion: self.motion,
            running: self.task.is_some(),
            progress: {
                let page = if total == 0 { 0 } else { done * 1000 / total };
                match (self.result.is_some(), &self.book) {
                    (true, _) => 1000,
                    (false, None) => page as u16,
                    (false, Some((at, of, _))) => (((at - 1) * 1000 + page) / of) as u16,
                }
            },
            status,
            finished: self.result.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::tests::{book, color, folder, members, mono};

    /// Stands in for the model: tints pages and remembers what it was given.
    #[derive(Default)]
    struct Fake {
        references: usize,
        painted: Vec<Option<Vec<u8>>>,
    }
    impl Paint for &mut Fake {
        fn reference(&mut self, _: Arc<Frame>) -> Result<Vec<u8>, Fault> {
            self.references += 1;
            Ok(b"from the book".to_vec())
        }
        fn paint(&mut self, page: Arc<Frame>, _: &scene::Scene, reference: Option<Arc<Vec<u8>>>) -> Result<Frame, Fault> {
            self.painted.push(reference.map(|r| r.to_vec()));
            let mut out = (*page).clone();
            for p in out.rgb.chunks_exact_mut(3) {
                p[2] /= 2;
            }
            Ok(out)
        }
    }

    fn params(dir: &Path) -> Params {
        Params {
            source: dir.join("sample.zip"),
            output: Output::Book,
            motion: false,
            ai: None,
            tuning: Tuning::current(),
            lite: true,
            analysis: String::new(),
            quality: 90,
            limit: 0,
            model: Model::ColorUnet,
            device: String::new(),
            sana: Default::default(),
            strength: 100,
            db: dir.join("test.sqlite3"),
            view: None,
            log: dir.join("test.log"),
            work: dir.join("work"),
            to: None,
        }
    }

    #[test]
    fn a_part_gets_the_motion_of_its_own_frames() {
        let area = crate::layout::Area { x: 0, y: 0, w: 8, h: 8 };
        let part = |v: u8| crate::ai_loop::Part {
            cue: 0, area, rect: (0, 0, 8, 8), frame_ms: 80, frames: vec![vec![v; 256]; 2].into(), shown: std::time::Instant::now(),
            eyes: Vec::new(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false,
        };
        // Two parts that look alike: only the one the motion was made from takes it.
        let mut parts = vec![part(7), part(7)];
        let frames = parts[1].frames.clone();
        let flow = || crate::interp::Flow::grid(1, 1, (8., 8.), vec![[1., 0.]]);
        let flows: Arc<[_]> = vec![flow(), flow()].into();
        super::with_motion(&mut parts, &frames, &flows, &vec![0., 0.9, 1.].into());
        assert!(parts[0].flows.is_empty() && parts[0].times.is_empty());
        assert_eq!((parts[1].flows.len(), &parts[1].times[..]), (2, &[0., 0.9, 1.][..]));
        assert!(parts[1].next.is_none());
    }

    #[test]
    fn a_page_is_tried_again_for_a_while_and_a_stop_ends_that_at_once() {
        let stop = AtomicBool::new(false);
        let (ms, told) = (Duration::from_millis, std::cell::Cell::new(0));
        let tell = |_| told.set(told.get() + 1);
        let mut tries = 0;
        let third = persist(&stop, ms(60_000), &[ms(1), ms(2)], &tell, || {
            tries += 1;
            Ok((tries == 4).then_some("made"))
        });
        assert!(matches!(third, Ok(Some("made"))) && told.get() == 3);
        let never = persist(&stop, ms(30), &[ms(10)], &tell, || Ok(None::<()>));
        assert!(matches!(never, Ok(None)) && told.get() > 3);
        let mut tries = 0;
        let fault = persist(&stop, ms(60_000), &[ms(1)], &tell, || {
            tries += 1;
            Err::<Option<()>, _>(Fault::Ai("no such node".into()))
        });
        assert!(matches!(fault, Err(Fault::Ai(_))) && tries == 1);
        let began = Instant::now();
        let stopped = persist(&stop, ms(600_000), &[ms(300_000)], &|_| stop.store(true, Ordering::Release), || Ok(None::<()>));
        assert!(matches!(stopped, Err(Fault::Stopped)) && began.elapsed() < ms(5_000));
    }

    #[test]
    fn an_error_is_shown_once_and_holds_the_app_until_its_window_is_closed() {
        let failed = || Panel { failed: true, ..Panel::default() };
        assert_eq!(Panel::default().unread(false, true), Unread::No);
        // The reader is gone: the window opens, stays, and is closed.
        let mut panel = failed();
        let seen = [(false, true), (true, true), (true, true), (false, true), (false, true)].map(|(open, alone)| panel.unread(open, alone));
        assert_eq!(seen, [Unread::Show, Unread::Yes, Unread::Yes, Unread::No, Unread::No]);
        // A window that does not open holds nothing.
        let mut panel = failed();
        assert_eq!([panel.unread(false, true), panel.unread(false, true)], [Unread::Show, Unread::No]);
        // Read while the reader was there: not shown again after it.
        let mut panel = failed();
        let seen = [(false, false), (true, false), (false, false), (false, true)].map(|(open, alone)| panel.unread(open, alone));
        assert_eq!(seen, [Unread::Yes, Unread::Yes, Unread::No, Unread::No]);
        // Not read yet when the reader ends.
        let mut panel = failed();
        assert_eq!([panel.unread(false, false), panel.unread(false, true)], [Unread::Yes, Unread::Show]);
    }

    #[test]
    fn an_exports_ai_takes_saved_parts_without_the_gpu_and_waits_for_the_reader() {
        use export::tests::rigged;
        let dir = folder("ai-run");
        let params = params(&dir);
        let original = Arc::new(export::decode_page(&rigged::page()).unwrap().unwrap());
        let mut colored = (*original).clone();
        colored.rgb.chunks_exact_mut(3).for_each(|p| p[2] /= 2);
        let drawn = Arc::new(colored);
        let cue = rigged::cue();
        // The part the reader made before, for the face square of this page.
        let bgra: Vec<u8> = drawn.rgb.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let drafts = crate::window::ai_drafts_from(&bgra, 120, 180, std::slice::from_ref(&cue), &[false], AiMake::LocalFaces, 0, dir.clone(), None, Vec::new());
        let drafts: Vec<_> = drafts.iter().filter_map(|d| match d {
            crate::ai_loop::Drafting::Part(d) => Some(d),
            crate::ai_loop::Drafting::Count(..) => None,
        }).collect();
        assert_eq!(drafts.len(), 1);
        crate::ai_loop::save_part(&dir, &drafts[0], AiMake::LocalFaces, [30, 220, 30]);
        let choice = AiChoice { model: crate::ai_loop::Model::AniSora, exe: dir.join("no-tool.exe"), make: AiMake::LocalFaces, gentle: false, fast17: false, expression: 0, prompt: None, redo: false, saved: None, pages: None };
        let gpu = AiGpu::default();
        let told = std::cell::RefCell::new(Vec::new());
        let report = |done, planned| told.borrow_mut().push((done, planned));
        let ai = AiRun::new(&params, &choice, &gpu, &report);
        let shown = Shown { name: "1.png", original: &original, drawn: &drawn, color_picture: false };
        let (stop, gate) = (AtomicBool::new(false), AtomicBool::new(true));
        let made = ai.parts(&shown, std::slice::from_ref(&cue), &stop, &gate).unwrap();
        assert_eq!((made.parts.len(), made.planned), (1, 1));
        // BGRA, the saved green (a little changed by its storage and the finishing).
        let middle = &made.parts[0].frames[0][(made.parts[0].rect.2 * made.parts[0].rect.3 / 2 + made.parts[0].rect.2 / 2) * 4..][..3];
        assert!(middle[1] > middle[0].saturating_add(60), "{middle:?}");
        assert_eq!(*told.borrow(), [(0, 1), (1, 1)]);
        assert!(!gpu.want.load(Ordering::Acquire) && !gpu.busy.load(Ordering::Acquire));
        // Reading comes first: nothing is drafted while the reader is busy.
        let gate = AtomicBool::new(false);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopper = Arc::clone(&stop);
        let later = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            stopper.store(true, Ordering::Release);
        });
        assert!(matches!(ai.parts(&shown, std::slice::from_ref(&cue), &stop, &gate), Err(Fault::Stopped)));
        later.join().unwrap();
        // A page without a scene to move has no AI parts, and none are asked for.
        assert_eq!(ai.parts(&shown, &export::tests::cues(), &stop, &gate).unwrap().planned, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_motion_follows_the_reader_until_one_is_chosen() {
        let dir = folder("motion-choice");
        let store = Store::open(&dir.join("settings.sqlite3")).unwrap();
        let mut panel = Panel::default();
        for (shown, make) in [(1, None), (2, Some(AiMake::LocalFaces)), (3, Some(AiMake::LocalBody)), (6, Some(AiMake::ComfyHq))] {
            panel.load(&store, "", shown, AiMake::LocalBody);
            assert_eq!((panel.view(None).motion, panel.wants_ai(), panel.make()), (shown, make.is_some(), make));
        }
        for motion in 0..MOTIONS {
            panel.choose(&store, "export_motion", motion).unwrap();
            let mut again = Panel::default();
            again.load(&store, "", 3, AiMake::LocalBody);
            assert_eq!((panel.view(None).motion, again.view(None).motion), (motion, motion));
        }
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_kept_motion_is_at_the_higher_quality_with_the_readers_ai_off_too() {
        let dir = folder("motion-hq");
        let store = Store::open(&dir.join("settings.sqlite3")).unwrap();
        store.save_setting("export_motion", "3").unwrap();
        for shown in [0, 1, 6] {
            let mut panel = Panel::default();
            panel.load_with(&store, "", shown, AiMake::ComfyHq, true);
            assert_eq!(panel.make(), Some(AiMake::ComfyHq), "{shown}");
        }
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_motion_kept_before_the_one_choice_means_what_it_did() {
        let with = |make| Some(motion_with(make));
        for hq in [false, true] {
            assert_eq!([0, 1].map(|code| motion_of(code, hq, hq)), [Some(0), Some(1)]);
            assert_eq!([2, 3].map(|code| motion_of(code, false, hq)), [with(AiMake::LocalFaces), with(AiMake::LocalBody)]);
        }
        assert_eq!([2, 3].map(|code| motion_of(code, true, false)), [with(AiMake::ComfyFaces), with(AiMake::ComfyBody)]);
        assert_eq!([2, 3].map(|code| motion_of(code, true, true)), [with(AiMake::ComfyFaces), with(AiMake::ComfyHq)]);
        assert_eq!(motion_of(9, true, true), with(AiMake::ComfyAct));
        assert_eq!(motion_of(10, true, true), None);
    }

    #[test]
    fn a_page_goes_out_with_the_motion_chosen_for_it() {
        let dir = folder("page-choice");
        let params = params(&dir);
        let choice = AiChoice { model: crate::ai_loop::Model::AniSora, exe: dir.join("no-tool.exe"), make: AiMake::LocalFaces, gentle: false, fast17: false, expression: 5, prompt: None, redo: false, saved: None, pages: Some(9) };
        let (gpu, report) = (AiGpu::default(), |_, _| {});
        let store = Store::open(&params.db).unwrap();
        let page = params.source.join("a/1.png");
        // Named as NeeView names it: other slashes, other case.
        let named = page.to_string_lossy().replace('/', "\\").to_uppercase();
        store.save_setting(&page_choice_key(9, &named), "60,20;2;-;000000000000002a").unwrap();
        let ai = AiRun::new(&params, &choice, &gpu, &report);
        let (own, blend) = ai.page_choice(&page);
        assert_eq!((own.make.faces(), own.expression, own.saved, blend), (false, 20, Some(42), Some(60)));
        let (other, blend) = ai.page_choice(&params.source.join("a/2.png"));
        assert_eq!((other.make.faces(), other.expression, other.saved, blend), (true, 5, None, None));
        // Kept with a motion made another way than its old number says now (the place was
        // changed after it was saved): what it was made as counts.
        for (name, made) in [("ai-loop-comfy-face-3", AiMake::ComfyFaces), ("ai-loop-comfy-hq-noface-3", AiMake::ComfyHq), ("ai-loop-anisora-face-2", AiMake::LocalFaces)] {
            let kept = dir.join("ai-cache").join(format!("{name}-page-000000000000002a"));
            std::fs::create_dir_all(&kept).unwrap();
            assert_eq!(ai.page_choice(&page).0.make, made, "{name}");
            std::fs::remove_dir_all(&kept).unwrap();
        }
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_ai_choices_are_part_of_what_a_finished_page_depends_on() {
        let dir = folder("ai-recipe");
        let mut params = params(&dir);
        params.motion = true;
        params.analysis = "lite-000".into();
        let light = recipe(&params).unwrap();
        params.ai = Some(AiChoice { model: crate::ai_loop::Model::AniSora, exe: dir.join("tool.exe"), make: AiMake::LocalFaces, gentle: false, fast17: false, expression: 0, prompt: None, redo: false, saved: None, pages: None });
        let with_ai = recipe(&params).unwrap();
        assert_ne!(with_ai, light);
        // The GPU load changes how long a part takes, not the part.
        params.ai.as_mut().unwrap().gentle = true;
        assert_eq!(recipe(&params).unwrap(), with_ai);
        // A stopped export goes on while its parts come from the place set before.
        assert!(with_ai.contains(" ai-anisora-f1") && !with_ai.contains(" pc"));
        let changes: [fn(&mut Params); 5] = [|p| p.ai.as_mut().unwrap().make = AiMake::LocalBody, |p| p.ai.as_mut().unwrap().make = AiMake::ComfyBody, |p| p.ai.as_mut().unwrap().make = AiMake::ComfyHq, |p| p.ai.as_mut().unwrap().expression = 40, |p| p.tuning.ai_blend = 50];
        for change in changes {
            let before = recipe(&params).unwrap();
            change(&mut params);
            assert_ne!(recipe(&params).unwrap(), before);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn colors_follow_the_readers_saved_ones_and_nothing_saved_changes() {
        let dir = folder("colors");
        let params = params(&dir);
        book(&params.source, &[("p1.png", &mono(120, 180, 1)), ("p2.png", &mono(120, 180, 2)), ("p3.png", &color(120, 180))]);
        let go = AtomicBool::new(false);
        let export = |fake: &mut Fake| run(&params, &mut opened(&params, &go).unwrap(), fake, None, &go, &mut |_| {}).unwrap();
        // Nothing saved: the book's own color page gives the colors and the reference, once.
        let mut fake = Fake::default();
        let first = export(&mut fake);
        assert_eq!((first.counts.colored, first.counts.kept, fake.references), (2, 1, 1));
        assert_eq!(fake.painted, vec![Some(b"from the book".to_vec()); 2]);
        let key = format!("book:{}", params.source.display());
        let store = Store::open(&params.db).unwrap();
        assert!(store.setting(&format!("cover-palette:{key}")).unwrap().is_none());
        assert!(store.reference_key(&key).unwrap().is_none());
        // The page the reader chose, with its reference, comes before the book's pages.
        let pink = Palette::learn(&export::decode_page(&color(90, 90)).unwrap().unwrap()).unwrap();
        store.save_setting(&crate::jobs::picked_palette(&key), &format!("chosen\n{}", pink.to_text())).unwrap();
        store.put_reference(&crate::jobs::picked_reference(&key), &format!("{MODEL_ID}:picked:x"), b"chosen").unwrap();
        let mut fake = Fake::default();
        let second = export(&mut fake);
        assert_eq!(fake.references, 0);
        assert_eq!(fake.painted, vec![Some(b"chosen".to_vec()); 2]);
        assert_ne!(second.path, first.path);
        assert_eq!(members(&second.path).len(), 3);
        assert_eq!(store.reference(&crate::jobs::picked_reference(&key)).unwrap().unwrap(), b"chosen");
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Marks every file of a zip as encrypted.
    fn lock_with_password(zip: &Path) {
        let mut bytes = std::fs::read(zip).unwrap();
        for (mark, flags) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
            let at: Vec<usize> = bytes.windows(4).enumerate().filter(|(_, w)| w == mark).map(|(i, _)| i).collect();
            assert!(!at.is_empty());
            at.into_iter().for_each(|i| bytes[i + flags] |= 1);
        }
        std::fs::write(zip, bytes).unwrap();
    }

    #[test]
    fn a_folder_of_books_goes_out_book_by_book() {
        let dir = folder("shelf");
        let (shelf, to) = (dir.join("shelf"), dir.join("to"));
        std::fs::create_dir_all(shelf.join("vol 10")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        for name in ["vol 2.zip", "vol 1.cbz", "vol 1 (color).zip"] {
            book(&shelf.join(name), &[("1.png", &mono(120, 180, 1))]);
        }
        std::fs::write(shelf.join("vol 3.zip"), b"not a book").unwrap();
        std::fs::write(shelf.join("vol 10/1.png"), mono(120, 180, 2)).unwrap();
        let go = AtomicBool::new(false);
        let log = dir.join("test.log");
        let export = |to: Option<&Path>, stop_at: usize| {
            let told = std::cell::RefCell::new(Vec::new());
            let tell = |event| if let Event::Book(at, of, name) = event {
                assert_eq!(of, 4);
                told.borrow_mut().push((at, name));
            };
            let mut n = 0;
            go.store(false, Ordering::Release);
            let done = each_book(&shelf, to, Output::Cbz, &go, &log, &tell, &mut |book| {
                n += 1;
                go.store(n == stop_at, Ordering::Release);
                let params = Params { source: book.to_owned(), output: Output::Cbz, to: to.map(Path::to_owned), ..params(&dir) };
                run(&params, &mut opened(&params, &go)?, &mut Fake::default(), None, &go, &mut |_| {})
            });
            (done, told.into_inner().into_iter().map(|(at, name)| format!("{at} {name}")).collect::<Vec<_>>())
        };
        // Stopped in the second book; the next time the first one is not made again.
        let (done, told) = export(Some(&to), 2);
        assert!(matches!(done, Err(Fault::Stopped)) && told == ["1 vol 1.cbz", "2 vol 2.zip"], "{told:?}");
        let (done, told) = export(Some(&to), 0);
        let done = done.unwrap();
        assert_eq!(told, ["2 vol 2.zip", "3 vol 3.zip", "4 vol 10"]);
        assert_eq!((done.shelf, &done.path), (Some(Shelf { made: 2, there: 1, failed: 1 }), &to.join("vol 10.cbz")));
        assert_eq!(members(&to.join("vol 2.cbz")).len(), 1);
        // Beside the books the results have names of their own, and are no books.
        assert_eq!(export(None, 0).0.unwrap().shelf, Some(Shelf { made: 3, there: 0, failed: 1 }));
        assert!(shelf.join("vol 10 (color).cbz").is_file());
        assert_eq!(export(None, 0).0.unwrap().shelf, Some(Shelf { made: 0, there: 3, failed: 1 }));
        // Books whose pages need a password open all right, and are left out like unreadable ones.
        for name in ["vol 4.zip", "vol 5.zip"] {
            book(&shelf.join(name), &[("1.png", &mono(120, 180, 1))]);
            lock_with_password(&shelf.join(name));
            assert!(Source::open(&shelf.join(name)).is_ok());
        }
        book(&shelf.join("vol 6.zip"), &[("1.png", &mono(120, 180, 1))]);
        let done = each_book(&shelf, Some(&to), Output::Cbz, &go, &log, &|_| {}, &mut |book| {
            let params = Params { source: book.to_owned(), output: Output::Cbz, to: Some(to.clone()), ..params(&dir) };
            run(&params, &mut opened(&params, &go)?, &mut Fake::default(), None, &go, &mut |_| {})
        });
        assert_eq!(done.unwrap().shelf, Some(Shelf { made: 1, there: 3, failed: 3 }));
        assert!(to.join("vol 6.cbz").is_file());
        // After a GPU error no other book is begun.
        let mut begun = 0;
        let hung = each_book(&shelf, Some(&dir), Output::Book, &go, &log, &|_| {}, &mut |_| {
            begun += 1;
            Err(Fault::Ai("the GPU hung".into()))
        });
        assert!(matches!(hung, Err(Fault::Ai(e)) if e == "the GPU hung"));
        assert_eq!(begun, 1);
        // Trouble that is not one book's ends it.
        let broken = each_book(&shelf, Some(&dir), Output::Book, &AtomicBool::new(false), &log, &|_| {}, &mut |_| Err(Fault::Fatal("the disk is full".into())));
        assert!(matches!(broken, Err(Fault::Fatal(e)) if e == "the disk is full"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_readers_color_strength_is_kept() {
        let dir = folder("strength");
        let mut params = params(&dir);
        params.model = Model::Int8;
        book(&params.source, &[("p1.png", &mono(120, 180, 1))]);
        let go = AtomicBool::new(false);
        let mut blue = |strength| {
            params.strength = strength;
            let done = run(&params, &mut opened(&params, &go).unwrap(), &mut Fake::default(), None, &go, &mut |_| {}).unwrap();
            let page = export::decode_page(&members(&done.path)[0].1).unwrap().unwrap();
            // The paper, away from the lines.
            page.rgb[(15 * 120 + 15) * 3 + 2]
        };
        let (full, half) = (blue(100), blue(45));
        assert!(half > full.saturating_add(40), "{full} {half}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reading_that_cannot_start_ends_with_its_reason_and_a_stop_is_heard() {
        let dir = folder("analysis");
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // No analysis models beside this folder: the worker cannot start them.
        let worker = crate::qwen::Worker::new(&data).unwrap();
        let (stop, gate) = (AtomicBool::new(false), AtomicBool::new(true));
        let analyzer = worker.analyzer();
        let mut reading = Reading { analyzer: &analyzer, lite: true, device: String::new(), stop: &stop, gate: &gate, ai: None, view: Some((300, 200)), pages: BookPages::new(&dir), store: None, log: None };
        let page = Arc::new(export::decode_page(&mono(120, 180, 1)).unwrap().unwrap());
        assert!(matches!(reading.cues("1.png", Arc::clone(&page)), Err(Fault::Fatal(_))));
        // Reading comes first: a closed gate holds the export, and a stop ends the wait.
        gate.store(false, Ordering::Release);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                stop.store(true, Ordering::Release);
            });
            assert!(matches!(reading.cues("1.png", page), Err(Fault::Stopped)));
        });
        drop(reading);
        // Nothing of the reader's saved motion is made.
        assert!(!data.join("ComiColorMate.sqlite3").exists());
        drop(worker);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
