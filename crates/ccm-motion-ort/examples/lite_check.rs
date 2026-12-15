//! Times the light mode (the bundled INT8 models on the CPU) stage by stage.
//! Usage: lite_check <onnxruntime library> <motion-lite dir> <threads> <page.rgb>...
//! Each page.rgb is "width height\n" followed by RGB bytes.
//! Env: EXPR=0 turns expressions off, SFX=0 turns lettering off,
//! TAGGER=<file> picks the expression model in the models dir (default wd-tagger-int8.onnx).
use ccm_motion_core::{analyze_motion, frame::Frame, Models, Tuning};
use ccm_motion_ort::{Koharu, RtDetr, WdTagger};
use std::path::Path;
use std::time::Instant;

struct Det<'a> { inner: &'a mut RtDetr, calls: usize, ms: f64 }
impl ccm_motion_core::PeopleDetector for Det<'_> {
    fn name(&self) -> &str { self.inner.name() }
    fn finds_layout(&self) -> bool { true }
    fn detect(&mut self, page: &ccm_motion_core::frame::Luma) -> Result<ccm_motion_core::Detections, String> {
        let t = Instant::now();
        let r = self.inner.detect(page);
        self.ms += t.elapsed().as_secs_f64() * 1000.;
        self.calls += 1;
        r
    }
}

/// Counts and times the tagger's runs (one run per call; the session batch is 1).
struct Counted<'a> { inner: &'a mut WdTagger, calls: usize, crops: usize, ms: f64, mouth: usize, mouth_ms: f64 }
impl ccm_motion_core::expression::Tagger for Counted<'_> {
    fn scores(&mut self, crops: &[ccm_motion_core::img::Rgb], names: &[&str]) -> Result<Vec<ccm_motion_core::expression::Scores>, String> {
        let t = Instant::now();
        let r = self.inner.scores(crops, names);
        let ms = t.elapsed().as_secs_f64() * 1000.;
        self.ms += ms;
        if names.len() <= 2 {
            self.mouth += crops.len();
            self.mouth_ms += ms;
        }
        self.calls += 1;
        self.crops += crops.len();
        r
    }
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let (lib, dir) = (&args[1], Path::new(&args[2]));
    let threads: i32 = args[3].parse().map_err(|_| "threads")?;
    let pages = &args[4..];
    let env = |k: &str| std::env::var(k).ok();
    let size = 1280;
    let t = Instant::now();
    let mut detector = RtDetr::open(lib, &dir.join("rtdetr-1280-int8.onnx"), size, threads, true)?;
    detector.threshold = 0.1;
    let mut tagger = WdTagger::open(lib, &dir.join(env("TAGGER").unwrap_or_else(|| "wd-tagger-int8.onnx".into())), &dir.join("selected_tags.csv"), threads, true)?;
    let mut letters = Koharu::open(lib, &dir.join("koharu-layout-768-int8.onnx"), threads, true)?;
    eprintln!("open {:.0}ms", t.elapsed().as_secs_f64() * 1000.);
    // lite::Options::default() through LiteSession::apply_options.
    let tuning = Tuning {
        face_score: 0.30,
        face_in_body: 0.30,
        body_score: 0.40,
        head_up: 0.30,
        auto_score: 0.45,
        join_limit: 4,
        mouth_always: true,
        shaft: env("SHAFT").is_some(),
        hip: true,
        ..Tuning::default()
    };
    println!("page,panels,total_ms,luma_ms,detect_ms,letters_ms,panels_ms,silhouette_ms,tag_ms,rigs_ms");
    for page in pages {
        let bytes = std::fs::read(page).map_err(|e| e.to_string())?;
        let nl = bytes.iter().position(|b| *b == b'\n').unwrap();
        let head = String::from_utf8_lossy(&bytes[..nl]).to_string();
        let mut wh = head.split_whitespace().map(|v| v.parse::<u32>().unwrap());
        let (width, height) = (wh.next().unwrap(), wh.next().unwrap());
        let frame = Frame { width, height, rgb: bytes[nl + 1..].to_vec() };
        for _ in 0..2 {
            let mut models = Models::default();
            let mut counted = Counted { inner: &mut tagger, calls: 0, crops: 0, ms: 0., mouth: 0, mouth_ms: 0. };
            if env("EXPR").as_deref() != Some("0") {
                models.tagger = Some(&mut counted);
            }
            if env("SFX").as_deref() != Some("0") {
                models.letters = Some(&mut letters);
            }
            let t = Instant::now();
            let mut det = Det { inner: &mut detector, calls: 0, ms: 0. };
            let scene = analyze_motion(&frame, &mut det, &mut models, &tuning)?;
            eprintln!("  detector calls={} {:.0}ms", det.calls, det.ms);
            let total = t.elapsed().as_secs_f64() * 1000.;
            drop(models);
            eprintln!("  tagger calls={} crops={} {:.0}ms (mouth crops={} {:.0}ms)", counted.calls, counted.crops, counted.ms, counted.mouth, counted.mouth_ms);
            let s = &scene.timings;
            let stem = Path::new(page).file_stem().unwrap().to_string_lossy();
            println!(
                "{stem},{},{total:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0},{:.0}",
                scene.panels.len(), s.luma_ms, s.detect_ms, s.letters_ms, s.panels_ms, s.silhouette_ms, s.tag_ms, s.rigs_ms
            );
        }
    }
    Ok(())
}
