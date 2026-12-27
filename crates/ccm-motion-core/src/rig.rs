//! Port of tools/qwen_motion/puppets.py (characters, head_from_body, rig,
//! scene_line), so the existing Windows renderer plays the result unchanged.
use crate::frame::Area;
use std::fmt::Write;

pub const CELL: usize = 4;

/// (x0, y0, x1, y1) in panel pixels.
pub type Box4 = [f32; 4];

#[derive(Clone, Debug)]
pub struct Character {
    pub face: Box4,
    pub body: Box4,
    /// The face was detected, not estimated from the body.
    pub seen: bool,
    /// Judged as a whole (a figure filling the panel with no face): only
    /// its lower part moves (puppets.characters "lower").
    pub lower: bool,
}

pub struct Rig {
    pub kind: &'static str,
    pub area: Area,
    pub cols: usize,
    pub rows: usize,
    pub head: Vec<u8>,
    pub body: Vec<u8>,
    pub pivot: (i64, i64),
    pub scale: i64,
    /// Prop axis (joint x, joint y, tip x, tip y, radius), panel pixels.
    pub prop: Option<[f64; 5]>,
    /// The face box it was built around, panel pixels (written as "F" parts).
    pub face: Option<Box4>,
    /// How sure the detector is of that face; 0 for one only estimated from the body.
    pub face_score: f32,
    /// Tears / sweat seen on that face (`expression::drops`), the "F" part's extra word.
    pub drops: &'static str,
}

pub fn head_from_body(b: Box4) -> Box4 {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    let side = (0.45 * w).min(0.28 * h).max(8.);
    let cx = (b[0] + b[2]) / 2.;
    [cx - side / 2., b[1], cx + side / 2., b[1] + side]
}

/// Faces and bodies are (score, box). Mirrors puppets.characters without the
/// "lower body" branch, which only the GPU pack's prop motions use.
///
/// `face_in_body` (<= `face_score`) also accepts a weaker face when its centre
/// lies inside a body found with at least `body_score` (a face half hidden by
/// hair scores lower, but the person around it is still clear).
pub fn characters(faces: &[(f32, Box4)], bodies: &[(f32, Box4)], height: f32, face_score: f32, body_score: f32, limit: usize) -> Vec<Character> {
    characters_tuned(faces, bodies, height, face_score, face_score, body_score, limit)
}

pub fn characters_tuned(faces: &[(f32, Box4)], bodies: &[(f32, Box4)], height: f32, face_score: f32, face_in_body: f32, body_score: f32, limit: usize) -> Vec<Character> {
    let mut faces: Vec<_> = faces.to_vec();
    faces.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut used = vec![false; bodies.len()];
    let mut chars: Vec<Character> = Vec::new();
    for (score, f) in faces {
        if f[2] - f[0] < 6. || f[3] - f[1] < 6. {
            continue;
        }
        let (fcx, fcy) = ((f[0] + f[2]) / 2., (f[1] + f[3]) / 2.);
        let in_body = || bodies.iter().any(|(s, b)| *s >= body_score && b[0] <= fcx && fcx <= b[2] && b[1] <= fcy && fcy <= b[3]);
        if score < face_score && !(score >= face_in_body.min(face_score) && in_body()) {
            continue;
        }
        // A weaker duplicate of a face already taken.
        if chars.iter().any(|c| {
            let ix = (c.face[2].min(f[2]) - c.face[0].max(f[0])).max(0.);
            let iy = (c.face[3].min(f[3]) - c.face[1].max(f[1])).max(0.);
            ix * iy > 0.5 * (f[2] - f[0]) * (f[3] - f[1])
        }) {
            continue;
        }
        let (cx, cy) = ((f[0] + f[2]) / 2., (f[1] + f[3]) / 2.);
        let own = bodies
            .iter()
            .enumerate()
            .filter(|(_, (_, b))| b[0] <= cx && cx <= b[2] && b[1] <= cy && cy <= b[3])
            .min_by(|a, b| {
                let area = |b: &Box4| (b[2] - b[0]) * (b[3] - b[1]);
                area(&a.1 .1).total_cmp(&area(&b.1 .1))
            });
        let body = match own {
            Some((i, (_, b))) => {
                used[i] = true;
                *b
            }
            None => {
                let (fw, fh) = (f[2] - f[0], f[3] - f[1]);
                [f[0] - fw, f[1], f[2] + fw, f[3] + 2.5 * fh]
            }
        };
        chars.push(Character { face: f, body, seen: true, lower: false });
    }
    for (i, (score, b)) in bodies.iter().enumerate() {
        if used[i] || *score < body_score || chars.iter().any(|c| c.body == *b) {
            continue;
        }
        // A second, overlapping box around a figure whose face was found is the
        // same person; an estimated head there would move it twice.
        if chars.iter().any(|c| c.seen && iou(&c.body, b) > 0.5 && {
            let (cx, cy) = ((c.face[0] + c.face[2]) / 2., (c.face[1] + c.face[3]) / 2.);
            b[0] <= cx && cx <= b[2] && b[1] <= cy && cy <= b[3]
        }) {
            continue;
        }
        chars.push(Character { face: head_from_body(*b), body: *b, seen: false, lower: false });
    }
    let band = (0.25 * height).max(1.);
    chars.sort_by(|a, b| {
        ((a.face[1] / band).round(), -a.face[0]).partial_cmp(&((b.face[1] / band).round(), -b.face[0])).unwrap()
    });
    chars.truncate(limit);
    chars
}

fn iou(a: &Box4, b: &Box4) -> f32 {
    let ix = (a[2].min(b[2]) - a[0].max(b[0])).max(0.);
    let iy = (a[3].min(b[3]) - a[1].max(b[1])).max(0.);
    let i = ix * iy;
    i / ((a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - i).max(1.)
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

/// Head and body weights in whole cells. `silhouette` and `protect` are
/// panel-sized; `protect` (lettering) may be empty for "none".
pub fn rig(c: &Character, width: usize, height: usize, silhouette: &[f32], protect: &[f32], kind: &'static str) -> Option<Rig> {
    rig_tuned(c, width, height, silhouette, protect, kind, 0.)
}

/// `head_up` grows the head region upwards by that many face heights (drawn
/// ink only), for faces whose box starts below the hair line: with the eyes
/// hidden by a fringe the detector boxes the lower face, and the fringe would
/// otherwise stay behind while the face turns. 0 = the GPU pack's rig.
pub fn rig_tuned(c: &Character, width: usize, height: usize, silhouette: &[f32], protect: &[f32], kind: &'static str, head_up: f32) -> Option<Rig> {
    let [fx0, fy0, fx1, fy1] = c.face;
    let [bx0, by0, bx1, by1] = c.body;
    let (fw, fh) = (fx1 - fx0, fy1 - fy0);
    let (cx, cy) = ((fx0 + fx1) / 2., (fy0 + fy1) / 2.);
    let up = head_up.max(0.) * fh;
    // Ellipse grown upwards by `up`: its bottom stays where it was.
    let (ecy, ery) = (cy - 0.1 * fh - up / 2., 0.95 * fh + up / 2.);
    let x0 = (bx0.min(cx - 1.3 * fw) - 10.).max(0.) as usize;
    let y0 = (by0.min(fy0 - 0.6 * fh - up) - 10.).max(0.) as usize;
    let x1 = (bx1.max(cx + 1.3 * fw) + 10.).min(width as f32) as usize;
    let y1 = (by1 + 10.).min(height as f32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (w, h) = ((x1 - x0) / CELL * CELL, (y1 - y0) / CELL * CELL);
    if w < 4 * CELL || h < 4 * CELL {
        return None;
    }
    let (cols, rows) = (w / CELL, h / CELL);
    let mut head = vec![0f32; cols * rows];
    let mut body = vec![0f32; cols * rows];
    let (mut hmax, mut bmax) = (0f32, 0f32);
    let bw = (bx1 - bx0).max(1.);
    for yy in 0..h {
        let y = y0 + yy;
        let ys = y as f32;
        for xx in 0..w {
            let x = x0 + xx;
            let xs = x as f32;
            let edge = xs.min(width as f32 - 1. - xs).min(ys.min(height as f32 - 1. - ys));
            let guard = if protect.is_empty() { 0. } else { protect[y * width + x] };
            let keep = (1. - guard) * smooth(edge / 14.);
            let shape = silhouette[y * width + x];
            let d = ((xs - cx) / (0.95 * fw)).powi(2) + ((ys - ecy) / ery).powi(2);
            let core = if xs >= fx0 && xs < fx1 && ys >= fy0 && ys < fy1 { 1. } else { 0. };
            let hv = smooth((1.25 - d) / 0.6) * shape.max(core) * keep;
            let bv = smooth((xs - bx0) / (0.15 * bw + 1.))
                * smooth((bx1 - xs) / (0.15 * bw + 1.))
                * smooth((ys - (fy1 - 0.2 * fh)) / (0.3 * fh))
                * smooth((by0 + 0.85 * (by1 - by0) - ys) / (0.25 * (by1 - by0) + 1.));
            let bv = (bv * shape * keep).max(hv);
            hmax = hmax.max(hv);
            bmax = bmax.max(bv);
            let cell = (yy / CELL) * cols + xx / CELL;
            head[cell] += hv;
            body[cell] += bv;
        }
    }
    if hmax < 0.2 && bmax < 0.2 {
        return None;
    }
    let n = (CELL * CELL) as f32;
    let pool = |a: Vec<f32>| a.into_iter().map(|v| (v / n * 255.).round().clamp(0., 255.) as u8).collect();
    Some(Rig {
        kind,
        area: Area { x: x0 as u32, y: y0 as u32, w: w as u32, h: h as u32 },
        cols,
        rows,
        head: pool(head),
        body: pool(body),
        pivot: ((cx - x0 as f32).round() as i64, (fy1 + 0.15 * fh - y0 as f32).round() as i64),
        scale: ((fh / 70.).clamp(0.6, 4.) * 100.) as i64,
        prop: None,
        face: Some(c.face),
        face_score: 0.,
        drops: "",
    })
}

/// Every motion name the renderer knows, as a static string.
pub fn kind_static(kind: &str) -> &'static str {
    const KINDS: &[&str] = &[
        "calm", "happy", "surprised", "angry", "sad", "nervous", "flushed", "twitch", "shy", "laugh", "straw", "sip", "ice_bar", "slide_bar", "hip_bob",
        "slide_bar+happy", "slide_bar+surprised", "slide_bar+angry", "slide_bar+sad", "slide_bar+nervous", "slide_bar+flushed",
        "slide_bar+twitch", "slide_bar+shy", "slide_bar+laugh",
    ];
    KINDS.iter().copied().find(|k| *k == kind).unwrap_or("calm")
}

/// The worker's reply line ("SCENE ... | P ... | S ..."), in panel pixels.
pub fn scene_line(rigs: &[Rig]) -> Option<String> {
    scene_line_with(rigs, &[])
}

pub fn scene_line_with(rigs: &[Rig], decals: &[crate::sfx::Decal]) -> Option<String> {
    if rigs.is_empty() && decals.is_empty() {
        return None;
    }
    let rects: Vec<(i64, i64, i64, i64)> = rigs
        .iter()
        .map(|r| (r.area.x as i64, r.area.y as i64, r.area.w as i64, r.area.h as i64))
        .chain(decals.iter().map(|d| (d.x, d.y, d.w, d.h)))
        .collect();
    let ux0 = rects.iter().map(|r| r.0).min()?;
    let uy0 = rects.iter().map(|r| r.1).min()?;
    let ux1 = rects.iter().map(|r| r.0 + r.2).max()?;
    let uy1 = rects.iter().map(|r| r.1 + r.3).max()?;
    let mut s = format!("SCENE {ux0} {uy0} {} {}", ux1 - ux0, uy1 - uy0);
    for (i, r) in rigs.iter().enumerate() {
        let (x, y) = (r.area.x as i64, r.area.y as i64);
        write!(s, " | P {} {} {} {} {} {} {} ", r.kind, x - ux0, y - uy0, r.area.w, r.area.h, r.cols, r.rows).ok()?;
        for v in &r.head {
            write!(s, "{v:02x}").ok()?;
        }
        s.push(' ');
        for v in &r.body {
            write!(s, "{v:02x}").ok()?;
        }
        write!(s, " {} {} {} {}", r.pivot.0, r.pivot.1, r.scale, i * 250).ok()?;
        if let Some([mx, my, tx, ty, radius]) = r.prop {
            let n = |v: f64| v as i64;
            write!(s, " {} {} {} {} {}", n(mx) - x, n(my) - y, n(tx) - x, n(ty) - y, n(radius)).ok()?;
        }
    }
    // Face boxes, clipped to the scene: the AI loop finds the eyes in them.
    // Each says how sure the detector is of it ("s82"; "s0": a guess from the body).
    for (f, score, drops) in rigs.iter().filter_map(|r| r.face.map(|f| (f, r.face_score, r.drops))) {
        let (x0, y0) = ((f[0].round() as i64).max(ux0), (f[1].round() as i64).max(uy0));
        let (x1, y1) = ((f[2].round() as i64).min(ux1), (f[3].round() as i64).min(uy1));
        if x1 - x0 >= 2 && y1 - y0 >= 2 {
            write!(s, " | F {} {} {} {} s{:.0}", x0 - ux0, y0 - uy0, x1 - x0, y1 - y0, score * 100.).ok()?;
            if !drops.is_empty() {
                write!(s, " {drops}").ok()?;
            }
        }
    }
    for (j, d) in decals.iter().enumerate() {
        write!(s, " | S {} {} {} {} {} {} {} {} {}", d.kind, d.x - ux0, d.y - uy0, d.w, d.h, d.cols, d.rows, d.bits, 150 + j * 200).ok()?;
    }
    Some(s)
}
