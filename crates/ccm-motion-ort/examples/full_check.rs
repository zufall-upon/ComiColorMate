//! Runs the high-quality analysis (the GPU pack's full-size models) on the CPU
//! for comparison with the old Python worker.
//! Usage: full_check <onnxruntime library> <qwen-motion dir> <out dir> [shaft hip] <page.rgb>...
//! Each page.rgb is "width height\n" followed by RGB bytes.
use ccm_motion_core::{analyze_motion, frame::Frame, Models, Tuning};
use ccm_motion_ort::{Device, IsNet, Koharu, RtDetr, WdTagger};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let (lib, dir, out) = (&args[1], Path::new(&args[2]), Path::new(&args[3]));
    let mut pages = &args[4..];
    let aggressive = pages.first().is_some_and(|a| a == "shaft-hip");
    if aggressive {
        pages = &pages[1..];
    }
    let threads = 8;
    let cpu = Device::Cpu;
    let mut detector = RtDetr::open_on(lib, &dir.join("rtdetr/model-dml.onnx"), 1280, threads, false, cpu)?;
    detector.threshold = 0.1;
    let mut tagger = WdTagger::open_on(lib, &dir.join("wd-tagger/model.onnx"), &dir.join("wd-tagger/selected_tags.csv"), threads, false, cpu)?;
    let mut letters = Koharu::open_highres(lib, &dir.join("koharu-layout/koharu-layout-highres-dml.onnx"),
                                           &dir.join("koharu-layout/koharu-layout-highres-mask-head.onnx"), threads, cpu)?;
    let mut segmenter = IsNet::open(lib, &dir.join("animeseg/isnetis.onnx"), threads, cpu)?;
    // The app's defaults (lite::Options::default()).
    let mut tuning = Tuning { face_score: 0.35, face_in_body: 0.35, body_score: 0.5, head_up: 0.3, ..Tuning::default() };
    if let Ok(v) = std::env::var("HEAD_UP") {
        tuning.head_up = v.parse().unwrap();
    }
    tuning.shaft = aggressive;
    tuning.hip = aggressive;
    tuning.head_aggressive = aggressive;
    let env = |k: &str| std::env::var(k).ok();
    if env("MODES").as_deref() == Some("auto") {
        (tuning.head_auto, tuning.shaft_auto, tuning.hip_auto) = (true, true, true);
    }
    if let Some(v) = env("AUTO") { tuning.auto_score = v.parse().unwrap(); }
    if let Some(v) = env("LIMIT") { tuning.join_limit = v.parse().unwrap(); }
    if let Some(v) = env("BODY") { tuning.body_score = v.parse().unwrap(); }
    if let Some(v) = env("FACE") { tuning.face_score = v.parse().unwrap(); }
    tuning.mouth_always = env("MOUTH").is_some();
    for page in pages {
        let bytes = std::fs::read(page).map_err(|e| e.to_string())?;
        let nl = bytes.iter().position(|b| *b == b'\n').unwrap();
        let head = String::from_utf8_lossy(&bytes[..nl]).to_string();
        let mut wh = head.split_whitespace().map(|v| v.parse::<u32>().unwrap());
        let (width, height) = (wh.next().unwrap(), wh.next().unwrap());
        let frame = Frame { width, height, rgb: bytes[nl + 1..].to_vec() };
        let mut models = Models::default();
        models.tagger = Some(&mut tagger);
        models.letters = Some(&mut letters);
        models.segmenter = Some(&mut segmenter);
        let t = Instant::now();
        let scene = analyze_motion(&frame, &mut detector, &mut models, &tuning)?;
        let sec = t.elapsed().as_secs_f32();
        let stem = Path::new(page).file_stem().unwrap().to_string_lossy().to_string();
        let mut f = std::fs::File::create(out.join(format!("{stem}_stage2_scenes.txt"))).map_err(|e| e.to_string())?;
        for p in &scene.panels {
            for n in &p.notes { eprintln!("NOTE {n}"); }
            let a = p.panel;
            writeln!(f, "{} {} {} {}\t{}", a.x, a.y, a.w, a.h, p.line.clone().unwrap_or_else(|| "NONE".into())).unwrap();
        }
        eprintln!("{stem}: {sec:.1}s panels={} silhouette={}ms", scene.panels.len(), scene.timings.silhouette_ms);
    }
    Ok(())
}
