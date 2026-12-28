//! In-between frames for the AI parts: the AI makes about 8 frames a second (28
//! over a loop of about 3.5 s), and a face it moves far between two of them
//! showed as a jump or, cross-faded, as two faces (GIFs 2026-12-19). For each
//! pair of neighbouring frames a coarse motion field is found once (block matching
//! on the frames shrunk about 128 px wide); playback samples both frames moved
//! along it and mixes them (window_motion::blend_ai).

/// How far the picture moves from one frame to the next, at cell centres, in the
/// part's pixels.
pub struct Flow {
    gw: usize,
    gh: usize,
    cell: f32,
    /// The cells' height when it differs from their width (RIFE's grid).
    cell_y: f32,
    v: Vec<[f32; 2]>,
}

impl Flow {
    /// A field of gw x gh cells of (width, height) part pixels, row by row (rife.rs).
    pub fn grid(gw: usize, gh: usize, cell: (f32, f32), v: Vec<[f32; 2]>) -> Self {
        Self { gw, gh, cell: cell.0, cell_y: cell.1, v }
    }

    pub fn resident_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.v.capacity() * std::mem::size_of::<[f32; 2]>()
    }

    /// The motion at (x, y) in the part's pixels (bilinear between cell centres).
    pub fn at(&self, x: f32, y: f32) -> [f32; 2] {
        let gx = (x / self.cell - 0.5).clamp(0., (self.gw - 1) as f32);
        let gy = (y / self.cell_y - 0.5).clamp(0., (self.gh - 1) as f32);
        let (x0, y0) = (gx as usize, gy as usize);
        let (x1, y1) = ((x0 + 1).min(self.gw - 1), (y0 + 1).min(self.gh - 1));
        let (tx, ty) = (gx - x0 as f32, gy - y0 as f32);
        let v = |x: usize, y: usize| self.v[y * self.gw + x];
        let mix = |a: [f32; 2], b: [f32; 2], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        mix(mix(v(x0, y0), v(x1, y0), tx), mix(v(x0, y1), v(x1, y1), tx), ty)
    }
}

/// A BGRA frame's luma shrunk `s` times (box average): pixels, width, height.
fn small(f: &[u8], w: usize, h: usize, s: usize) -> (Vec<u8>, usize, usize) {
    let (sw, sh) = (w / s, h / s);
    let mut out = vec![0u8; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let mut sum = 0u32;
            for yy in y * s..(y + 1) * s {
                for xx in x * s..(x + 1) * s {
                    let p = &f[(yy * w + xx) * 4..];
                    sum += (u32::from(p[2]) * 77 + u32::from(p[1]) * 150 + u32::from(p[0]) * 29) >> 8;
                }
            }
            out[y * sw + x] = (sum / (s * s) as u32) as u8;
        }
    }
    (out, sw, sh)
}

/// The motion fields of a looping part (frame i to frame i + 1, the last to the
/// first): one per frame, or none for a part too small or too short.
pub fn flows(frames: &[Vec<u8>], w: usize, h: usize) -> Vec<Flow> {
    let n = frames.len();
    if n < 2 || w < 32 || h < 32 || frames.iter().any(|f| f.len() != w * h * 4) {
        return Vec::new();
    }
    let s = (w.min(h) / 128).max(1);
    let smalls: Vec<(Vec<u8>, usize, usize)> = frames.iter().map(|f| small(f, w, h, s)).collect();
    std::thread::scope(|sc| {
        let jobs: Vec<_> = (0..n)
            .map(|i| {
                let (a, b) = (&smalls[i], &smalls[(i + 1) % n]);
                sc.spawn(move || between(&a.0, &b.0, a.1, a.2, s))
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| still(w, h))).collect()
    })
}

/// A field without motion (plain cross-fade).
fn still(w: usize, h: usize) -> Flow {
    let cell = w.max(h) as f32;
    Flow { gw: 1, gh: 1, cell, cell_y: cell, v: vec![[0., 0.]] }
}

/// The motion from `a` to `b` (both sw x sh), in pixels `s` times larger.
fn between(a: &[u8], b: &[u8], sw: usize, sh: usize, s: usize) -> Flow {
    const CELL: usize = 4;
    const HALF: i64 = 3;
    let (gw, gh) = ((sw / CELL).max(1), (sh / CELL).max(1));
    let reach = (sw.min(sh) / 8).max(3) as i64;
    let (w, h) = (sw as i64, sh as i64);
    // Mean absolute difference of the window at c in a and at c + d in b.
    let cost = |cx: i64, cy: i64, dx: i64, dy: i64| -> f32 {
        let (mut sum, mut n) = (0u32, 0u32);
        for y in cy - HALF..=cy + HALF {
            for x in cx - HALF..=cx + HALF {
                let (bx, by) = (x + dx, y + dy);
                if x < 0 || y < 0 || x >= w || y >= h || bx < 0 || by < 0 || bx >= w || by >= h {
                    continue;
                }
                sum += u32::from(a[(y * w + x) as usize].abs_diff(b[(by * w + bx) as usize]));
                n += 1;
            }
        }
        if n < 12 { f32::MAX } else { sum as f32 / n as f32 }
    };
    let mut v = vec![[0f32; 2]; gw * gh];
    for gy in 0..gh {
        for gx in 0..gw {
            let (cx, cy) = ((gx * CELL + CELL / 2) as i64, (gy * CELL + CELL / 2) as i64);
            let still = cost(cx, cy, 0, 0);
            // A small cost for moving: flat areas stay still.
            let mut best = (still, 0i64, 0i64);
            let mut try_at = |dx: i64, dy: i64, best: &mut (f32, i64, i64)| {
                let c = cost(cx, cy, dx, dy);
                if c < f32::MAX {
                    let c = c + 0.05 * ((dx * dx + dy * dy) as f32).sqrt();
                    if c < best.0 {
                        *best = (c, dx, dy);
                    }
                }
            };
            for dy in (-reach..=reach).step_by(2) {
                for dx in (-reach..=reach).step_by(2) {
                    try_at(dx, dy, &mut best);
                }
            }
            let (_, bx, by) = best;
            for dy in by - 1..=by + 1 {
                for dx in bx - 1..=bx + 1 {
                    try_at(dx, dy, &mut best);
                }
            }
            // No clear match (flat or changed): no motion there.
            if still - best.0 < 1.5 {
                best = (still, 0, 0);
            }
            v[gy * gw + gx] = [best.1 as f32, best.2 as f32];
        }
    }
    // A 3x3 median of each part of the motion: single wrong matches go.
    let median = |gx: usize, gy: usize, k: usize| -> f32 {
        let mut list: Vec<f32> = Vec::with_capacity(9);
        for y in gy.saturating_sub(1)..=(gy + 1).min(gh - 1) {
            for x in gx.saturating_sub(1)..=(gx + 1).min(gw - 1) {
                list.push(v[y * gw + x][k]);
            }
        }
        list.sort_by(f32::total_cmp);
        list[list.len() / 2]
    };
    let scale = s as f32;
    let smooth: Vec<[f32; 2]> = (0..gw * gh).map(|i| [median(i % gw, i / gw, 0) * scale, median(i % gw, i / gw, 1) * scale]).collect();
    let cell = (CELL * s) as f32;
    Flow { gw, gh, cell, cell_y: cell, v: smooth }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A textured BGRA frame of a square at (x, y) on a plain field.
    fn frame(w: usize, h: usize, x: usize, y: usize) -> Vec<u8> {
        let mut f = vec![200u8; w * h * 4];
        for yy in y..y + 40 {
            for xx in x..x + 40 {
                let v = (((xx - x) * 37 ^ (yy - y) * 91) % 200) as u8;
                f[(yy * w + xx) * 4..(yy * w + xx) * 4 + 3].copy_from_slice(&[v, v, v]);
            }
        }
        f
    }

    #[test]
    fn a_square_moving_between_frames_is_followed_and_the_field_stays_still() {
        let (w, h) = (128, 128);
        let frames = vec![frame(w, h, 30, 40), frame(w, h, 38, 44)];
        let f = flows(&frames, w, h);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].at(50., 60.), [8., 4.]);
        // Back from the last frame to the first.
        assert_eq!(f[1].at(58., 64.), [-8., -4.]);
        // The plain field around it does not move.
        assert_eq!(f[0].at(110., 10.), [0., 0.]);
        assert!(flows(&frames[..1], w, h).is_empty());
    }

    /// Timing of a big face crop: 28 frames 900 px square.
    #[test]
    #[ignore]
    fn flows_time_on_a_big_part() {
        let (w, h) = (900, 900);
        let frames: Vec<Vec<u8>> = (0..28).map(|i| frame(w, h, 300 + i * 3, 400)).collect();
        let t = std::time::Instant::now();
        let f = flows(&frames, w, h);
        println!("flows {} in {} ms", f.len(), t.elapsed().as_millis());
        // Blend cost: one full pass of motion lookups and two samples a pixel.
        let t = std::time::Instant::now();
        let mut sum = 0u64;
        for y in 0..h {
            for x in 0..w {
                let d = f[0].at(x as f32, y as f32);
                let sx = (x as f32 - 0.5 * d[0]).round().clamp(0., (w - 1) as f32) as usize;
                sum += u64::from(frames[0][(y * w + sx) * 4]);
            }
        }
        println!("one pass {} us ({sum})", t.elapsed().as_micros());
    }
}