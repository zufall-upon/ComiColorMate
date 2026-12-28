use crate::{
    engine::{Engine, Model, MODEL_ID},
    layout::{self},
    scene,
    store::Store,
    window::Frame,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;

pub struct Job {
    pub model: Model,
    pub motion_enabled: bool,
    pub sana: crate::engine::sana::Options,
    pub device: String,
    pub generation: u64,
    pub book: String,
    pub frame: Arc<Frame>,
    /// Pixel hash of the original crop, already computed by the reader.
    pub exact: String,
    pub scene: scene::Scene,
    /// NeeView's page files on screen and the next ones (see crate::prefetch).
    pub view: Vec<String>,
    pub upcoming: Vec<String>,
    /// The reader found this page's colors in memory and started it while the
    /// motion worker is still busy: no GPU work may run for it (not even the
    /// once-per-book cover probe), since the two side by side once preceded a PC reset.
    pub memory_only: bool,
}
impl Job {
    fn retains_reference(&self) -> bool {
        self.scene.reference_eligible && self.model == Model::ColorUnet && !self.book.starts_with("web:")
    }
}
/// A page file to color ahead while the worker is idle.
pub struct Prefetch {
    pub model: Model,
    pub device: String,
    pub book: String,
    pub page: String,
}
const PREPARED_PAGES: usize = crate::prefetch::MAX_NEXT;
/// Pages colored ahead by "model\npage"; None: a color page, shown as it is.
type PreparedPages = Arc<Mutex<VecDeque<(String, Option<Arc<crate::prefetch::Prepared>>)>>>;
pub struct Finished {
    pub status: String,
    pub generation: u64,
    pub image: Result<Option<Frame>, String>,
    pub original: Option<Arc<Frame>>,
    /// The page the image was made from.
    pub page: Arc<Frame>,
}
pub enum WorkerEvent {
    Reference { generation: u64, active: bool },
    Finished(Finished),
}
struct Queue {
    pending: VecDeque<Job>,
    clear: Option<CacheRequest>,
    /// Runs only when no page on screen is waiting.
    prefetch: VecDeque<Prefetch>,
    /// Books whose colors the reader chose from a page (Some) or gave back (None).
    picks: VecDeque<(String, Option<Arc<Frame>>)>,
    /// Drop the model from the GPU (for the AniSora AI loop); answered when done.
    release: Option<mpsc::Sender<()>>,
    /// One step of a book export; runs only when nothing else is waiting.
    export: Option<ExportRequest>,
    closed: bool,
}
impl Queue {
    fn export_turn(&self) -> bool {
        self.pending.is_empty() && self.prefetch.is_empty() && self.picks.is_empty() && self.clear.is_none() && self.release.is_none()
    }
}
pub enum ExportWork {
    /// ColorUNet's reference from a color page of the exported book.
    Reference(Arc<Frame>),
    /// A page colored as on screen (spread halves and all), without the cover color match.
    Paint {
        page: Arc<Frame>,
        info: scene::Scene,
        reference: Option<Arc<Vec<u8>>>,
    },
}
pub enum ExportReply {
    Reference(Vec<u8>),
    Painted(Frame),
}
pub enum ExportError {
    /// The GPU is wanted elsewhere: ask again later.
    Interrupted,
    /// The model does not load: no page can be colored.
    Load(String),
    Page(String),
}
pub struct ExportRequest {
    pub model: Model,
    pub device: String,
    pub sana: crate::engine::sana::Options,
    pub work: ExportWork,
    pub reply: mpsc::Sender<Result<ExportReply, ExportError>>,
}
/// The export thread's way into the coloring worker, one request at a time.
#[derive(Clone)]
pub struct Exporter {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}
impl Exporter {
    pub fn submit(&self, request: ExportRequest) {
        let (lock, signal) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if !q.closed {
            q.export = Some(request);
            signal.notify_one();
        }
    }
    /// Takes back a request the worker has not started.
    pub fn withdraw(&self) {
        self.queue.0.lock().unwrap().export = None;
    }
}
/// The setting that holds the colors read from a page the reader chose, in the
/// same form as "cover-palette:{book}". It has a name of its own, so giving the
/// choice back shows the cover's (or first color page's) colors again.
pub fn picked_palette(book: &str) -> String {
    format!("picked-palette:{book}")
}
/// The name of the ColorUNet reference made from the chosen page.
pub fn picked_reference(book: &str) -> String {
    format!("picked:{book}")
}
fn picked_key(page: &Frame) -> String {
    format!("{MODEL_ID}:picked:{}", scene::pixel_key(page.width, page.height, &page.rgb))
}
pub type CacheResponse = Result<Option<String>, String>;
struct CacheRequest {
    book: Option<String>,
    done: mpsc::Sender<CacheResponse>,
}

/// Use the same original-page decision in the scheduler and the worker.
/// ColorUNet still needs to learn an eligible cover, even on color pages.
pub fn needs_color(model: Model, book: &str, info: &scene::Scene, frame: &Frame) -> bool {
    let mixed = frame.width as f64 / frame.height as f64 >= 1.14 && info.left_color != info.right_color;
    !info.is_color || mixed || (model == Model::ColorUnet && !book.starts_with("web:") && info.reference_eligible)
}
/// Colored pages shown recently, kept decoded so turning back skips the SQLite
/// read and the JPEG decode. Shared so the reader can skip SETTLE for them.
const RECENT_BYTES: usize = 160 << 20;
#[derive(Default)]
struct Recent {
    items: VecDeque<(String, Arc<Vec<u8>>)>,
    bytes: usize,
}
impl Recent {
    fn key(model: &str, book: &str, page: &str) -> String {
        format!("{model}\n{book}\n{page}")
    }
    fn get(&mut self, key: &str) -> Option<Arc<Vec<u8>>> {
        let i = self.items.iter().position(|(k, _)| k == key)?;
        let item = self.items.remove(i)?;
        let data = Arc::clone(&item.1);
        self.items.push_back(item);
        Some(data)
    }
    fn put(&mut self, key: String, data: Vec<u8>) {
        if let Some(i) = self.items.iter().position(|(k, _)| *k == key) {
            if let Some((_, old)) = self.items.remove(i) {
                self.bytes -= old.len();
            }
        }
        if data.len() > RECENT_BYTES {
            return;
        }
        self.bytes += data.len();
        self.items.push_back((key, Arc::new(data)));
        while self.bytes > RECENT_BYTES {
            let Some((_, old)) = self.items.pop_front() else {
                break;
            };
            self.bytes -= old.len();
        }
    }
    fn has_prefix(&self, prefix: &str) -> bool {
        self.items.iter().any(|(k, _)| k.starts_with(prefix))
    }
    fn forget(&mut self, prefix: &str) {
        self.items.retain(|(k, _)| !k.starts_with(prefix));
        self.bytes = self.items.iter().map(|(_, d)| d.len()).sum();
    }
    fn clear_book(&mut self, book: Option<&str>) {
        self.items.retain(|(key, _)| {
            book.is_some_and(|target| key.split_once('\n').and_then(|(_, tail)| tail.rsplit_once('\n'))
                .is_some_and(|(owner, _)| owner != target))
        });
        self.bytes = self.items.iter().map(|(_, d)| d.len()).sum();
    }
}
pub struct Worker {
    generation: Arc<AtomicU64>,
    color_epoch: Arc<AtomicU64>,
    prefetch_epoch: Arc<AtomicU64>,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    running: Arc<AtomicBool>,
    /// The running inference colors a page ahead, not the page on screen.
    prefetching: Arc<AtomicBool>,
    /// The running inference is a book export's.
    exporting: Arc<AtomicBool>,
    recent: Arc<Mutex<Recent>>,
    /// Pages colored ahead (by model id and page path), shared with the processor.
    prepared: PreparedPages,
    pub completed: mpsc::Receiver<WorkerEvent>,
}

impl Worker {
    pub fn start(assets: PathBuf, db: PathBuf, log: PathBuf) -> Result<Self, String> {
        let queue = Arc::new((
            Mutex::new(Queue {
                pending: VecDeque::new(),
                clear: None,
                prefetch: VecDeque::new(),
                picks: VecDeque::new(),
                release: None,
                export: None,
                closed: false,
            }),
            Condvar::new(),
        ));
        let input = queue.clone();
        let generation = Arc::new(AtomicU64::new(0));
        let active = generation.clone();
        let color_epoch = Arc::new(AtomicU64::new(0));
        let current_epoch = Arc::clone(&color_epoch);
        let prefetch_epoch = Arc::new(AtomicU64::new(0));
        let current_prefetch = Arc::clone(&prefetch_epoch);
        let (tx, rx) = mpsc::channel();
        let (startup, ready) = mpsc::sync_channel(1);
        let recent = Arc::new(Mutex::new(Recent::default()));
        let shared = Arc::clone(&recent);
        let prepared = Arc::new(Mutex::new(VecDeque::new()));
        let colored = Arc::clone(&prepared);
        let running = Arc::new(AtomicBool::new(false));
        let state = Arc::clone(&running);
        let prefetching = Arc::new(AtomicBool::new(false));
        let ahead_flag = Arc::clone(&prefetching);
        let exporting = Arc::new(AtomicBool::new(false));
        let export_flag = Arc::clone(&exporting);
        thread::Builder::new()
            .name("manga-colorizer".into())
            .spawn(move || {
                let mut processor = match Processor::open(assets, db, log.clone(), shared, colored) {
                    Ok(p) => {
                        let _ = startup.send(Ok(()));
                        p
                    }
                    Err(e) => {
                        let _ = startup.send(Err(e));
                        return;
                    }
                };
                loop {
                    let (lock, signal) = &*input;
                    let mut q = lock.lock().unwrap();
                    while q.pending.is_empty() && q.prefetch.is_empty() && q.picks.is_empty() && q.clear.is_none() && q.release.is_none() && q.export.is_none() && !q.closed {
                        q = signal.wait(q).unwrap();
                    }
                    if let Some(done) = q.release.take() {
                        // The GPU goes to the AI loop: an export step waits for it.
                        if let Some(export) = q.export.take() {
                            let _ = export.reply.send(Err(ExportError::Interrupted));
                        }
                        state.store(true, Ordering::Release);
                        drop(q);
                        processor.engine = None;
                        state.store(false, Ordering::Release);
                        let _ = done.send(());
                        continue;
                    }
                    // This runs after the last deferred JPEG write. A page that
                    // finished just as the menu opened cannot repopulate the DB.
                    if let Some(clear) = q.clear.take() {
                        state.store(true, Ordering::Release);
                        drop(q);
                        let result = processor.clear_cache(clear.book.as_deref());
                        state.store(false, Ordering::Release);
                        let _ = clear.done.send(result);
                        continue;
                    }
                    if q.closed {
                        break;
                    }
                    if let Some((book, page)) = q.picks.pop_front() {
                        state.store(true, Ordering::Release);
                        drop(q);
                        processor.pick(&book, page);
                        state.store(false, Ordering::Release);
                        continue;
                    }
                    if q.export_turn() {
                        let Some(request) = q.export.take() else { continue };
                        export_flag.store(true, Ordering::Release);
                        state.store(true, Ordering::Release);
                        drop(q);
                        let screen_waiting = || {
                            let q = lock.lock().unwrap();
                            q.closed || !q.pending.is_empty() || q.release.is_some()
                        };
                        let result = if crate::gpu::lent_busy() {
                            Err(ExportError::Interrupted)
                        } else {
                            processor.export(&request, &|| !screen_waiting())
                        };
                        if let Some(reason) = processor.engine.as_ref().and_then(Engine::take_fallback) {
                            crate::record(&log, &format!("書き出し: DirectML → CPU: {reason}"));
                        }
                        state.store(false, Ordering::Release);
                        export_flag.store(false, Ordering::Release);
                        let _ = request.reply.send(result);
                        continue;
                    }
                    if q.pending.is_empty() {
                        let item = q.prefetch.pop_front().unwrap();
                        let epoch = current_epoch.load(Ordering::Acquire);
                        let ahead = current_prefetch.load(Ordering::Acquire);
                        ahead_flag.store(true, Ordering::Release);
                        state.store(true, Ordering::Release);
                        drop(q);
                        crate::gpu::wait_returned();
                        let color_active = || current_epoch.load(Ordering::Acquire) == epoch;
                        let wanted = || color_active() && current_prefetch.load(Ordering::Acquire) == ahead;
                        processor.prefetch(&item, &wanted, &color_active);
                        state.store(false, Ordering::Release);
                        ahead_flag.store(false, Ordering::Release);
                        continue;
                    }
                    let job = q.pending.pop_front().unwrap();
                    state.store(true, Ordering::Release);
                    let epoch = current_epoch.load(Ordering::Acquire);
                    drop(q);
                    crate::gpu::wait_returned();
                    let gen = job.generation;
                    let cancelled = || active.load(Ordering::Acquire) != gen;
                    let color_active = || current_epoch.load(Ordering::Acquire) == epoch;
                    let image = processor.process(&job, &cancelled, &color_active, &|active| {
                        let _ = tx.send(WorkerEvent::Reference {
                            generation: gen,
                            active,
                        });
                    });
                    if cancelled() || !color_active() || image
                        .as_ref()
                        .err()
                        .is_some_and(|e| e == crate::engine::sana::CANCELLED)
                    {
                        // A finished one-page inference is still useful on return,
                        // but an obsolete full-size image needn't enter the UI queue.
                        drop(image);
                        state.store(false, Ordering::Release);
                        processor.store_deferred();
                        continue;
                    }
                    if let Some(reason) = processor.engine.as_ref().and_then(Engine::take_fallback)
                    {
                        if reason.starts_with("GPU reset") {
                            crate::record(&log, &format!("着色: GPUがリセットされたのでGPUで作り直しました {reason}"));
                        } else {
                            crate::record(&log, &format!("DirectML → CPU: {reason}"));
                        }
                    }
                    if let Err(ref e) = image {
                        crate::record(&log, &format!("処理エラー: {e}"));
                    }
                    let page = job.frame;
                    let original = job.motion_enabled.then(|| Arc::clone(&page));
                    if tx
                        .send(WorkerEvent::Finished(Finished {
                            status: processor.status.clone(),
                            generation: gen,
                            image,
                            original,
                            page,
                        }))
                        .is_err()
                    {
                        break;
                    }
                    // No more inference for this job. Let motion start while
                    // this same thread encodes the JPEG and writes SQLite.
                    state.store(false, Ordering::Release);
                    processor.store_deferred();
                }
            })
            .map_err(|e| e.to_string())?;
        ready.recv().map_err(|e| e.to_string())??;
        Ok(Self {
            generation,
            color_epoch,
            prefetch_epoch,
            queue,
            recent,
            running,
            prefetching,
            exporting,
            prepared,
            completed: rx,
        })
    }
    pub fn exporter(&self) -> Exporter {
        Exporter { queue: Arc::clone(&self.queue) }
    }
    /// One page colored ahead by this model.
    pub fn colored_page(&self, model: Model, page: &str) -> Option<Arc<crate::prefetch::Prepared>> {
        let key = format!("{}\n{page}", model.id());
        self.prepared.lock().unwrap().iter().find(|(k, _)| *k == key).and_then(|(_, v)| v.clone())
    }
    /// The pages colored ahead by this model, in the given order (None among them: a
    /// color page, shown as it is); None if any is missing.
    pub fn colored_pages(&self, model: Model, pages: &[String]) -> Option<Vec<Option<Arc<crate::prefetch::Prepared>>>> {
        let all = self.prepared.lock().unwrap();
        pages
            .iter()
            .map(|p| {
                let key = format!("{}\n{p}", model.id());
                all.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
            })
            .collect()
    }
    /// No queued or in-flight inference. A CPU-only cache write may remain.
    pub fn idle(&self) -> bool {
        let q = self.queue.0.lock().unwrap();
        q.pending.is_empty() && q.prefetch.is_empty() && q.picks.is_empty() && q.clear.is_none() && q.release.is_none() && q.export.is_none() && !self.running.load(Ordering::Acquire)
    }
    /// Drops the coloring model from the GPU; the receiver gets () when it is gone.
    /// The next page loads it again.
    pub fn release_gpu(&self) -> mpsc::Receiver<()> {
        let (done, rx) = mpsc::channel();
        let (lock, signal) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if !q.closed {
            q.release = Some(done);
            signal.notify_one();
        }
        rx
    }
    /// (coloring the page on screen, coloring a page ahead).
    pub fn activity(&self) -> (bool, bool) {
        let pending = !self.queue.0.lock().unwrap().pending.is_empty();
        let running = self.running.load(Ordering::Acquire);
        let ahead = self.prefetching.load(Ordering::Acquire);
        // An export is not the reader's coloring: the meter leaves it out.
        let running = running && !self.exporting.load(Ordering::Acquire);
        (pending || (running && !ahead), running && ahead)
    }
    pub fn clear_cache(&self, book: Option<String>) -> mpsc::Receiver<CacheResponse> {
        let (done, rx) = mpsc::channel();
        let (lock, signal) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if q.clear.is_none() && !q.closed {
            q.clear = Some(CacheRequest { book, done });
            signal.notify_one();
        } else {
            let _ = done.send(Err(crate::i18n::tr("キャッシュ処理中です。").into()));
        }
        rx
    }
    /// The book's colors now come from a page the reader chose, or no longer do
    /// (None). The caller has saved or deleted the palette itself.
    pub fn pick_colors(&self, book: &str, page: Option<Arc<Frame>>) {
        let (lock, signal) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if !q.closed {
            q.picks.push_back((book.to_owned(), page));
            signal.notify_one();
        }
    }
    /// A colored copy of exactly these screen pixels is in memory.
    pub fn remembers(&self, model: Model, book: &str, page: &str) -> bool {
        self.recent
            .lock()
            .unwrap()
            .has_prefix(&Recent::key(model.id(), book, page))
    }
    pub fn submit(&self, job: Job) {
        let (lock, signal) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if self.generation.load(Ordering::Acquire) != job.generation && !job.retains_reference() {
            return;
        }
        self.prefetch_epoch.fetch_add(1, Ordering::Release);
        q.prefetch.clear();
        // Remember a genuine color page even when the reader turns to the first
        // monochrome page while the worker is busy; obsolete B&W jobs can go.
        q.pending
            .retain(|j| j.retains_reference() && j.book == job.book);
        if q.pending.len() >= 2 {
            q.pending.pop_front();
        }
        q.pending.push_back(job);
        signal.notify_one();
    }
    pub fn discard_unseen(&self, generation: u64) {
        let mut queue = self.queue.0.lock().unwrap();
        self.generation.store(generation, Ordering::Release);
        self.prefetch_epoch.fetch_add(1, Ordering::Release);
        queue.prefetch.clear();
        queue.pending.retain(Job::retains_reference);
    }

    pub fn stop_color_jobs(&self) {
        let mut queue = self.queue.0.lock().unwrap();
        self.color_epoch.fetch_add(1, Ordering::Release);
        queue.pending.clear();
        queue.prefetch.clear();
    }
    /// Replaces the pages to color ahead, nearest first.
    pub fn prefetch(&self, pages: Vec<Prefetch>) {
        let (lock, signal) = &*self.queue;
        let mut q = lock.lock().unwrap();
        self.prefetch_epoch.fetch_add(1, Ordering::Release);
        q.prefetch = pages.into();
        signal.notify_one();
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let mut q = self.queue.0.lock().unwrap();
        self.color_epoch.fetch_add(1, Ordering::Release);
        q.closed = true;
        q.pending.clear();
        q.prefetch.clear();
        self.queue.1.notify_one();
    }
}

struct Processor {
    selected: Model,
    device: String,
    status: String,
    engine: Option<Engine>,
    store: Store,
    assets: PathBuf,
    log: PathBuf,
    last_cover_probe: Option<String>,
    /// The book's cover colors as read last: (book, stored text, palette).
    palette: Option<(String, String, Option<crate::palette::Palette>)>,
    /// The page the reader chose for a book's colors, until ColorUNet's reference
    /// is made from it (with the next page of that book, when the GPU is free).
    picked_page: Option<(String, Arc<Frame>)>,
    recent: Arc<Mutex<Recent>>,
    loader: crate::prefetch::Loader,
    /// Pages colored ahead, keyed by model id and page path; oldest first.
    /// Shared with the app (Worker::colored_pages) for the AI prebuild.
    prepared: PreparedPages,
    /// A finished page to save once its result is on the way (book, page, variant, rgb).
    deferred: Option<(String, String, &'static str, Vec<u8>, String, Vec<u8>)>,
}
impl Processor {
    fn clear_cache(&mut self, book: Option<&str>) -> CacheResponse {
        self.store.clear_cache(book)?;
        self.recent.lock().unwrap().clear_book(book);
        // Prefetch is temporary, keyed by source file, not by book ID.
        self.prepared.lock().unwrap().clear();
        self.loader = Default::default();
        if book.is_none() {
            return Ok(self.store.compact_cache().err());
        }
        Ok(None)
    }

    fn open(
        assets: PathBuf,
        db: PathBuf,
        log: PathBuf,
        recent: Arc<Mutex<Recent>>,
        prepared: PreparedPages,
    ) -> Result<Self, String> {
        Ok(Self {
            selected: Model::ColorUnet,
            device: String::new(),
            status: String::new(),
            engine: None,
            store: Store::open(&db)?,
            assets,
            log,
            last_cover_probe: None,
            palette: None,
            picked_page: None,
            recent,
            loader: Default::default(),
            prepared,
            deferred: None,
        })
    }
    fn model(&mut self, wanted: &dyn Fn() -> bool) -> Result<&Engine, String> {
        ensure_wanted(wanted)?;
        if self.engine.is_none() {
            let engine = Engine::load_for(&self.assets, &self.device, self.selected)?;
            crate::record(
                &self.log,
                &format!(
                    "モデル準備完了: {} / {}",
                    self.selected.name(),
                    engine.device()
                ),
            );
            self.engine = Some(engine);
        }
        // Loading DirectML can outlast a page turn. Keep the session for the
        // next page, but recheck before submitting inference to it.
        ensure_wanted(wanted)?;
        Ok(self.engine.as_ref().unwrap())
    }
    /// Saves the book's color reference. One read from the book's cover file
    /// stays: a color page shown later (a frontispiece, an ad) no longer
    /// replaces it.
    fn learn(&mut self, book: &str, frame: &Frame, color_active: &dyn Fn() -> bool, learning: &dyn Fn(bool),
             from_cover: bool) -> Result<(), String> {
        if !color_active() {
            return Ok(());
        }
        let key = format!(
            "{}:{}{}",
            MODEL_ID,
            if from_cover { "cover:" } else { "" },
            scene::pixel_key(frame.width, frame.height, &frame.rgb)
        );
        let current = self.store.reference_key(book)?;
        // A new reference drops the book's saved ColorUNet pages. Keep the
        // first color page: only the cover file may replace it, once.
        if current.as_deref() == Some(&key)
            || (!from_cover && current.as_ref().is_some_and(|k| k.starts_with(&format!("{MODEL_ID}:"))))
        {
            return Ok(());
        }
        learning(true);
        let reference = self
            .model(color_active)
            .and_then(|engine| engine.reference(frame))
            .and_then(|data| {
                ensure_wanted(color_active)?;
                self.store.put_reference(book, &key, &data)
            });
        learning(false);
        reference?;
        // Saving a reference drops this book's cached ColorUNet pages in SQLite.
        self.recent
            .lock()
            .unwrap()
            .forget(&Recent::key(MODEL_ID, book, ""));
        if color_active() {
            crate::record(
                &self.log,
                &format!(
                    "カラー原稿の参照を保存（{}）。この作品のColorUNetの着色保存は作り直しになります",
                    if from_cover { "表紙ファイル" } else { "カラーページ" }
                ),
            );
        }
        Ok(())
    }
    /// The reader chose a page for the book's colors, or gave the choice back.
    fn pick(&mut self, book: &str, page: Option<Arc<Frame>>) {
        self.palette = None;
        self.last_cover_probe = None;
        let name = picked_reference(book);
        let key = page.as_ref().map(|p| picked_key(p));
        if key.is_none() || self.store.reference_key(&name).ok().flatten() != key {
            if let Err(e) = self.store.delete_reference(&name) {
                crate::record(&self.log, &format!("選んだページの参照を消せません: {e}"));
            }
        }
        self.picked_page = page.map(|p| (book.to_owned(), p));
        self.forget_colored(book);
    }
    /// ColorUNet pages in memory were painted with another reference.
    fn forget_colored(&mut self, book: &str) {
        self.recent.lock().unwrap().forget(&Recent::key(MODEL_ID, book, ""));
        self.prepared.lock().unwrap().clear();
    }
    /// Makes ColorUNet's reference from the page the reader chose. It is kept
    /// beside the book's own reference, which returns when the choice is given back.
    fn learn_picked(&mut self, book: &str, active: &dyn Fn() -> bool, learning: &dyn Fn(bool)) -> Result<(), String> {
        let Some(frame) = self.picked_page.as_ref().filter(|(b, _)| b == book).map(|(_, f)| Arc::clone(f)) else {
            return Ok(());
        };
        let (name, key) = (picked_reference(book), picked_key(&frame));
        if self.store.reference_key(&name)?.as_deref() != Some(&key) {
            learning(true);
            let made = self
                .model(active)
                .and_then(|engine| engine.reference(&frame))
                .and_then(|data| {
                    ensure_wanted(active)?;
                    self.store.put_reference(&name, &key, &data)
                });
            learning(false);
            match made {
                Ok(()) => crate::record(&self.log, "選んだページの参照を保存"),
                Err(e) if e == crate::engine::sana::CANCELLED => return Err(e),
                // The palette still applies; do not try again for every page.
                Err(e) => crate::record(&self.log, &format!("選んだページの参照を作れません: {e}")),
            }
            self.forget_colored(book);
        }
        self.picked_page = None;
        Ok(())
    }
    /// The key of ColorUNet's reference from the chosen page, if there is one.
    fn picked_reference_key(&self, book: &str) -> Option<String> {
        self.store
            .reference_key(&picked_reference(book))
            .ok()
            .flatten()
            .filter(|key| key.starts_with(&format!("{MODEL_ID}:")))
    }
    /// Saves the book's cover colors for the color matching every model uses.
    /// As with the ColorUNet reference, the cover file wins over color pages, and
    /// without one the first color page stays: later ones do not replace it.
    fn learn_palette(&mut self, book: &str, frame: &Frame, from_cover: bool) -> Result<(), String> {
        let name = format!("cover-palette:{book}");
        let source = format!(
            "{}{}",
            if from_cover { "cover:" } else { "" },
            scene::pixel_key(frame.width, frame.height, &frame.rgb)
        );
        let current = self.store.setting(&name)?;
        let current_source = current.as_deref().and_then(|v| v.split_once('\n')).map(|(s, _)| s);
        // A stored palette this version cannot read does not count.
        let readable = current
            .as_deref()
            .and_then(|v| v.split_once('\n'))
            .is_some_and(|(_, text)| crate::palette::Palette::from_text(text).is_some());
        if readable && (!from_cover || current_source == Some(source.as_str())) {
            return Ok(());
        }
        let Some(palette) = crate::palette::Palette::learn(frame) else {
            return Ok(());
        };
        self.store.save_setting(&name, &format!("{source}\n{}", palette.to_text()))?;
        self.palette = None;
        crate::record(&self.log, if from_cover { "表紙の配色を保存" } else { "カラーページの配色を保存" });
        Ok(())
    }
    fn palette_from_cover(&self, book: &str) -> bool {
        self.store
            .setting(&format!("cover-palette:{book}"))
            .ok()
            .flatten()
            .is_some_and(|v| v.starts_with("cover:"))
    }
    /// The colors this book follows: the page the reader chose, else the cover
    /// file, else the first color page.
    fn book_palette(&mut self, book: &str) -> Option<crate::palette::Palette> {
        let value = [picked_palette(book), format!("cover-palette:{book}")]
            .iter()
            .find_map(|name| self.store.setting(name).ok().flatten())?;
        if let Some((b, v, p)) = &self.palette {
            if b == book && *v == value {
                return p.clone();
            }
        }
        let palette = value
            .split_once('\n')
            .and_then(|(_, text)| crate::palette::Palette::from_text(text));
        self.palette = Some((book.to_owned(), value, palette.clone()));
        palette
    }
    /// The JPEG encode and SQLite write take about 0.4 s for a 2400x1700 spread:
    /// keep the page now and save it after the result has been sent.
    fn defer_store(&mut self, book: &str, page: &str, result: &Frame, exact: &str, sig: Vec<u8>) {
        self.deferred = Some((
            book.to_owned(),
            page.to_owned(),
            self.selected.id(),
            result.rgb.clone(),
            exact.to_owned(),
            sig,
        ));
    }
    fn store_deferred(&mut self) {
        if let Some((book, page, variant, rgb, exact, sig)) = self.deferred.take() {
            match self.store.put_cached(&book, &page, variant, &rgb) {
                Ok(()) => {
                    if let Err(e) = self.store.put_sign(&book, &exact, &sig) {
                        crate::record(&self.log, &format!("画面の目印を保存できません: {e}"));
                    }
                }
                Err(e) => crate::record(&self.log, &format!("着色: 保存できません（次に開くと作り直し）: {e}")),
            }
        }
    }
    /// A saved coloring of a screen that looks the same as this capture (the
    /// reader may resample a page a little differently on return), and the
    /// closest distance seen, for the log.
    #[allow(clippy::type_complexity)]
    fn near_cached(&self, book: &str, exact: &str, suffix: &str, sig: &[u8])
        -> Result<(Option<(Vec<u8>, (f32, u8))>, Option<(f32, u8)>), String> {
        let id = self.selected.id();
        let mut best: Option<(f32, u8)> = None;
        let mut found = Vec::new();
        for (other, saved) in self.store.similar_pages(book, exact)? {
            let Some(d) = scene::sign_distance(sig, &saved) else { continue };
            if best.is_none_or(|b| d.0 < b.0) {
                best = Some(d);
            }
            if scene::near(d) {
                found.push((d, other));
            }
        }
        found.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0));
        for (d, other) in found {
            let page = format!("{other}{suffix}");
            if let Some(data) = self.recent.lock().unwrap().get(&Recent::key(id, book, &page)) {
                return Ok((Some((data.as_ref().clone(), d)), best));
            }
            if let Some(data) = self.store.cached(book, &page, id)? {
                return Ok((Some((data, d)), best));
            }
        }
        Ok((None, best))
    }
    /// Why a page is colored again, in words the log reader can act on.
    fn miss_reason(&self, book: &str, page: &str, nearest: Option<(f32, u8)>) -> String {
        let id = self.selected.id();
        let others: Vec<String> = self.store.cached_variants(book, page).unwrap_or_default()
            .into_iter().filter(|v| v != id).collect();
        if !others.is_empty() {
            return format!("この画面は別のモデル（{}）でだけ保存済み", others.join("・"));
        }
        let count = self.store.cached_count(book, id).unwrap_or(0);
        match nearest {
            Some(d) => format!(
                "この画面の保存なし。一番近い保存画面との差は平均{:.1}・最大{}（同じページとみなすのは平均1.5・最大12まで）。この作品の保存{count}ページ",
                d.0, d.1
            ),
            None if count > 0 => format!(
                "この画面の保存なし。この作品の保存{count}ページに同じ大きさの画面がない（ウィンドウの大きさや拡大率が変わると別画面になります）"
            ),
            None => "この作品にはこのモデルの保存がまだない".into(),
        }
    }
    fn keep_prepared(&self, key: String, page: Option<Arc<crate::prefetch::Prepared>>) {
        let mut all = self.prepared.lock().unwrap();
        all.retain(|(k, _)| *k != key);
        all.push_back((key, page));
        while all.len() > PREPARED_PAGES {
            all.pop_front();
        }
    }
    fn prepared(&self, page: &str) -> Option<Arc<crate::prefetch::Prepared>> {
        let key = format!("{}\n{page}", self.selected.id());
        self.prepared
            .lock()
            .unwrap()
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, p)| p.clone())
    }
    /// Colors a page file ahead. Failures only leave the page to the screen path.
    fn prefetch(&mut self, item: &Prefetch, wanted: &dyn Fn() -> bool, color_active: &dyn Fn() -> bool) {
        if item.model == Model::Sana || !wanted() {
            return;
        }
        if self.device != item.device || self.selected != item.model {
            self.selected = item.model;
            self.last_cover_probe = None;
            self.engine = None;
            self.device = item.device.clone();
        }
        if self.prepared(&item.page).is_some() {
            return;
        }
        let name = item.page.rsplit(['\\', '/']).next().unwrap_or_default().to_owned();
        let start = std::time::Instant::now();
        let source = match self.loader.load_while(&item.page, wanted) {
            Ok(frame) => frame,
            Err(e) => {
                crate::record(&self.log, &format!("prefetch skip {name}: {e}"));
                return;
            }
        };
        if !wanted() {
            return;
        }
        if !crate::prefetch::wants_color(&source) {
            crate::record(&self.log, &format!("prefetch skip {name}: color, blank or wide"));
            if crate::prefetch::stays_as_drawn(&source) {
                self.keep_prepared(format!("{}\n{}", item.model.id(), item.page), None);
            }
            return;
        }
        let book = item.book.as_str();
        let reference = if item.model == Model::ColorUnet && !book.starts_with("web:") {
            if self.learn_picked(book, wanted, &|_| {}).is_err() {
                return;
            }
            let prefix = format!("{MODEL_ID}:");
            let picked = picked_reference(book);
            let book = if self.picked_reference_key(book).is_some() { picked.as_str() } else { book };
            match self.store.reference_key(book) {
                Ok(Some(key)) if key.starts_with(&prefix) => self.store.reference(book).ok().flatten(),
                _ => None,
            }
        } else {
            None
        };
        let colored = match self
            .model(wanted)
            .and_then(|engine| engine.colorize(&source, reference.as_deref()))
        {
            Ok(colored) => colored,
            Err(e) if e == crate::engine::sana::CANCELLED => return,
            Err(e) => {
                crate::record(&self.log, &format!("prefetch error {name}: {e}"));
                return;
            }
        };
        if !color_active() {
            return;
        }
        if let Some(prepared) = crate::prefetch::Prepared::new(&source, &colored) {
            self.keep_prepared(format!("{}\n{}", item.model.id(), item.page), Some(Arc::new(prepared)));
        }
        crate::record(
            &self.log,
            &format!(
                "prefetch {name} {}x{} {:.2}秒",
                source.width,
                source.height,
                start.elapsed().as_secs_f64()
            ),
        );
    }
    /// The capture shows pages colored ahead: lay their colors over it.
    fn from_prefetched(&self, job: &Job, frame: &Frame) -> Option<Frame> {
        let mut score = f64::MAX;
        for group in [&job.view[..], &job.upcoming[..job.upcoming.len().min(job.view.len())]] {
            if group.is_empty() {
                continue;
            }
            let Some(pages) = group.iter().map(|p| self.prepared(p)).collect::<Option<Vec<_>>>() else {
                continue;
            };
            let refs: Vec<&crate::prefetch::Prepared> = pages.iter().map(Arc::as_ref).collect();
            let start = std::time::Instant::now();
            match crate::prefetch::compose(frame, &refs) {
                Ok((result, s)) => {
                    crate::record(
                        &self.log,
                        &format!(
                            "prefetch hit gen={} pages={} score={s:.1} {}ms",
                            job.generation,
                            refs.len(),
                            start.elapsed().as_millis()
                        ),
                    );
                    return Some(result);
                }
                Err(s) => score = score.min(s),
            }
        }
        if score < f64::MAX {
            crate::record(
                &self.log,
                &format!("prefetch mismatch gen={} score={score:.1}", job.generation),
            );
        }
        None
    }
    /// One step of a book export. The colors come from the export thread: nothing
    /// is read from or written to the saved data here.
    fn export(&mut self, request: &ExportRequest, wanted: &dyn Fn() -> bool) -> Result<ExportReply, ExportError> {
        if self.device != request.device || self.selected != request.model {
            self.selected = request.model;
            self.last_cover_probe = None;
            self.engine = None;
            self.device = request.device.clone();
        }
        crate::gpu::wait_returned();
        let model = self.selected;
        let engine = self.model(wanted).map_err(|e| {
            if e == crate::engine::sana::CANCELLED { ExportError::Interrupted } else { ExportError::Load(e) }
        })?;
        let result = match &request.work {
            ExportWork::Reference(page) => engine.reference(page).map(ExportReply::Reference),
            ExportWork::Paint { page, info, reference } => paint_layout(page, info, wanted, |frame| {
                ensure_wanted(wanted)?;
                if model == Model::Sana {
                    engine.sana_colorize(frame, request.sana, &|| !wanted())
                } else {
                    engine.colorize(frame, reference.as_ref().map(|r| r.as_slice()))
                }
            })
            .map(ExportReply::Painted),
        };
        result.map_err(|e| if e == crate::engine::sana::CANCELLED { ExportError::Interrupted } else { ExportError::Page(e) })
    }
    /// Colors a page, then nudges it toward the book's cover colors. The saved
    /// page stays as the model painted it, so a new cover applies at once.
    fn process(
        &mut self,
        job: &Job,
        cancelled: &dyn Fn() -> bool,
        color_active: &dyn Fn() -> bool,
        learning: &dyn Fn(bool),
    ) -> Result<Option<Frame>, String> {
        let Some(mut result) = self.process_raw(job, cancelled, color_active, learning)? else {
            return Ok(None);
        };
        if job.book.starts_with("web:") {
            return Ok(Some(result));
        }
        if let Some(palette) = self.book_palette(&job.book) {
            let source = job.frame.as_ref();
            let info = &job.scene;
            let wide = source.width as f64 / source.height as f64 >= 1.14;
            let area = if wide && info.left_color != info.right_color {
                layout::halves(source)[if info.left_color { 1 } else { 0 }]
            } else {
                layout::Area::full(source)
            };
            // ColorUNet already painted with the cover in mind: nudge it less. Not
            // so when its reference is still another page than the one chosen.
            let picked = self.store.setting(&picked_palette(&job.book)).ok().flatten().is_some();
            let painted = self.selected == Model::ColorUnet
                && (!picked || self.picked_reference_key(&job.book).is_some());
            let strength = if painted { 0.6 } else { 1.0 };
            let start = std::time::Instant::now();
            if palette.apply(&mut result, area, strength) {
                crate::record(
                    &self.log,
                    &format!("表紙の色合わせ {}ms", start.elapsed().as_millis()),
                );
            }
        }
        Ok(Some(result))
    }
    fn process_raw(
        &mut self,
        job: &Job,
        cancelled: &dyn Fn() -> bool,
        color_active: &dyn Fn() -> bool,
        learning: &dyn Fn(bool),
    ) -> Result<Option<Frame>, String> {
        let wanted = || color_active() && !cancelled();
        // Only a genuinely useful, captured palette may outlive its generation.
        let reference_active = || color_active() && (job.retains_reference() || !cancelled());
        ensure_wanted(&reference_active)?;
        if self.device != job.device || self.selected != job.model {
            self.selected = job.model;
            self.last_cover_probe = None;
            self.engine = None;
            self.device = job.device.clone();
        }
        self.status = crate::i18n::tr("原稿の色を表示中").into();
        let Job {
            book,
            frame,
            scene: info,
            ..
        } = job;
        let frame = frame.as_ref();
        if info.blank || !color_active() || !needs_color(self.selected, book, info, frame) {
            return Ok(None);
        }
        let web = book.starts_with("web:");
        let use_reference = self.selected == Model::ColorUnet && !web;
        let wide = frame.width as f64 / frame.height as f64 >= 1.14;
        let mixed = wide && (info.left_color != info.right_color);
        if use_reference && !job.memory_only {
            self.learn_picked(book, &reference_active, learning)?;
        }
        let picked = if use_reference { self.picked_reference_key(book) } else { None };
        // While a chosen page's reference is in use, the book's own one waits.
        let learn_reference = use_reference && picked.is_none();
        if info.is_color && !mixed {
            if !web && info.reference_eligible {
                if let Err(e) = self.learn_palette(book, frame, false) {
                    crate::record(&self.log, &format!("配色を保存できません: {e}"));
                }
            }
            if learn_reference && info.reference_eligible {
                self.learn(book, frame, &reference_active, learning, false)?;
            }
            return Ok(None);
        }
        let side = layout::halves(frame);
        if !web && mixed {
            let original = side[if info.left_color { 0 } else { 1 }].extract(frame);
            if scene::inspect(original.width, original.height, &original.rgb)
                .is_some_and(|s| s.reference_eligible)
            {
                if let Err(e) = self.learn_palette(book, &original, false) {
                    crate::record(&self.log, &format!("配色を保存できません: {e}"));
                }
                if learn_reference && !job.memory_only {
                    self.learn(book, &original, &reference_active, learning, false)?;
                }
            }
        }
        ensure_wanted(&wanted)?;
        let model_prefix = format!("{MODEL_ID}:");
        let reference_key = if use_reference { self.store.reference_key(book)? } else { None };
        let mut current_reference = reference_key.as_ref().is_some_and(|key| key.starts_with(&model_prefix));
        // Look for the cover file even after a color page was learned: the cover wins.
        let from_cover = reference_key.is_some_and(|key| key.starts_with(&format!("{model_prefix}cover:")));
        let needs_reference = learn_reference && !from_cover;
        if (needs_reference || !self.palette_from_cover(book))
            && !job.memory_only
            && book.starts_with("book:")
            && self.last_cover_probe.as_deref() != Some(book.as_str())
        {
            self.last_cover_probe = Some(book.clone());
            match crate::cover::candidate(book, &wanted) {
                Ok(Some(original)) => {
                    if let Err(e) = self.learn_palette(book, &original, true) {
                        crate::record(&self.log, &format!("表紙の配色を保存できません: {e}"));
                    }
                    if needs_reference {
                        match self.learn(book, &original, &wanted, &|_| {}, true) {
                            Ok(()) => current_reference = wanted(),
                            Err(e) if e == crate::engine::sana::CANCELLED => {}
                            Err(e) => crate::record(&self.log, &format!("表紙の参照を保存できません: {e}")),
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => crate::record(&self.log, &format!("表紙を読み出せません: {e}")),
            }
            if !wanted() {
                self.last_cover_probe = None;
                return Err(crate::engine::sana::CANCELLED.into());
            }
        }
        let mut page = job.exact.clone();
        ensure_wanted(&wanted)?;
        if self.selected == Model::Sana {
            page.push_str(&format!("-{}", job.sana.key()));
        }
        if let Some(key) = &picked {
            // Pages painted after the chosen page are saved beside the others, so
            // giving the choice back shows those again at once.
            page.push_str(&format!("-p{}", key.rsplit('-').next().unwrap_or_default()));
        }
        let suffix = page[job.exact.len()..].to_owned();
        let memory_key = Recent::key(self.selected.id(), book, &page);
        let remembered = self.recent.lock().unwrap().get(&memory_key);
        let mut source = if remembered.is_some() { "メモリ".to_owned() } else { "ディスク".to_owned() };
        let mut cached = match &remembered {
            Some(data) => Some(data.as_ref().clone()),
            None => self.store.cached(book, &page, self.selected.id())?,
        };
        let mut sig = None;
        let mut nearest = None;
        if cached.is_none() {
            let s = scene::signature(frame.width, frame.height, &frame.rgb);
            match self.near_cached(book, &job.exact, &suffix, &s) {
                Ok((Some((bytes, d)), _)) => {
                    source = format!("ほぼ同じ画面の保存・差 平均{:.1}/最大{}", d.0, d.1);
                    cached = Some(bytes);
                }
                Ok((None, best)) => nearest = best,
                Err(e) => crate::record(&self.log, &format!("着色: 似た画面を探せません: {e}")),
            }
            sig = Some(s);
        }
        ensure_wanted(&wanted)?;
        let mut odd_size = false;
        if let Some(mut bytes) = cached {
            if bytes.len() == frame.rgb.len() {
                self.recent.lock().unwrap().put(memory_key.clone(), bytes.clone());
                if web {
                    preserve_web_pixels(&frame.rgb, &mut bytes);
                }
                self.status = crate::i18n::tr("着色表示中（キャッシュ）").into();
                crate::record(
                    &self.log,
                    &format!(
                        "着色: 保存から表示（{source}） gen={} page={page} model={}",
                        job.generation,
                        self.selected.id(),
                    ),
                );
                return Ok(Some(Frame {
                    width: frame.width,
                    height: frame.height,
                    rgb: bytes,
                }));
            }
            odd_size = true;
        }
        let sig = sig.unwrap_or_else(|| scene::signature(frame.width, frame.height, &frame.rgb));
        if !mixed && !web {
            if let Some(result) = self.from_prefetched(job, frame) {
                self.status = crate::i18n::tr("着色表示中（先読み）").into();
                crate::record(&self.log, &format!("着色: 先読みから表示 gen={} page={page}", job.generation));
                self.defer_store(book, &page, &result, &job.exact, sig);
                self.recent.lock().unwrap().put(memory_key, result.rgb.clone());
                return Ok(Some(result));
            }
        }
        let reason = if odd_size {
            "保存はあるが画像の大きさが合わない".to_owned()
        } else {
            self.miss_reason(book, &page, nearest)
        };
        crate::record(
            &self.log,
            &format!("着色: 新しく生成（{reason}） gen={} page={page} model={}", job.generation, self.selected.id()),
        );
        let ref_data = if picked.is_some() {
            self.store.reference(&picked_reference(book))?
        } else if current_reference {
            self.store.reference(book)?
        } else {
            None
        };
        let start = std::time::Instant::now();
        let model = self.selected;
        let engine = self.model(&wanted)?;
        crate::engine::v6_take_ms();
        let paint = |frame: &Frame| {
            ensure_wanted(&wanted)?;
            if model == Model::Sana {
                engine.sana_colorize(frame, job.sana, &|| !wanted())
            } else {
                engine.colorize(frame, ref_data.as_deref())
            }
        };
        let mut result = paint_layout(frame, info, &wanted, paint)?;
        if web {
            preserve_web_pixels(&frame.rgb, &mut result.rgb);
        }
        let device = engine.device().to_owned();
        self.status = crate::i18n::trf(
            "着色表示中（{}・{}秒）",
            &[&crate::i18n::tr_str(&device), &format!("{:.2}", start.elapsed().as_secs_f64())],
        );
        crate::record(
            &self.log,
            &format!(
                "{}x{} {} {} {:.2}秒{}",
                result.width,
                result.height,
                device,
                self.selected.id(),
                start.elapsed().as_secs_f64(),
                if model == Model::LightV6 {
                    let [pre, sam, generator, post] = crate::engine::v6_take_ms();
                    format!("（V6 前処理 {pre:.0}ms・SAM {sam:.0}ms・生成 {generator:.0}ms・合成 {post:.0}ms）")
                } else {
                    String::new()
                }
            ),
        );
        if !color_active() {
            return Ok(None);
        }
        self.defer_store(book, &page, &result, &job.exact, sig);
        self.recent.lock().unwrap().put(memory_key, result.rgb.clone());
        Ok(Some(result))
    }
}
fn ensure_wanted(wanted: &dyn Fn() -> bool) -> Result<(), String> {
    if wanted() { Ok(()) } else { Err(crate::engine::sana::CANCELLED.into()) }
}

/// Which parts of a screen or page are painted: the monochrome half of a mixed
/// spread, both halves of a spread with a gutter, else the whole.
fn paint_layout(
    frame: &Frame,
    info: &scene::Scene,
    wanted: &dyn Fn() -> bool,
    mut paint: impl FnMut(&Frame) -> Result<Frame, String>,
) -> Result<Frame, String> {
    let wide = frame.width as f64 / frame.height as f64 >= 1.14;
    let side = layout::halves(frame);
    if wide && (info.left_color != info.right_color) {
        paint_areas(frame, &[side[if info.left_color { 1 } else { 0 }]], wanted, paint)
    } else if wide && has_gutter(frame) {
        // A full-width illustration keeps one shared composition; split only
        // if there is a neutral vertical gutter in the middle.
        paint_areas(frame, &side, wanted, paint)
    } else {
        paint(frame)
    }
}
fn paint_areas(
    frame: &Frame,
    areas: &[layout::Area],
    wanted: &dyn Fn() -> bool,
    mut paint: impl FnMut(&Frame) -> Result<Frame, String>,
) -> Result<Frame, String> {
    let mut out = frame.clone();
    for &area in areas {
        ensure_wanted(wanted)?;
        let colored = paint(&area.extract(frame))?;
        area.write(&mut out, &colored);
    }
    Ok(out)
}
// Web artwork can include a spot color (e.g. eyes) and black margins. Restore both
// from the current capture, including after decoding a lossy cached page.
fn preserve_web_pixels(source: &[u8], colored: &mut [u8]) {
    for (p, q) in source.chunks_exact(3).zip(colored.chunks_exact_mut(3)) {
        let hi = p[0].max(p[1]).max(p[2]);
        if hi <= 5 || hi - p[0].min(p[1]).min(p[2]) >= 16 {
            q.copy_from_slice(p);
        }
    }
}
fn has_gutter(f: &Frame) -> bool {
    let x = f.width / 2;
    (0..60)
        .filter(|&j| {
            let y = (j + 1) * f.height / 61;
            let i = (y as usize * f.width as usize + x as usize) * 3;
            let p = &f.rgb[i..i + 3];
            p.iter().all(|&c| c >= 245) || p.iter().all(|&c| c < 15)
        })
        .count()
        >= 56
}

#[cfg(test)]
mod recent_tests {
    use super::*;

    #[test]
    fn page_turn_during_first_half_skips_second_inference() {
        let frame = Frame { width: 16, height: 8, rgb: vec![127; 16 * 8 * 3] };
        let calls = std::cell::Cell::new(0);
        let result = paint_areas(&frame, &layout::halves(&frame), &|| calls.get() == 0, |half| {
            calls.set(calls.get() + 1);
            Ok(half.clone())
        });
        assert!(matches!(result, Err(e) if e == crate::engine::sana::CANCELLED));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn an_export_step_waits_for_everything_else_and_counts_as_work() {
        let queue = Arc::new((Mutex::new(Queue {
            pending: VecDeque::new(), prefetch: VecDeque::new(), picks: VecDeque::new(), clear: None, release: None, export: None, closed: false,
        }), Condvar::new()));
        let exporter = Exporter { queue: Arc::clone(&queue) };
        let (reply, answer) = mpsc::channel();
        exporter.submit(ExportRequest {
            model: Model::ColorUnet, device: String::new(), sana: Default::default(),
            work: ExportWork::Reference(Arc::new(Frame { width: 8, height: 8, rgb: vec![0; 192] })), reply,
        });
        {
            let mut q = queue.0.lock().unwrap();
            assert!(q.export.is_some() && q.export_turn());
            q.prefetch.push_back(Prefetch { model: Model::ColorUnet, device: String::new(), book: "book:a".into(), page: "b".into() });
            assert!(!q.export_turn());
            q.prefetch.clear();
            q.release = Some(mpsc::channel().0);
            assert!(!q.export_turn());
        }
        exporter.withdraw();
        assert!(queue.0.lock().unwrap().export.is_none());
        assert!(matches!(answer.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    }

    #[test]
    fn page_turn_drops_queued_prefetch_but_retains_cover() {
        let worker = Worker {
            generation: Default::default(),
            color_epoch: Default::default(),
            prefetch_epoch: Default::default(),
            exporting: Default::default(),
            queue: Arc::new((Mutex::new(Queue {
                pending: VecDeque::new(), prefetch: VecDeque::new(), picks: VecDeque::new(), clear: None, release: None, export: None, closed: false,
            }), Condvar::new())),
            running: Default::default(),
            prefetching: Default::default(),
            recent: Default::default(),
            prepared: Default::default(),
            completed: mpsc::channel().1,
        };
        let make_job = |cover| {
            let frame = Arc::new(Frame { width: 8, height: 8, rgb: vec![0; 8 * 8 * 3] });
            let mut scene = scene::inspect(frame.width, frame.height, &frame.rgb).unwrap();
            scene.reference_eligible = cover;
            Job {
                model: Model::ColorUnet, motion_enabled: false, sana: Default::default(),
                device: String::new(), generation: 0, book: "book:a".into(),
                exact: scene::pixel_key(frame.width, frame.height, &frame.rgb), frame, scene,
                view: Vec::new(), upcoming: Vec::new(), memory_only: false,
            }
        };
        worker.submit(make_job(true));
        worker.submit(make_job(false));
        worker.prefetch(vec![Prefetch {
            model: Model::ColorUnet, device: String::new(), book: "book:a".into(), page: "b".into(),
        }]);
        let ahead = worker.prefetch_epoch.load(Ordering::Acquire);
        worker.discard_unseen(1);
        worker.submit(make_job(false));
        assert_ne!(worker.prefetch_epoch.load(Ordering::Acquire), ahead);
        {
            let queue = worker.queue.0.lock().unwrap();
            assert!(queue.prefetch.is_empty());
            assert_eq!(queue.pending.len(), 1);
            assert!(queue.pending[0].retains_reference());
        }
        worker.running.store(true, Ordering::Release);
        worker.stop_color_jobs();
        assert!(!worker.idle());
        worker.running.store(false, Ordering::Release);
        assert!(worker.idle());
    }

    #[test]
    fn fast_original_preserves_mixed_spreads_and_cover_learning() {
        let frame = Frame { width: 140, height: 100, rgb: vec![127; 140 * 100 * 3] };
        let mut s = scene::inspect(frame.width, frame.height, &frame.rgb).unwrap();
        s.is_color = true;
        s.left_color = true;
        s.right_color = true;
        s.reference_eligible = true;
        assert!(needs_color(Model::ColorUnet, "book:a", &s, &frame));
        assert!(!needs_color(Model::ColorUnet, "web:a", &s, &frame));
        assert!(!needs_color(Model::Int8, "book:a", &s, &frame));
        s.left_color = false;
        assert!(needs_color(Model::Int8, "book:a", &s, &frame));
    }

    fn bands(colors: &[[u8; 3]]) -> Frame {
        let (width, height) = (120u32, 160u32);
        let rgb = (0..height as usize)
            .flat_map(|y| std::iter::repeat_n(colors[y * colors.len() / height as usize], width as usize).flatten())
            .collect();
        Frame { width, height, rgb }
    }
    fn processor(name: &str) -> (Processor, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ccm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = Processor::open(dir.clone(), dir.join("test.sqlite3"), dir.join("test.log"), Default::default(), Default::default());
        (p.unwrap(), dir)
    }
    const PINK: [u8; 3] = [235, 110, 160];
    const BLUE: [u8; 3] = [60, 90, 200];
    const GREEN: [u8; 3] = [70, 170, 80];
    const PAPER: [u8; 3] = [250, 250, 250];

    #[test]
    fn the_first_color_page_keeps_the_books_colors_until_a_cover_is_read() {
        let (mut p, dir) = processor("first-color");
        let saved = |p: &Processor| p.store.setting("cover-palette:book:a").unwrap().unwrap();
        p.learn_palette("book:a", &bands(&[PAPER, PAPER]), false).unwrap();
        assert!(p.store.setting("cover-palette:book:a").unwrap().is_none(), "a page without color teaches nothing");
        p.learn_palette("book:a", &bands(&[PINK, PAPER]), false).unwrap();
        let first = saved(&p);
        p.learn_palette("book:a", &bands(&[GREEN, PAPER]), false).unwrap();
        assert_eq!(saved(&p), first, "a later color page does not replace the first");
        p.learn_palette("book:b", &bands(&[GREEN, PAPER]), false).unwrap();
        assert_ne!(p.store.setting("cover-palette:book:b").unwrap().unwrap(), first);
        p.learn_palette("book:a", &bands(&[BLUE, PAPER]), true).unwrap();
        let cover = saved(&p);
        assert!(cover.starts_with("cover:"));
        p.learn_palette("book:a", &bands(&[GREEN, PAPER]), false).unwrap();
        assert_eq!(saved(&p), cover);
        // One this version cannot read is replaced.
        p.store.save_setting("cover-palette:book:a", "old\nv0;1").unwrap();
        p.learn_palette("book:a", &bands(&[PINK, PAPER]), false).unwrap();
        assert_eq!(saved(&p), first);
        drop(p);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A page saved by any model is shown in the chosen colors, and in the
    /// cover's again once the choice is given back. No model runs here.
    #[test]
    fn a_chosen_page_wins_over_the_cover_and_reaches_saved_pages() {
        let (mut p, dir) = processor("picked-saved");
        let original = Arc::new(bands(&[[90; 3], [250; 3]]));
        let info = scene::inspect(original.width, original.height, &original.rgb).unwrap();
        assert!(!info.is_color);
        let exact = scene::pixel_key(original.width, original.height, &original.rgb);
        let painted = bands(&[[200, 120, 190], PAPER]);
        p.store.put_cached("book:a", &exact, Model::Int8.id(), &painted.rgb).unwrap();
        p.learn_palette("book:a", &bands(&[BLUE, PAPER]), true).unwrap();
        let job = Job {
            model: Model::Int8, motion_enabled: false, sana: Default::default(), device: String::new(),
            generation: 0, book: "book:a".into(), exact, frame: Arc::clone(&original), scene: info,
            view: Vec::new(), upcoming: Vec::new(), memory_only: false,
        };
        let show = |p: &mut Processor| p.process(&job, &|| false, &|| true, &|_| {}).unwrap().unwrap().rgb;
        let cover = show(&mut p);
        assert_ne!(cover, painted.rgb);

        let chosen = Arc::new(bands(&[PINK, PAPER]));
        let text = crate::palette::Palette::learn(&chosen).unwrap().to_text();
        p.store.save_setting(&picked_palette("book:a"), &format!("x\n{text}")).unwrap();
        p.pick("book:a", Some(chosen));
        let picked = show(&mut p);
        let gap = |rgb: &[u8]| {
            let (a, b) = (crate::palette::lab([rgb[0], rgb[1], rgb[2]]), crate::palette::lab(PINK));
            (a[1] - b[1]).hypot(a[2] - b[2])
        };
        assert!(gap(&picked) < gap(&cover), "{} {}", gap(&picked), gap(&cover));
        // Another color page, and the cover read again, change nothing now.
        p.learn_palette("book:a", &bands(&[GREEN, PAPER]), true).unwrap();
        assert_eq!(show(&mut p), picked);
        p.learn_palette("book:a", &bands(&[BLUE, PAPER]), true).unwrap();

        p.store.delete_setting(&picked_palette("book:a")).unwrap();
        p.pick("book:a", None);
        assert_eq!(show(&mut p), cover);
        drop(p);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn color_unet_keeps_pages_of_both_references_apart() {
        let (mut p, dir) = processor("picked-unet");
        let original = Arc::new(bands(&[[90; 3], [250; 3]]));
        let info = scene::inspect(original.width, original.height, &original.rgb).unwrap();
        let exact = scene::pixel_key(original.width, original.height, &original.rgb);
        let chosen = Arc::new(bands(&[PINK, PAPER]));
        let key = picked_key(&chosen);
        p.store.put_reference("book:a", &format!("{MODEL_ID}:cover:c"), b"cover").unwrap();
        p.store.put_cached("book:a", &exact, MODEL_ID, &bands(&[BLUE, PAPER]).rgb).unwrap();
        // As learn_picked saves it, without running the model.
        p.store.put_reference(&picked_reference("book:a"), &key, b"chosen").unwrap();
        let with_pick = format!("{exact}-p{}", key.rsplit('-').next().unwrap());
        p.store.put_cached("book:a", &with_pick, MODEL_ID, &bands(&[PINK, PAPER]).rgb).unwrap();
        let job = Job {
            model: Model::ColorUnet, motion_enabled: false, sana: Default::default(), device: String::new(),
            generation: 0, book: "book:a".into(), exact, frame: Arc::clone(&original), scene: info,
            view: Vec::new(), upcoming: Vec::new(), memory_only: false,
        };
        let top = |p: &mut Processor| {
            let rgb = p.process(&job, &|| false, &|| true, &|_| {}).unwrap().unwrap().rgb;
            [rgb[0], rgb[1], rgb[2]]
        };
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 6);
        // The same page chosen again keeps its reference; no model is loaded for it.
        p.pick("book:a", Some(chosen));
        assert!(near(top(&mut p), PINK));
        assert!(p.engine.is_none() && p.picked_page.is_none());
        p.pick("book:a", None);
        assert!(near(top(&mut p), BLUE), "the pages made before the choice return");
        assert_eq!(p.store.reference("book:a").unwrap().unwrap(), b"cover");
        assert!(p.picked_reference_key("book:a").is_none());
        drop(p);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clear_drops_only_the_selected_books_decoded_images() {
        let mut recent = Recent::default();
        for title in ["a", "ab", "a\nb"] {
            recent.put(Recent::key("m", title, "p"), vec![8; 16]);
        }
        recent.clear_book(Some("a"));
        assert!(recent.get(&Recent::key("m", "a", "p")).is_none());
        assert_eq!(recent.bytes, 32);
        recent.clear_book(None);
        assert_eq!(recent.bytes, 0);
    }

    #[test]
    fn recent_pages_stay_within_budget() {
        let mut recent = Recent::default();
        let page = RECENT_BYTES / 3;
        for i in 0..4 {
            recent.put(Recent::key("m", "book", &format!("p{i}")), vec![0; page]);
        }
        assert!(recent.bytes <= RECENT_BYTES);
        assert!(!recent.has_prefix(&Recent::key("m", "book", "p0")));
        assert!(recent.get(&Recent::key("m", "book", "p1")).is_some());
        recent.put(Recent::key("m", "book", "p4"), vec![0; page]);
        assert!(recent.has_prefix(&Recent::key("m", "book", "p1")), "a page used again stays");
        assert!(!recent.has_prefix(&Recent::key("m", "book", "p2")));
        recent.put(Recent::key("other", "book", "p9"), vec![0; 8]);
        recent.forget(&Recent::key("m", "book", ""));
        assert!(!recent.has_prefix(&Recent::key("m", "", "")));
        assert_eq!(recent.bytes, 8);
    }
}
