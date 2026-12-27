//! Anime face and face-part finder: a port of nagadomi/animeface-2009
//! (MIT, Copyright (C) 2009-2016 nagadomi; github.com/nagadomi/animeface-2009,
//! commit 4b6c37c). Haar-like features of 32 x 32 windows, small MLPs: one
//! for the head's tilt, three for "face or not", one for the parts (eyes,
//! nose, mouth, chin). The weights are the original ones, written out by a
//! dev tool to `animeface-2009.bin` (little-endian f32). The arithmetic keeps
//! the C code's order (also its quirks) so it finds the same faces.

use std::path::Path;

pub const FILE: &str = "animeface-2009.bin";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// A face: its window and its parts (`eyes[0]` is the one on the picture's
/// left, the character's right).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Face {
    pub likelihood: f32,
    pub face: Rect,
    pub eyes: [Rect; 2],
    pub nose: Rect,
    pub mouth: Rect,
    pub chin: Rect,
}

struct Mlp {
    input: usize,
    hidden: usize,
    output: usize,
    w1: Vec<f32>,
    b1: Vec<f32>,
    w2: Vec<f32>,
    b2: Vec<f32>,
}

pub struct AnimeFace {
    dir: Mlp,
    detector: Mlp,
    bagging: [Mlp; 2],
    parts: Mlp,
}

const DIM: usize = 1152;

fn sigmoid(a: f32) -> f32 {
    1. / (1. + (-a).exp())
}

/// nv_vector_dot with SSE2: four running lanes, summed in order, then the rest.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n4 = a.len() / 4 * 4;
    let mut lane = [0f32; 4];
    for i in (0..n4).step_by(4) {
        for k in 0..4 {
            lane[k] += b[i + k] * a[i + k];
        }
    }
    let mut dp = lane[0] + lane[1] + lane[2] + lane[3];
    for i in n4..a.len() {
        dp += a[i] * b[i];
    }
    dp
}

impl Mlp {
    fn hidden(&self, x: &[f32]) -> Vec<f32> {
        (0..self.hidden).map(|m| sigmoid(self.b1[m] + dot(x, &self.w1[m * self.input..(m + 1) * self.input]))).collect()
    }
    /// The output layer before its sigmoid.
    fn raw(&self, x: &[f32]) -> Vec<f32> {
        let h = self.hidden(x);
        (0..self.output).map(|m| self.b2[m] + dot(&h, &self.w2[m * self.hidden..(m + 1) * self.hidden])).collect()
    }
    /// nv_mlp_predict_label: the most likely class over 0.5, else -1.
    fn label(&self, x: &[f32]) -> i32 {
        let y: Vec<f32> = self.raw(x).into_iter().map(sigmoid).collect();
        if y.len() == 1 {
            return if y[0] > 0.5 { 0 } else { 1 };
        }
        let (mut l, mut mp) = (-1, -f32::MAX);
        for (n, &v) in y.iter().enumerate() {
            if mp < v && v > 0.5 {
                mp = v;
                l = n as i32;
            }
        }
        l
    }
    /// nv_mlp_predict_d for class 0.
    fn predict(&self, x: &[f32]) -> f64 {
        1. / (1. + (-f64::from(self.raw(x)[0])).exp())
    }
}

/// NV_ROUND_INT: adds a half and truncates (towards zero).
fn round(x: f32) -> i32 {
    (0.5 + x) as i32
}

/// An integral image, (w + 1) x (h + 1).
struct Integral {
    v: Vec<f32>,
    cols: usize,
}

impl Integral {
    /// nv_integral, with its quirk: each row's running sum starts at its
    /// first pixel, so that pixel counts twice.
    fn new(img: &[f32], w: usize, h: usize) -> Self {
        let cols = w + 1;
        let mut v = vec![0f32; cols * (h + 1)];
        for row in 1..=h {
            let mut col_sum = img[(row - 1) * w];
            for col in 1..=w {
                let col_val = img[(row - 1) * w + col - 1];
                v[row * cols + col] = v[(row - 1) * cols + col] + col_sum + col_val;
                col_sum += col_val;
            }
        }
        Self { v, cols }
    }
    fn at(&self, y: i32, x: i32) -> f32 {
        self.v[y as usize * self.cols + x as usize]
    }
    /// NV_INTEGRAL_V
    fn sum(&self, x: i32, y: i32, xw: i32, yh: i32) -> f32 {
        self.at(yh, xw) - self.at(yh, x) - (self.at(y, xw) - self.at(y, x))
    }
}

fn diagonal(kind: u8, s: &Integral, px: i32, py: i32, xscale: f32, yscale: f32) -> f32 {
    let (mut p1, mut p2, mut area1, mut area2) = (0f32, 0f32, 0i32, 0i32);
    let mut add = |p: &mut f32, area: &mut i32, ppx: i32, ppy: i32, eex: i32, eey: i32| {
        *p += s.sum(ppx, ppy, eex, eey);
        *area += (eex - ppx) * (eey - ppy);
    };
    for i in 0..7 {
        let fi = i as f32;
        let (ppx, eex) = if kind == 1 { (px + round((1. + fi) * xscale), px + round(8. * xscale)) } else { (px, px + round((7. - fi) * xscale)) };
        add(&mut p1, &mut area1, ppx, py + round(fi * yscale), eex, py + round((fi + 1.) * yscale));
    }
    for i in 1..8 {
        let fi = i as f32;
        let (ppx, eex) = if kind == 1 { (px, px + round(fi * xscale)) } else { (px + round((8. - fi) * xscale), px + round(8. * xscale)) };
        add(&mut p2, &mut area2, ppx, py + round(fi * yscale), eex, py + round((fi + 1.) * yscale));
    }
    p1 / (area1 as f32 * 255.) - p2 / (area2 as f32 * 255.)
}

#[derive(Clone, Copy, PartialEq)]
enum Normalize {
    Max,
    Norm,
}

/// nv_face_haarlike: 12 x 12 cells of 8 features over the window.
fn haarlike(normalize: Normalize, s: &Integral, x: i32, y: i32, width: i32, height: i32) -> Vec<f32> {
    let mut f = vec![0f32; DIM];
    let (xscale, yscale) = (width as f32 / 32., height as f32 / 32.);
    let (xstep, ystep) = (xscale, yscale);
    let hystep = (32 - 8) / 2 * 8;
    let sy = round(4. * ystep);
    let sx = round(4. * xstep);
    for (hy, iy) in (0..24).step_by(2).enumerate() {
        let py = y + round(ystep * iy as f32);
        let ey = py + round(8. * ystep);
        let pty = (ey - py) as f32 * 255.;
        for (hx, ix) in (0..24).step_by(2).enumerate() {
            let px = x + round(xstep * ix as f32);
            let ex = px + round(8. * xstep);
            let base = hy * hystep + hx * 8;
            let area = s.at(ey, ex) - s.at(ey, px) - (s.at(py, ex) - s.at(py, px));
            let mut p1 = s.at(py + sy, ex) - s.at(py + sy, px) - (s.at(py, ex) - s.at(py, px));
            let mut p2 = area - p1;
            let ptx = (ex - px) as f32 * 255.;
            p1 /= sy as f32 * ptx;
            p2 /= (ey - (py + sy)) as f32 * ptx;
            if p1 > p2 {
                f[base] = p1 - p2;
            } else {
                f[base + 1] = p2 - p1;
            }
            let mut p1 = s.at(ey, px + sx) - s.at(ey, px) - (s.at(py, px + sx) - s.at(py, px));
            let mut p2 = area - p1;
            p1 /= sx as f32 * pty;
            p2 /= (ex - (px + sx)) as f32 * pty;
            if p1 > p2 {
                f[base + 2] = p1 - p2;
            } else {
                f[base + 3] = p2 - p1;
            }
            for (k, kind) in [(4, 1u8), (6, 2)] {
                let p = diagonal(kind, s, px, py, xscale, yscale);
                if p > 0. {
                    f[base + k] = p;
                } else {
                    f[base + k + 1] = -p;
                }
            }
        }
    }
    match normalize {
        Normalize::Max => {
            let (mut vmax, mut vmin) = (0f32, f32::MAX);
            for &v in &f {
                if v > vmax {
                    vmax = v;
                }
                if v != 0. && v < vmin {
                    vmin = v;
                }
            }
            if vmax != 0. && vmax > vmin {
                let k = 1. / (vmax - vmin);
                for v in f.iter_mut().filter(|v| **v != 0.) {
                    *v = (*v - vmin) * k;
                }
            }
        }
        Normalize::Norm => {
            let mut sq = 0f32;
            for &v in &f {
                sq += v * v;
            }
            if sq != 0. {
                let k = 1. / sq.sqrt();
                for v in &mut f {
                    *v *= k;
                }
            }
        }
    }
    f
}

/// nv_is_face_edge: the window holds about a face's amount of edges.
fn face_edge(window: i32, scale: f32, area: f32) -> bool {
    let v = area / (255. * window as f32 * window as f32) * scale * scale * 0.5;
    let top = window as f32 * 0.012 - 0.2;
    if (window as f32) < 84. {
        0.1 < v && v < top
    } else {
        (window as f32 - 64.) * 0.005 < v && v < top
    }
}

struct Candidate {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    z: f64,
    keep: bool,
}

/// nv_rect_intersect (l is the larger one), with its `byl <= axl` as written.
fn intersect(l: &Candidate, r: &Candidate) -> f32 {
    let (ax, ay, axl, ayl) = (l.x1, l.y1, l.x2, l.y2);
    let (bx, by, bxl, byl) = (r.x1, r.y1, r.x2, r.y2);
    let area_i = (r.x2 - r.x1) * (r.y2 - r.y1);
    if ax <= bx && bxl <= axl && ay <= by && byl <= axl {
        return 1.;
    }
    let mut area_j = 0.;
    if ax <= bx && axl >= bx {
        if ay <= by && ayl >= by {
            area_j = (axl.min(bxl) - bx) * (ayl.min(byl) - by);
        } else if ay <= byl && ayl >= byl {
            area_j = (axl.min(bxl) - bx) * (ayl.min(byl) - ay.max(by));
        }
    } else if ax >= bx && ax <= bxl {
        if by >= ay && by <= ayl {
            area_j = (bxl.min(axl) - ax) * (byl.min(ayl) - by);
        } else if byl >= ay && byl <= ayl {
            area_j = (bxl.min(axl) - ax) * (byl.min(ayl) - ay);
        }
    }
    area_j / area_i
}

impl AnimeFace {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&bytes).ok_or_else(|| format!("{}: not an animeface-2009 weight file", path.display()))
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let (magic, mut rest) = bytes.split_at_checked(4)?;
        let mut u32_at = |r: &mut &[u8]| -> Option<u32> {
            let (a, b) = r.split_at_checked(4)?;
            *r = b;
            Some(u32::from_le_bytes(a.try_into().ok()?))
        };
        if magic != b"AF09" || u32_at(&mut rest)? != 5 {
            return None;
        }
        let mut mlps = Vec::new();
        for _ in 0..5 {
            let (input, hidden, output) = (u32_at(&mut rest)? as usize, u32_at(&mut rest)? as usize, u32_at(&mut rest)? as usize);
            let mut take = |n: usize| -> Option<Vec<f32>> {
                let (a, b) = rest.split_at_checked(n * 4)?;
                rest = b;
                Some(a.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
            };
            let (w1, b1, w2, b2) = (take(input * hidden)?, take(hidden)?, take(hidden * output)?, take(output)?);
            if input != DIM {
                return None;
            }
            mlps.push(Mlp { input, hidden, output, w1, b1, w2, b2 });
        }
        let mut it = mlps.into_iter();
        let (dir, detector, b0, b1, parts) = (it.next()?, it.next()?, it.next()?, it.next()?, it.next()?);
        (rest.is_empty() && parts.output == 16).then_some(Self { dir, detector, bagging: [b0, b1], parts })
    }

    /// The faces in a BGRA picture (`w` x `h`), with the C tool's defaults
    /// (smallest window 42.592, step 4, scale 1.095, threshold 0.5).
    pub fn detect(&self, bgra: &[u8], w: usize, h: usize) -> Vec<Face> {
        self.detect_with(bgra, w, h, 42.592, 4., 1.095, 0.5)
    }

    #[allow(clippy::too_many_arguments)]
    fn detect_with(&self, bgra: &[u8], w: usize, h: usize, min_window: f32, step: f32, scale_factor: f32, threshold: f64) -> Vec<Face> {
        if w < 8 || h < 8 || bgra.len() < w * h * 4 {
            return Vec::new();
        }
        // nv_gray, nv_gaussian5x5, nv_laplacian1 (level 4), nv_integral
        let gray: Vec<f32> = bgra[..w * h * 4]
            .chunks_exact(4)
            .map(|p| {
                let mut g = 0.11f32 * f32::from(p[0]);
                g += 0.59 * f32::from(p[1]);
                g += 0.30 * f32::from(p[2]);
                g
            })
            .collect();
        const G: [[f32; 5]; 5] = [
            [1.831564E-002, 8.208500E-002, 1.353353E-001, 8.208500E-002, 1.831564E-002],
            [8.208500E-002, 3.678795E-001, 6.065307E-001, 3.678795E-001, 8.208500E-002],
            [1.353353E-001, 6.065307E-001, 1.000000E+000, 6.065307E-001, 1.353353E-001],
            [8.208500E-002, 3.678795E-001, 6.065307E-001, 3.678795E-001, 8.208500E-002],
            [1.831564E-002, 8.208500E-002, 1.353353E-001, 8.208500E-002, 1.831564E-002],
        ];
        let mut smooth = gray.clone();
        for row in 2..h.saturating_sub(2) {
            for col in 2..w.saturating_sub(2) {
                let mut v = 0f32;
                for (kr, k) in G.iter().enumerate() {
                    for (kc, &g) in k.iter().enumerate() {
                        v += gray[(row + kr - 2) * w + col + kc - 2] * g;
                    }
                }
                smooth[row * w + col] = (v * 1.621028E-001).min(255.);
            }
        }
        let mut edge = vec![0f32; w * h];
        for row in 1..h - 1 {
            for col in 1..w - 1 {
                let at = |r: usize, c: usize| smooth[r * w + c];
                let mut v = 0f32;
                v += at(row - 1, col);
                v += at(row, col - 1);
                v += at(row, col) * -4.;
                v += at(row, col + 1);
                v += at(row + 1, col);
                edge[row * w + col] = (v.max(0.) * 4.).min(255.);
            }
        }
        let gi = Integral::new(&gray, w, h);
        let ei = Integral::new(&edge, w, h);
        let (wf, hf) = (w as f32, h as f32);
        let mut found = Vec::new();
        let mut scale = min_window / 32.;
        while (w.min(h) as f32) / scale > min_window {
            let window = (32. * scale) as i32;
            let ye = ((hf - 32. * scale) / (step * scale)) as i32;
            let xe = ((wf - 32. * scale) / (step * scale)) as i32;
            for yi in 0..ye.max(0) {
                for xi in 0..xe.max(0) {
                    let y = (yi as f32 * step * scale) as i32;
                    let x = (xi as f32 * step * scale) as i32;
                    let ex = round(x as f32 + scale * 32.);
                    let ey = round(y as f32 + scale * 32.);
                    if ex >= w as i32 || ey >= h as i32 {
                        continue;
                    }
                    let area = ei.at(ey, ex) - ei.at(ey, x) - (ei.at(y, ex) - ei.at(y, x));
                    if !face_edge(window, scale, area) {
                        continue;
                    }
                    let f = haarlike(Normalize::Max, &gi, x, y, window, window);
                    // 0: tilted -30 to 30 degrees
                    if self.dir.label(&f) != 0 {
                        continue;
                    }
                    if self.detector.predict(&f) > 0.1 {
                        let z = self.bagging.iter().map(|m| 0.5 * m.predict(&f)).sum::<f64>();
                        if z > threshold {
                            found.push(Candidate { x1: x as f32, y1: y as f32, x2: ex as f32, y2: ey as f32, z, keep: true });
                        }
                    }
                }
            }
            scale *= scale_factor;
        }
        // Overlaps: the more likely (else the smaller) stays. Sorted by area.
        found.sort_by(|a, b| ((a.x2 - a.x1) * (a.y2 - a.y1)).total_cmp(&((b.x2 - b.x1) * (b.y2 - b.y1))));
        for i in (0..found.len()).rev() {
            if !found[i].keep {
                continue;
            }
            for j in (0..i).rev() {
                if !found[j].keep {
                    continue;
                }
                if intersect(&found[i], &found[j]) > 0.1 {
                    let (a, b) = (&found[i], &found[j]);
                    let drop_i = if a.z == b.z { a.x2 - a.x1 > b.x2 - b.x1 } else { a.z <= b.z };
                    if drop_i {
                        found[i].keep = false;
                        break;
                    }
                    found[j].keep = false;
                }
            }
        }
        found
            .iter()
            .filter(|c| c.keep)
            .map(|c| {
                let window = c.x2 as i32 - c.x1 as i32;
                let f = haarlike(Normalize::Norm, &gi, c.x1 as i32, c.y1 as i32, window, window);
                let p = self.parts.raw(&f);
                let d = c.x2 - c.x1;
                let part = |k: usize| Rect { x: round(c.x1 + d * (p[k] - p[k + 2])), y: round(c.y1 + d * (p[k + 1] - p[k + 3])), w: round(d * p[k + 2] * 2.), h: round(d * p[k + 3] * 2.) };
                let dot = |k: usize| {
                    let s = round(d * (1. / 32. * 2.));
                    Rect { x: round(c.x1 + d * (p[k] - 1. / 32.)), y: round(c.y1 + d * (p[k + 1] - 1. / 32.)), w: s, h: s }
                };
                Face {
                    likelihood: c.z as f32,
                    face: Rect { x: round(c.x1), y: round(c.y1), w: round(c.x2 - c.x1), h: round(c.y2 - c.y1) },
                    eyes: [part(0), part(4)],
                    nose: dot(8),
                    mouth: part(10),
                    chin: dot(14),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quirky_integral_counts_each_rows_first_pixel_twice() {
        let s = Integral::new(&[1., 2., 3., 4.], 2, 2);
        // row 1: 1+1, 1+1+2 ; row 2 adds 3+3, 3+3+4
        assert_eq!((s.at(1, 1), s.at(1, 2), s.at(2, 1), s.at(2, 2)), (2., 4., 8., 14.));
        assert_eq!(round(1.49), 1);
        assert_eq!(round(-0.7), 0);
        assert_eq!(dot(&[1., 2., 3., 4., 5.], &[1., 1., 1., 1., 2.]), 20.);
    }

    #[test]
    fn rejects_a_file_that_is_not_the_weights() {
        assert!(AnimeFace::parse(b"AF09\x05\0\0\0").is_none());
        assert!(AnimeFace::parse(b"nope").is_none());
    }

    /// The port against the C build (temp/animeface-2009/driver/af.exe) on
    /// the saved test pictures. Run by hand.
    #[test]
    #[ignore]
    fn finds_the_faces_the_c_build_finds() {
        let model = AnimeFace::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/motion-lite/animeface-2009.bin"))).unwrap();
        let temp = std::path::PathBuf::from(std::env::var("TEMP").unwrap()).join(r"opencode\af");
        for n in 0..8 {
            // A binary PPM: "P6 w h 255" then RGB.
            let Ok(ppm) = std::fs::read(temp.join(format!("{n}-full.ppm"))) else { continue };
            let mut fields = Vec::new();
            let mut at = 0;
            while fields.len() < 4 {
                while ppm[at].is_ascii_whitespace() {
                    at += 1;
                }
                let start = at;
                while !ppm[at].is_ascii_whitespace() {
                    at += 1;
                }
                fields.push(String::from_utf8_lossy(&ppm[start..at]).to_string());
            }
            let (w, h): (usize, usize) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
            let bgra: Vec<u8> = ppm[at + 1..at + 1 + w * h * 3].chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            let t = std::time::Instant::now();
            let faces = model.detect(&bgra, w, h);
            let ms = t.elapsed().as_millis();
            for f in &faces {
                let r = |r: Rect| format!("{} {} {} {}", r.x, r.y, r.w, r.h);
                eprintln!("RUST {n} {:.3} {}  {}  {}  {}", f.likelihood, r(f.face), r(f.eyes[0]), r(f.eyes[1]), r(f.mouth));
            }
            eprintln!("RUST {n} done {} faces {ms} ms", faces.len());
        }
    }
}
