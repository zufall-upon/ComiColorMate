//! AniSora sees only a few draft frames, so a quick sway between them gets lost
//! or weak in its result (a face shaken twice in the loop's first half stood
//! still, 2026-12-22). More draft frames bring the sway back but doubled and
//! smeared lines with it. So the AI's own frames are moved instead: where the
//! draft is moving, each is shifted onto the draft's pose. One picture is moved,
//! never two mixed, so no line doubles. Where the draft rests nothing changes.

const CELL: usize = 8;
/// What is left between a draft's cell and its place in the AI's frame (`cost`, 0-255)
/// when they show the same thing, and when they do not.
const ALIKE: f32 = 10.;
const DIFFERENT: f32 = 18.;
/// Pixels between a cell's motion and its whole face's that a turning head explains.
const ASTRAY: f32 = 3.;

/// A luma picture.
struct Gray {
    w: usize,
    h: usize,
    px: Vec<f32>,
}

impl Gray {
    fn new(rgb: &[u8], w: usize, h: usize) -> Self {
        Gray { w, h, px: rgb.chunks_exact(3).map(|p| 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])).collect() }
    }
    fn half(&self) -> Self {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let at = |x: usize, y: usize| self.px[y.min(self.h - 1) * self.w + x.min(self.w - 1)];
        let px = (0..w * h).map(|i| { let (x, y) = (i % w * 2, i / w * 2); (at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1)) / 4. }).collect();
        Gray { w, h, px }
    }
    /// The picture itself, half and quarter size.
    fn levels(self) -> [Gray; 3] {
        let half = self.half();
        let quarter = half.half();
        [self, half, quarter]
    }
}

/// How far `a` is from `b` around `c` (`a`) and `c + d` (`b`): mean absolute
/// difference less the windows' own means (the AI may be lighter or darker there).
fn cost(a: &Gray, b: &Gray, c: (i32, i32), d: (i32, i32), half: i32) -> f32 {
    let (w, h) = (a.w as i32, a.h as i32);
    let side = (2 * half + 1) as usize;
    let inside = |x: i32, y: i32| x >= half && y >= half && x + half < w && y + half < h;
    let mut buf = [0f32; 81];
    if inside(c.0, c.1) && inside(c.0 + d.0, c.1 + d.1) {
        let from = |x: i32, y: i32| ((y - half) * w + x - half) as usize;
        let (p, q) = (from(c.0, c.1), from(c.0 + d.0, c.1 + d.1));
        for (r, row) in buf.chunks_exact_mut(side).take(side).enumerate() {
            let (p, q) = (&a.px[p + r * a.w..][..side], &b.px[q + r * a.w..][..side]);
            for ((o, x), y) in row.iter_mut().zip(p).zip(q) {
                *o = x - y;
            }
        }
    } else {
        let px = |g: &Gray, x: i32, y: i32| g.px[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
        for (k, o) in buf[..side * side].iter_mut().enumerate() {
            let (x, y) = (c.0 - half + (k % side) as i32, c.1 - half + (k / side) as i32);
            *o = px(a, x, y) - px(b, x + d.0, y + d.1);
        }
    }
    let buf = &buf[..side * side];
    let n = buf.len() as f32;
    // Eight sums side by side, so that the compiler makes one vector of them.
    fn sum(v: &[f32], f: impl Fn(f32) -> f32) -> f32 {
        let mut s = [0f32; 8];
        let (eights, rest) = v.as_chunks::<8>();
        for c in eights {
            for (s, &x) in s.iter_mut().zip(c) {
                *s += f(x);
            }
        }
        s.iter().sum::<f32>() + rest.iter().map(|&x| f(x)).sum::<f32>()
    }
    let mean = sum(buf, |v| v) / n;
    sum(buf, |v| (v - mean).abs()) / n
}

/// Where each cell of `a` is found in `b`, in pixels: coarse to fine, flat cells
/// taking their neighbours' motion. `fine`: the last level looked at (0 = full size);
/// `on`: only cells above 0 (and those around them, for their sake) are looked for.
fn field(a: &[Gray; 3], b: &[Gray; 3], fine: usize, on: &[f32]) -> Vec<[f32; 2]> {
    let (gw, gh) = (a[0].w.div_ceil(CELL), a[0].h.div_ceil(CELL));
    let wanted: Vec<bool> = (0..gw * gh).map(|i| {
        let (x, y) = (i % gw, i / gw);
        (y.saturating_sub(2)..(y + 3).min(gh)).any(|y| on[y * gw + x.saturating_sub(2)..y * gw + (x + 3).min(gw)].iter().any(|&k| k > 0.))
    }).collect();
    let mut v = vec![[0f32; 2]; gw * gh];
    for level in (fine..3).rev() {
        let (la, lb, s) = (&a[level], &b[level], 1i32 << level);
        let (reach, half) = if level == 2 { (((la.w.min(la.h)) / 8).max(2) as i32, 3) } else { (level as i32 + 1, 4) };
        let mut found = vec![([0f32; 2], 0f32); gw * gh];
        for (i, f) in found.iter_mut().enumerate() {
            let (gx, gy) = (i % gw, i / gw);
            // The widest search on every other cell only: two cells are 4 of its pixels apart.
            if !wanted[i] || level == 2 && (gx + gy) % 2 == 1 {
                continue;
            }
            let c = (((gx * CELL + CELL / 2) as i32 / s).min(la.w as i32 - 1), ((gy * CELL + CELL / 2) as i32 / s).min(la.h as i32 - 1));
            let start = ((v[i][0] / s as f32).round() as i32, (v[i][1] / s as f32).round() as i32);
            let at = |d: (i32, i32)| cost(la, lb, c, d, half) + 0.04 * s as f32 * (((d.0 - start.0).pow(2) + (d.1 - start.1).pow(2)) as f32).sqrt();
            let mut best = (at(start), start);
            // The widest one by twos, then around the best of them.
            let mut look = |c: (i32, i32), reach: i32, step: usize| {
                for dy in (c.1 - reach..=c.1 + reach).step_by(step) {
                    for dx in (c.0 - reach..=c.0 + reach).step_by(step) {
                        let e = at((dx, dy));
                        if e < best.0 {
                            best = (e, (dx, dy));
                        }
                    }
                }
                best.1
            };
            if level == 2 {
                let c = look(start, reach & !1, 2);
                look(c, 1, 1);
            } else {
                look(start, reach, 1);
            }
            // Texture to hold on to, across and down: along a straight line any shift fits.
            let (dx, dy) = best.1;
            let e = |x, y| cost(la, lb, c, (dx + x, dy + y), half);
            let here = e(0, 0);
            let sure = (e(1, 0).min(e(-1, 0)) - here).min(e(0, 1).min(e(0, -1)) - here).max(0.);
            // Between two pixels: the bottom of the parabola through three costs.
            let part = |l: f32, r: f32| { let k = l + r - 2. * here; if k > 1e-3 { (0.5 * (l - r) / k).clamp(-0.5, 0.5) } else { 0. } };
            let sub = if level == 0 { [part(e(-1, 0), e(1, 0)), part(e(0, -1), e(0, 1))] } else { [0.; 2] };
            *f = ([(dx as f32 + sub[0]) * s as f32, (dy as f32 + sub[1]) * s as f32], (sure - 0.1).max(0.) / (1. + here * 0.3));
        }
        // Weighted by how sure each is, and single wrong ones left out: a cell far
        // from its neighbours' median counts for little.
        for (i, o) in v.iter_mut().enumerate().filter(|&(i, _)| wanted[i]) {
            let (gx, gy) = ((i % gw) as i32, (i / gw) as i32);
            let near = |r: i32| (gy - r..=gy + r).flat_map(move |y| (gx - r..=gx + r).map(move |x| (x, y)))
                .filter(|&(x, y)| x >= 0 && y >= 0 && x < gw as i32 && y < gh as i32);
            let mid = |k: usize| {
                let mut l: Vec<(f32, f32)> = near(2).map(|(x, y)| found[y as usize * gw + x as usize]).map(|(d, s)| (d[k], s + 1e-4)).collect();
                l.sort_by(|p, q| p.0.total_cmp(&q.0));
                let half = l.iter().map(|p| p.1).sum::<f32>() / 2.;
                let mut acc = 0.;
                l.iter().find(|p| { acc += p.1; acc >= half }).map_or(0., |p| p.0)
            };
            let m = [mid(0), mid(1)];
            let (mut sum, mut n) = ([m[0] * 1e-3, m[1] * 1e-3], 1e-3);
            for (x, y) in near(2) {
                let (d, sure) = found[y as usize * gw + x as usize];
                let off = (d[0] - m[0]).hypot(d[1] - m[1]) / s as f32;
                let k = sure * (-((x - gx).pow(2) + (y - gy).pow(2)) as f32 / 3.).exp() / (1. + off * off);
                sum[0] += k * d[0];
                sum[1] += k * d[1];
                n += k;
            }
            *o = [sum[0] / n, sum[1] / n];
        }
    }
    v
}

fn at(v: &[[f32; 2]], gw: usize, gh: usize, x: usize, y: usize) -> [f32; 2] {
    let gx = ((x as f32 + 0.5) / CELL as f32 - 0.5).clamp(0., (gw - 1) as f32);
    let gy = ((y as f32 + 0.5) / CELL as f32 - 0.5).clamp(0., (gh - 1) as f32);
    let (x0, y0) = (gx as usize, gy as usize);
    let (x1, y1) = ((x0 + 1).min(gw - 1), (y0 + 1).min(gh - 1));
    let (tx, ty) = (gx - x0 as f32, gy - y0 as f32);
    std::array::from_fn(|k| {
        let p = |x: usize, y: usize| v[y * gw + x][k];
        let (t, b) = (p(x0, y0) + tx * (p(x1, y0) - p(x0, y0)), p(x0, y1) + tx * (p(x1, y1) - p(x0, y1)));
        t + ty * (b - t)
    })
}

/// The field with its sharp steps spread over a few cells.
fn ease(v: &[[f32; 2]], gw: usize, gh: usize) -> Vec<[f32; 2]> {
    const K: [f32; 5] = [0.06, 0.24, 0.4, 0.24, 0.06];
    let pass = |v: &[[f32; 2]], across: bool| -> Vec<[f32; 2]> {
        (0..gw * gh).map(|i| {
            let (x, y) = (i % gw, i / gw);
            K.iter().enumerate().fold([0.; 2], |o, (j, k)| {
                let (x, y) = if across { ((x + j).saturating_sub(2).min(gw - 1), y) } else { (x, (y + j).saturating_sub(2).min(gh - 1)) };
                let d = v[y * gw + x];
                [o[0] + k * d[0], o[1] + k * d[1]]
            })
        }).collect()
    };
    pass(&pass(v, true), false)
}

/// `ai` (looping RGB frames, w x h) moved onto the pose of `drafts` (as many, the
/// same size) wherever the draft is away from `rest` (its still picture) or was
/// within two frames. `faces` (x, y, w, h): where the AI's eyes and mouth may differ
/// from the draft's (`around_what_differs`).
pub fn follow(ai: &[Vec<u8>], drafts: &[Vec<u8>], rest: &[u8], w: usize, h: usize, faces: &[[f64; 4]]) -> Vec<Vec<u8>> {
    let n = ai.len();
    if n == 0 || drafts.len() != n || w < 64 || h < 64 || rest.len() != w * h * 3 || ai.iter().chain(drafts).any(|f| f.len() != w * h * 3) {
        return ai.to_vec();
    }
    let (gw, gh) = (w.div_ceil(CELL), h.div_ceil(CELL));
    let still = Gray::new(rest, w, h).levels();
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 8));
    let each = |job: &(dyn Fn(usize) -> Vec<[f32; 2]> + Sync)| -> Vec<Vec<[f32; 2]>> {
        let mut out = vec![Vec::new(); n];
        std::thread::scope(|s| {
            for (t, chunk) in out.chunks_mut(n.div_ceil(threads)).enumerate() {
                s.spawn(move || for (i, o) in chunk.iter_mut().enumerate() { *o = job(t * n.div_ceil(threads) + i) });
            }
        });
        out
    };
    let all = vec![1f32; gw * gh];
    let moved = each(&|i| if drafts[i] == rest { vec![[0.; 2]; gw * gh] } else { field(&Gray::new(&drafts[i], w, h).levels(), &still, 1, &all) });
    let near = |i: usize, g: usize| (0..5).map(|k| { let d = moved[(i + n + k - 2) % n][g]; d[0].hypot(d[1]) * [0.4, 0.8, 1., 0.8, 0.4][k] }).fold(0., f32::max);
    let shift = each(&|i| {
        let on: Vec<f32> = (0..gw * gh).map(|g| ((near(i, g) - 0.5) / 1.).clamp(0., 1.)).collect();
        if on.iter().all(|&k| k == 0.) {
            return Vec::new();
        }
        let (draft, made) = (Gray::new(&drafts[i], w, h).levels(), Gray::new(&ai[i], w, h).levels());
        let f = around_what_differs(&draft[0], &made[0], field(&draft, &made, 0, &on), |g| near(i, g) + 2., gw, gh, faces);
        let v: Vec<[f32; 2]> = f.iter().zip(&on).map(|(d, k)| [d[0] * k, d[1] * k]).collect();
        // The draft tears along the edge of what it moves; the AI's lines bend there instead.
        // Under half a pixel is the search's own noise: left alone, those lines stay as sharp.
        ease(&v, gw, gh).into_iter().map(|d| {
            let k = ((d[0].hypot(d[1]) - 0.25) / 0.5).clamp(0., 1.);
            [d[0] * k, d[1] * k]
        }).collect()
    });
    ai.iter().zip(&shift).map(|(f, v)| if v.is_empty() { f.clone() } else { warp(f, v, w, h) }).collect()
}

/// The field `v` from `draft` to `made`, but where even the best place found looks
/// different (the AI shut an eye or opened a mouth the draft has not), or is further
/// than the draft moves there (`most`, pixels) and unlike the rest of the face, the
/// motion of the face as a whole: matched all the same, lids bent and smeared, and hair
/// landed in an eye. (A whole face further off than that is one the AI moved late: left
/// where it was, it stood for some frames and then jumped.)
/// In `faces` only: a body is often drawn otherwise all over, and there this took half of
/// a sleeve's motion away and made a bowing figure jump from one frame to the next.
fn around_what_differs(draft: &Gray, made: &Gray, v: Vec<[f32; 2]>, most: impl Fn(usize) -> f32, gw: usize, gh: usize, faces: &[[f64; 4]]) -> Vec<[f32; 2]> {
    let centre = |i: usize| (((i % gw * CELL + CELL / 2) as i32).min(draft.w as i32 - 1), ((i / gw * CELL + CELL / 2) as i32).min(draft.h as i32 - 1));
    let face = |i: usize| {
        let (x, y) = (f64::from(centre(i).0), f64::from(centre(i).1));
        faces.iter().position(|b| x >= b[0] && x < b[0] + b[2] && y >= b[1] && y < b[1] + b[3])
    };
    // How each face as a whole goes: the median of its cells.
    let whole: Vec<[f32; 2]> = (0..faces.len()).map(|k| {
        let cells: Vec<[f32; 2]> = (0..v.len()).filter(|&i| face(i) == Some(k)).map(|i| v[i]).collect();
        [0, 1].map(|c| {
            let mut l: Vec<f32> = cells.iter().map(|d| d[c]).collect();
            l.sort_by(f32::total_cmp);
            l.get(l.len() / 2).copied().unwrap_or(0.)
        })
    }).collect();
    let trust: Vec<f32> = v.iter().enumerate().map(|(i, d)| {
        let Some(k) = face(i) else { return 1. };
        if d[0].hypot(d[1]) > most(i) && (d[0] - whole[k][0]).hypot(d[1] - whole[k][1]) > ASTRAY {
            return 0.;
        }
        let c = centre(i);
        let left = cost(draft, made, c, (d[0].round() as i32, d[1].round() as i32), 4);
        ((DIFFERENT - left) / (DIFFERENT - ALIKE)).clamp(0., 1.)
    }).collect();
    v.iter().enumerate().map(|(i, d)| match face(i) {
        Some(k) if trust[i] < 1. => [0, 1].map(|c| trust[i] * d[c] + (1. - trust[i]) * whole[k][c]),
        _ => *d,
    }).collect()
}

/// `f` read at each pixel's place plus its motion (Catmull-Rom, so lines stay sharp).
fn warp(f: &[u8], v: &[[f32; 2]], w: usize, h: usize) -> Vec<u8> {
    let (gw, gh) = (w.div_ceil(CELL), h.div_ceil(CELL));
    let mut out = Vec::with_capacity(f.len());
    let taps = |p: f32, n: usize| -> [(usize, f32); 4] {
        let (i, t) = (p.floor(), p - p.floor());
        let k = [((2. - t) * t - 1.) * t / 2., ((3. * t - 5.) * t * t + 2.) / 2., ((4. - 3. * t) * t + 1.) * t / 2., (t - 1.) * t * t / 2.];
        std::array::from_fn(|j| ((i as i32 + j as i32 - 1).clamp(0, n as i32 - 1) as usize, k[j]))
    };
    for y in 0..h {
        for x in 0..w {
            let d = at(v, gw, gh, x, y);
            if d[0].abs() + d[1].abs() < 0.05 {
                out.extend_from_slice(&f[(y * w + x) * 3..(y * w + x) * 3 + 3]);
                continue;
            }
            let (tx, ty) = (taps(x as f32 + d[0], w), taps(y as f32 + d[1], h));
            for c in 0..3 {
                let s: f32 = ty.iter().map(|&(yy, ky)| ky * tx.iter().map(|&(xx, kx)| kx * f32::from(f[(yy * w + xx) * 3 + c])).sum::<f32>()).sum();
                out.push(s.round().clamp(0., 255.) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 160;
    const H: usize = 128;

    /// A drawing of soft blobs in a disc at (cx, cy), on a still striped ground.
    fn picture(cx: f32, cy: f32) -> Vec<u8> {
        (0..W * H)
            .flat_map(|i| {
                let (x, y) = ((i % W) as f32, (i / W) as f32);
                let (dx, dy) = (x - cx, y - cy);
                let r = dx.hypot(dy);
                let inside = 128. + 60. * (dx * 0.45).sin() * (dy * 0.37).cos() + 50. * (dx * 0.21 + dy * 0.29).sin();
                let ground = 215. + 25. * (x * 0.5).sin() * (y * 0.4).sin();
                let k = ((34. - r) / 2.).clamp(0., 1.);
                [(ground + (inside - ground) * k) as u8; 3]
            })
            .collect()
    }

    fn off(a: &[u8], b: &[u8]) -> f32 {
        // Inside the disc: towards its edge the motion eases off to the still ground.
        let list = (50..78).flat_map(|y| (66..94).map(move |x| (y * W + x) * 3));
        list.clone().map(|i| f32::from(a[i].abs_diff(b[i]))).sum::<f32>() / list.count() as f32
    }

    #[test]
    fn a_still_result_takes_the_drafts_sway_and_keeps_its_own_drawing() {
        let sway = [0., 5., 7., 3., -4., -6., 0., 0., 0., 0., 0., 0.];
        let rest = picture(80., 64.);
        let drafts: Vec<_> = sway.iter().map(|d| picture(80. + d, 64. - d / 2.)).collect();
        // The AI's: darker, and it never moved.
        let dark = |f: &[u8]| -> Vec<u8> { f.iter().map(|v| (f32::from(*v) * 0.8) as u8).collect() };
        let ai = vec![dark(&rest); sway.len()];
        let out = follow(&ai, &drafts, &rest, W, H, &[]);
        for i in 1..6 {
            // How far along the sway the disc's middle now is, in half pixels.
            let (_, got) = (-20..=20).map(|k| k as f32 / 2.).map(|d| (off(&out[i], &dark(&picture(80. + d, 64. - d / 2.))), d)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            assert!((got - sway[i]).abs() <= 1.5, "frame {i}: {got} for {}", sway[i]);
        }
        // Two frames after the last movement the AI's frames are its own again.
        assert!(out[8..11].iter().all(|f| *f == ai[0]));
    }

    #[test]
    fn a_body_drawn_unlike_the_draft_sways_with_it_all_the_same() {
        let sway = [0., 5., 7., 3., 0., 0., 0.];
        let rest = picture(80., 64.);
        let drafts: Vec<_> = sway.iter().map(|d| picture(80. + d, 64.)).collect();
        // The AI's: pale, so far from the draft's look, and it never moved.
        let pale = |f: &[u8]| -> Vec<u8> { f.iter().map(|v| (110. + f32::from(*v) * 0.5) as u8).collect() };
        let ai = vec![pale(&rest); sway.len()];
        let out = follow(&ai, &drafts, &rest, W, H, &[[0., 0., 30., 30.]]);
        for i in 1..4 {
            let (_, got) = (-20..=20).map(|k| k as f32 / 2.).map(|d| (off(&out[i], &pale(&picture(80. + d, 64.))), d)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            assert!((got - sway[i]).abs() <= 1.5, "frame {i}: {got} for {}", sway[i]);
        }
    }

    #[test]
    fn an_eye_the_ai_shut_moves_with_the_face_around_it() {
        // Shapes all over; the draft shows a dark disc in the middle that the AI's has not.
        let (gw, gh) = (W.div_ceil(CELL), H.div_ceil(CELL));
        let face = |dx: f32, eye: bool| {
            let px: Vec<u8> = (0..W * H).flat_map(|i| {
                let (x, y) = ((i % W) as f32 - dx, (i / W) as f32);
                let v = if (x - 80.).hypot(y - 64.) < 14. {
                    if eye { 20. + 60. * ((x * 0.9).sin() * (y * 0.7).cos()).abs() } else { 225. }
                } else {
                    // (Never the same twice: a pattern that repeats fits in more places than one.)
                    150. + 30. * (x * 0.31 + (y * 0.17).sin() * 2.).sin() * (y * 0.23).cos() + 40. * (x * x * 0.0021 + y * 0.11).sin()
                };
                [v as u8; 3]
            }).collect();
            Gray::new(&px, W, H)
        };
        let (draft, made) = (face(0., true), face(3., false));
        let all = vec![1f32; gw * gh];
        let found = field(&face(0., true).levels(), &face(3., false).levels(), 0, &all);
        let whole = [[0., 0., W as f64, H as f64]];
        let kept = around_what_differs(&draft, &made, found, |_| 8., gw, gh, &whole);
        for (x, y) in [(9, 7), (10, 7), (9, 8), (10, 8)] {
            let d = kept[y * gw + x];
            assert!((d[0] - 3.).abs() < 1. && d[1].abs() < 1., "{d:?}");
        }
        // A face the AI moved late is further off than the draft moves: it still goes as one,
        // and only a cell that goes elsewhere is brought back to it.
        let mut late = vec![[30., 0.]; gw * gh];
        late[2 * gw + 3] = [-20., 12.];
        let kept = around_what_differs(&draft, &made, late, |_| 8., gw, gh, &whole);
        assert!(kept.iter().all(|d| *d == [30., 0.]), "{kept:?}");
        // Away from a face the field stays as it was found.
        let found = vec![[30., 0.]; gw * gh];
        assert_eq!(around_what_differs(&draft, &made, found.clone(), |_| 8., gw, gh, &[]), found);
    }

    #[test]
    fn a_result_already_on_the_draft_or_a_still_draft_is_left_alone() {
        let rest = picture(80., 64.);
        let drafts: Vec<_> = [0., 5., -5., 0.].iter().map(|d| picture(80. + d, 64.)).collect();
        assert!(follow(&drafts, &drafts, &rest, W, H, &[]) == drafts);
        // The AI moved something the draft did not: its own motion stays.
        let still = vec![rest.clone(); 4];
        assert!(follow(&drafts, &still, &rest, W, H, &[]) == drafts);
        // Counts or sizes that do not match: as they came.
        assert!(follow(&drafts, &still[..3], &rest, W, H, &[]) == drafts);
    }
}
