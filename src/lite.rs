//! The bundled light animation: the GPU pack's questions answered in this
//! process on the CPU, with the reply strings the Python worker would send.
//! The people detector (RT-DETR INT8, 640 and 1280 px), expression tagger and lettering
//! detector run through the app's own onnxruntime.dll; ccm-motion-core does
//! the rest. One analysis per page answers PAGE, then every FACES and FINAL.
use crate::{layout::Area, window::Frame};
use ccm_motion_core::{analyze_pages, frame::{Area as CoreArea, Frame as CoreFrame, Luma}, Detections, Models, PeopleDetector, Tuning};
use ccm_motion_ort::{Device, IsNet, Koharu, Placement, RtDetr, WdTagger};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub const DETECTOR: &str = "rtdetr-1280-int8.onnx";
/// The same detector for 640 px (the Android app's model): about three times faster. It
/// reads the page first; DETECTOR looks again where it was not sure (`Again`).
pub const DETECTOR_640: &str = "rtdetr-640-int8.onnx";
/// wd-convnext-tagger-v3 INT8 (the Android app's model): about 1.6x faster
/// per face than wd-swinv2 INT8 on the CPU, with the same tags.
pub const TAGGER: &str = "wd-convnext-int8.onnx";
const OLD_TAGGER: &str = "wd-tagger-int8.onnx";
pub const TAGS: &str = "selected_tags.csv";
pub const LETTERS: &str = "koharu-layout-768-int8.onnx";

/// The folder beside the EXE that the normal ZIP ships the models in.
pub fn models_dir(data: &Path) -> PathBuf {
    data.parent().unwrap_or(data).join("motion-lite")
}

pub fn installed(data: &Path) -> bool {
    models_dir(data).join(DETECTOR).is_file()
}

/// The tagger alone, on the CPU; None where its files are not there.
pub fn tagger(data: &Path) -> Option<Result<WdTagger, String>> {
    let dir = models_dir(data);
    let library = data.join("runtime-0.1").join("onnxruntime.dll");
    let file = [TAGGER, OLD_TAGGER].into_iter().map(|f| dir.join(f)).find(|p| p.is_file())?;
    dir.join(TAGS).is_file().then(|| WdTagger::open(&library.to_string_lossy(), &file, &dir.join(TAGS), threads(), true))
}

/// The finder of balloons and lettering alone, on the CPU; None where its file is not there.
pub fn lettering(data: &Path) -> Option<Result<Koharu, String>> {
    let file = models_dir(data).join(LETTERS);
    let library = data.join("runtime-0.1").join("onnxruntime.dll");
    file.is_file().then(|| Koharu::open(&library.to_string_lossy(), &file, threads(), true))
}

/// The GPU pack's full-size models (ComiColorMate-data/qwen-motion), run
/// by this same analysis on DirectML. Older packs also hold a Python
/// runtime, which is no longer used.
pub const GPU_FILES: [&str; 6] = [
    "rtdetr/model-dml.onnx",
    "wd-tagger/model.onnx",
    "wd-tagger/selected_tags.csv",
    "koharu-layout/koharu-layout-highres-dml.onnx",
    "koharu-layout/koharu-layout-highres-mask-head.onnx",
    "animeseg/isnetis.onnx",
];
pub fn gpu_dir(data: &Path) -> PathBuf {
    data.join("qwen-motion")
}
pub fn gpu_installed(data: &Path) -> bool {
    GPU_FILES.iter().all(|f| gpu_dir(data).join(f).is_file())
}

/// Everything a reader can change for the light analysis. The defaults are
/// the values tuned with the check tool.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub face_score: f32,
    pub face_in_body: f32,
    pub body_score: f32,
    pub head_up: f32,
    /// "Auto" moves only people the detector scores at least this.
    pub auto_score: f32,
    pub expressions: bool,
    pub sfx: bool,
    /// "Auto" for head_slide / shaft_bob / hip_bob_aggressive (the mode
    /// itself is switched on): only confidently detected people move.
    pub head_auto: bool,
    pub shaft_auto: bool,
    pub hip_auto: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            // Leaning towards moving too much rather than too little (2026-12-13).
            face_score: 0.30,
            face_in_body: 0.30,
            body_score: 0.40,
            head_up: 0.30,
            auto_score: 0.45,
            expressions: true,
            sfx: true,
            head_auto: false,
            shaft_auto: false,
            hip_auto: false,
        }
    }
}

impl Options {
    /// Part of the saved-motion key, so results made with other values are
    /// read again instead of reused. Empty for the defaults.
    /// The auto modes, shared by both engines' records ("-autohsp").
    pub fn auto_tag(&self) -> String {
        let auto = |on: bool, c: char| if on { c.to_string() } else { String::new() };
        let autos = format!("{}{}{}", auto(self.head_auto, 'h'), auto(self.shaft_auto, 's'), auto(self.hip_auto, 'p'));
        if autos.is_empty() { autos } else { format!("-auto{autos}") }
    }
    /// Changed light values make records of their own; with the defaults the
    /// light mode shares the GPU pack's record (its reading wins when present).
    pub fn tag(&self) -> String {
        let d = Self::default();
        let detail = (self.face_score, self.body_score, self.face_in_body, self.head_up, self.auto_score, self.expressions, self.sfx)
            != (d.face_score, d.body_score, d.face_in_body, d.head_up, d.auto_score, d.expressions, d.sfx);
        let p = |v: f32| (v * 100.).round() as i32;
        let detail = if detail {
            format!(
                "-f{}b{}y{}u{}a{}{}{}",
                p(self.face_score),
                p(self.body_score),
                p(self.face_in_body),
                p(self.head_up),
                p(self.auto_score),
                if self.expressions { "" } else { "-noexpr" },
                if self.sfx { "" } else { "-nosfx" },
            )
        } else {
            String::new()
        };
        format!("{}{detail}", self.auto_tag())
    }
}

pub struct LiteSession {
    // Models drop before anything else; the runtime library is never unloaded.
    segmenter: Option<IsNet>,
    letters: Option<Koharu>,
    tagger: Option<crate::npu::Faces>,
    detector: RtDetr,
    /// The 1280 px detector where the light mode reads with the 640 px one (see `Again`).
    surer: Option<RtDetr>,
    /// Its file and the runtime library; None: `detector` is all there is.
    surer_file: Option<(String, PathBuf)>,
    tuning: Tuning,
    options: Options,
    threads: i32,
    /// The DirectML adapter of the full-size models, or None for the light ones.
    gpu: Option<Device>,
    /// That GPU also draws the screen (see `launch_gpu`).
    shared: bool,
    panels: Vec<(Area, String)>,
    replies: VecDeque<String>,
    /// The last page's detector output, for the check shown after a threshold moves.
    judged: Option<(u32, u32, Vec<(f32, [f32; 4])>, Vec<(f32, [f32; 4])>)>,
    /// Why detected people got no lower-body motion on the last page.
    notes: Vec<String>,
    /// The light mode answers FACES from a first reading without the
    /// expression and lettering models, and FINAL from the full reading made
    /// when the scan asks for it (see `letters`).
    finals: Vec<(Area, String)>,
    /// The page still waiting for its full reading.
    unread: Option<(CoreFrame, Vec<CoreArea>, bool)>,
    /// Recent people-detector results, so the full reading reuses the first.
    seen: VecDeque<Seen>,
    /// Recent silhouettes, for the same reason.
    cuts: VecDeque<(u64, Vec<f32>)>,
}

/// Half the logical cores, at most four. With 8 threads on a Ryzen 7 8845HS the page's
/// motion lost frames beside the analysis (51 to 59 fps, with 4 as without it: 59 to 60),
/// and people moved only 0.15 s sooner.
fn threads() -> i32 {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    (cores / 2).clamp(1, 4) as i32
}

/// The people detector, remembering its last few answers by input, so the
/// full reading of a page (and a quick return to it) skips the detector.
struct Remembered<'a> {
    inner: &'a mut RtDetr,
    seen: &'a mut VecDeque<Seen>,
    /// With the full reading: the second look at a page the 640 px model was not sure of.
    again: Option<Again<'a>>,
}

/// A detector's answer: the input's hash, what was found, whether it was looked at again.
type Seen = (u64, Detections, bool);

/// The 1280 px detector behind the 640 px one, opened at its first use.
struct Again<'a> {
    detector: &'a mut Option<RtDetr>,
    library: String,
    file: PathBuf,
    threads: i32,
    stop: &'a dyn Fn() -> bool,
}

impl Again<'_> {
    fn look(&mut self, page: &Luma, found: &mut Detections) -> Result<(), String> {
        if !ccm_motion_core::rtdetr::doubtful(found) || !self.file.is_file() {
            return Ok(());
        }
        if (self.stop)() {
            return Err(STOPPED.into());
        }
        if self.detector.is_none() {
            let mut d = RtDetr::open(&self.library, &self.file, 1280, self.threads, true)?;
            d.threshold = 0.1;
            *self.detector = Some(d);
        }
        let more = self.detector.as_mut().unwrap().detect(page)?;
        ccm_motion_core::rtdetr::filled(found, more);
        Ok(())
    }
}

impl PeopleDetector for Remembered<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn finds_layout(&self) -> bool {
        self.inner.finds_layout()
    }
    fn detect(&mut self, page: &Luma) -> Result<Detections, String> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (page.w, page.h, &page.px).hash(&mut h);
        let key = h.finish();
        let i = match self.seen.iter().position(|s| s.0 == key) {
            Some(i) => i,
            None => {
                let found = self.inner.detect(page)?;
                self.seen.push_front((key, found, false));
                self.seen.truncate(24);
                0
            }
        };
        let (_, found, twice) = &mut self.seen[i];
        if let (Some(again), false) = (self.again.as_mut(), *twice) {
            again.look(page, found)?;
            *twice = true;
        }
        Ok(found.clone())
    }
}

/// The silhouette model, remembering its answers by input like `Remembered`,
/// so the full reading of a page doesn't cut the same figures out again.
/// What a model wrapped in `Stoppable` returns once its page has turned.
const STOPPED: &str = "page turned";

/// A model that answers nothing once `stop` says the page turned.
struct Stoppable<'a, T> {
    inner: &'a mut T,
    stop: &'a dyn Fn() -> bool,
}

impl<T: ccm_motion_core::expression::Tagger> ccm_motion_core::expression::Tagger for Stoppable<'_, T> {
    fn scores(&mut self, crops: &[ccm_motion_core::img::Rgb], names: &[&str])
              -> Result<Vec<ccm_motion_core::expression::Scores>, String> {
        if (self.stop)() {
            return Err(STOPPED.into());
        }
        self.inner.scores(crops, names)
    }
}

impl<T: ccm_motion_core::sfx::LetterDetector> ccm_motion_core::sfx::LetterDetector for Stoppable<'_, T> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn detect(&mut self, page: &ccm_motion_core::img::Rgb) -> Result<ccm_motion_core::sfx::Letters, String> {
        if (self.stop)() {
            return Err(STOPPED.into());
        }
        self.inner.detect(page)
    }
}

struct RememberedCut<'a> {
    inner: &'a mut IsNet,
    seen: &'a mut VecDeque<(u64, Vec<f32>)>,
}

impl ccm_motion_core::silhouette::Segmenter for RememberedCut<'_> {
    fn segment(&mut self, image: &ccm_motion_core::img::Rgb) -> Result<Vec<f32>, String> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (image.w, image.h, &image.px).hash(&mut h);
        let key = h.finish();
        if let Some((_, found)) = self.seen.iter().find(|(k, _)| *k == key) {
            return Ok(found.clone());
        }
        let found = ccm_motion_core::silhouette::Segmenter::segment(self.inner, image)?;
        self.seen.push_front((key, found.clone()));
        // One page's figures; the masks are crop-sized, so keep a few pages' worth.
        self.seen.truncate(48);
        Ok(found)
    }
}

fn panel_lines(scene: &ccm_motion_core::PageScene) -> Vec<(Area, String)> {
    scene
        .panels
        .iter()
        .map(|p| {
            let a = p.panel;
            (Area { x: a.x, y: a.y, w: a.w, h: a.h }, p.line.clone().unwrap_or_else(|| "NONE".into()))
        })
        .collect()
}

fn core_frame(frame: &Frame) -> CoreFrame {
    CoreFrame { width: frame.width, height: frame.height, rgb: frame.rgb.clone() }
}

impl LiteSession {
    pub fn launch(data: &Path, head_aggressive: bool, hip: bool, options: Options) -> Result<Self, String> {
        let dir = models_dir(data);
        let library = data.join("runtime-0.1").join("onnxruntime.dll");
        let library = library.to_string_lossy();
        if !dir.join(DETECTOR).is_file() {
            return Err(crate::i18n::trf(
                "軽量アニメのモデルがありません。ZIPの motion-lite フォルダーをexeの隣に置いてください: {}",
                &[&dir.display()],
            ));
        }
        let threads = threads();
        let fast = dir.join(DETECTOR_640);
        let surer_file = fast.is_file().then(|| (library.to_string(), dir.join(DETECTOR)));
        let mut detector = if fast.is_file() {
            RtDetr::open(&library, &fast, 640, threads, true)?
        } else {
            RtDetr::open(&library, &dir.join(DETECTOR), 1280, threads, true)?
        };
        // Weak candidates stay; the tuning thresholds decide what is used.
        detector.threshold = 0.1;
        // A motion-lite folder from v0.4.0 has only the older swinv2 model.
        let tagger_file = [TAGGER, OLD_TAGGER].into_iter().map(|f| dir.join(f)).find(|p| p.is_file());
        let tagger = if let (Some(file), true) = (tagger_file, dir.join(TAGS).is_file()) {
            Some(crate::npu::Faces::new(WdTagger::open(&library, &file, &dir.join(TAGS), threads, true)?, data))
        } else {
            None
        };
        let letters = if dir.join(LETTERS).is_file() {
            Some(Koharu::open(&library, &dir.join(LETTERS), threads, true)?)
        } else {
            None
        };
        let mut session = Self {
            segmenter: None,
            gpu: None,
            shared: false,
            letters,
            tagger,
            detector,
            surer: None,
            surer_file,
            tuning: Tuning { head_aggressive, hip, ..Tuning::default() },
            options,
            threads,
            panels: Vec::new(),
            replies: VecDeque::from(["READY".to_owned()]),
            judged: None,
            notes: Vec::new(),
            finals: Vec::new(),
            unread: None,
            seen: VecDeque::new(),
            cuts: VecDeque::new(),
        };
        session.apply_options();
        Ok(session)
    }

    /// The high-quality mode: the GPU pack's full-size models on the DirectML
    /// adapter of `device` (each falls back to the CPU on its own), plus the
    /// character cut-out model, with the same analysis as the light mode.
    pub fn launch_gpu(data: &Path, device: Device, head_aggressive: bool, hip: bool, options: Options) -> Result<Self, String> {
        // A GPU built into the CPU also draws the screen, and the lettering and expression
        // models keep it busy for 5 to 7 s a page (Radeon 780M). The light mode's own run on
        // the CPU there: 32 of 35 moving parts came out the same, all of the same kind.
        // People and their cut-outs, which shape the motion, stay on the GPU, on a queue
        // beside the drawing. Frames of 40 ms or more in 12 s: 49 before, 3 to 6 now.
        let shared = matches!(device, Device::Dml(i) if crate::gpu::built_in_at(i));
        Self::launch_gpu_with(data, device, shared, head_aggressive, hip, options)
    }

    /// `shared`: the GPU also draws the screen (built into the CPU).
    pub(crate) fn launch_gpu_with(data: &Path, device: Device, shared: bool, head_aggressive: bool, hip: bool, options: Options) -> Result<Self, String> {
        let dir = gpu_dir(data);
        if !gpu_installed(data) {
            return Err(crate::i18n::tr("高品質アニメのGPUパックが見つかりません（設定の「導入」タブで入れてください）").into());
        }
        let runtime = data.join("runtime-0.1");
        #[cfg(windows)]
        crate::engine::pin_directml(&runtime)?;
        let library = runtime.join("onnxruntime.dll");
        let library = library.to_string_lossy();
        // DirectML does the work; the CPU threads only feed it (and serve a fallback).
        // Kept at 4 as in v0.4.0: with the light mode's higher cap the
        // high-quality pages on an RX 6950 XT were about 2 s slower.
        let threads = threads().min(4);
        let device = match device {
            Device::Dml(i) if shared => Device::DmlAside(i),
            other => other,
        };
        let mut detector = RtDetr::open_on(&library, &dir.join(GPU_FILES[0]), 1280, threads, false, device)?;
        detector.threshold = 0.1;
        let small = models_dir(data);
        let tagger = if shared && [TAGGER, TAGS].iter().all(|f| small.join(f).is_file()) {
            WdTagger::open(&library, &small.join(TAGGER), &small.join(TAGS), threads, true)?
        } else {
            WdTagger::open_on(&library, &dir.join(GPU_FILES[1]), &dir.join(GPU_FILES[2]), threads, false, device)?
        };
        let letters = if shared && small.join(LETTERS).is_file() {
            Koharu::open(&library, &small.join(LETTERS), threads, true)?
        } else {
            Koharu::open_highres(&library, &dir.join(GPU_FILES[3]), &dir.join(GPU_FILES[4]), threads, device)?
        };
        let segmenter = IsNet::open(&library, &dir.join(GPU_FILES[5]), threads, device)?;
        let mut session = Self {
            segmenter: Some(segmenter),
            gpu: Some(device),
            shared,
            letters: Some(letters),
            tagger: Some(crate::npu::Faces::new(tagger, data)),
            detector,
            surer: None,
            surer_file: None,
            tuning: Tuning { head_aggressive, hip, ..Tuning::default() },
            options,
            threads,
            panels: Vec::new(),
            replies: VecDeque::from(["READY".to_owned()]),
            judged: None,
            notes: Vec::new(),
            finals: Vec::new(),
            unread: None,
            seen: VecDeque::new(),
            cuts: VecDeque::new(),
        };
        session.apply_options();
        Ok(session)
    }

    pub fn shares_gpu(&self) -> bool {
        self.shared
    }

    /// Models that left DirectML for the CPU since the last call, with why.
    pub fn take_fallbacks(&mut self) -> Vec<String> {
        let mut out: Vec<String> = self.tagger.as_mut().and_then(crate::npu::Faces::take_note).into_iter().collect();
        let mut note = |name: &str, reason: Option<String>| {
            if let Some(r) = reason {
                out.push(format!("{name}: {r}"));
            }
        };
        note("rtdetr", self.detector.take_fallback());
        if let Some(t) = self.tagger.as_mut() {
            note("wd-tagger", t.take_fallback());
        }
        if let Some(k) = self.letters.as_mut() {
            note("koharu-layout", k.take_fallback());
            note("koharu-layout mask", k.head_fallback());
        }
        if let Some(s) = self.segmenter.as_mut() {
            note("anime-seg", s.take_fallback());
        }
        out
    }

    fn apply_options(&mut self) {
        let o = self.options;
        self.tuning.face_score = o.face_score;
        self.tuning.face_in_body = o.face_in_body;
        self.tuning.body_score = o.body_score;
        self.tuning.head_up = o.head_up;
        self.tuning.auto_score = o.auto_score;
        // Lean towards moving: more outlined people per panel, and a mouth
        // prop is looked for even behind a clear expression.
        self.tuning.join_limit = 4;
        self.tuning.mouth_always = true;
        self.tuning.head_auto = o.head_auto;
        self.tuning.shaft_auto = o.shaft_auto;
        self.tuning.hip_auto = o.hip_auto;
    }

    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        self.apply_options();
    }

    pub fn describe(&self) -> String {
        let place = |d: Device| match d {
            Device::Cpu => "CPU".to_owned(),
            Device::Dml(i) => format!("DirectML#{i}"),
            Device::DmlAside(i) => format!("DirectML#{i}c"),
        };
        let engine = match self.gpu {
            None => "軽量 CPU".to_owned(),
            Some(_) => format!(
                "高品質 人物={} 表情={} 擬音={} 切り抜き={}",
                place(self.detector.device()),
                self.tagger.as_ref().map_or("-".into(), |t| if t.npu().is_some() { "NPU".into() } else { place(t.device()) }),
                self.letters.as_ref().map_or("-".into(), |t| place(t.device())),
                self.segmenter.as_ref().map_or("-".into(), |t| place(t.device())),
            ),
        };
        format!(
            "{engine} threads={} 表情={} 擬音={}",
            self.threads,
            self.tagger.is_some() && self.options.expressions,
            self.letters.is_some() && self.options.sfx
        )
    }

    pub fn reply(&mut self) -> Result<String, String> {
        self.replies.pop_front().ok_or_else(|| crate::i18n::tr("軽量アニメの応答がありません").to_owned())
    }

    /// People move before the expression model has looked at every face: that
    /// model is about two thirds of a light page and of a high-quality one.
    fn progressive(&self) -> bool {
        (self.options.expressions && self.tagger.is_some()) || (self.options.sfx && self.letters.is_some())
    }

    /// `pages`: where each page file sits on the frame, when it shows several.
    pub fn page(&mut self, frame: &Frame, pages: &[Area], shaft: bool) -> Result<(), String> {
        let frame = core_frame(frame);
        let pages: Vec<CoreArea> = pages.iter().map(|a| CoreArea { x: a.x, y: a.y, w: a.w, h: a.h }).collect();
        let first = self.progressive();
        let scene = self.read(&frame, &pages, shaft, !first, &|| false)?;
        self.judged = Some((frame.width, frame.height, scene.detections.faces.clone(), scene.detections.bodies.clone()));
        self.panels = panel_lines(&scene);
        self.notes = scene.panels.iter().flat_map(|p| p.notes.iter().cloned()).collect();
        self.notes.push(self.breakdown(&scene, !first));
        if first {
            self.finals.clear();
            self.unread = Some((frame, pages, shaft));
        } else {
            self.finals = self.panels.clone();
            self.unread = None;
        }
        self.replies.push_back(scene.page_reply());
        Ok(())
    }

    /// One reading of the page; `full` adds the expression and lettering models.
    /// `stop` is asked before each panel's expressions and before the lettering,
    /// so a page turn ends the slow part within one panel.
    fn read(&mut self, frame: &CoreFrame, pages: &[CoreArea], shaft: bool, full: bool, stop: &dyn Fn() -> bool)
            -> Result<ccm_motion_core::PageScene, String> {
        let mut tuning = self.tuning;
        tuning.shaft = shaft;
        let mut models = Models::default();
        let mut tagger = None;
        if full && self.options.expressions {
            if let Some(t) = self.tagger.as_mut() {
                tagger = Some(Stoppable { inner: t, stop });
            }
        }
        if let Some(t) = tagger.as_mut() {
            models.tagger = Some(t as &mut dyn ccm_motion_core::expression::Tagger);
        }
        let mut letters = None;
        if full && self.options.sfx {
            if let Some(k) = self.letters.as_mut() {
                letters = Some(Stoppable { inner: k, stop });
            }
        }
        if let Some(k) = letters.as_mut() {
            models.letters = Some(k as &mut dyn ccm_motion_core::sfx::LetterDetector);
        }
        let mut cut = self.segmenter.as_mut().map(|inner| RememberedCut { inner, seen: &mut self.cuts });
        if let Some(c) = cut.as_mut() {
            models.segmenter = Some(c as &mut dyn ccm_motion_core::silhouette::Segmenter);
        }
        let again = self.surer_file.clone().filter(|_| full).map(|(library, file)| Again {
            detector: &mut self.surer, library, file, threads: self.threads, stop,
        });
        let mut detector = Remembered { inner: &mut self.detector, seen: &mut self.seen, again };
        analyze_pages(frame, pages, &mut detector, &mut models, &tuning)
    }

    fn breakdown(&self, scene: &ccm_motion_core::PageScene, full: bool) -> String {
        let t = &scene.timings;
        let rest = t.luma_ms + t.panels_ms + (t.rigs_ms - t.silhouette_ms).max(0.);
        format!(
            "内訳{} 人物{:.0}ms 擬音{:.0}ms 表情{:.0}ms 切り抜き{:.0}ms その他{:.0}ms threads={}",
            if full { "" } else { "（先に体の動き）" },
            t.detect_ms, t.letters_ms, t.tag_ms, t.silhouette_ms, rest, self.threads
        )
    }

    /// Whether FINAL can be answered without more inference.
    pub fn letters_ready(&self) -> bool {
        self.unread.is_none()
    }

    /// The full reading of a page the light mode first read without the
    /// expression and lettering models (the people detector's answers are reused).
    /// False when `stop` ended it (a page turn): the page stays unread, so
    /// asking again reads it in full.
    pub fn letters(&mut self, stop: &dyn Fn() -> bool) -> Result<bool, String> {
        if let Some((frame, pages, shaft)) = self.unread.take() {
            let scene = match self.read(&frame, &pages, shaft, true, stop) {
                Err(e) if e == STOPPED || stop() => {
                    self.unread = Some((frame, pages, shaft));
                    return Ok(false);
                }
                Ok(_) if stop() => {
                    // A model asked after the turn answered nothing (props).
                    self.unread = Some((frame, pages, shaft));
                    return Ok(false);
                }
                other => other?,
            };
            self.finals = panel_lines(&scene);
            self.notes.extend(scene.panels.iter().flat_map(|p| p.notes.iter().cloned()));
            self.notes.push(self.breakdown(&scene, true));
        }
        Ok(true)
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// The last page's faces and bodies with their scores, once.
    pub fn take_judged(&mut self) -> Option<(u32, u32, Vec<(f32, [f32; 4])>, Vec<(f32, [f32; 4])>)> {
        self.judged.take()
    }

    /// FACES and FINAL get the panel's full reading (characters, expression,
    /// props and lettering at once); a panel the analysis did not report has none.
    pub fn request(&mut self, panel: Area, mode: &str) -> Result<(), String> {
        let answers = if mode == "FINAL" && self.unread.is_none() { &self.finals } else { &self.panels };
        // A panel the second look at the people drew otherwise keeps its first reading.
        let line = match mode {
            "FACES" | "FINAL" => answers
                .iter()
                .chain(&self.panels)
                .find(|(area, _)| *area == panel)
                .map_or_else(|| "NONE".to_owned(), |(_, line)| line.clone()),
            _ => "NONE".to_owned(),
        };
        self.replies.push_back(line);
        Ok(())
    }

    /// "PROBE panels faces bodies", from the people detector alone.
    pub fn probe(&mut self, frame: &Frame) -> Result<(), String> {
        let scene = ccm_motion_core::analyze_with(&core_frame(frame), &mut self.detector, &self.tuning)?;
        let faces = scene.detections.faces.iter().filter(|(s, _)| *s >= self.tuning.face_score).count();
        let bodies = scene.detections.bodies.iter().filter(|(s, _)| *s >= self.tuning.body_score).count();
        self.replies.push_back(format!("PROBE {} {faces} {bodies}", scene.panels.len()));
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// What the page's motion is made of with every model on the GPU, with the lettering
    /// and expressions on the CPU, and in the light mode. CCM_TEST_DATA: a
    /// ComiColorMate-data folder; CCM_TEST_PAGES: page pictures, ";" between.
    #[test]
    #[ignore = "needs a GPU and the GPU pack"]
    fn motion_of_each_mode() {
        let data = PathBuf::from(std::env::var("CCM_TEST_DATA").unwrap());
        let device = Device::Dml(crate::gpu::inference_adapter(crate::gpu::AUTO).map_or(0, |(i, _)| i));
        let options = Options::default();
        let mut modes = [
            ("all on the GPU", LiteSession::launch_gpu_with(&data, device, false, false, true, options).unwrap()),
            ("shared GPU", LiteSession::launch_gpu_with(&data, device, true, false, true, options).unwrap()),
            ("light", LiteSession::launch(&data, false, true, options).unwrap()),
        ];
        // The parts of a panel's line: people with their masks, and lettering.
        let parts = |s: &LiteSession, mark: &str| -> Vec<Vec<String>> {
            s.finals.iter().flat_map(|(_, l)| l.split(" | ").map(str::to_owned).collect::<Vec<_>>())
                .filter_map(|p| p.find(&format!("{mark} ")).map(|at| p[at..].split(' ').map(str::to_owned).collect::<Vec<_>>()))
                .filter(|p| p.len() > 8 && p[0] == mark).collect()
        };
        for page in std::env::var("CCM_TEST_PAGES").unwrap().split(';') {
            let i = image::open(page).unwrap().to_rgb8();
            let frame = Frame { width: i.width(), height: i.height(), rgb: i.into_raw() };
            eprintln!("## {page}");
            let mut first: Option<Vec<Vec<String>>> = None;
            for (name, s) in &mut modes {
                let t = std::time::Instant::now();
                s.page(&frame, &[], false).unwrap();
                let start = t.elapsed().as_millis();
                s.letters(&|| false).unwrap();
                let people = parts(s, "P");
                let kinds: Vec<&str> = people.iter().map(|p| p[1].as_str()).collect();
                let base = first.get_or_insert_with(|| people.clone());
                let shape = |p: &Vec<String>| p[2..12].join(" ");
                let same = people.iter().filter(|p| base.iter().any(|b| shape(b) == shape(p))).count();
                let kind = people.iter().filter(|p| base.iter().any(|b| shape(b) == shape(p) && b[1] == p[1])).count();
                eprintln!("{name}: people move {start} ms, all {} ms | parts {} same shape {same} same kind {kind} of {} {kinds:?} | lettering {}",
                    t.elapsed().as_millis(), people.len(), base.len(), parts(s, "S").len());
            }
        }
    }
}
