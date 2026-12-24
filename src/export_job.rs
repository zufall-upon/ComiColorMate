//! The book export on the settings window: its choices, the thread that runs
//! `export::run` (or `run_pages` for the pages on screen), coloring through the
//! worker and motion through the reader's analysis. Saved colors are only read;
//! colors an export has to work out itself stay in its work folder.

use crate::export::{self, Analyze, Colorize, Counts, Fault, Output, Pages, Source, Summary};
use crate::i18n::{tr, trf};
use crate::jobs::{ExportError, ExportReply, ExportRequest, ExportWork, Exporter};
use crate::qwen::{Analyzer, SoloError};
use crate::{engine::Model, engine::MODEL_ID, layout, palette::Palette, panel_motion::Cue, scene, store::Store, window::Frame};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

pub struct Params {
    pub source: PathBuf,
    pub output: Output,
    /// The pages on screen to export alone (NeeView's page paths); empty: the whole book.
    pub pages: Vec<String>,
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
    pub db: PathBuf,
    pub log: PathBuf,
    /// Holds the work folders of unfinished exports.
    pub work: PathBuf,
}

enum Event {
    Counts(Counts),
    Done(Result<Summary, Fault>),
}

/// The running export. Dropping it stops it.
struct Task {
    events: mpsc::Receiver<Event>,
    stop: Arc<AtomicBool>,
    /// Set by the app while the GPU is free for an export.
    gate: Arc<AtomicBool>,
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

fn start(params: Params, exporter: Exporter, analyzer: Analyzer) -> Result<Task, String> {
    let (tx, events) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(AtomicBool::new(false));
    let (stopped, open) = (Arc::clone(&stop), Arc::clone(&gate));
    let thread = std::thread::Builder::new()
        .name("book-export".into())
        .spawn(move || {
            let gpu = Gpu { params: &params, exporter, stop: &stopped, gate: &open };
            let motion: Option<Box<dyn Analyze + '_>> = params.motion.then(|| {
                let reading = Reading { analyzer, lite: params.lite, device: params.device.clone(), stop: &stopped, gate: &open };
                Box::new(reading) as Box<dyn Analyze + '_>
            });
            let done = run(&params, gpu, motion, &stopped, &mut |counts| {
                let _ = tx.send(Event::Counts(counts));
            });
            let _ = tx.send(Event::Done(done));
        })
        .map_err(|e| e.to_string())?;
    Ok(Task { events, stop, gate, thread: Some(thread) })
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
    analyzer: Analyzer,
    lite: bool,
    device: String,
    stop: &'a AtomicBool,
    gate: &'a AtomicBool,
}

impl Analyze for Reading<'_> {
    fn cues(&mut self, page: Arc<Frame>) -> Result<Vec<Cue>, Fault> {
        let stopped = || self.stop.load(Ordering::Acquire);
        loop {
            wait_turn(self.stop, self.gate)?;
            let answer = self.analyzer.submit(Arc::clone(&page), self.lite, &self.device);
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
    // A rar or 7z book (only single pages of it are exported) is not searched.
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
    // The analysis choices decide animated pages only.
    let motion = if params.motion { params.analysis.as_str() } else { "still" };
    Ok(format!(
        "pages-2 {model} s{} q{} l{} {motion}\n{}",
        params.strength,
        params.quality,
        params.limit,
        picked.unwrap_or_default()
    ))
}

fn run<P: Paint>(
    params: &Params,
    paint: P,
    motion: Option<Box<dyn Analyze + '_>>,
    stop: &AtomicBool,
    told: &mut dyn FnMut(Counts),
) -> Result<Summary, Fault> {
    let mut work = export::work_folder(&params.work, &params.source);
    let single = !params.pages.is_empty();
    if single {
        // The pages on screen are few: worked out anew each time, apart from the
        // book's unfinished export.
        work.set_extension("pages");
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).map_err(|e| Fault::Fatal(e.to_string()))?;
    }
    let colorize = BookColors { params, paint, stop, work: work.clone(), colors: None };
    let mut render = Pages { colorize, quality: params.quality, limit: params.limit, motion, stop, unanalyzed: 0 };
    if single {
        let done = export::run_pages(&params.source, &params.pages, &mut render, stop, told);
        let _ = std::fs::remove_dir_all(&work);
        return done;
    }
    let mut source = Source::open(&params.source).map_err(Fault::Fatal)?;
    let recipe = recipe(params).map_err(Fault::Fatal)?;
    export::run(&mut source, params.output, &work, &recipe, &mut render, stop, told)
}

/// The counts for the log.
fn counted(c: &Counts) -> String {
    format!(
        "{}/{} 着色{} 動き{} そのまま{} 失敗{} 上限超え{} 上限で静止画{} 解析できず静止画{}",
        c.done, c.total, c.colored, c.moving, c.kept, c.failed, c.over_limit, c.held_still, c.unanalyzed
    )
}

/// What the window says about a finished export.
fn finished_text(name: &str, c: &Counts) -> String {
    let mut text = trf("完了: {}\n全{}ページ: 着色{}・そのまま{}・失敗{}", &[&name, &c.total, &c.colored, &c.kept, &c.failed]);
    for (count, label) in [
        (c.moving, "・動くページ{}"),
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

/// The export's part of the settings window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub source: String,
    /// 0 one .cbz, 1 a folder of page files.
    pub output: usize,
    pub quality: usize,
    pub limit: usize,
    /// 0 none, 1 the light motion.
    pub motion: usize,
    pub running: bool,
    /// Per mille.
    pub progress: u16,
    pub status: String,
    /// There is a finished result to show in Explorer.
    pub finished: bool,
}

/// The choices (kept in the settings) and the export running.
#[derive(Default)]
pub struct Panel {
    loaded: bool,
    source: String,
    output: usize,
    quality: usize,
    limit: usize,
    motion: usize,
    /// The export running or last run is of the pages on screen only.
    single: bool,
    task: Option<Task>,
    stopping: bool,
    counts: Counts,
    message: String,
    result: Option<PathBuf>,
}

impl Panel {
    /// The choices as last used; with no book chosen yet, the one being read.
    pub fn load(&mut self, store: &Store, reading: &str) {
        let number = |key: &str, default: usize, count: usize| {
            store.setting(key).ok().flatten().and_then(|v| v.parse().ok()).filter(|&v| v < count).unwrap_or(default)
        };
        if !self.loaded {
            self.loaded = true;
            self.source = store.setting("export_source").ok().flatten().unwrap_or_default();
            self.output = number("export_output", 0, 2);
            self.quality = number("export_quality", 0, export::QUALITIES.len());
            self.limit = number("export_limit", 0, export::LIMITS.len());
            self.motion = number("export_motion", 0, 2);
        }
        if self.source.is_empty() {
            if let Some(path) = reading.strip_prefix("book:").map(Path::new) {
                let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
                if path.is_dir() || (path.is_file() && (extension == "zip" || extension == "cbz")) {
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
        self.source = source;
        self.message.clear();
        self.result = None;
        self.counts = Counts::default();
        Ok(())
    }

    pub fn choose(&mut self, store: &Store, key: &str, value: usize) -> Result<(), String> {
        if self.task.is_some() {
            return Ok(());
        }
        let (field, count) = match key {
            "export_output" => (&mut self.output, 2),
            "export_quality" => (&mut self.quality, export::QUALITIES.len()),
            "export_motion" => (&mut self.motion, 2),
            _ => (&mut self.limit, export::LIMITS.len()),
        };
        *field = value.min(count - 1);
        store.save_setting(key, &field.to_string())
    }

    pub fn running(&self) -> bool {
        self.task.is_some()
    }

    /// The parameters' choices are filled in; the app adds what it knows. With
    /// `pages` in the parameters only those pages of their book are exported.
    pub fn begin(&mut self, store: &Store, mut params: Params, exporter: Exporter, analyzer: Analyzer) {
        let single = !params.pages.is_empty();
        if self.task.is_some() || (!single && self.source.is_empty()) {
            return;
        }
        if !single {
            // The suggested book is remembered once it is used.
            let _ = store.save_setting("export_source", &self.source);
            params.source = PathBuf::from(&self.source);
        }
        params.output = if self.output == 1 { Output::Files } else { Output::Book };
        params.motion = self.motion == 1;
        params.quality = export::QUALITIES[self.quality];
        params.limit = export::LIMITS[self.limit];
        self.single = single;
        self.counts = Counts::default();
        self.result = None;
        self.stopping = false;
        crate::record(&params.log, &format!("書き出し: 開始 画質{} 上限{} 動き{} 表示中のページ{}", params.quality, params.limit, params.motion, params.pages.len()));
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

    /// Says why the pages on screen cannot be exported.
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
        loop {
            let done = match task.events.try_recv() {
                Ok(Event::Counts(counts)) => {
                    self.counts = counts;
                    continue;
                }
                Ok(Event::Done(done)) => done,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(Fault::Fatal("the export ended unexpectedly".into())),
            };
            let (total, made) = (self.counts.total, self.counts.done);
            match done {
                Ok(summary) => {
                    let name = summary.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.message = finished_text(&name, &summary.counts);
                    crate::record(log, &format!("書き出し: 完了 {}", counted(&summary.counts)));
                    self.result = Some(summary.path);
                }
                Err(Fault::Stopped) => {
                    self.message = if self.single {
                        trf("中止しました（{}/{}ページ済み）。", &[&made, &total])
                    } else {
                        trf("中止しました（{}/{}ページ済み）。もう一度「書き出す」を押すと続きから作ります。", &[&made, &total])
                    };
                    crate::record(log, &format!("書き出し: 中止 {}", counted(&self.counts)));
                }
                Err(Fault::Page(e) | Fault::Colorizer(e) | Fault::Fatal(e)) => {
                    self.message = trf("書き出せませんでした: {}", &[&crate::i18n::tr_str(&e)]);
                    crate::record(log, &format!("書き出し: エラー {made}/{total} {e}"));
                }
            }
            break;
        }
        self.task = None;
        self.stopping = false;
    }

    pub fn result(&self) -> Option<&Path> {
        self.result.as_deref()
    }

    /// `waiting`: why no page can be colored right now.
    pub fn view(&self, waiting: Option<&str>) -> View {
        let Counts { total, done, .. } = self.counts;
        let status = match &self.task {
            Some(_) if self.stopping => tr("中止しています…").to_owned(),
            Some(_) => {
                let mut text = trf("書き出し中: {}/{}ページ", &[&done, &total]);
                if let Some(why) = waiting {
                    text.push('\n');
                    text.push_str(why);
                }
                text
            }
            None => self.message.clone(),
        };
        View {
            source: self.source.clone(),
            output: self.output,
            quality: self.quality,
            limit: self.limit,
            motion: self.motion,
            running: self.task.is_some(),
            progress: match (self.result.is_some(), total) {
                (true, _) => 1000,
                (false, 0) => 0,
                (false, total) => (done * 1000 / total) as u16,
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
            pages: Vec::new(),
            motion: false,
            lite: true,
            analysis: String::new(),
            quality: 90,
            limit: 0,
            model: Model::ColorUnet,
            device: String::new(),
            sana: Default::default(),
            strength: 100,
            db: dir.join("test.sqlite3"),
            log: dir.join("test.log"),
            work: dir.join("work"),
        }
    }

    #[test]
    fn colors_follow_the_readers_saved_ones_and_nothing_saved_changes() {
        let dir = folder("colors");
        let params = params(&dir);
        book(&params.source, &[("p1.png", &mono(120, 180, 1)), ("p2.png", &mono(120, 180, 2)), ("p3.png", &color(120, 180))]);
        let go = AtomicBool::new(false);
        let export = |fake: &mut Fake| run(&params, fake, None, &go, &mut |_| {}).unwrap();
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

    #[test]
    fn the_readers_color_strength_is_kept() {
        let dir = folder("strength");
        let mut params = params(&dir);
        params.model = Model::Int8;
        book(&params.source, &[("p1.png", &mono(120, 180, 1))]);
        let go = AtomicBool::new(false);
        let mut blue = |strength| {
            params.strength = strength;
            let done = run(&params, &mut Fake::default(), None, &go, &mut |_| {}).unwrap();
            let page = export::decode_page(&members(&done.path)[0].1).unwrap().unwrap();
            // The paper, away from the lines.
            page.rgb[(15 * 120 + 15) * 3 + 2]
        };
        let (full, half) = (blue(100), blue(45));
        assert!(half > full.saturating_add(40), "{full} {half}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pages_on_screen_take_the_books_colors_and_leave_the_books_export_alone() {
        let dir = folder("on-screen");
        let mut params = params(&dir);
        book(&params.source, &[("p1.png", &mono(120, 180, 1)), ("p2.png", &mono(120, 180, 2)), ("p3.png", &color(120, 180))]);
        let unfinished = export::work_folder(&params.work, &params.source);
        std::fs::create_dir_all(&unfinished).unwrap();
        std::fs::write(unfinished.join("done.tsv"), "kept").unwrap();
        params.pages = vec![format!("{}\\p2.png", params.source.display())];
        let go = AtomicBool::new(false);
        let mut fake = Fake::default();
        let done = run(&params, &mut fake, None, &go, &mut |_| {}).unwrap();
        assert_eq!(fake.painted, vec![Some(b"from the book".to_vec())]);
        assert_eq!(done.path, dir.join("sample (color pages)"));
        assert!(export::decode_page(&std::fs::read(done.path.join("p2.webp")).unwrap()).unwrap().is_some());
        assert_eq!(std::fs::read_to_string(unfinished.join("done.tsv")).unwrap(), "kept");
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
        let mut reading = Reading { analyzer: worker.analyzer(), lite: true, device: String::new(), stop: &stop, gate: &gate };
        let page = Arc::new(export::decode_page(&mono(120, 180, 1)).unwrap().unwrap());
        assert!(matches!(reading.cues(Arc::clone(&page)), Err(Fault::Fatal(_))));
        // Reading comes first: a closed gate holds the export, and a stop ends the wait.
        gate.store(false, Ordering::Release);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                stop.store(true, Ordering::Release);
            });
            assert!(matches!(reading.cues(page), Err(Fault::Stopped)));
        });
        drop(reading);
        // Nothing of the reader's saved motion is made.
        assert!(!data.join("ComiColorMate.sqlite3").exists());
        drop(worker);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
