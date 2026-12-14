//! Port of puppets.py reading_order, loose_figures and scene_panels, and of
//! PeopleDetector.detect's spread halves (inference.py), so stage 2 chooses
//! panels the way the GPU worker does: the detector's frames first, then a
//! scene of its own for every face or figure outside all of them (close-ups
//! drawn over the gutters, panels bleeding off the page).
use crate::frame::{Frame, Luma};
use crate::rig::Box4;
use crate::{Detections, PeopleDetector};

fn area(b: &Box4) -> f32 {
    (b[2] - b[0]) * (b[3] - b[1])
}

fn centre_in(b: &Box4, a: &Box4) -> bool {
    let (cx, cy) = ((b[0] + b[2]) / 2., (b[1] + b[3]) / 2.);
    a[0] <= cx && cx < a[2] && a[1] <= cy && cy < a[3]
}

fn overlap(a: &Box4, b: &Box4) -> f32 {
    (a[2].min(b[2]) - a[0].max(b[0])).max(0.) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.)
}

/// Panels in manga reading order: the right page of a spread first, rows from
/// the top, right to left within a row. Tiny boxes and boxes that contain
/// another panel are dropped.
pub fn reading_order(boxes: &[Box4], width: f32, height: f32, smallest: f32) -> Vec<Box4> {
    let page = width * height;
    let boxes: Vec<Box4> = boxes.iter().copied().filter(|b| area(b) >= smallest * page).collect();
    let inside = |a: &Box4, b: &Box4| overlap(a, b) >= 0.9 * area(a);
    let mut sorted = boxes.clone();
    sorted.sort_by(|a, b| area(b).total_cmp(&area(a)).then(a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)));
    let mut unique: Vec<Box4> = Vec::new();
    for b in sorted {
        if !unique.iter().any(|o| inside(o, &b) && inside(&b, o)) {
            unique.push(b);
        }
    }
    let unique: Vec<Box4> = unique.iter().copied().filter(|b| !unique.iter().any(|o| o != b && inside(o, b))).collect();
    let spread = width > 1.25 * height;
    let mut out = Vec::new();
    for side in 0..2 {
        let mut group: Vec<Box4> = unique
            .iter()
            .copied()
            .filter(|b| (if !spread || (b[0] + b[2]) / 2. >= width / 2. { 0 } else { 1 }) == side)
            .collect();
        group.sort_by(|a, b| a[1].total_cmp(&b[1]));
        let mut rows: Vec<Vec<Box4>> = Vec::new();
        for b in group {
            let row = rows.iter_mut().find(|row| {
                let r = row[0];
                b[3].min(r[3]) - b[1].max(r[1]) > 0.5 * (b[3] - b[1]).min(r[3] - r[1])
            });
            match row {
                Some(row) => row.push(b),
                None => rows.push(vec![b]),
            }
        }
        for mut row in rows {
            row.sort_by(|a, b| b[2].total_cmp(&a[2]));
            out.extend(row);
        }
    }
    out
}

/// Boxes for figures outside every panel, so they get a scene of their own.
pub fn loose_figures(panels: &[Box4], faces: &[(f32, Box4)], bodies: &[(f32, Box4)], width: f32, height: f32) -> Vec<Box4> {
    let loose: Vec<Box4> = faces.iter().filter(|(s, f)| *s >= 0.35 && !panels.iter().any(|p| centre_in(f, p))).map(|(_, f)| *f).collect();
    let mut sorted: Vec<&(f32, Box4)> = bodies.iter().collect();
    sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut boxes: Vec<Box4> = Vec::new();
    for (score, body) in sorted {
        if *score < 0.5 || panels.iter().any(|p| centre_in(body, p)) {
            continue;
        }
        let mut b = *body;
        for f in &loose {
            if centre_in(f, body) {
                // The head often sticks out above the body box.
                b = [b[0].min(f[0]), b[1].min(f[1]), b[2].max(f[2]), b[3].max(f[3])];
            }
        }
        boxes.push(b);
    }
    for f in &loose {
        if !boxes.iter().any(|b| centre_in(f, b)) {
            let (fw, fh) = (f[2] - f[0], f[3] - f[1]);
            boxes.push([f[0] - 0.5 * fw, f[1] - 0.2 * fh, f[2] + 0.5 * fw, f[3] + 1.5 * fh]);
        }
    }
    let mut out: Vec<Box4> = Vec::new();
    for b in boxes {
        let b = [b[0].round().max(0.), b[1].round().max(0.), b[2].round().min(width), b[3].round().min(height)];
        if b[2] <= b[0] || b[3] <= b[1] || area(&b) < 0.01 * width * height {
            continue;
        }
        if out.iter().any(|o| overlap(&b, o) > 0.5 * area(&b)) {
            continue;
        }
        out.push(b);
    }
    out
}

/// Detector frames in reading order plus regions recovered for faces outside
/// them. The second list holds the recovered regions ("face only" panels,
/// where an unrelated partial body must not add an estimated head).
pub fn scene_panels(frames: &[Box4], faces: &[(f32, Box4)], bodies: &[(f32, Box4)], width: f32, height: f32) -> (Vec<Box4>, Vec<Box4>) {
    let panels = reading_order(frames, width, height, 0.01);
    let loose = loose_figures(&panels, faces, bodies, width, height);
    if loose.is_empty() {
        return (panels, Vec::new());
    }
    let mut all = panels.clone();
    all.extend(loose.iter().copied());
    let ordered = reading_order(&all, width, height, 0.01);
    let mut recovered: Vec<Box4> = Vec::new();
    let mut sorted: Vec<&(f32, Box4)> = faces.iter().collect();
    sorted.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)));
    for (score, face) in sorted {
        if *score < 0.35 {
            continue;
        }
        let (cx, cy) = ((face[0] + face[2]) / 2., (face[1] + face[3]) / 2.);
        let covers = |b: &Box4| b[0] <= cx && cx < b[2] && b[1] <= cy && cy < b[3];
        let occupied: Vec<Box4> = ordered.iter().chain(recovered.iter()).copied().collect();
        if occupied.iter().any(covers) {
            continue;
        }
        let Some(mut region) = loose.iter().copied().find(covers) else {
            continue;
        };
        // Keep the part holding the face outside every other scene.
        for o in &occupied {
            let [x, y, r, s] = region;
            let [a, b, c, d] = *o;
            if r <= a || c <= x || s <= b || d <= y {
                continue;
            }
            let parts = [[x, y, a, s], [c, y, r, s], [x, y, r, b], [x, d, r, s]];
            let rank = |p: &Box4| {
                let fw = (p[2].min(face[2]) - p[0].max(face[0])).max(0.);
                let fh = (p[3].min(face[3]) - p[1].max(face[1])).max(0.);
                (fw * fh, area(p))
            };
            if let Some(best) = parts.iter().filter(|p| covers(p)).max_by(|p, q| rank(p).partial_cmp(&rank(q)).unwrap_or(std::cmp::Ordering::Equal)) {
                region = *best;
            }
        }
        let (w, h) = (region[2] - region[0], region[3] - region[1]);
        if w.min(h) >= 24. && w * h >= 0.01 * width * height {
            recovered.push(region);
        }
    }
    if recovered.is_empty() {
        return (ordered, recovered);
    }
    let mut all = ordered;
    all.extend(recovered.iter().copied());
    (reading_order(&all, width, height, 0.01), recovered)
}

/// inference.py PeopleDetector._looks_like_spread, on a 96×72 thumbnail.
pub fn looks_like_spread(frame: &Frame) -> bool {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (tw, th) = (96usize, 72usize);
    // Box-filtered thumbnail.
    let mut thumb = vec![[0f32; 3]; tw * th];
    for ty in 0..th {
        let (y0, y1) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (x0, x1) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1));
            let mut acc = [0f64; 3];
            let mut n = 0f64;
            for y in y0..y1.min(h) {
                for x in x0..x1.min(w) {
                    let p = &frame.rgb[(y * w + x) * 3..][..3];
                    for c in 0..3 {
                        acc[c] += p[c] as f64;
                    }
                    n += 1.;
                }
            }
            thumb[ty * tw + tx] = [(acc[0] / n.max(1.)) as f32, (acc[1] / n.max(1.)) as f32, (acc[2] / n.max(1.)) as f32];
        }
    }
    let chroma = |p: &[f32; 3]| p.iter().fold(f32::MIN, |a, &b| a.max(b)) - p.iter().fold(f32::MAX, |a, &b| a.min(b));
    let coloured = thumb.iter().filter(|p| chroma(p) > 20.).count() as f32 / thumb.len() as f32;
    if coloured < 0.12 {
        return true;
    }
    // A narrow, mostly uniform column in the middle.
    let rows = 4..th - 4;
    for x in 45..51 {
        let mut column: Vec<[f32; 3]> = rows.clone().map(|y| thumb[y * tw + x]).collect();
        let mut median = [0f32; 3];
        for c in 0..3 {
            let mut v: Vec<f32> = column.iter().map(|p| p[c]).collect();
            v.sort_by(|a, b| a.total_cmp(b));
            median[c] = v[v.len() / 2];
        }
        column.retain(|p| (0..3).all(|c| (p[c] - median[c]).abs() < 14.));
        if column.len() as f32 >= 0.9 * rows.len() as f32 {
            return true;
        }
    }
    false
}

/// The whole page in one pass, or a wide spread as two overlapping halves
/// (each at full model resolution), merging boxes seen on both.
pub fn detect_page(detector: &mut dyn PeopleDetector, frame: &Frame, luma: &Luma) -> Result<Detections, String> {
    let (w, h) = (luma.w, luma.h);
    if !(w as f32 > 1.25 * h as f32 && looks_like_spread(frame)) {
        return detector.detect(luma);
    }
    let halves = [(0, w / 2 + w / 20), (w / 2 - w / 20, w)];
    let mut found = Detections::default();
    for (x0, x1) in halves {
        let part = detector.detect(&luma.crop(crate::frame::Area { x: x0 as u32, y: 0, w: (x1 - x0) as u32, h: h as u32 }))?;
        let merge = |dst: &mut Vec<(f32, Box4)>, src: Vec<(f32, Box4)>| {
            for (s, b) in src {
                let b = [b[0] + x0 as f32, b[1], b[2] + x0 as f32, b[3]];
                let dup = dst.iter().any(|(_, o)| {
                    let inter = overlap(&b, o);
                    inter / (area(&b) + area(o) - inter).max(1.) > 0.5
                });
                if !dup {
                    dst.push((s, b));
                }
            }
        };
        merge(&mut found.faces, part.faces);
        merge(&mut found.bodies, part.bodies);
        merge(&mut found.text, part.text);
        merge(&mut found.frames, part.frames);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_outside_panels_gets_a_scene() {
        // Two panels; a confident face drawn over the gutter between them.
        let frames = [[0., 0., 1000., 900.], [0., 1100., 1000., 2000.]];
        let faces = [(0.8, [300., 800., 600., 1200.])];
        let (panels, recovered) = scene_panels(&frames, &faces, &[], 1000., 2000.);
        // Same as puppets.scene_panels: the loose box itself becomes a scene.
        assert!(recovered.is_empty());
        assert_eq!(panels.len(), 3);
        assert!(panels.contains(&[150., 720., 750., 1800.]));
    }

    #[test]
    fn reading_order_right_to_left() {
        let boxes = [[0., 0., 50., 50.], [50., 0., 100., 50.], [0., 60., 100., 100.]];
        let o = reading_order(&boxes, 100., 100., 0.01);
        assert_eq!(o[0], boxes[1]);
        assert_eq!(o[1], boxes[0]);
        assert_eq!(o[2], boxes[2]);
    }
}
