//! Lettering: protection masks and onomatopoeia cues (effects.py and
//! puppets.protection / outside_bubbles), plus pre/post-processing for the
//! Koharu layout detector at 768 px (detector only, INT8). The GPU pack
//! traces each onomatopoeia with the model's mask head; here the glyph mask
//! comes from the ink inside its box, which keeps the 45 MB graph small.
use crate::img::{pyround, Filter, Mask, Rgb};

/// One detection in page pixels. `mask` is None for a filled box.
#[derive(Clone, Debug)]
pub struct Letter {
    pub score: f32,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub mask: Option<Mask>,
}

impl Letter {
    pub fn boxed(score: f32, x: i64, y: i64, w: i64, h: i64) -> Self {
        Self { score, x, y, w, h, mask: None }
    }
    fn covers(&self, x: i64, y: i64) -> bool {
        match &self.mask {
            None => true,
            Some(m) => m.at((x - self.x) as usize, (y - self.y) as usize),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Letters {
    pub text: Vec<Letter>,
    pub sound: Vec<Letter>,
    pub bubble: Vec<Letter>,
}

/// Anything that finds text, onomatopoeia and balloons on a whole page.
pub trait LetterDetector {
    fn name(&self) -> &str;
    fn detect(&mut self, page: &Rgb) -> Result<Letters, String>;
}

/// puppets.outside_bubbles: onomatopoeia whose centre is not in a balloon.
pub fn outside_bubbles<'a>(sounds: &'a [Letter], bubbles: &[Letter]) -> Vec<&'a Letter> {
    sounds
        .iter()
        .filter(|s| {
            let (cx, cy) = (pyround(s.x as f64 + s.w as f64 / 2.), pyround(s.y as f64 + s.h as f64 / 2.));
            !bubbles.iter().any(|b| b.x <= cx && cx < b.x + b.w && b.y <= cy && cy < b.y + b.h && b.covers(cx, cy))
        })
        .collect()
}

/// puppets.protection: soft mask of lettering over the panel (panel-sized),
/// or empty when nothing overlaps it.
pub fn protection(instances: &[&Letter], panel: (i64, i64), size: (usize, usize)) -> Vec<f32> {
    let (px, py) = panel;
    let (width, height) = size;
    let mut out: Vec<f32> = Vec::new();
    for l in instances {
        let (ax0, ay0) = (l.x.max(px), l.y.max(py));
        let (ax1, ay1) = ((l.x + l.w).min(px + width as i64), (l.y + l.h).min(py + height as i64));
        if ax1 <= ax0 || ay1 <= ay0 {
            continue;
        }
        if out.is_empty() {
            out = vec![0f32; width * height];
        }
        for y in ay0..ay1 {
            for x in ax0..ax1 {
                if l.covers(x, y) {
                    out[(y - py) as usize * width + (x - px) as usize] = 1.;
                }
            }
        }
    }
    if !out.is_empty() {
        crate::silhouette::blur(&mut out, width, height, 4);
        out.iter_mut().for_each(|v| *v = (*v * 3.).clamp(0., 1.));
    }
    out
}

pub const CELL: i64 = 4;

/// A renderer cue for onomatopoeia: area relative to the panel.
#[derive(Clone, Debug)]
pub struct Decal {
    pub kind: &'static str,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub cols: i64,
    pub rows: i64,
    pub bits: String,
}

type Rect = (i64, i64, i64, i64);

fn union(boxes: &[Rect]) -> Rect {
    let x0 = boxes.iter().map(|b| b.0).min().unwrap();
    let y0 = boxes.iter().map(|b| b.1).min().unwrap();
    let x1 = boxes.iter().map(|b| b.0 + b.2).max().unwrap();
    let y1 = boxes.iter().map(|b| b.1 + b.3).max().unwrap();
    (x0, y0, x1 - x0, y1 - y0)
}

fn margin(kind: &str, w: i64, h: i64) -> i64 {
    let (w, h) = (w as f64, h as f64);
    match kind {
        "pop" => (0.1 * w.max(h)).ceil() as i64 + 2,
        "hop" => (0.12 * w.min(h)).max(3.).min(16.).ceil() as i64 + 3,
        _ => (0.05 * w.min(h)).max(2.).min(6.).ceil() as i64 + 3,
    }
}

fn room(b: Rect, kind: &str, panel: Rect) -> Rect {
    let (px, py, pw, ph) = panel;
    let m = margin(kind, b.2, b.3);
    let (x0, y0) = (px.max(b.0 - m), py.max(b.1 - m));
    let (x1, y1) = ((px + pw).min(b.0 + b.2 + m), (py + ph).min(b.1 + b.3 + m));
    (x0, y0, (x1 - x0).div_euclid(CELL) * CELL, (y1 - y0).div_euclid(CELL) * CELL)
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

fn hex(bits: &[bool]) -> String {
    let mut flat: Vec<u8> = bits.iter().map(|b| *b as u8).collect();
    while flat.len() % 4 != 0 {
        flat.push(0);
    }
    flat.chunks(4).map(|c| format!("{:x}", (c[0] << 3) | (c[1] << 2) | (c[2] << 1) | c[3])).collect()
}

/// effects.sfx_cues: repeated lettering shakes, large lettering pops, the
/// rest hops; neighbours whose motion would collide move as one.
pub fn sfx_cues(instances: &[&Letter], panel: Rect, limit: usize) -> Vec<Decal> {
    let (px, py, pw, ph) = panel;
    let mine: Vec<&Letter> = instances
        .iter()
        .copied()
        .filter(|l| {
            let (cx, cy) = (l.x as f64 + l.w as f64 / 2., l.y as f64 + l.h as f64 / 2.);
            px as f64 <= cx && cx < (px + pw) as f64 && py as f64 <= cy && cy < (py + ph) as f64
        })
        .collect();
    if mine.is_empty() {
        return Vec::new();
    }
    let rect = |i: usize| (mine[i].x, mine[i].y, mine[i].w, mine[i].h);
    let kind_of = |g: &[usize]| -> &'static str {
        if mine.len() >= 3 {
            return "shake";
        }
        let b = union(&g.iter().map(|&i| rect(i)).collect::<Vec<_>>());
        if (b.2 * b.3) as f64 >= 0.04 * (pw * ph) as f64 {
            "pop"
        } else {
            "hop"
        }
    };
    let mut groups: Vec<Vec<usize>> = (0..mine.len()).map(|i| vec![i]).collect();
    loop {
        let rooms: Vec<Rect> = groups.iter().map(|g| room(union(&g.iter().map(|&i| rect(i)).collect::<Vec<_>>()), kind_of(g), panel)).collect();
        let mut hit = None;
        'outer: for a in 0..groups.len() {
            for b in a + 1..groups.len() {
                if overlaps(rooms[a], rooms[b]) {
                    hit = Some((a, b));
                    break 'outer;
                }
            }
        }
        match hit {
            Some((a, b)) => {
                let g = groups.remove(b);
                groups[a].extend(g);
            }
            None => break,
        }
    }
    let best = |g: &Vec<usize>| g.iter().map(|&i| mine[i].score).fold(f32::MIN, f32::max);
    groups.sort_by(|a, b| best(b).total_cmp(&best(a)));
    let mut cues = Vec::new();
    for group in groups.iter().take(limit) {
        let kind = kind_of(group);
        let (ax, ay, aw, ah) = room(union(&group.iter().map(|&i| rect(i)).collect::<Vec<_>>()), kind, panel);
        if aw < 2 * CELL || ah < 2 * CELL {
            continue;
        }
        let mut cover = Mask::new(aw as usize, ah as usize);
        for &i in group {
            let l = mine[i];
            for y in (ay.max(l.y))..((ay + ah).min(l.y + l.h)) {
                for x in (ax.max(l.x))..((ax + aw).min(l.x + l.w)) {
                    if l.covers(x, y) {
                        cover.v[(y - ay) as usize * aw as usize + (x - ax) as usize] = true;
                    }
                }
            }
        }
        let cover = cover.dilate(2);
        let (cols, rows) = ((aw / CELL) as usize, (ah / CELL) as usize);
        let mut cells = vec![false; cols * rows];
        for y in 0..ah as usize {
            for x in 0..aw as usize {
                if cover.at(x, y) {
                    cells[(y / CELL as usize) * cols + x / CELL as usize] = true;
                }
            }
        }
        if !cells.iter().any(|c| *c) {
            continue;
        }
        cues.push(Decal { kind, x: ax - px, y: ay - py, w: aw, h: ah, cols: cols as i64, rows: rows as i64, bits: hex(&cells) });
    }
    cues
}

// ---------------------------------------------------------------- Koharu ----

pub const TEXT: usize = 0;
pub const SOUND: usize = 1;
pub const BUBBLE: usize = 2;
pub const PANEL: usize = 3;

/// NCHW input: bilinear square resize, ImageNet mean/std.
pub fn koharu_input(page: &Rgb, size: usize) -> Vec<f32> {
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    let small = page.resize(size, size, Filter::Bilinear, None);
    let mut out = vec![0f32; 3 * size * size];
    for (i, p) in small.px.chunks_exact(3).enumerate() {
        for c in 0..3 {
            out[c * size * size + i] = (p[c] as f32 / 255. - MEAN[c]) / STD[c];
        }
    }
    out
}

fn iou(a: Rect, b: Rect) -> f64 {
    let ix = ((a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0)).max(0);
    let iy = ((a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1)).max(0);
    let i = (ix * iy) as f64;
    i / ((a.2 * a.3 + b.2 * b.3) as f64 - i).max(1.)
}

/// `dets` (Q×4: cx, cy, w, h normalised) and `logits` (Q×classes) as the graph
/// gives them; LayoutDetector.detect without the mask head.
pub fn koharu_decode(page: &Rgb, dets: &[f32], logits: &[f32], classes: usize, threshold: f32) -> Letters {
    koharu_decode_with(page, dets, logits, classes, threshold, &mut |_, _| None)
}

fn koharu_best(logits: &[f32], classes: usize, i: usize) -> (f32, usize) {
    let mut best = (0f32, 0usize);
    for c in 0..4 {
        let p = 1. / (1. + (-logits[i * classes + c].clamp(-45., 45.)).exp());
        if p > best.0 {
            best = (p, c);
        }
    }
    best
}

/// The queries whose onomatopoeia the mask head traces, best first (the
/// Python worker's `traced`).
pub fn koharu_traced(dets: &[f32], logits: &[f32], classes: usize, threshold: f32) -> Vec<usize> {
    let mut found: Vec<(f32, usize)> = (0..dets.len() / 4)
        .filter_map(|i| {
            let best = koharu_best(logits, classes, i);
            (best.0 >= threshold && best.1 == SOUND && dets[i * 4..i * 4 + 4].iter().all(|v| v.is_finite()))
                .then_some((best.0, i))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().map(|(_, i)| i).collect()
}

/// As `koharu_decode`; `traced` gives an onomatopoeia's mask from the query
/// index and box when a mask head ran, otherwise the ink is used.
pub fn koharu_decode_with(page: &Rgb, dets: &[f32], logits: &[f32], classes: usize, threshold: f32,
                          traced: &mut dyn FnMut(usize, Rect) -> Option<Mask>) -> Letters {
    let q = dets.len() / 4;
    let (width, height) = (page.w as f64, page.h as f64);
    let mut cand: Vec<(f32, usize, usize)> = Vec::new();
    for i in 0..q {
        let mut best = (0f32, 0usize);
        for c in 0..4 {
            let p = 1. / (1. + (-logits[i * classes + c].clamp(-45., 45.)).exp());
            if p > best.0 {
                best = (p, c);
            }
        }
        if best.0 >= threshold && best.1 != PANEL && dets[i * 4..i * 4 + 4].iter().all(|v| v.is_finite()) {
            cand.push((best.0, best.1, i));
        }
    }
    cand.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut found: [Vec<Letter>; 3] = Default::default();
    for (score, label, i) in cand {
        let (cx, cy, bw, bh) = (dets[i * 4] as f64, dets[i * 4 + 1] as f64, dets[i * 4 + 2] as f64, dets[i * 4 + 3] as f64);
        let x0 = pyround((cx - bw / 2.) * width).max(0);
        let y0 = pyround((cy - bh / 2.) * height).max(0);
        let x1 = pyround((cx + bw / 2.) * width).min(width as i64);
        let y1 = pyround((cy + bh / 2.) * height).min(height as i64);
        let r = (x0, y0, x1 - x0, y1 - y0);
        if r.2 < 4 || r.3 < 4 {
            continue;
        }
        if found[label].iter().any(|o| iou(r, (o.x, o.y, o.w, o.h)) > 0.7) {
            continue;
        }
        let mut l = Letter::boxed(score, r.0, r.1, r.2, r.3);
        if label == SOUND {
            l.mask = Some(traced(i, r).unwrap_or_else(|| ink_mask(page, r)));
        }
        found[label].push(l);
    }
    let [text, sound, bubble] = found;
    Letters { text, sound, bubble }
}

/// The glyphs inside an onomatopoeia box: ink against the box's border
/// colour, lines that cross the whole box (panel art) left out, holes filled.
pub fn ink_mask(page: &Rgb, r: Rect) -> Mask {
    let (w, h) = (r.2 as usize, r.3 as usize);
    let lum: Vec<f64> = (0..w * h)
        .map(|i| {
            let p = page.at(r.0 as usize + i % w, r.1 as usize + i / w);
            0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64
        })
        .collect();
    let mut border: Vec<f64> = Vec::new();
    for x in 0..w {
        border.push(lum[x]);
        border.push(lum[(h - 1) * w + x]);
    }
    for y in 0..h {
        border.push(lum[y * w]);
        border.push(lum[y * w + w - 1]);
    }
    let bg = crate::img::median(&mut border);
    let ink = Mask { w, h, v: lum.iter().map(|v| (v - bg).abs() > 40.).collect() }.dilate(1);
    // 8-connected components; drop those running from one side to the other.
    let mut label = vec![0usize; w * h];
    let mut keep = Mask::new(w, h);
    let mut next = 0;
    for start in 0..w * h {
        if !ink.v[start] || label[start] != 0 {
            continue;
        }
        next += 1;
        let mut stack = vec![start];
        let mut members = Vec::new();
        label[start] = next;
        let (mut l, mut t, mut rr, mut b) = (w, h, 0, 0);
        while let Some(i) = stack.pop() {
            members.push(i);
            let (x, y) = (i % w, i / w);
            l = l.min(x);
            t = t.min(y);
            rr = rr.max(x);
            b = b.max(y);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if ink.v[j] && label[j] == 0 {
                        label[j] = next;
                        stack.push(j);
                    }
                }
            }
        }
        let across = (l == 0 && rr == w - 1) || (t == 0 && b == h - 1);
        if !across {
            for i in members {
                keep.v[i] = true;
            }
        }
    }
    let border = Mask::from_fn(w, h, |x, y| x == 0 || y == 0 || x + 1 == w || y + 1 == h);
    let outside = Mask::grow(&border, &keep.not(), w + h);
    outside.not()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_group_and_size() {
        let a = Letter::boxed(0.9, 10, 10, 20, 20);
        let b = Letter::boxed(0.8, 32, 12, 20, 20);
        let cues = sfx_cues(&[&a, &b], (0, 0, 400, 400), 10);
        // Close neighbours merge into one hopping cue.
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, "hop");
        let big = Letter::boxed(0.9, 100, 100, 120, 120);
        let cues = sfx_cues(&[&big], (0, 0, 400, 400), 10);
        assert_eq!(cues[0].kind, "pop");
    }

    #[test]
    fn ink_mask_keeps_glyph_and_drops_crossing_line() {
        let mut px = vec![255u8; 60 * 40 * 3];
        let mut put = |x: usize, y: usize| px[(y * 60 + x) * 3..][..3].copy_from_slice(&[0, 0, 0]);
        for y in 0..40 {
            put(5, y); // a panel line crossing the box
        }
        for y in 12..28 {
            for x in 25..35 {
                if x < 27 || x > 32 || y < 14 || y > 25 {
                    put(x, y); // a hollow glyph
                }
            }
        }
        let page = Rgb::new(60, 40, px);
        let m = ink_mask(&page, (0, 0, 60, 40));
        assert!(!m.at(5, 20));
        assert!(m.at(30, 20), "hole filled");
        assert!(m.at(25, 12));
    }
}
