//! What the light people detector finds at 640 px beside 1280 px, page by page.
//! Usage: size_check <onnxruntime library> <motion-lite dir with both models> <page.rgb>...
use ccm_motion_core::{analyze_motion, frame::Frame, Models, PageScene, Tuning};
use ccm_motion_ort::RtDetr;
use std::path::Path;

fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let area = |r: &[f32; 4]| ((r[2] - r[0]).max(0.)) * ((r[3] - r[1]).max(0.));
    let i = area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    i / (area(a) + area(b) - i).max(1.)
}

/// The light mode's full reading: 640 px, and 1280 px again where that was not sure.
struct Twice<'a>(&'a mut RtDetr, &'a mut RtDetr, usize);
impl ccm_motion_core::PeopleDetector for Twice<'_> {
    fn name(&self) -> &str { "640 and 1280" }
    fn finds_layout(&self) -> bool { true }
    fn detect(&mut self, page: &ccm_motion_core::frame::Luma) -> Result<ccm_motion_core::Detections, String> {
        let mut found = self.0.detect(page)?;
        if ccm_motion_core::rtdetr::doubtful(&found) {
            self.2 += 1;
            let more = self.1.detect(page)?;
            ccm_motion_core::rtdetr::filled(&mut found, more);
        }
        Ok(found)
    }
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(&args[2]);
    let open = |file: &str, size| {
        RtDetr::open(&args[1], &dir.join(file), size, 8, true).map(|mut d| {
            d.threshold = 0.1;
            d
        })
    };
    let (mut big, mut small) = (open("rtdetr-1280-int8.onnx", 1280)?, open("rtdetr-640-int8.onnx", 640)?);
    let tuning = Tuning { face_score: 0.30, face_in_body: 0.30, body_score: 0.40, head_up: 0.30, auto_score: 0.45,
        join_limit: 4, mouth_always: true, hip: true, ..Tuning::default() };
    for page in &args[3..] {
        let bytes = std::fs::read(page).map_err(|e| e.to_string())?;
        let nl = bytes.iter().position(|b| *b == b'\n').unwrap();
        let wh: Vec<u32> = std::str::from_utf8(&bytes[..nl]).unwrap().split_whitespace().map(|v| v.parse().unwrap()).collect();
        let frame = Frame { width: wh[0], height: wh[1], rgb: bytes[nl + 1..].to_vec() };
        let run = |d: &mut RtDetr| analyze_motion(&frame, d, &mut Models::default(), &tuning);
        let (a, b): (PageScene, PageScene) = (run(&mut big)?, run(&mut small)?);
        if std::env::var_os("RAW").is_some() {
            for (n, s) in [("1280", &a), ("640", &b)] {
                for (k, v) in [("face", &s.detections.faces), ("body", &s.detections.bodies), ("frame", &s.detections.frames)] {
                    for (p, r) in v {
                        println!("RAW {} {} {} {n} {k} {p:.3} {:.1} {:.1} {:.1} {:.1}", Path::new(page).file_stem().unwrap().to_string_lossy(), wh[0], wh[1], r[0], r[1], r[2], r[3]);
                    }
                }
            }
        }
        let mut twice = Twice(&mut small, &mut big, 0);
        let c = analyze_motion(&frame, &mut twice, &mut Models::default(), &tuning)?;
        let again = twice.2;
        {
            let missed = |s: &PageScene| {
                let count = |x: &Vec<(f32, [f32; 4])>, y: &Vec<(f32, [f32; 4])>, least: f32| {
                    x.iter().filter(|d| d.0 >= least && !y.iter().any(|e| e.0 >= least && iou(&d.1, &e.1) > 0.5)).count()
                };
                (count(&a.detections.faces, &s.detections.faces, 0.30), count(&a.detections.bodies, &s.detections.bodies, 0.40), count(&a.detections.frames, &s.detections.frames, 0.35))
            };
            let sum = |s: &PageScene| (s.panels.iter().map(|p| p.characters.len()).sum::<usize>(), s.panels.iter().map(|p| p.motions.len()).sum::<usize>());
            let same = b.panels.iter().filter(|p| c.panels.iter().any(|q| q.panel == p.panel)).count();
            println!("SUM {} missed face/body/frame 640 {:?} full {:?} | people,motions 1280 {:?} 640 {:?} full {:?} | second looks {again} | panels kept {same}/{} full {}",
                Path::new(page).file_stem().unwrap().to_string_lossy(), missed(&b), missed(&c), sum(&a), sum(&b), sum(&c), b.panels.len(), c.panels.len());
        }
        println!("## {} {}x{}", Path::new(page).file_stem().unwrap().to_string_lossy(), wh[0], wh[1]);
        for (name, x, y, least) in [
            ("faces", &a.detections.faces, &b.detections.faces, 0.30),
            ("bodies", &a.detections.bodies, &b.detections.bodies, 0.40),
            ("frames", &a.detections.frames, &b.detections.frames, 0.35),
        ] {
            let sure = |v: &Vec<(f32, [f32; 4])>| v.iter().filter(|d| d.0 >= least).cloned().collect::<Vec<_>>();
            let (x, y) = (sure(x), sure(y));
            print!("  {name} {} -> {}:", x.len(), y.len());
            for (s, r) in &x {
                match y.iter().map(|(t, q)| (iou(r, q), *t, q)).max_by(|p, q| p.0.total_cmp(&q.0)).filter(|m| m.0 > 0.4) {
                    Some((o, t, q)) => print!(" [{s:.2}>{t:.2} iou {o:.2} d {:+.0},{:+.0},{:+.0},{:+.0}]", q[0] - r[0], q[1] - r[1], q[2] - r[2], q[3] - r[3]),
                    None => print!(" [{s:.2} LOST]"),
                }
            }
            for (t, q) in &y {
                if x.iter().all(|(_, r)| iou(r, q) <= 0.4) {
                    print!(" [NEW {t:.2}]");
                }
            }
            println!();
        }
        for (name, s) in [("1280", &a), ("640 ", &b)] {
            let panels: Vec<String> = s.panels.iter().map(|p| format!("({},{},{},{} chars {} motions {})", p.panel.x, p.panel.y, p.panel.w, p.panel.h, p.characters.len(), p.motions.len())).collect();
            println!("  {name} panels {} {}", panels.len(), panels.join(" "));
        }
    }
    Ok(())
}
