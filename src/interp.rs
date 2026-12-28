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
    /// The grid for the GPU: (cells across, down, cell width, height, the motion row by row).
    pub fn raw(&self) -> (usize, usize, f32, f32, &[[f32; 2]]) {
        (self.gw, self.gh, self.cell, self.cell_y, &self.v)
    }

    /// How far each cell moves (part pixels), row by row.
    pub fn lengths(&self) -> Vec<f32> {
        self.v.iter().map(|v| v[0].hypot(v[1])).collect()
    }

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
/// How far a looping part moves from each frame to the next (part pixels): the
/// mean length of the fields over the cells that move most over the whole loop
/// (the top tenth), so a small moving mouth counts as much as a whole body.
pub fn motion(flows: &[Flow]) -> Vec<f32> {
    let lengths: Vec<Vec<f32>> = flows.iter().map(Flow::lengths).collect();
    let cells = lengths.first().map_or(0, Vec::len);
    if cells == 0 || lengths.iter().any(|l| l.len() != cells) {
        return Vec::new();
    }
    let total: Vec<f32> = (0..cells).map(|c| lengths.iter().map(|l| l[c]).sum()).collect();
    let mut sorted = total.clone();
    sorted.sort_by(f32::total_cmp);
    let cut = sorted[(cells - 1) * 9 / 10];
    let most: Vec<usize> = (0..cells).filter(|&c| total[c] >= cut).collect();
    lengths.iter().map(|l| most.iter().map(|&c| l[c]).sum::<f32>() / most.len() as f32).collect()
}

/// The times of a looping part's n frames, as n + 1 bounds from 0 to 1, from how
/// far each step moves (`motion`). AniSora's frames come in pairs: one step moves,
/// the next nearly holds (in a real loop 0.8 to 2.3 px, then 0.01 px), so even
/// times play move, stop, move, stop. Each pair of steps keeps its even share of
/// the loop (the pace over the loop and a blink's place stay; no frame is more
/// than one step early or late), split by how far each moves. Steps that move alike
/// keep even times. Empty: even times (nothing moves, or under 2 frames).
pub fn retime(motion: &[f32]) -> Vec<f32> {
    let n = motion.len();
    let peak = motion.iter().copied().fold(0f32, f32::max);
    if n < 2 || !(peak > 0.) || motion.iter().any(|m| !m.is_finite()) {
        return Vec::new();
    }
    let slack = 0.05 * peak + 1e-3;
    let m = |i: usize| motion[i % n];
    let contrast = |a: usize| (m(a) - m(a + 1)).abs() / (m(a) + m(a + 1) + 2. * slack);
    // Which steps make the pairs: the way that splits them most unevenly.
    let score = |first: usize| (0..n / 2).map(|k| contrast(first + 2 * k)).sum::<f32>();
    let first = usize::from(score(1) > score(0));
    let mut length = vec![1f32; n];
    for k in 0..n / 2 {
        let (a, b) = ((first + 2 * k) % n, (first + 2 * k + 1) % n);
        let share = (2. * (m(a) + slack) / (m(a) + m(b) + 2. * slack)).clamp(0.1, 1.9);
        length[a] = share;
        length[b] = 2. - share;
    }
    let total: f32 = length.iter().sum();
    let mut bounds = Vec::with_capacity(n + 1);
    let mut at = 0f32;
    bounds.push(0.);
    for l in &length {
        at += l / total;
        bounds.push(at);
    }
    bounds[n] = 1.;
    bounds
}

/// The frame and the way to the next (0..1) at `phase` of the loop; `times` as
/// `retime` gives them (other lengths: even times, as before).
pub fn locate(times: &[f32], n: usize, phase: f32) -> (usize, f32) {
    if times.len() != n + 1 {
        let pos = phase * n as f32;
        return (pos as usize % n, pos.fract());
    }
    let p = phase.rem_euclid(1.);
    let i = times.partition_point(|&t| t <= p).saturating_sub(1).min(n - 1);
    let span = (times[i + 1] - times[i]).max(1e-6);
    (i, ((p - times[i]) / span).clamp(0., 1.))
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn pairs_move_evenly() {
        // The real loop's motion (frames 7 to 21 move in pairs).
        let m = [0.01, 0.38, 0.01, 0.23, 0.01, 0.13, 2.28, 0.01, 0.82, 0.02, 1.23, 0.01, 1.83, 0.05,
                 0.41, 0.01, 1.35, 0.02, 1.66, 0.01, 0.25, 0.12, 0.2, 0.01, 0.01, 0.01, 0.01, 0.01];
        let t = retime(&m);
        assert_eq!(t.len(), 29);
        let n = 28f32;
        for (i, w) in t.windows(2).enumerate() {
            assert!(w[1] > w[0], "step {i}");
            // No frame more than one step from its even time.
            assert!((t[i] * n - i as f32).abs() <= 1.0001, "frame {i} at {}", t[i] * n);
        }
        // The moving step of a pair takes most of the pair's time.
        assert!((t[7] - t[6]) * n > 1.7);
        assert!((t[8] - t[7]) * n < 0.3);
        // Even motion: even times.
        let even = retime(&[1.; 28]);
        assert!(even.iter().enumerate().all(|(i, &v)| (v * 28. - i as f32).abs() < 1e-4));
        assert!(retime(&[0.; 28]).is_empty());
    }

    #[test]
    fn locate_finds_the_step() {
        let t = [0., 0.1, 0.5, 1.];
        assert_eq!(locate(&t, 3, 0.05), (0, 0.5));
        let (i, f) = locate(&t, 3, 0.3);
        assert_eq!(i, 1);
        assert!((f - 0.5).abs() < 1e-6);
        assert_eq!(locate(&t, 3, 1.25).0, 1);
        let (i, f) = locate(&[], 4, 0.6);
        assert_eq!(i, 2);
        assert!((f - 0.4).abs() < 1e-5);
    }
}
