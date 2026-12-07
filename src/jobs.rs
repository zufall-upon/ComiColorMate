use crate::{
    engine::{Engine, Model, MODEL_ID},
    layout::{self},
    scene,
    store::Store,
    window::Frame,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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
    pub scene: scene::Scene,
    /// NeeView's page files on screen and the next ones (see crate::prefetch).
    pub view: Vec<String>,
    pub upcoming: Vec<String>,
}
/// A page file to color ahead while the worker is idle.
pub struct Prefetch {
    pub model: Model,
    pub device: String,
    pub book: String,
    pub page: String,
}
const PREPARED_PAGES: usize = 8;
pub struct Finished {
    pub status: String,
    pub generation: u64,
    pub image: Result<Option<Frame>, String>,
    pub original: Option<Arc<Frame>>,
}
pub enum WorkerEvent {
    Reference { generation: u64, active: bool },
    Finished(Finished),
}
struct Queue {
    pending: VecDeque<Job>,
    /// Runs only when no page on screen is waiting.
    prefetch: VecDeque<Prefetch>,
    closed: bool,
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
}
pub struct Worker {
    generation: Arc<AtomicU64>,
    color_epoch: Arc<AtomicU64>,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    /// 0 idle, 1 a page on screen, 2 a page colored ahead.
    running: Arc<std::sync::atomic::AtomicU8>,
    recent: Arc<Mutex<Recent>>,
    pub completed: mpsc::Receiver<WorkerEvent>,
}

impl Worker {
    pub fn start(assets: PathBuf, db: PathBuf, log: PathBuf) -> Result<Self, String> {
        let queue = Arc::new((
            Mutex::new(Queue {
                pending: VecDeque::new(),
                prefetch: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        let input = queue.clone();
        let generation = Arc::new(AtomicU64::new(0));
        let active = generation.clone();
        let color_epoch = Arc::new(AtomicU64::new(0));
        let current_epoch = Arc::clone(&color_epoch);
        let (tx, rx) = mpsc::channel();
        let (startup, ready) = mpsc::sync_channel(1);
        let recent = Arc::new(Mutex::new(Recent::default()));
        let shared = Arc::clone(&recent);
        let running = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let state = Arc::clone(&running);
        thread::Builder::new()
            .name("manga-colorizer".into())
            .spawn(move || {
                let mut processor = match Processor::open(assets, db, log.clone(), shared) {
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
                    while q.pending.is_empty() && q.prefetch.is_empty() && !q.closed {
                        q = signal.wait(q).unwrap();
                    }
                    if q.closed {
                        break;
                    }
                    if q.pending.is_empty() {
                        let item = q.prefetch.pop_front().unwrap();
                        let epoch = current_epoch.load(Ordering::Acquire);
                        state.store(2, Ordering::Release);
                        drop(q);
                        let color_active = || current_epoch.load(Ordering::Acquire) == epoch;
                        processor.prefetch(&item, &color_active);
                        state.store(0, Ordering::Release);
                        continue;
                    }
                    let job = q.pending.pop_front().unwrap();
                    state.store(1, Ordering::Release);
                    let epoch = current_epoch.load(Ordering::Acquire);
                    drop(q);
                    let gen = job.generation;
                    let cancelled = || active.load(Ordering::Relaxed) != gen;
                    let color_active = || current_epoch.load(Ordering::Acquire) == epoch;
                    let image = processor.process(&job, &cancelled, &color_active, &|active| {
                        let _ = tx.send(WorkerEvent::Reference {
                            generation: gen,
                            active,
                        });
                    });
                    if image
                        .as_ref()
                        .err()
                        .is_some_and(|e| e == crate::engine::sana::CANCELLED)
                    {
                        state.store(0, Ordering::Release);
                        continue;
                    }
                    if let Some(reason) = processor.engine.as_ref().and_then(Engine::take_fallback)
                    {
                        crate::record(&log, &format!("DirectML → CPU: {reason}"));
                    }
                    if let Err(ref e) = image {
                        crate::record(&log, &format!("処理エラー: {e}"));
                    }
                    let original = job.motion_enabled.then_some(job.frame);
                    if tx
                        .send(WorkerEvent::Finished(Finished {
                            status: processor.status.clone(),
                            generation: gen,
                            image,
                            original,
                        }))
                        .is_err()
                    {
                        break;
                    }
                    processor.store_deferred();
                    state.store(0, Ordering::Release);
                }
            })
            .map_err(|e| e.to_string())?;
        ready.recv().map_err(|e| e.to_string())??;
        Ok(Self {
            generation,
            color_epoch,
            queue,
            recent,
            running,
            completed: rx,
        })
    }
    /// Nothing is queued or being processed.
    pub fn idle(&self) -> bool {
        let q = self.queue.0.lock().unwrap();
        q.pending.is_empty() && q.prefetch.is_empty() && self.running.load(Ordering::Acquire) == 0
    }
    /// A page colored ahead is queued or on the GPU.
    pub fn prefetching(&self) -> bool {
        !self.queue.0.lock().unwrap().prefetch.is_empty()
            || self.running.load(Ordering::Acquire) == 2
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
        // Remember a genuine color page even when the reader turns to the first
        // monochrome page while the worker is busy; obsolete B&W jobs can go.
        q.pending
            .retain(|j| j.scene.reference_eligible && j.book == job.book);
        if q.pending.len() >= 2 {
            q.pending.pop_front();
        }
        q.pending.push_back(job);
        signal.notify_one();
    }
    pub fn discard_unseen(&self, generation: u64) {
        self.generation.store(generation, Ordering::Relaxed);
        self.queue
            .0
            .lock()
            .unwrap()
            .pending
            .retain(|j| j.scene.reference_eligible);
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
        q.prefetch = pages.into();
        signal.notify_one();
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        let mut q = self.queue.0.lock().unwrap();
        q.closed = true;
        q.pending.clear();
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
    recent: Arc<Mutex<Recent>>,
    loader: crate::prefetch::Loader,
    /// Pages colored ahead, keyed by model id and page path; oldest first.
    prepared: VecDeque<(String, Arc<crate::prefetch::Prepared>)>,
    /// A finished page to save once its result is on the way (book, page, variant, rgb).
    deferred: Option<(String, String, &'static str, Vec<u8>)>,
}
impl Processor {
    fn open(
        assets: PathBuf,
        db: PathBuf,
        log: PathBuf,
        recent: Arc<Mutex<Recent>>,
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
            recent,
            loader: Default::default(),
            prepared: VecDeque::new(),
            deferred: None,
        })
    }
    fn model(&mut self) -> Result<&Engine, String> {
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
        Ok(self.engine.as_ref().unwrap())
    }
    fn learn(&mut self, book: &str, frame: &Frame, color_active: &dyn Fn() -> bool, learning: &dyn Fn(bool)) -> Result<(), String> {
        if !color_active() {
            return Ok(());
        }
        let key = format!(
            "{}:{}",
            MODEL_ID,
            scene::pixel_key(frame.width, frame.height, &frame.rgb)
        );
        if self.store.reference_key(book)?.as_deref() == Some(&key) {
            return Ok(());
        }
        learning(true);
        let saved = self
            .model()
            .and_then(|engine| engine.reference(frame))
            .and_then(|data| if color_active() {
                self.store.put_reference(book, &key, &data)
            } else {
                Ok(())
            });
        learning(false);
        saved?;
        // Saving a reference drops this book's cached ColorUNet pages in SQLite.
        self.recent
            .lock()
            .unwrap()
            .forget(&Recent::key(MODEL_ID, book, ""));
        if color_active() {
            crate::record(&self.log, "カラー原稿の参照を保存");
        }
        Ok(())
    }
    /// The JPEG encode and SQLite write take about 0.4 s for a 2400x1700 spread:
    /// keep the page now and save it after the result has been sent.
    fn defer_store(&mut self, book: &str, page: &str, result: &Frame) {
        self.deferred = Some((
            book.to_owned(),
            page.to_owned(),
            self.selected.id(),
            result.rgb.clone(),
        ));
    }
    fn store_deferred(&mut self) {
        if let Some((book, page, variant, rgb)) = self.deferred.take() {
            if let Err(e) = self.store.put_cached(&book, &page, variant, &rgb) {
                crate::record(&self.log, &format!("ページキャッシュを保存できません: {e}"));
            }
        }
    }
    fn prepared(&self, page: &str) -> Option<Arc<crate::prefetch::Prepared>> {
        let key = format!("{}\n{page}", self.selected.id());
        self.prepared
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, p)| Arc::clone(p))
    }
    /// Colors a page file ahead. Failures only leave the page to the screen path.
    fn prefetch(&mut self, item: &Prefetch, color_active: &dyn Fn() -> bool) {
        if item.model == Model::Sana || !color_active() {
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
        let source = match self.loader.load(&item.page) {
            Ok(frame) => frame,
            Err(e) => {
                crate::record(&self.log, &format!("prefetch skip {name}: {e}"));
                return;
            }
        };
        if !crate::prefetch::wants_color(&source) {
            crate::record(&self.log, &format!("prefetch skip {name}: color, blank or wide"));
            return;
        }
        let book = item.book.as_str();
        let reference = if item.model == Model::ColorUnet && !book.starts_with("web:") {
            let prefix = format!("{MODEL_ID}:");
            match self.store.reference_key(book) {
                Ok(Some(key)) if key.starts_with(&prefix) => self.store.reference(book).ok().flatten(),
                _ => None,
            }
        } else {
            None
        };
        let colored = match self
            .model()
            .and_then(|engine| engine.colorize(&source, reference.as_deref()))
        {
            Ok(colored) => colored,
            Err(e) => {
                crate::record(&self.log, &format!("prefetch error {name}: {e}"));
                return;
            }
        };
        if !color_active() {
            return;
        }
        if let Some(prepared) = crate::prefetch::Prepared::new(&source, &colored) {
            self.prepared
                .push_back((format!("{}\n{}", item.model.id(), item.page), Arc::new(prepared)));
            while self.prepared.len() > PREPARED_PAGES {
                self.prepared.pop_front();
            }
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
    fn process(
        &mut self,
        job: &Job,
        cancelled: &dyn Fn() -> bool,
        color_active: &dyn Fn() -> bool,
        learning: &dyn Fn(bool),
    ) -> Result<Option<Frame>, String> {
        if self.device != job.device || self.selected != job.model {
            self.selected = job.model;
            self.last_cover_probe = None;
            self.engine = None;
            self.device = job.device.clone();
        }
        self.status = "原稿の色を表示中 / Showing the original colors".into();
        let Job {
            book,
            frame,
            scene: info,
            ..
        } = job;
        let frame = frame.as_ref();
        if info.blank || !color_active() {
            return Ok(None);
        }
        let web = book.starts_with("web:");
        let use_reference = self.selected == Model::ColorUnet && !web;
        let wide = frame.width as f64 / frame.height as f64 >= 1.14;
        let mixed = wide && (info.left_color != info.right_color);
        if info.is_color && !mixed {
            if use_reference && info.reference_eligible {
                self.learn(book, frame, color_active, learning)?;
            }
            return Ok(None);
        }
        let side = layout::halves(frame);
        if use_reference && mixed {
            let original = side[if info.left_color { 0 } else { 1 }].extract(frame);
            if scene::inspect(original.width, original.height, &original.rgb)
                .is_some_and(|s| s.reference_eligible)
            {
                self.learn(book, &original, color_active, learning)?;
            }
        }
        let model_prefix = format!("{MODEL_ID}:");
        let mut current_reference = use_reference
            && self
                .store
                .reference_key(book)?
                .is_some_and(|key| key.starts_with(&model_prefix));
        if use_reference
            && !current_reference
            && book.starts_with("book:")
            && self.last_cover_probe.as_deref() != Some(book.as_str())
        {
            self.last_cover_probe = Some(book.clone());
            match crate::cover::candidate(book) {
                Ok(Some(original)) => match self.learn(book, &original, color_active, &|_| {}) {
                    Ok(()) => current_reference = color_active(),
                    Err(e) => crate::record(&self.log, &format!("表紙の参照を保存できません: {e}")),
                },
                Ok(None) => {}
                Err(e) => crate::record(&self.log, &format!("表紙を読み出せません: {e}")),
            }
            if !color_active() {
                self.last_cover_probe = None;
                return Ok(None);
            }
        }
        let mut page = scene::pixel_key(frame.width, frame.height, &frame.rgb);
        if !color_active() {
            return Ok(None);
        }
        if self.selected == Model::Sana {
            page.push_str(&format!("-{}", job.sana.key()));
        }
        let memory_key = Recent::key(self.selected.id(), book, &page);
        let remembered = self.recent.lock().unwrap().get(&memory_key);
        let cached = match &remembered {
            Some(data) => Some(data.as_ref().clone()),
            None => self.store.cached(book, &page, self.selected.id())?,
        };
        if let Some(mut bytes) = cached {
            if bytes.len() == frame.rgb.len() {
                if remembered.is_none() {
                    self.recent.lock().unwrap().put(memory_key.clone(), bytes.clone());
                }
                if web {
                    preserve_web_pixels(&frame.rgb, &mut bytes);
                }
                self.status = "着色表示中 / Colored（キャッシュ / cache）".into();
                crate::record(
                    &self.log,
                    &format!(
                        "cache hit gen={} page={page} model={} memory={}",
                        job.generation,
                        self.selected.id(),
                        remembered.is_some()
                    ),
                );
                return Ok(Some(Frame {
                    width: frame.width,
                    height: frame.height,
                    rgb: bytes,
                }));
            }
        }
        if !mixed && !web {
            if let Some(result) = self.from_prefetched(job, frame) {
                self.status = "着色表示中 / Colored（先読み / prefetched）".into();
                self.defer_store(book, &page, &result);
                self.recent.lock().unwrap().put(memory_key, result.rgb.clone());
                return Ok(Some(result));
            }
        }
        let ref_data = if current_reference {
            self.store.reference(book)?
        } else {
            None
        };
        let start = std::time::Instant::now();
        let model = self.selected;
        let engine = self.model()?;
        let paint = |frame: &Frame| {
            if model == Model::Sana {
                engine.sana_colorize(frame, job.sana, cancelled)
            } else {
                engine.colorize(frame, ref_data.as_deref())
            }
        };
        let mut result = if mixed {
            let area = side[if info.left_color { 1 } else { 0 }];
            let colored = paint(&area.extract(frame))?;
            let mut out = frame.clone();
            area.write(&mut out, &colored);
            out
        } else {
            // A full-width illustration should keep one shared composition.
            // Split only if there is a neutral vertical gutter in the middle.
            let wants_split = wide && has_gutter(frame);
            if wants_split {
                let mut out = frame.clone();
                for a in side {
                    let c = paint(&a.extract(frame))?;
                    a.write(&mut out, &c);
                }
                out
            } else {
                paint(frame)?
            }
        };
        if web {
            preserve_web_pixels(&frame.rgb, &mut result.rgb);
        }
        let device = self.model()?.device().to_owned();
        self.status = format!(
            "着色表示中 / Colored（{device}・{:.2}s）",
            start.elapsed().as_secs_f64()
        );
        crate::record(
            &self.log,
            &format!(
                "{}x{} {} {} {:.2}秒",
                result.width,
                result.height,
                device,
                self.selected.id(),
                start.elapsed().as_secs_f64()
            ),
        );
        if !color_active() {
            return Ok(None);
        }
        self.defer_store(book, &page, &result);
        self.recent.lock().unwrap().put(memory_key, result.rgb.clone());
        Ok(Some(result))
    }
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
