//! The few PIL / NumPy operations that tools/qwen_motion/puppets.py relies on,
//! close enough that the ported geometry makes the same decisions.
//! Planes are row-major; boxes are (x0, y0, x1, y1).

/// Packed RGB, row-major.
#[derive(Clone)]
pub struct Rgb {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// One f32 plane (PIL "F", or an 8-bit plane read as numbers).
#[derive(Clone)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub v: Vec<bool>,
}

/// PIL's RGB -> "L" (ITU-R 601-2 luma, rounded in fixed point).
#[inline]
pub fn pil_l(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 19595 + g as u32 * 38470 + b as u32 * 7471 + 0x8000) >> 16) as u8
}

impl Rgb {
    pub fn new(w: usize, h: usize, px: Vec<u8>) -> Self {
        debug_assert_eq!(px.len(), w * h * 3);
        Self { w, h, px }
    }
    /// PIL crop: pixels outside the image are black.
    pub fn crop(&self, x0: i64, y0: i64, x1: i64, y1: i64) -> Rgb {
        let (w, h) = ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize);
        let mut px = vec![0u8; w * h * 3];
        for y in 0..h {
            let sy = y0 + y as i64;
            if sy < 0 || sy >= self.h as i64 {
                continue;
            }
            for x in 0..w {
                let sx = x0 + x as i64;
                if sx < 0 || sx >= self.w as i64 {
                    continue;
                }
                let s = (sy as usize * self.w + sx as usize) * 3;
                px[(y * w + x) * 3..][..3].copy_from_slice(&self.px[s..s + 3]);
            }
        }
        Rgb { w, h, px }
    }
    pub fn luma(&self) -> Plane {
        Plane { w: self.w, h: self.h, v: self.px.chunks_exact(3).map(|p| pil_l(p[0], p[1], p[2]) as f32).collect() }
    }
    pub fn channel(&self, c: usize) -> Plane {
        Plane { w: self.w, h: self.h, v: self.px.chunks_exact(3).map(|p| p[c] as f32).collect() }
    }
    pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.w + x) * 3;
        [self.px[i], self.px[i + 1], self.px[i + 2]]
    }
    /// PIL resize of an 8-bit RGB image, optionally from a source box.
    pub fn resize(&self, nw: usize, nh: usize, filter: Filter, area: Option<[f64; 4]>) -> Rgb {
        let area = area.unwrap_or([0., 0., self.w as f64, self.h as f64]);
        let mut out = vec![0u8; nw * nh * 3];
        for c in 0..3 {
            let plane: Vec<f32> = self.px.chunks_exact(3).map(|p| p[c] as f32).collect();
            let r = resample(&plane, self.w, self.h, nw, nh, filter, area, true);
            for (i, v) in r.into_iter().enumerate() {
                out[i * 3 + c] = v as u8;
            }
        }
        Rgb { w: nw, h: nh, px: out }
    }
    /// Pastes `self` centred on a white square (wd-tagger's input).
    pub fn pad_square_white(&self) -> Rgb {
        let side = self.w.max(self.h);
        let mut px = vec![255u8; side * side * 3];
        let (ox, oy) = ((side - self.w) / 2, (side - self.h) / 2);
        for y in 0..self.h {
            let d = ((y + oy) * side + ox) * 3;
            px[d..d + self.w * 3].copy_from_slice(&self.px[y * self.w * 3..][..self.w * 3]);
        }
        Rgb { w: side, h: side, px }
    }
}

impl Plane {
    pub fn new(w: usize, h: usize, fill: f32) -> Self {
        Self { w, h, v: vec![fill; w * h] }
    }
    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.v[y * self.w + x]
    }
    /// PIL resize. `eight_bit` rounds each pass like an "L" image; otherwise "F".
    pub fn resize(&self, nw: usize, nh: usize, filter: Filter, area: Option<[f64; 4]>, eight_bit: bool) -> Plane {
        let area = area.unwrap_or([0., 0., self.w as f64, self.h as f64]);
        Plane { w: nw, h: nh, v: resample(&self.v, self.w, self.h, nw, nh, filter, area, eight_bit) }
    }
    pub fn crop(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> Plane {
        let (x1, y1) = (x1.min(self.w), y1.min(self.h));
        let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        let mut v = Vec::with_capacity(w * h);
        for y in y0..y0 + h {
            v.extend_from_slice(&self.v[y * self.w + x0..][..w]);
        }
        Plane { w, h, v }
    }
    pub fn max(&self) -> f32 {
        self.v.iter().copied().fold(f32::MIN, f32::max)
    }
    /// np.gradient: (gy, gx), central differences, one-sided at the borders.
    pub fn gradient(&self) -> (Plane, Plane) {
        let (w, h) = (self.w, self.h);
        let mut gx = Plane::new(w, h, 0.);
        let mut gy = Plane::new(w, h, 0.);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                gx.v[i] = if w < 2 {
                    0.
                } else if x == 0 {
                    self.v[i + 1] - self.v[i]
                } else if x == w - 1 {
                    self.v[i] - self.v[i - 1]
                } else {
                    (self.v[i + 1] - self.v[i - 1]) / 2.
                };
                gy.v[i] = if h < 2 {
                    0.
                } else if y == 0 {
                    self.v[i + w] - self.v[i]
                } else if y == h - 1 {
                    self.v[i] - self.v[i - w]
                } else {
                    (self.v[i + w] - self.v[i - w]) / 2.
                };
            }
        }
        (gy, gx)
    }
    /// PIL ImageFilter.BoxBlur(r) on an 8-bit plane (edges extended).
    pub fn box_blur_8(&self, r: usize) -> Plane {
        let (w, h) = (self.w, self.h);
        let n = (2 * r + 1) as f32;
        let pass = |src: &[f32], w: usize, h: usize| -> Vec<f32> {
            let mut out = vec![0f32; w * h];
            for y in 0..h {
                let row = &src[y * w..][..w];
                for x in 0..w {
                    let mut acc = 0f32;
                    for k in -(r as i64)..=(r as i64) {
                        acc += row[(x as i64 + k).clamp(0, w as i64 - 1) as usize];
                    }
                    out[y * w + x] = (acc / n).round();
                }
            }
            out
        };
        let a = pass(&self.v, w, h);
        let t = transpose(&a, w, h);
        let b = pass(&t, h, w);
        Plane { w, h, v: transpose(&b, h, w) }
    }
    /// PIL MedianFilter(size) (borders replicated).
    pub fn median(&self, size: usize) -> Plane {
        let r = (size / 2) as i64;
        let (w, h) = (self.w, self.h);
        let mut out = Plane::new(w, h, 0.);
        let mut win = Vec::with_capacity(size * size);
        for y in 0..h {
            for x in 0..w {
                win.clear();
                for dy in -r..=r {
                    let yy = (y as i64 + dy).clamp(0, h as i64 - 1) as usize;
                    for dx in -r..=r {
                        let xx = (x as i64 + dx).clamp(0, w as i64 - 1) as usize;
                        win.push(self.v[yy * w + xx]);
                    }
                }
                let mid = win.len() / 2;
                win.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                out.v[y * w + x] = win[mid];
            }
        }
        out
    }
    /// puppets._box_mean: mean over a (2r+1)^2 window, borders clamped.
    pub fn box_mean(&self, r: usize) -> Plane {
        let (w, h) = (self.w, self.h);
        let n = 2 * r + 1;
        let (pw, ph) = (w + 2 * (r + 1), h + 2 * (r + 1));
        let mut total = vec![0f64; pw * ph];
        for y in 0..ph {
            let sy = (y as i64 - r as i64 - 1).clamp(0, h as i64 - 1) as usize;
            let mut row = 0f64;
            for x in 0..pw {
                let sx = (x as i64 - r as i64 - 1).clamp(0, w as i64 - 1) as usize;
                row += self.v[sy * w + sx] as f64;
                total[y * pw + x] = row + if y > 0 { total[(y - 1) * pw + x] } else { 0. };
            }
        }
        let mut out = Plane::new(w, h, 0.);
        for y in 0..h {
            for x in 0..w {
                let t = |yy: usize, xx: usize| total[yy * pw + xx];
                let s = t(y + n, x + n) - t(y, x + n) - t(y + n, x) + t(y, x);
                out.v[y * w + x] = (s / (n * n) as f64) as f32;
            }
        }
        out
    }
}

fn transpose(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut t = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            t[x * h + y] = a[y * w + x];
        }
    }
    t
}

impl Mask {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, v: vec![false; w * h] }
    }
    pub fn from_fn(w: usize, h: usize, f: impl Fn(usize, usize) -> bool) -> Self {
        let mut v = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                v.push(f(x, y));
            }
        }
        Self { w, h, v }
    }
    #[inline]
    pub fn at(&self, x: usize, y: usize) -> bool {
        self.v[y * self.w + x]
    }
    pub fn count(&self) -> usize {
        self.v.iter().filter(|&&b| b).count()
    }
    pub fn any(&self) -> bool {
        self.v.iter().any(|&b| b)
    }
    pub fn all(&self) -> bool {
        self.v.iter().all(|&b| b)
    }
    pub fn mean(&self) -> f64 {
        self.count() as f64 / self.v.len().max(1) as f64
    }
    pub fn and(&self, o: &Mask) -> Mask {
        Mask { w: self.w, h: self.h, v: self.v.iter().zip(&o.v).map(|(a, b)| *a && *b).collect() }
    }
    pub fn or(&self, o: &Mask) -> Mask {
        Mask { w: self.w, h: self.h, v: self.v.iter().zip(&o.v).map(|(a, b)| *a || *b).collect() }
    }
    pub fn not(&self) -> Mask {
        Mask { w: self.w, h: self.h, v: self.v.iter().map(|a| !*a).collect() }
    }
    /// puppets._dilate (4-connected, `steps` pixels).
    pub fn dilate(&self, steps: usize) -> Mask {
        let (w, h) = (self.w, self.h);
        let mut out = self.v.clone();
        for _ in 0..steps {
            let prev = out.clone();
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    if prev[i] {
                        continue;
                    }
                    out[i] = (y > 0 && prev[i - w]) || (y + 1 < h && prev[i + w]) || (x > 0 && prev[i - 1]) || (x + 1 < w && prev[i + 1]);
                }
            }
        }
        Mask { w, h, v: out }
    }
    /// puppets._close: ~dilate(~dilate(m)) | m.
    pub fn close(&self, steps: usize) -> Mask {
        self.dilate(steps).not().dilate(steps).not().or(self)
    }
    /// puppets._grow: pixels of `allowed` within `limit` 4-neighbour steps of `seed`.
    pub fn grow(seed: &Mask, allowed: &Mask, limit: usize) -> Mask {
        let (w, h) = (seed.w, seed.h);
        let mut out = vec![false; w * h];
        let mut frontier: Vec<usize> = Vec::new();
        for i in 0..w * h {
            if seed.v[i] && allowed.v[i] {
                out[i] = true;
                frontier.push(i);
            }
        }
        let mut steps = 0;
        while !frontier.is_empty() && steps < limit {
            let mut next = Vec::new();
            for &i in &frontier {
                let (x, y) = (i % w, i / w);
                let mut visit = |j: usize| {
                    if !out[j] && allowed.v[j] {
                        out[j] = true;
                        next.push(j);
                    }
                };
                if x > 0 {
                    visit(i - 1);
                }
                if x + 1 < w {
                    visit(i + 1);
                }
                if y > 0 {
                    visit(i - w);
                }
                if y + 1 < h {
                    visit(i + w);
                }
            }
            frontier = next;
            steps += 1;
        }
        Mask { w, h, v: out }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    Nearest,
    Box,
    Bilinear,
    Bicubic,
}

impl Filter {
    fn support(self) -> f64 {
        match self {
            Filter::Nearest | Filter::Box => 0.5,
            Filter::Bilinear => 1.,
            Filter::Bicubic => 2.,
        }
    }
    fn weight(self, x: f64) -> f64 {
        match self {
            Filter::Nearest | Filter::Box => {
                if x > -0.5 && x <= 0.5 {
                    1.
                } else {
                    0.
                }
            }
            Filter::Bilinear => (1. - x.abs()).max(0.),
            Filter::Bicubic => {
                let a = -0.5;
                let x = x.abs();
                if x < 1. {
                    ((a + 2.) * x - (a + 3.)) * x * x + 1.
                } else if x < 2. {
                    (((x - 5.) * x + 8.) * x - 4.) * a
                } else {
                    0.
                }
            }
        }
    }
}

/// PIL precompute_coeffs: (first source index, weights) per output pixel.
fn coeffs(in_size: usize, in0: f64, in1: f64, out_size: usize, filter: Filter) -> Vec<(usize, Vec<f64>)> {
    let scale = (in1 - in0) / out_size as f64;
    let fscale = scale.max(1.);
    let support = filter.support() * fscale;
    let ss = 1. / fscale;
    (0..out_size)
        .map(|xx| {
            let center = in0 + (xx as f64 + 0.5) * scale;
            let xmin = ((center - support + 0.5).floor() as i64).max(0) as usize;
            let xmax = (((center + support + 0.5).floor() as i64).min(in_size as i64) as usize).max(xmin);
            let mut k: Vec<f64> = (xmin..xmax).map(|x| filter.weight((x as f64 - center + 0.5) * ss)).collect();
            let ww: f64 = k.iter().sum();
            if ww != 0. {
                k.iter_mut().for_each(|v| *v /= ww);
            }
            (xmin, k)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn resample(src: &[f32], sw: usize, sh: usize, nw: usize, nh: usize, filter: Filter, area: [f64; 4], eight_bit: bool) -> Vec<f32> {
    if nw == 0 || nh == 0 {
        return Vec::new();
    }
    if filter == Filter::Nearest {
        let mut out = Vec::with_capacity(nw * nh);
        let (sx, sy) = ((area[2] - area[0]) / nw as f64, (area[3] - area[1]) / nh as f64);
        for y in 0..nh {
            let yy = ((area[1] + (y as f64 + 0.5) * sy) as usize).min(sh - 1);
            for x in 0..nw {
                let xx = ((area[0] + (x as f64 + 0.5) * sx) as usize).min(sw - 1);
                out.push(src[yy * sw + xx]);
            }
        }
        return out;
    }
    let round = |v: f64| if eight_bit { v.round().clamp(0., 255.) } else { v };
    let hc = coeffs(sw, area[0], area[2], nw, filter);
    let vc = coeffs(sh, area[1], area[3], nh, filter);
    // Rows the vertical pass reads.
    let y_first = vc.iter().map(|c| c.0).min().unwrap_or(0);
    let y_last = vc.iter().map(|c| c.0 + c.1.len()).max().unwrap_or(0).min(sh);
    let rows = y_last - y_first;
    let mut tmp = vec![0f32; rows * nw];
    for y in 0..rows {
        let row = &src[(y + y_first) * sw..][..sw];
        for (x, (start, k)) in hc.iter().enumerate() {
            let mut acc = 0f64;
            for (i, w) in k.iter().enumerate() {
                acc += row[start + i] as f64 * w;
            }
            tmp[y * nw + x] = round(acc) as f32;
        }
    }
    let mut out = vec![0f32; nw * nh];
    for (y, (start, k)) in vc.iter().enumerate() {
        for x in 0..nw {
            let mut acc = 0f64;
            for (i, w) in k.iter().enumerate() {
                acc += tmp[(start + i - y_first) * nw + x] as f64 * w;
            }
            out[y * nw + x] = round(acc) as f32;
        }
    }
    out
}

/// np.percentile with linear interpolation (q in 0..100). Sorts `v`.
pub fn percentile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let pos = q / 100. * (v.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(v.len() - 1);
    v[lo] + (v[hi] - v[lo]) * (pos - lo as f64)
}

pub fn median(v: &mut [f64]) -> f64 {
    percentile(v, 50.)
}

/// Python's round(): halves to even.
pub fn pyround(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        let f = x.floor();
        if (f as i64) % 2 == 0 {
            f as i64
        } else {
            f as i64 + 1
        }
    } else {
        r as i64
    }
}

pub fn smooth(x: f64) -> f64 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_resize_averages() {
        let p = Plane { w: 4, h: 2, v: vec![0., 10., 20., 30., 0., 10., 20., 30.] };
        let r = p.resize(2, 1, Filter::Box, None, false);
        assert_eq!(r.v, vec![5., 25.]);
    }

    #[test]
    fn close_fills_gaps() {
        // A filled block with a one-pixel hole: closing fills the hole only.
        let m = Mask::from_fn(9, 9, |x, y| (2..7).contains(&x) && (2..7).contains(&y) && !(x == 4 && y == 4));
        let c = m.close(1);
        assert!(c.at(4, 4));
        assert!(!c.at(0, 0));
    }

    #[test]
    fn percentile_matches_numpy() {
        let mut v = vec![1., 2., 3., 4.];
        assert!((percentile(&mut v, 90.) - 3.7).abs() < 1e-9);
        assert_eq!(pyround(2.5), 2);
        assert_eq!(pyround(3.5), 4);
    }
}
