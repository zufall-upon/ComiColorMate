//! Cover color matching for every model. After a page is colored, its colors
//! are nudged toward the colors read from the book's cover (or its first color
//! page). Only the Lab color channels move; lightness and line art stay.
//!
//! Two parts, both weak by design:
//! - the whole page's color balance moves halfway toward the cover's;
//! - each color (hair, clothes, eyes) is pulled toward a cover color only when
//!   one is close. When no cover color is close, that color is left alone, so a
//!   wrong guess cannot turn a character into someone else's colors.
use crate::{layout::Area, window::Frame};

const CLUSTERS: usize = 8;
const GRID: usize = 33;

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    /// L, a, b and share of the cover's colored pixels.
    colors: Vec<[f32; 4]>,
    mean: [f32; 2],
    spread: [f32; 2],
}

fn to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn from_linear(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}
fn f(t: f32) -> f32 {
    if t > 0.008_856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 }
}
fn finv(t: f32) -> f32 {
    let c = t * t * t;
    if c > 0.008_856 { c } else { (t - 16.0 / 116.0) / 7.787 }
}
pub fn lab(rgb: [u8; 3]) -> [f32; 3] {
    let (r, g, b) = (to_linear(rgb[0]), to_linear(rgb[1]), to_linear(rgb[2]));
    let x = (0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b) / 0.950_47;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
    let z = (0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b) / 1.088_83;
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}
pub fn rgb(lab: [f32; 3]) -> [u8; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    let (x, y, z) = (finv(fx) * 0.950_47, finv(fy), finv(fz) * 1.088_83);
    let r = 3.240_454_2 * x - 1.537_138_5 * y - 0.498_531_4 * z;
    let g = -0.969_266 * x + 1.876_010_8 * y + 0.041_556 * z;
    let b = 0.055_643_4 * x - 0.204_025_9 * y + 1.057_225_2 * z;
    [from_linear(r), from_linear(g), from_linear(b)]
}

/// Colored pixels of an area, sampled to about `limit` points.
fn samples(frame: &Frame, area: Area, limit: usize) -> Vec<[f32; 3]> {
    let count = (area.w as usize * area.h as usize).max(1);
    let step = ((count as f64 / limit as f64).sqrt().floor() as u32).max(1);
    let mut out = Vec::new();
    let mut y = area.y;
    while y < area.y + area.h {
        let mut x = area.x;
        while x < area.x + area.w {
            let i = (y as usize * frame.width as usize + x as usize) * 3;
            let p = lab([frame.rgb[i], frame.rgb[i + 1], frame.rgb[i + 2]]);
            if p[0] > 12.0 && p[0] < 96.0 && p[1].hypot(p[2]) >= 15.0 {
                out.push(p);
            }
            x += step;
        }
        y += step;
    }
    out
}
fn distance(p: &[f32; 3], q: &[f32]) -> f32 {
    let (da, db, dl) = (p[1] - q[1], p[2] - q[2], (p[0] - q[0]) * 0.5);
    da * da + db * db + dl * dl
}
fn stats(points: &[[f32; 3]]) -> ([f32; 2], [f32; 2]) {
    let n = points.len().max(1) as f32;
    let mean = [
        points.iter().map(|p| p[1]).sum::<f32>() / n,
        points.iter().map(|p| p[2]).sum::<f32>() / n,
    ];
    let spread = [
        (points.iter().map(|p| (p[1] - mean[0]).powi(2)).sum::<f32>() / n).sqrt().max(1.0),
        (points.iter().map(|p| (p[2] - mean[1]).powi(2)).sum::<f32>() / n).sqrt().max(1.0),
    ];
    (mean, spread)
}

impl Palette {
    /// Reads the colors of a color page. None for pages with too little color.
    pub fn learn(frame: &Frame) -> Option<Self> {
        let total = 20_000usize;
        let points = samples(frame, Area::full(frame), total);
        let seen = (frame.width as usize * frame.height as usize).min(total).max(1);
        if points.len() < 300 || points.len() * 100 < seen * 3 {
            return None;
        }
        // Farthest-point start, then a few k-means rounds.
        let mut centers: Vec<[f32; 3]> = vec![points[points.len() / 2]];
        while centers.len() < CLUSTERS {
            let far = points
                .iter()
                .map(|p| (p, centers.iter().map(|c| distance(p, c)).fold(f32::MAX, f32::min)))
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            if far.1 < 36.0 {
                break;
            }
            centers.push(*far.0);
        }
        let mut counts = vec![0usize; centers.len()];
        for _ in 0..12 {
            let mut sums = vec![[0f32; 3]; centers.len()];
            counts.iter_mut().for_each(|c| *c = 0);
            for p in &points {
                let k = (0..centers.len())
                    .min_by(|&a, &b| distance(p, &centers[a]).total_cmp(&distance(p, &centers[b])))
                    .unwrap();
                counts[k] += 1;
                for j in 0..3 {
                    sums[k][j] += p[j];
                }
            }
            for k in 0..centers.len() {
                if counts[k] > 0 {
                    centers[k] = sums[k].map(|s| s / counts[k] as f32);
                }
            }
        }
        let n = points.len() as f32;
        let colors: Vec<[f32; 4]> = centers
            .iter()
            .zip(&counts)
            .filter(|(_, &c)| c as f32 / n >= 0.02)
            .map(|(c, &k)| [c[0], c[1], c[2], k as f32 / n])
            .collect();
        if colors.is_empty() {
            return None;
        }
        let (mean, spread) = stats(&points);
        Some(Self { colors, mean, spread })
    }

    pub fn to_text(&self) -> String {
        let mut s = format!(
            "v1;{:.2},{:.2},{:.2},{:.2}",
            self.mean[0], self.mean[1], self.spread[0], self.spread[1]
        );
        for c in &self.colors {
            s.push_str(&format!(";{:.2},{:.2},{:.2},{:.4}", c[0], c[1], c[2], c[3]));
        }
        s
    }
    pub fn from_text(text: &str) -> Option<Self> {
        let mut parts = text.split(';');
        if parts.next()? != "v1" {
            return None;
        }
        let nums = |s: &str| s.split(',').map(|v| v.parse::<f32>().ok()).collect::<Option<Vec<_>>>();
        let head = nums(parts.next()?)?;
        if head.len() != 4 {
            return None;
        }
        let colors = parts
            .map(|p| nums(p).filter(|v| v.len() == 4).map(|v| [v[0], v[1], v[2], v[3]]))
            .collect::<Option<Vec<_>>>()?;
        (!colors.is_empty()).then(|| Self { colors, mean: [head[0], head[1]], spread: [head[2], head[3]] })
    }

    /// Where a colored pixel's Lab color goes.
    fn shift(&self, p: [f32; 3], target: ([f32; 2], [f32; 2]), strength: f32) -> [f32; 3] {
        let chroma = p[1].hypot(p[2]);
        let gate = ((chroma - 6.0) / 16.0).clamp(0.0, 1.0);
        if gate <= 0.0 || p[0] < 8.0 {
            return p;
        }
        let (tm, ts) = target;
        // Whole page: half way toward the cover's color balance.
        let mut q = p;
        for j in 0..2 {
            let ratio = (self.spread[j] / ts[j]).clamp(0.75, 1.35);
            let moved = (p[j + 1] - tm[j]) * ratio + self.mean[j];
            q[j + 1] = p[j + 1] + ((moved - p[j + 1]) * 0.5).clamp(-10.0, 10.0);
        }
        // Each color: toward a close cover color, or nowhere when none is close.
        let mut pull = [0f32; 2];
        let mut total = 0.35f32;
        for c in &self.colors {
            let w = c[3].powf(0.3) * (-distance(&q, &c[..]) / (18.0 * 18.0)).exp();
            pull[0] += w * (c[1] - q[1]);
            pull[1] += w * (c[2] - q[2]);
            total += w;
        }
        let mut d = [q[1] - p[1] + 0.6 * pull[0] / total, q[2] - p[2] + 0.6 * pull[1] / total];
        let size = d[0].hypot(d[1]);
        if size > 16.0 {
            d = d.map(|v| v * 16.0 / size);
        }
        // Skin keeps most of its own tone.
        let skin = p[0] > 50.0 && (4.0..32.0).contains(&p[1]) && (6.0..36.0).contains(&p[2]) && p[2] >= p[1] * 0.6;
        let k = gate * strength * if skin { 0.4 } else { 1.0 };
        [p[0], p[1] + d[0] * k, p[2] + d[1] * k]
    }

    /// Nudges the colored pixels inside `area` toward the cover's colors.
    /// Returns false when the area has too little color to judge.
    pub fn apply(&self, frame: &mut Frame, area: Area, strength: f32) -> bool {
        if area.w == 0 || area.h == 0 || area.x + area.w > frame.width || area.y + area.h > frame.height {
            return false;
        }
        let points = samples(frame, area, 20_000);
        if points.len() < 200 {
            return false;
        }
        let target = stats(&points);
        let scale = 255.0 / (GRID - 1) as f32;
        let mut lut = vec![[0f32; 3]; GRID * GRID * GRID];
        for r in 0..GRID {
            for g in 0..GRID {
                for b in 0..GRID {
                    let c = [r, g, b].map(|v| (v as f32 * scale).round() as u8);
                    let out = rgb(self.shift(lab(c), target, strength));
                    lut[(r * GRID + g) * GRID + b] = out.map(|v| v as f32);
                }
            }
        }
        let inv = (GRID - 1) as f32 / 255.0;
        let width = frame.width as usize;
        let rows = &mut frame.rgb[area.y as usize * width * 3..(area.y + area.h) as usize * width * 3];
        crate::par::rows(rows, width * 3, |_, chunk| for line in chunk.chunks_exact_mut(width * 3) {
            for x in area.x..area.x + area.w {
                let i = x as usize * 3;
                let px = &mut line[i..i + 3];
                // Gray pixels (line art, paper, screentone) stay exactly as they are.
                let hi = px[0].max(px[1]).max(px[2]);
                if hi - px[0].min(px[1]).min(px[2]) < 6 {
                    continue;
                }
                let v = [px[0], px[1], px[2]].map(|c| c as f32 * inv);
                let base = v.map(|c| (c.floor() as usize).min(GRID - 2));
                let t = [v[0] - base[0] as f32, v[1] - base[1] as f32, v[2] - base[2] as f32];
                let mut out = [0f32; 3];
                for corner in 0..8 {
                    let (dr, dg, db) = (corner >> 2 & 1, corner >> 1 & 1, corner & 1);
                    let w = (if dr == 1 { t[0] } else { 1.0 - t[0] })
                        * (if dg == 1 { t[1] } else { 1.0 - t[1] })
                        * (if db == 1 { t[2] } else { 1.0 - t[2] });
                    let e = &lut[((base[0] + dr) * GRID + base[1] + dg) * GRID + base[2] + db];
                    for j in 0..3 {
                        out[j] += w * e[j];
                    }
                }
                for j in 0..3 {
                    px[j] = (out[j] + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(colors: &[[u8; 3]]) -> Frame {
        let (w, h) = (120u32, 90u32);
        let mut rgb = Vec::new();
        for y in 0..h {
            for _ in 0..w {
                rgb.extend_from_slice(&colors[(y as usize * colors.len()) / h as usize]);
            }
        }
        Frame { width: w, height: h, rgb }
    }

    #[test]
    fn lab_round_trips() {
        for c in [[0u8, 0, 0], [255, 255, 255], [200, 40, 90], [30, 160, 220], [128, 128, 128]] {
            let back = rgb(lab(c));
            for j in 0..3 {
                assert!((back[j] as i32 - c[j] as i32).abs() <= 1, "{c:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn learns_and_reads_back() {
        let cover = page(&[[230, 120, 160], [60, 90, 200], [250, 250, 250]]);
        let p = Palette::learn(&cover).unwrap();
        assert_eq!(Palette::from_text(&p.to_text()).map(|q| q.colors.len()), Some(p.colors.len()));
        assert!(Palette::learn(&page(&[[255, 255, 255], [20, 20, 20]])).is_none());
    }

    #[test]
    fn close_colors_move_and_gray_stays() {
        // Cover hair is pink. A slightly orange-pink page drifts toward it,
        // while gray line art and white paper do not change at all.
        let cover = Palette::learn(&page(&[[235, 110, 160], [250, 250, 250]])).unwrap();
        let mut colored = page(&[[235, 135, 130], [40, 40, 40], [255, 255, 255]]);
        let before = colored.rgb.clone();
        assert!(cover.apply(&mut colored, Area::full(&page(&[[0, 0, 0]])), 1.0));
        let at = |rgb: &[u8], y: usize| {
            let i = y * 120 * 3;
            [rgb[i], rgb[i + 1], rgb[i + 2]]
        };
        let (old, new) = (lab(at(&before, 0)), lab(at(&colored.rgb, 0)));
        let target = lab([235, 110, 160]);
        let gap = |p: [f32; 3]| (p[1] - target[1]).hypot(p[2] - target[2]);
        assert!(gap(new) < gap(old));
        assert!((new[0] - old[0]).abs() < 1.5);
        assert_eq!(at(&before, 40), at(&colored.rgb, 40));
        assert_eq!(at(&before, 80), at(&colored.rgb, 80));
    }

    #[test]
    fn far_colors_barely_move() {
        // A green the cover never shows must not be dragged to the cover's pink.
        let cover = Palette::learn(&page(&[[235, 110, 160], [250, 250, 250]])).unwrap();
        let mut colored = page(&[[70, 170, 80], [70, 170, 80], [255, 255, 255]]);
        let before = lab([70, 170, 80]);
        cover.apply(&mut colored, Area { x: 0, y: 0, w: 120, h: 90 }, 1.0);
        let after = lab([colored.rgb[0], colored.rgb[1], colored.rgb[2]]);
        assert!((after[1] - before[1]).hypot(after[2] - before[2]) <= 16.5);
        assert!(after[1] < 0.0, "stays green: {after:?}");
    }
}
