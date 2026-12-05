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
}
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
    closed: bool,
}
pub struct Worker {
    generation: Arc<AtomicU64>,
    color_epoch: Arc<AtomicU64>,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    pub completed: mpsc::Receiver<WorkerEvent>,
}

impl Worker {
    pub fn start(assets: PathBuf, db: PathBuf, log: PathBuf) -> Result<Self, String> {
        let queue = Arc::new((
            Mutex::new(Queue {
                pending: VecDeque::new(),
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
        thread::Builder::new()
            .name("manga-colorizer".into())
            .spawn(move || {
                let mut processor = match Processor::open(assets, db, log.clone()) {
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
                    while q.pending.is_empty() && !q.closed {
                        q = signal.wait(q).unwrap();
                    }
                    if q.closed {
                        break;
                    }
                    let job = q.pending.pop_front().unwrap();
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
                }
            })
            .map_err(|e| e.to_string())?;
        ready.recv().map_err(|e| e.to_string())??;
        Ok(Self {
            generation,
            color_epoch,
            queue,
            completed: rx,
        })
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
}
impl Processor {
    fn open(assets: PathBuf, db: PathBuf, log: PathBuf) -> Result<Self, String> {
        Ok(Self {
            selected: Model::ColorUnet,
            device: String::new(),
            status: String::new(),
            engine: None,
            store: Store::open(&db)?,
            assets,
            log,
            last_cover_probe: None,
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
        if color_active() {
            crate::record(&self.log, "カラー原稿の参照を保存");
        }
        Ok(())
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
        self.status = "原稿の色を表示中".into();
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
        if let Some(mut bytes) = self.store.cached(book, &page, self.selected.id())? {
            if bytes.len() == frame.rgb.len() {
                if web {
                    preserve_web_pixels(&frame.rgb, &mut bytes);
                }
                self.status = "着色表示中（キャッシュ）".into();
                crate::record(
                    &self.log,
                    &format!(
                        "cache hit gen={} page={page} model={}",
                        job.generation,
                        self.selected.id()
                    ),
                );
                return Ok(Some(Frame {
                    width: frame.width,
                    height: frame.height,
                    rgb: bytes,
                }));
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
            "着色表示中（{device}・{:.2}秒）",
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
        if let Err(e) = self
            .store
            .put_cached(book, &page, self.selected.id(), &result.rgb)
        {
            crate::record(&self.log, &format!("ページキャッシュを保存できません: {e}"));
        }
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
