//! The bundled light animation: the GPU pack's questions answered in this
//! process on the CPU, with the reply strings the Python worker would send.
//! The people detector (RT-DETR 1280 INT8), expression tagger and lettering
//! detector run through the app's own onnxruntime.dll; ccm-motion-core does
//! the rest. One analysis per page answers PAGE, then every FACES and FINAL.
use crate::{layout::Area, window::Frame};
use ccm_motion_core::{analyze_motion, frame::Frame as CoreFrame, Models, Tuning};
use ccm_motion_ort::{Device, IsNet, Koharu, Placement, RtDetr, WdTagger};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub const DETECTOR: &str = "rtdetr-1280-int8.onnx";
pub const TAGGER: &str = "wd-tagger-int8.onnx";
pub const TAGS: &str = "selected_tags.csv";
pub const LETTERS: &str = "koharu-layout-768-int8.onnx";

/// The folder beside the EXE that the normal ZIP ships the models in.
pub fn models_dir(data: &Path) -> PathBuf {
    data.parent().unwrap_or(data).join("motion-lite")
}

pub fn installed(data: &Path) -> bool {
    models_dir(data).join(DETECTOR).is_file()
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
    tagger: Option<WdTagger>,
    detector: RtDetr,
    tuning: Tuning,
    options: Options,
    threads: i32,
    /// The DirectML adapter of the full-size models, or None for the light ones.
    gpu: Option<Device>,
    panels: Vec<(Area, String)>,
    replies: VecDeque<String>,
    /// The last page's detector output, for the check shown after a threshold moves.
    judged: Option<(u32, u32, Vec<(f32, [f32; 4])>, Vec<(f32, [f32; 4])>)>,
    /// Why detected people got no lower-body motion on the last page.
    notes: Vec<String>,
}

/// About half of the cores, at most four: more threads were not faster in
/// the check tool, and the reader and the colorizer keep the rest.
/// Half the logical cores, up to 8: on a 4-core test machine 2 -> 4 threads
/// took a light page from 23 s to 15 s, and the old cap of 4 left most of a
/// larger CPU idle while the page waited for its motion.
fn threads() -> i32 {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    (cores / 2).clamp(1, 8) as i32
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
        let mut detector = RtDetr::open(&library, &dir.join(DETECTOR), 1280, threads, true)?;
        // Weak candidates stay; the tuning thresholds decide what is used.
        detector.threshold = 0.1;
        let tagger = if dir.join(TAGGER).is_file() && dir.join(TAGS).is_file() {
            Some(WdTagger::open(&library, &dir.join(TAGGER), &dir.join(TAGS), threads, true)?)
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
            letters,
            tagger,
            detector,
            tuning: Tuning { head_aggressive, hip, ..Tuning::default() },
            options,
            threads,
            panels: Vec::new(),
            replies: VecDeque::from(["READY".to_owned()]),
            judged: None,
            notes: Vec::new(),
        };
        session.apply_options();
        Ok(session)
    }

    /// The high-quality mode: the GPU pack's full-size models on the DirectML
    /// adapter of `device` (each falls back to the CPU on its own), plus the
    /// character cut-out model, with the same analysis as the light mode.
    pub fn launch_gpu(data: &Path, device: Device, head_aggressive: bool, hip: bool, options: Options) -> Result<Self, String> {
        let dir = gpu_dir(data);
        if !gpu_installed(data) {
            return Err(crate::i18n::tr("高品質アニメのGPUパックが見つかりません（設定→セットアップで導入）").into());
        }
        let runtime = data.join("runtime-0.1");
        #[cfg(windows)]
        crate::engine::pin_directml(&runtime)?;
        let library = runtime.join("onnxruntime.dll");
        let library = library.to_string_lossy();
        // DirectML does the work; the CPU threads only feed it (and serve a fallback).
        let threads = threads();
        let mut detector = RtDetr::open_on(&library, &dir.join(GPU_FILES[0]), 1280, threads, false, device)?;
        detector.threshold = 0.1;
        let tagger = WdTagger::open_on(&library, &dir.join(GPU_FILES[1]), &dir.join(GPU_FILES[2]), threads, false, device)?;
        let letters = Koharu::open_highres(&library, &dir.join(GPU_FILES[3]), &dir.join(GPU_FILES[4]), threads, device)?;
        let segmenter = IsNet::open(&library, &dir.join(GPU_FILES[5]), threads, device)?;
        let mut session = Self {
            segmenter: Some(segmenter),
            gpu: Some(device),
            letters: Some(letters),
            tagger: Some(tagger),
            detector,
            tuning: Tuning { head_aggressive, hip, ..Tuning::default() },
            options,
            threads,
            panels: Vec::new(),
            replies: VecDeque::from(["READY".to_owned()]),
            judged: None,
            notes: Vec::new(),
        };
        session.apply_options();
        Ok(session)
    }

    /// Models that left DirectML for the CPU since the last call, with why.
    pub fn take_fallbacks(&mut self) -> Vec<String> {
        let mut out = Vec::new();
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
        };
        let engine = match self.gpu {
            None => "軽量 CPU".to_owned(),
            Some(_) => format!(
                "高品質 人物={} 表情={} 擬音={} 切り抜き={}",
                place(self.detector.device()),
                self.tagger.as_ref().map_or("-".into(), |t| place(t.device())),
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

    pub fn page(&mut self, frame: &Frame, shaft: bool) -> Result<(), String> {
        let mut tuning = self.tuning;
        tuning.shaft = shaft;
        let mut models = Models::default();
        if self.options.expressions {
            if let Some(t) = self.tagger.as_mut() {
                models.tagger = Some(t as &mut dyn ccm_motion_core::expression::Tagger);
            }
        }
        if self.options.sfx {
            if let Some(k) = self.letters.as_mut() {
                models.letters = Some(k as &mut dyn ccm_motion_core::sfx::LetterDetector);
            }
        }
        if let Some(s) = self.segmenter.as_mut() {
            models.segmenter = Some(s as &mut dyn ccm_motion_core::silhouette::Segmenter);
        }
        let scene = analyze_motion(&core_frame(frame), &mut self.detector, &mut models, &tuning)?;
        self.judged = Some((frame.width, frame.height, scene.detections.faces.clone(), scene.detections.bodies.clone()));
        self.panels = scene
            .panels
            .iter()
            .map(|p| {
                let a = p.panel;
                (Area { x: a.x, y: a.y, w: a.w, h: a.h }, p.line.clone().unwrap_or_else(|| "NONE".into()))
            })
            .collect();
        self.notes = scene.panels.iter().flat_map(|p| p.notes.iter().cloned()).collect();
        let t = &scene.timings;
        let rest = t.luma_ms + t.panels_ms + (t.rigs_ms - t.silhouette_ms).max(0.);
        self.notes.push(format!(
            "内訳 人物{:.0}ms 擬音{:.0}ms 表情{:.0}ms 切り抜き{:.0}ms その他{:.0}ms threads={}",
            t.detect_ms, t.letters_ms, t.tag_ms, t.silhouette_ms, rest, self.threads
        ));
        self.replies.push_back(scene.page_reply());
        Ok(())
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
        let line = match mode {
            "FACES" | "FINAL" => self
                .panels
                .iter()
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
