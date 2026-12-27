//! Lower-body and connected-part motion: port of the axis readings in
//! tools/qwen_motion/puppets.py (body_axis, lower_shaft, assign_joins,
//! colour_strip_axis, separate_panel_axis, graphic_assemblies, lower_body_rig,
//! overlaps_motion, axis_area_clear). Panel pixels throughout.
//! A prop is (joint x, joint y, tip x, tip y, radius).
use crate::img::{pyround, smooth, Filter, Mask, Plane, Rgb};
use crate::props::Prop;
use crate::rig::{Box4, Rig, CELL};

/// A connected component found with an axis: its crop (x0, y0, x1, y1) in
/// panel pixels and its mask on the sampled grid, 0..255.
#[derive(Clone)]
pub struct Support {
    pub crop: (i64, i64, i64, i64),
    pub mask: Plane,
}

/// Panel silhouette, panel-sized, 0..1.
pub struct Silhouette<'a> {
    pub v: &'a [f32],
    pub w: usize,
    pub h: usize,
}

impl Silhouette<'_> {
    fn at(&self, x: usize, y: usize) -> f32 {
        self.v[y * self.w + x]
    }
}

fn rint(v: f64) -> i64 {
    pyround(v)
}

/// puppets._straight_runs: centre lines from parallel sides, both scan directions.
pub fn straight_runs(mask: &Mask) -> Vec<([f64; 2], [f64; 2], f64)> {
    let short = mask.w.min(mask.h) as f64;
    let mut out = Vec::new();
    for transpose in [false, true] {
        let (rw, rh) = if transpose { (mask.h, mask.w) } else { (mask.w, mask.h) };
        let get = |x: usize, y: usize| if transpose { mask.at(y, x) } else { mask.at(x, y) };
        // Runs in raster order: (row, left, width); ids per pixel (1-based).
        let mut runs: Vec<(usize, usize, usize)> = Vec::new();
        let mut ids = vec![0usize; rw * rh];
        for y in 0..rh {
            let mut x = 0;
            while x < rw {
                if get(x, y) {
                    let start = x;
                    while x < rw && get(x, y) {
                        x += 1;
                    }
                    runs.push((y, start, x - start));
                    let id = runs.len();
                    for xx in start..x {
                        ids[y * rw + xx] = id;
                    }
                } else {
                    x += 1;
                }
            }
        }
        let (wmin, wmax) = ((0.025 * short).max(4.), 0.38 * short);
        let mut index = vec![-1i64; runs.len() + 1];
        let mut kept: Vec<(usize, f64, f64)> = Vec::new(); // (y, centre, width)
        for (i, &(y, left, width)) in runs.iter().enumerate() {
            let wf = width as f64;
            if wf >= wmin && wf <= wmax {
                index[i + 1] = kept.len() as i64;
                kept.push((y, left as f64 + (wf - 1.) * 0.5, wf));
            }
        }
        if kept.is_empty() {
            continue;
        }
        let n = kept.len();
        let mut prev = vec![-1i64; n];
        let mut valid = vec![false; n];
        for i in 0..n {
            let (y, c, wd) = kept[i];
            if y == 0 {
                continue;
            }
            let p = index[ids[(y - 1) * rw + c as usize]];
            if p >= 0 {
                let (_, pc, pw) = kept[p as usize];
                if (pc - c).abs() <= 2. && (pw - wd).abs() <= (0.20 * wd).max(2.) {
                    prev[i] = p;
                    valid[i] = true;
                }
            }
        }
        let mut ends = vec![true; n];
        for i in 0..n {
            if valid[i] {
                ends[prev[i] as usize] = false;
            }
        }
        for last in 0..n {
            if !(ends[last] && valid[last]) {
                continue;
            }
            let mut chain = Vec::new();
            let mut i = last as i64;
            while i >= 0 {
                chain.push(i as usize);
                i = prev[i as usize];
            }
            if (chain.len() as f64) < (0.055 * short).max(7.) {
                continue;
            }
            let mut widths: Vec<f64> = chain.iter().map(|&i| kept[i].2).collect();
            let span = crate::img::median(&mut widths);
            let chain: Vec<usize> = chain.into_iter().filter(|&i| (kept[i].2 - span).abs() <= (0.12 * span).max(1.)).collect();
            if (chain.len() as f64) < (0.65 * span).max(6.) {
                continue;
            }
            let k = chain.len() as f64;
            let my = chain.iter().map(|&i| kept[i].0 as f64).sum::<f64>() / k;
            let mc = chain.iter().map(|&i| kept[i].1).sum::<f64>() / k;
            let (mut uv, mut vv) = (0., 0.);
            for &i in &chain {
                let (v, u) = (kept[i].0 as f64 - my, kept[i].1 - mc);
                uv += u * v;
                vv += v * v;
            }
            let mut slope = if vv > 0. { uv / vv } else { 0. };
            if slope.abs() * k < 1. {
                slope = 0.;
            }
            let resid = chain.iter().map(|&i| ((kept[i].1 - mc) - (kept[i].0 as f64 - my) * slope).abs()).sum::<f64>() / k;
            if slope.abs() > 1.15 || resid > (0.05 * span).max(0.8) {
                continue;
            }
            let norm = slope.hypot(1.);
            let radius = span / (2. * norm);
            let dev = chain.iter().map(|&i| (kept[i].2 - span).abs()).sum::<f64>() / k;
            if radius < 1.8 || dev > 0.10 * span {
                continue;
            }
            let (mut mid, mut dir) = ([mc, my], [slope / norm, 1. / norm]);
            if transpose {
                mid = [mid[1], mid[0]];
                dir = [dir[1], dir[0]];
            }
            out.push((mid, dir, radius));
        }
    }
    out
}

/// puppets._supported_axis: (quality, start, end, radius).
pub fn supported_axis(mask: &Mask, mid: [f64; 2], dir: [f64; 2], radius: f64, joined: bool) -> Option<(f64, [f64; 2], [f64; 2], f64)> {
    let (h, w) = (mask.h as i64, mask.w as i64);
    let [ux, uy] = dir;
    let n = ((h as f64).hypot(w as f64)).ceil() as i64;
    let len = (2 * n + 1) as usize;
    let offs = [-0.65, 0., 0.65, -1.5, 1.5, -1.95, 1.95];
    let mut samples = vec![vec![false; len]; 7];
    for (k, o) in offs.iter().enumerate() {
        let off = radius * o;
        for (j, ti) in (-n..=n).enumerate() {
            let t = ti as f64;
            let x = rint(mid[0] + ux * t - uy * off);
            let y = rint(mid[1] + uy * t + ux * off);
            samples[k][j] = x >= 0 && x < w && y >= 0 && y < h && mask.at(x as usize, y as usize);
        }
    }
    let core: Vec<bool> = (0..len).map(|j| (samples[0][j] as u8 + samples[1][j] as u8 + samples[2][j] as u8) >= 2).collect();
    let mut narrow: Vec<bool> = (0..len).map(|j| core[j] && !samples[3][j] && !samples[4][j]).collect();
    let nn = n as usize;
    if !narrow[nn] {
        return None;
    }
    let orig = narrow.clone();
    for j in 1..len - 1 {
        narrow[j] |= orig[j - 1] && orig[j + 1];
    }
    let a = (0..nn).rev().find(|&j| !narrow[j])? + 1;
    let b = nn + (nn..len).map(|j| j - nn).find(|&d| !narrow[nn + d])? - 1;
    let length = b as f64 - a as f64;
    if !((0.10 * (h.min(w) as f64)).max(3.7 * radius) <= length && length <= 22. * radius) {
        return None;
    }
    let depth = pyround(1.3 * radius).max(3) as i64;
    for (root, tip, sign) in [(a as i64, b as i64, 1i64), (b as i64, a as i64, -1)] {
        let behind: Vec<i64> = (1..=depth).map(|k| root - sign * k).collect();
        let ahead: Vec<i64> = (1..=depth).map(|k| tip + sign * k).collect();
        let lo = behind.iter().chain(&ahead).min().copied().unwrap();
        let hi = behind.iter().chain(&ahead).max().copied().unwrap();
        if lo < 0 || hi >= len as i64 {
            continue;
        }
        let mean = |row: &[bool], idx: &[i64]| idx.iter().filter(|&&i| row[i as usize]).count() as f64 / idx.len() as f64;
        if mean(&core, &behind) < 0.90 {
            continue;
        }
        let front = mean(&core, &ahead);
        if (joined && front < 0.90) || (!joined && front > 0.25) {
            continue;
        }
        let mut shoulders: Vec<f64> = (3..7).map(|k| mean(&samples[k], &behind)).collect();
        if joined {
            for (i, k) in (3..7).enumerate() {
                shoulders[i] = shoulders[i].min(mean(&samples[k], &ahead));
            }
        }
        if shoulders[0].min(shoulders[1]) < 0.52 || shoulders[2].min(shoulders[3]) < 0.25 {
            continue;
        }
        let tr = |j: i64| (j - n) as f64;
        let start = [mid[0] + tr(root) * ux, mid[1] + tr(root) * uy];
        let end = [mid[0] + tr(tip) * ux, mid[1] + tr(tip) * uy];
        let q = length * radius * shoulders.iter().sum::<f64>() / 4.;
        return Some((q, start, end, radius));
    }
    None
}

fn luma_u8(rgb: &Rgb) -> Vec<u8> {
    rgb.px.chunks_exact(3).map(|p| crate::img::pil_l(p[0], p[1], p[2])).collect()
}

/// puppets._panel_links: (quality, a, b) of two-sided links in the outline.
pub fn panel_links(image: &Rgb, sample_width: f64) -> Vec<(f64, [f64; 2], [f64; 2])> {
    let (w, h) = (image.w as f64, image.h as f64);
    let scale = (sample_width / w.max(h)).min(1.);
    let size = (pyround(w * scale) as usize, pyround(h * scale) as usize);
    if size.0.min(size.1) < 12 {
        return Vec::new();
    }
    let lum = luma_u8(&image.resize(size.0, size.1, Filter::Box, None));
    let mut counts = [0usize; 256];
    lum.iter().for_each(|&v| counts[v as usize] += 1);
    let bg = (0..256).max_by_key(|&i| (counts[i], std::cmp::Reverse(i))).unwrap() as i32;
    let outline = Mask { w: size.0, h: size.1, v: lum.iter().map(|&v| (v as i32 - bg).abs() > 20).collect() }.close(1);
    let f = [w / size.0 as f64, h / size.1 as f64];
    let mut out = Vec::new();
    for (mid, dir, r) in straight_runs(&outline) {
        if let Some((q, s, e, _)) = supported_axis(&outline, mid, dir, r, true) {
            out.push((q, [(s[0] + 0.5) * f[0] - 0.5, (s[1] + 0.5) * f[1] - 0.5], [(e[0] + 0.5) * f[0] - 0.5, (e[1] + 0.5) * f[1] - 0.5]));
        }
    }
    out
}

/// puppets._contact_point: (x, y, direction) where a link meets one body.
fn contact_point(faces: &[(f32, Box4)], body: (f32, Box4), links: &[(f64, [f64; 2], [f64; 2])]) -> Option<(i64, i64, [f64; 2])> {
    if body.0 < 0.5 {
        return None;
    }
    let [x0, y0, x1, y1] = body.1.map(|v| v as f64);
    let mut best: Option<((f64, f64), (i64, i64, [f64; 2]))> = None;
    for (quality, a, b) in links {
        let mid = [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.];
        if !(x0 <= mid[0] && mid[0] < x1 && y0 <= mid[1] && mid[1] < y1) {
            continue;
        }
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        if length < 1. {
            continue;
        }
        for (score, f) in faces {
            let [l, t, r, bt] = f.map(|v| v as f64);
            let face = [(l + r) / 2., (t + bt) / 2.];
            if *score < 0.35 || !(x0 <= face[0] && face[0] < x1 && y0 <= face[1] && face[1] < y1) {
                continue;
            }
            let toward = (face[0] - mid[0]) * (b[0] - a[0]) + (face[1] - mid[1]) * (b[1] - a[1]) >= 0.;
            let (start, end) = if toward { (*a, *b) } else { (*b, *a) };
            let axis = [(end[0] - start[0]) / length, (end[1] - start[1]) / length];
            let beyond = (face[0] - end[0]) * axis[0] + (face[1] - end[1]) * axis[1];
            let extent = axis[0].abs() * (r - l) / 2. + axis[1].abs() * (bt - t) / 2.;
            let distance = (face[0] - end[0]).hypot(face[1] - end[1]);
            if beyond < extent + length || beyond < 0.65 * distance {
                continue;
            }
            let rank = (*quality, -distance);
            if best.as_ref().map_or(true, |(r0, _)| rank > *r0) {
                best = Some((rank, (rint(end[0]), rint(end[1]), [-axis[0], -axis[1]])));
            }
        }
    }
    best.map(|b| b.1)
}

#[derive(Clone, Copy, Default)]
pub struct Search {
    pub with_support: bool,
    pub bounded: bool,
    pub detached: bool,
}

/// puppets._assemblies. `visit` gets each (prop, support) in turn and returns
/// true to stop (the Python generator's consumer).
#[allow(clippy::too_many_arguments)]
pub fn assemblies(
    image: &Rgb,
    body: [f64; 4],
    silhouette: Option<&Silhouette>,
    sample_width: f64,
    opts: Search,
    contact: Option<(i64, i64, [f64; 2])>,
    visit: &mut dyn FnMut(Prop, Option<Support>) -> bool,
) {
    let [bx0, by0, bx1, by1] = body;
    let (bw, bh) = (bx1 - bx0, by1 - by0);
    if bw.min(bh) < 16. {
        return;
    }
    let (ox, oy, ex, ey) = if opts.detached {
        (bx0 as i64, by0 as i64, bx1 as i64, by1 as i64)
    } else {
        (
            ((bx0 - 0.20 * bw) as i64).max(0),
            ((by0 - 0.20 * bh) as i64).max(0),
            ((bx1 + 0.20 * bw).ceil() as i64).min(image.w as i64),
            ((by1 + 0.20 * bh).ceil() as i64).min(image.h as i64),
        )
    };
    let (rw, rh) = (ex - ox, ey - oy);
    if rw.min(rh) < 16 {
        return;
    }
    let scale = (sample_width / rw.max(rh) as f64).min(1.);
    let size = (pyround(rw as f64 * scale) as usize, pyround(rh as f64 * scale) as usize);
    if size.0.min(size.1) < 12 {
        return;
    }
    let factors = [rw as f64 / size.0 as f64, rh as f64 / size.1 as f64];
    let grid = (2 * size.0, 2 * size.1);
    let mut figure: Option<Mask> = None;
    if let Some(sil) = silhouette {
        let patch = if opts.bounded {
            let xs: Vec<usize> = (0..grid.0).map(|i| (ox + ((i as f64 + 0.5) * rw as f64 / grid.0 as f64) as i64) as usize).collect();
            let ys: Vec<usize> = (0..grid.1).map(|i| (oy + ((i as f64 + 0.5) * rh as f64 / grid.1 as f64) as i64) as usize).collect();
            let mut v = Vec::with_capacity(grid.0 * grid.1);
            for &y in &ys {
                for &x in &xs {
                    v.push(sil.at(x.min(sil.w - 1), y.min(sil.h - 1)));
                }
            }
            Plane { w: grid.0, h: grid.1, v }
        } else {
            Plane { w: sil.w, h: sil.h, v: sil.v.to_vec() }.crop(ox as usize, oy as usize, ex as usize, ey as usize)
        };
        let small = patch.resize(size.0, size.1, Filter::Box, None, false);
        let fig = Mask { w: size.0, h: size.1, v: small.v.iter().map(|&v| v >= 0.5).collect() };
        if !fig.any() {
            return;
        }
        figure = Some(fig);
    }
    let mut endpoint = [0f64; 2];
    if let Some(c) = contact {
        if figure.is_none() || !(ox <= c.0 && c.0 < ex && oy <= c.1 && c.1 < ey) {
            return;
        }
        endpoint = [((c.0 - ox) as f64 + 0.5) / factors[0] - 0.5, ((c.1 - oy) as f64 + 0.5) / factors[1] - 0.5];
    }
    // The candidate masks, in the generator's order.
    let mut masks: Vec<Mask> = Vec::new();
    if let Some(f) = &figure {
        masks.push(f.clone());
    }
    if contact.is_none() {
        let small = if opts.bounded {
            image.resize(grid.0, grid.1, Filter::Nearest, Some([ox as f64, oy as f64, ex as f64, ey as f64])).resize(size.0, size.1, Filter::Box, None)
        } else {
            image.crop(ox, oy, ex, ey).resize(size.0, size.1, Filter::Box, None)
        };
        let lum = luma_u8(&small);
        let n = lum.len() as f64;
        let paper = lum.iter().filter(|&&v| v >= 245).count() as f64 / n;
        let dark = lum.iter().filter(|&&v| v < 18).count() as f64 / n;
        let mk = |f: &dyn Fn(usize) -> bool| Mask { w: size.0, h: size.1, v: (0..lum.len()).map(f).collect() };
        if paper > 0.12 || dark > 0.12 {
            let ink = if paper >= dark { mk(&|i| lum[i] < 235) } else { mk(&|i| lum[i] > 30) };
            let im = ink.mean();
            masks.push(ink.clone());
            if 0.005 < im && im < 0.20 {
                let border = Mask::from_fn(size.0, size.1, |x, y| x == 0 || y == 0 || x + 1 == size.0 || y + 1 == size.1);
                let filled = Mask::grow(&border, &ink.not(), size.0 + size.1).not();
                if filled.and(&ink.not()).count() as f64 > 0.01 * n {
                    masks.push(filled);
                }
            }
        }
        let mut counts = [0usize; 256];
        lum.iter().for_each(|&v| counts[v as usize] += 1);
        let bg = (0..256).max_by_key(|&i| (counts[i], std::cmp::Reverse(i))).unwrap();
        if (18..245).contains(&bg) && counts[bg] as f64 > 0.35 * n {
            masks.push(mk(&|i| (lum[i] as i32 - bg as i32).abs() > 20));
        }
        if !opts.detached {
            let warm = mk(&|i| {
                let p = &small.px[i * 3..i * 3 + 3];
                let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
                r > g + 6 && g >= b - 30 && lum[i] > 80 && lum[i] < 235
            });
            if warm.mean() > 0.015 {
                masks.push(warm);
            }
        }
    }
    let panel_point = |p: [f64; 2]| -> (i64, i64) { (rint((p[0] + 0.5) * factors[0] - 0.5) + ox, rint((p[1] + 0.5) * factors[1] - 0.5) + oy) };
    for mask in masks {
        if mask.all() || !mask.any() {
            continue;
        }
        if opts.detached {
            let mut changes = 0;
            for y in 0..mask.h {
                for x in 1..mask.w {
                    if mask.at(x, y) != mask.at(x - 1, y) {
                        changes += 1;
                    }
                }
            }
            if changes as f64 > 0.16 * mask.v.len() as f64 {
                continue;
            }
        }
        let mask = mask.close(1);
        let mut matches: Vec<(f64, Prop, [f64; 2], [f64; 2], f64)> = Vec::new();
        for (mid, dir, r) in straight_runs(&mask) {
            let Some((score, mut joint, mut tip, radius)) = supported_axis(&mask, mid, dir, r, contact.is_some()) else { continue };
            if let Some(c) = contact {
                let d = c.2;
                if (tip[0] - joint[0]) * d[0] + (tip[1] - joint[1]) * d[1] > 0. {
                    std::mem::swap(&mut joint, &mut tip);
                }
                if (tip[0] - endpoint[0]).hypot(tip[1] - endpoint[1]) > radius.max(2.) {
                    continue;
                }
                let jt = [joint[0] - tip[0], joint[1] - tip[1]];
                if jt[0] * d[0] + jt[1] * d[1] < 0.90 * jt[0].hypot(jt[1]) {
                    continue;
                }
            }
            let (jx, jy) = panel_point(joint);
            if !(bx0 <= jx as f64 && (jx as f64) < bx1 && by0 <= jy as f64 && (jy as f64) < by1) {
                continue;
            }
            let (tx, ty) = panel_point(tip);
            let prop = [jx as f64, jy as f64, tx as f64, ty as f64, pyround(radius * (factors[0] + factors[1]) / 2.).max(2) as f64];
            if let Some(fig) = &figure {
                if !fig.all() {
                    let l = (tip[0] - joint[0]).hypot(tip[1] - joint[1]);
                    let step = [(tip[0] - joint[0]) / l, (tip[1] - joint[1]) / l];
                    let a = [joint[0] - radius * step[0], joint[1] - radius * step[1]];
                    let inside: Vec<bool> = (0..17)
                        .map(|k| {
                            let t = k as f64 / 16.;
                            let x = rint(a[0] + t * (tip[0] - a[0])).clamp(0, size.0 as i64 - 1) as usize;
                            let y = rint(a[1] + t * (tip[1] - a[1])).clamp(0, size.1 as i64 - 1) as usize;
                            fig.at(x, y)
                        })
                        .collect();
                    if !(inside[0] || inside[1]) || (inside.iter().filter(|b| **b).count() as f64) < 0.5 * 17. {
                        continue;
                    }
                }
            }
            matches.push((score, prop, joint, tip, radius));
        }
        let mut ranked = matches.clone();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        if opts.detached {
            ranked.truncate(3);
        }
        for (_, prop, joint, tip, radius) in ranked {
            if !opts.with_support {
                if visit(prop, None) {
                    return;
                }
                continue;
            }
            let length = (tip[0] - joint[0]).hypot(tip[1] - joint[1]);
            let (ux, uy) = ((tip[0] - joint[0]) / length, (tip[1] - joint[1]) / length);
            let reach = (6. * radius).max(length);
            let (mw, mh) = (mask.w, mask.h);
            let geo = |x: usize, y: usize| {
                let (dx, dy) = (x as f64 - joint[0], y as f64 - joint[1]);
                (dx * ux + dy * uy, (dx * uy - dy * ux).abs())
            };
            let bounds = Mask::from_fn(mw, mh, |x, y| {
                let (along, across) = geo(x, y);
                let mut b = along >= -1.4 * reach && along <= length + radius && across <= if along < radius { 1.5 * reach } else { 1.5 * radius };
                if contact.is_some() {
                    b |= along >= length && along < 2. * length && across < length;
                }
                b
            });
            let seed = Mask::from_fn(mw, mh, |x, y| {
                let (along, across) = geo(x, y);
                along >= 0. && along <= length && across <= 0.55 * radius
            });
            let connected = Mask::grow(&seed, &bounds.and(&mask), mw + mh);
            if !connected.any() {
                continue;
            }
            if opts.detached {
                let touches = (0..mw).any(|x| connected.at(x, 0) || connected.at(x, mh - 1)) || (0..mh).any(|y| connected.at(0, y) || connected.at(mw - 1, y));
                let more = connected.dilate(2).and(&mask).and(&connected.not()).any();
                if touches || more {
                    continue;
                }
            }
            let mut sup = Plane::new(mw, mh, 0.);
            for y in 0..mh {
                for x in 0..mw {
                    if !connected.at(x, y) {
                        continue;
                    }
                    let mut v = 1.;
                    if contact.is_some() {
                        let (along, across) = geo(x, y);
                        if along >= length {
                            let distance = (along - length).max(0.).hypot(across);
                            v = smooth(1. - (distance - radius).max(0.) / (length - radius));
                        }
                    }
                    sup.v[y * mw + x] = ((v * 255.) as u8) as f32;
                }
            }
            if visit(prop, Some(Support { crop: (ox, oy, ex, ey), mask: sup })) {
                return;
            }
        }
        if !matches.is_empty() && !opts.detached {
            break;
        }
    }
}

fn first_assembly(image: &Rgb, body: [f64; 4], sil: Option<&Silhouette>, sample_width: f64, opts: Search, contact: Option<(i64, i64, [f64; 2])>) -> Option<(Prop, Option<Support>)> {
    let mut out = None;
    assemblies(image, body, sil, sample_width, opts, contact, &mut |p, s| {
        out = Some((p, s));
        true
    });
    out
}

/// puppets.lower_shaft
pub fn lower_shaft(image: &Rgb, body: [f64; 4], sil: Option<&Silhouette>, sample_width: f64, with_support: bool, retry: bool) -> Option<(Prop, Option<Support>)> {
    let opts = Search { with_support, ..Default::default() };
    let r = first_assembly(image, body, sil, sample_width, opts, None);
    if r.is_some() || !retry || sil.is_none() {
        return r;
    }
    let extent = (body[2] - body[0]).max(body[3] - body[1]);
    if sample_width < 32. || extent <= sample_width {
        return None;
    }
    if extent > 4. * sample_width {
        let sw = (sample_width as i64 * 5 / 4).min(240) as f64;
        return first_assembly(image, body, sil, sw, Search { with_support, bounded: true, detached: false }, None);
    }
    for size in [sample_width - 8., (sample_width as i64 * 5 / 4) as f64] {
        if let Some(r) = first_assembly(image, body, sil, size, opts, None) {
            return Some(r);
        }
    }
    None
}

/// puppets.body_axis
pub fn body_axis(image: &Rgb, body: [f64; 4], sil: Option<&Silhouette>, contours: bool, colour: bool, retry: bool) -> Option<(Prop, Option<Support>)> {
    if contours {
        if let Some(a) = lower_shaft(image, body, sil, 192., true, retry) {
            return Some(a);
        }
    }
    if colour {
        if let Some(p) = colour_strip_axis(image, body, sil) {
            return Some((p, None));
        }
    }
    None
}

/// puppets._strip_geometry: bottom-anchored colour cue.
fn strip_geometry(image: &Rgb, left: i64, right: i64, top: i64) -> Option<Prop> {
    let (rw, rh) = (right - left, image.h as i64 - top);
    if rw.min(rh) < 24 {
        return None;
    }
    let (w, h) = (rw.min(120) as usize, rh.min(320) as usize);
    let small = image.resize(w, h, Filter::Box, Some([left as f64, top as f64, right as f64, image.h as f64]));
    let lum: Vec<f32> = luma_u8(&small).into_iter().map(|v| v as f32).collect();
    let warm: Vec<bool> = (0..w * h)
        .map(|i| {
            let p = &small.px[i * 3..i * 3 + 3];
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            r > g + 6 && g >= b - 30 && lum[i] > 80. && lum[i] < 235.
        })
        .collect();
    let (c0, c1) = (w / 3, 2 * w / 3);
    let ends: Vec<usize> = (0..h).filter(|&y| (c0..c1).filter(|&x| warm[y * w + x]).count() as f64 / (c1 - c0).max(1) as f64 > 0.5).collect();
    let stop = *ends.last()? + 1;
    let warm_share = |rows: &[usize]| rows.iter().map(|&y| (0..w).filter(|&x| warm[y * w + x]).count()).sum::<usize>() as f64 / (rows.len() * w).max(1) as f64;
    let all: Vec<usize> = (0..stop).collect();
    if stop < 6 || (stop as f64 * rh as f64 / h as f64) < 24. || warm_share(&all) < 0.05 {
        return None;
    }
    let lp = Plane { w, h: stop, v: lum[..stop * w].to_vec() };
    let (gy, gx) = lp.gradient();
    let walls: Vec<bool> = (0..stop * w).map(|i| gx.v[i].hypot(gy.v[i]) > 25. && lum[i] < 170.).collect();
    let wm = Mask { w, h: stop, v: warm[..stop * w].to_vec() };
    let closed = wm.close(pyround(0.10 * w as f64).max(2) as usize);
    let strip: Vec<bool> = (0..stop * w).map(|i| closed.v[i] && !walls[i]).collect();
    let mid = w / 2;
    let half = pyround(0.12 * w as f64).max(2) as usize;
    let ok: Vec<usize> = (0..stop)
        .filter(|&y| {
            let row = &strip[y * w..][..w];
            let centre = &row[mid.saturating_sub(half)..(mid + half).min(w)];
            let share = centre.iter().filter(|b| **b).count() as f64 / centre.len().max(1) as f64;
            share >= 0.7 && centre[..half.min(centre.len())].iter().any(|b| *b) && centre[half.min(centre.len())..].iter().any(|b| *b)
        })
        .collect();
    let gap = pyround(0.10 * stop as f64).max(3) as usize;
    let last = *ok.last()?;
    if stop - 1 - last > gap {
        return None;
    }
    let mut rows = ok.clone();
    if let Some(k) = (1..ok.len()).rev().find(|&k| ok[k] - ok[k - 1] > gap + 1) {
        rows = ok[k..].to_vec();
    }
    if (rows.len() as f64) < (0.35 * stop as f64).max(4.) {
        return None;
    }
    let any_wall = rows.iter().any(|&y| (0..w).any(|x| walls[y * w + x]));
    if !any_wall && warm_share(&rows) > 0.97 {
        return None;
    }
    let n = (rows.len() / 8).max(2);
    let start = rows[..n].iter().sum::<usize>() as f64 / n as f64;
    let end = rows[rows.len() - n..].iter().sum::<usize>() as f64 / n as f64;
    if end - start < 0.30 * stop as f64 {
        return None;
    }
    let cx = (left + right) / 2;
    let joint = top + pyround(start * rh as f64 / h as f64);
    let tip = top + pyround(end * rh as f64 / h as f64);
    let radius = pyround(0.12 * rw as f64).max(2);
    Some([cx as f64, joint as f64, cx as f64, tip as f64, radius as f64])
}

fn strip_sample(image: &Rgb, left: i64, right: i64, top: i64, sil: &Silhouette) -> Option<Prop> {
    let prop = strip_geometry(image, left, right, top)?;
    if crate::props::figure_share(sil.v, sil.w, sil.h, prop) < 0.5 {
        return None;
    }
    let (cx, joint, radius) = (prop[0] as i64, prop[1] as i64, prop[4] as i64);
    let (y0, y1) = ((joint - 3 * radius).max(0), joint);
    let (x0, x1) = ((cx - radius).max(0), (cx + radius).min(sil.w as i64));
    let mut sum = 0f64;
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += sil.at(x as usize, y as usize) as f64;
            n += 1;
        }
    }
    if n > 0 && sum / n as f64 >= 0.5 {
        Some(prop)
    } else {
        None
    }
}

/// puppets.colour_strip_axis
pub fn colour_strip_axis(image: &Rgb, body: [f64; 4], sil: Option<&Silhouette>) -> Option<Prop> {
    let sil = sil?;
    let [x0, y0, x1, y1] = body;
    let (bw, bh) = (x1 - x0, y1 - y0);
    let left = ((x0 + 0.38 * bw) as i64).max(0);
    let right = ((x1 - 0.38 * bw) as i64).min(image.w as i64);
    let top = ((y0 + 0.76 * bh) as i64).max(0);
    let bottom = image.h as i64;
    if (right - left).min(bottom - top) < 24 {
        return None;
    }
    if let Some(p) = strip_sample(image, left, right, top, sil) {
        return Some(p);
    }
    let margin = (0.025 * bottom as f64).max(2.);
    if y0 > margin || y1 < bottom as f64 - margin || bw < 0.60 * image.w as f64 || bh < 96. || bw <= 0. || bw > 1.1 * image.w as f64 {
        return None;
    }
    let ref_height = (2f64.sqrt() * bw).min(bh * 1.5);
    let alt_top = ((y1 - 0.24 * ref_height) as i64).max(0);
    if ((top - alt_top) as f64) < (0.1 * (bottom - top) as f64).max(8.) {
        return None;
    }
    strip_sample(image, left, right, alt_top, sil)
}

fn bbox(p: &Plane) -> Option<(usize, usize, usize, usize)> {
    let (mut l, mut t, mut r, mut b) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..p.h {
        for x in 0..p.w {
            if p.at(x, y) > 0. {
                l = l.min(x);
                t = t.min(y);
                r = r.max(x + 1);
                b = b.max(y + 1);
            }
        }
    }
    if l == usize::MAX {
        None
    } else {
        Some((l, t, r, b))
    }
}

/// PIL Image.transform(size, AFFINE, (a, 0, c, 0, e, f), BILINEAR) on a mask.
fn affine(src: &Plane, w: usize, h: usize, a: f64, c: f64, e: f64, f: f64) -> Plane {
    let mut out = Plane::new(w, h, 0.);
    for y in 0..h {
        let sy = e * (y as f64 + 0.5) + f - 0.5;
        for x in 0..w {
            let sx = a * (x as f64 + 0.5) + c - 0.5;
            if sx < -0.5 || sy < -0.5 || sx > src.w as f64 - 0.5 || sy > src.h as f64 - 0.5 {
                continue;
            }
            let (x0, y0) = (sx.floor(), sy.floor());
            let (fx, fy) = (sx - x0, sy - y0);
            let px = |xx: f64, yy: f64| src.at((xx.max(0.) as usize).min(src.w - 1), (yy.max(0.) as usize).min(src.h - 1)) as f64;
            let v = (px(x0, y0) * (1. - fx) + px(x0 + 1., y0) * fx) * (1. - fy) + (px(x0, y0 + 1.) * (1. - fx) + px(x0 + 1., y0 + 1.) * fx) * fy;
            out.v[y * w + x] = v.round() as f32;
        }
    }
    out
}

fn pool(a: &[f32], w: usize, h: usize) -> Vec<u8> {
    let (cols, rows) = (w / CELL, h / CELL);
    let mut out = vec![0f32; cols * rows];
    for y in 0..h {
        for x in 0..w {
            out[(y / CELL) * cols + x / CELL] += a[y * w + x];
        }
    }
    out.into_iter().map(|v| (v / (CELL * CELL) as f32 * 255.).round().clamp(0., 255.) as u8).collect()
}

/// puppets._lower_body_rig. `protect` may be empty (no lettering guard).
#[allow(clippy::too_many_arguments)]
pub fn lower_body_rig(body: [f64; 4], width: usize, height: usize, sil: &Silhouette, protect: &[f32], shaft: Option<Prop>, support: Option<&Support>, tip_fade: bool) -> Option<Rig> {
    let [bx0, by0, bx1, by1] = body;
    let (bw, bh) = (bx1 - bx0, by1 - by0);
    if bw < (4 * CELL) as f64 || bh < (4 * CELL) as f64 {
        return None;
    }
    let (width, height) = (width.min(sil.w), height.min(sil.h));
    let scale = ((bw.max(bh) / 240.).clamp(0.6, 4.) * 100.) as i64;
    let (x0, y0, x1, y1);
    let mut reach = 0.;
    let mut comp_box = None;
    if let Some([jx, jy, tx, ty, radius]) = shaft {
        let length = (tx - jx).hypot(ty - jy);
        if length < 1. || radius < 1. {
            return None;
        }
        reach = (6. * radius).max(length);
        let (left, top, right, bottom) = if let Some(s) = support {
            let (ox, oy, ex, ey) = s.crop;
            let (sx, sy) = ((ex - ox) as f64 / s.mask.w as f64, (ey - oy) as f64 / s.mask.h as f64);
            let (l, t, r, b) = bbox(&s.mask)?;
            comp_box = Some((ox, oy, sx, sy));
            (ox as f64 + l as f64 * sx, oy as f64 + t as f64 * sy, ox as f64 + r as f64 * sx, oy as f64 + b as f64 * sy)
        } else {
            (jx - 2. * reach, jy - 2. * reach, jx + 2. * reach, jy + 2. * reach)
        };
        let pad = ((0.24 * scale as f64).min(0.28 * length)).ceil() as i64 + 8 + CELL as i64;
        x0 = ((left.min(jx - radius).min(tx - radius)) as i64 - pad).max(0);
        y0 = ((top.min(jy - radius).min(ty - radius)) as i64 - pad).max(0);
        x1 = ((right.max(jx + radius).max(tx + radius)).ceil() as i64 + pad).min(width as i64);
        y1 = ((bottom.max(jy + radius).max(ty + radius)).ceil() as i64 + pad).min(height as i64);
    } else {
        x0 = ((bx0 - 10.) as i64).max(0);
        y0 = (pyround(by0 + 0.35 * bh)).max(0);
        x1 = ((bx1 + 10.) as i64).min(width as i64);
        y1 = ((by1 + 10.) as i64).min(height as i64);
    }
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (w, h) = (((x1 - x0) as usize) / CELL * CELL, ((y1 - y0) as usize) / CELL * CELL);
    if w < 4 * CELL || h < 4 * CELL {
        return None;
    }
    let (x0, y0) = (x0 as usize, y0 as usize);
    let local = match (shaft, support, comp_box) {
        (Some(_), Some(s), Some((ox, oy, sx, sy))) => Some(affine(&s.mask, w, h, 1. / sx, (x0 as f64 - ox as f64) / sx, 1. / sy, (y0 as f64 - oy as f64) / sy)),
        _ => None,
    };
    let pivot;
    if let Some([jx, jy, _, _, _]) = shaft {
        if !(x0 as f64 <= jx && jx < (x0 + w) as f64 && y0 as f64 <= jy && jy < (y0 + h) as f64) {
            return None;
        }
        pivot = ((jx - x0 as f64) as i64, (jy - y0 as f64) as i64);
    } else {
        pivot = (pyround(0.5 * (x0 as f64 + x1 as f64) - x0 as f64), pyround(by0 + 0.35 * bh - y0 as f64));
    }
    let mut head = vec![0f32; w * h];
    let mut hmax = 0f32;
    for yy in 0..h {
        let ys = (y0 + yy) as f64;
        for xx in 0..w {
            let xs = (x0 + xx) as f64;
            let edge = xs.min(width as f64 - 1. - xs).min(ys.min(height as f64 - 1. - ys));
            let guard = if protect.is_empty() { 0. } else { protect[(y0 + yy) * sil.w + x0 + xx] as f64 };
            let keep = (1. - guard) * smooth(edge / 14.);
            let mut shape = sil.at(x0 + xx, y0 + yy) as f64;
            let weight = if let Some([jx, jy, tx, ty, radius]) = shaft {
                if let Some(l) = &local {
                    shape = shape.min(l.v[yy * w + xx] as f64 / 255.);
                }
                let length = (tx - jx).hypot(ty - jy);
                let (ux, uy) = ((tx - jx) / length, (ty - jy) / length);
                let along = (xs - jx) * ux + (ys - jy) * uy;
                let across = ((xs - jx) * uy - (ys - jy) * ux).abs();
                let mut wgt = smooth((along / reach + 1.4) / 0.4) * smooth((1.5 - across / reach) / 0.35);
                if tip_fade {
                    wgt *= smooth((length + 2. * radius - along) / radius);
                }
                wgt
            } else {
                smooth((ys - (by0 + 0.30 * bh)) / (0.25 * bh + 1.))
            };
            let v = smooth(shape * weight * keep) as f32;
            hmax = hmax.max(v);
            head[yy * w + xx] = v;
        }
    }
    if hmax < 0.2 {
        return None;
    }
    let pooled = pool(&head, w, h);
    let (cols, rows) = (w / CELL, h / CELL);
    Some(Rig {
        kind: "ice_bar",
        area: crate::frame::Area { x: x0 as u32, y: y0 as u32, w: w as u32, h: h as u32 },
        cols,
        rows,
        body: vec![0; pooled.len()],
        head: pooled,
        pivot,
        scale,
        prop: shaft,
        face: None,
        face_score: 0.,
        drops: "",
    })
}

fn overlap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> f64 {
    ((a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0)).max(0.) * ((a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1)).max(0.)
}

/// puppets.overlaps_motion: does (x, y, w, h) touch the moving area?
pub fn overlaps_motion(rect: (f64, f64, f64, f64), fitted: &Rig, axis: Option<Prop>) -> bool {
    let a = fitted.area;
    let bx = (a.x as f64, a.y as f64, a.w as f64, a.h as f64);
    if overlap(rect, bx) <= 0. {
        return false;
    }
    let (mut x, mut y, mut w, mut h) = rect;
    let (left, top, width, height) = bx;
    let (rows, cols) = (fitted.rows as f64, fitted.cols as f64);
    let mut pad = (CELL as f64).max((width / cols).max(height / rows).ceil());
    if let Some([ax, ay, bx2, by2, radius]) = axis {
        let length = (bx2 - ax).hypot(by2 - ay);
        let travel = (0.24 * fitted.scale as f64).min(0.28 * length);
        pad += (2. * travel).ceil();
        let dx = pyround(travel * (bx2 - ax) / length.max(1.)) as f64;
        let dy = pyround(travel * (by2 - ay) / length.max(1.)) as f64;
        let margin = 2. * (radius + 2.);
        if overlap(rect, (ax.min(bx2) - margin, ay.min(by2) - margin, (ax - bx2).abs() + 2. * margin, (ay - by2).abs() + 2. * margin)) > 0. {
            return true;
        }
        x -= dx.max(0.);
        y -= dy.max(0.);
        w += dx.abs();
        h += dy.abs();
    }
    let r0 = (((y - top - pad) * rows / height) as i64).max(0) as usize;
    let r1 = (((y + h - top + pad) * rows / height).ceil() as i64).max(0) as usize;
    let c0 = (((x - left - pad) * cols / width) as i64).max(0) as usize;
    let c1 = (((x + w - left + pad) * cols / width).ceil() as i64).max(0) as usize;
    for r in r0..r1.min(fitted.rows) {
        for c in c0..c1.min(fitted.cols) {
            if fitted.head[r * fitted.cols + c] > 0 {
                return true;
            }
        }
    }
    false
}

/// A seen character's own connected motion (assign_joins).
pub struct JoinMotion {
    pub rig: Rig,
    pub axis: Prop,
    pub joined: bool,
}

pub fn large_body(body: Box4, width: f64, height: f64) -> bool {
    ((body[2] - body[0]) * (body[3] - body[1])) as f64 >= 0.45 * width * height
}

/// puppets.assign_joins. `chars` are (face, body, seen); returns the motion
/// for each character index that got one.
#[allow(clippy::too_many_arguments)]
pub fn assign_joins(
    image: &Rgb,
    chars: &[(Box4, Box4, bool)],
    faces: &[(f32, Box4)],
    bodies: &[(f32, Box4)],
    sil: &Silhouette,
    allow_joins: bool,
    contours: bool,
    colour: bool,
    occupied: &[Prop],
    (face_min, body_min, limit): (f32, f32, usize),
) -> Vec<(usize, JoinMotion)> {
    // The GPU worker: bodies from 0.5, faces from 0.35, the two largest unlinked.
    let detected: Vec<(Box4, f32)> = bodies.iter().filter(|(s, _)| *s >= body_min).map(|(s, b)| (*b, *s)).collect();
    let scores: Vec<(Box4, f32)> = faces.iter().filter(|(s, _)| *s >= face_min).map(|(s, f)| (*f, *s)).collect();
    let mut groups: Vec<(Box4, Vec<usize>)> = Vec::new();
    for (i, (face, body, seen)) in chars.iter().enumerate() {
        if !*seen {
            continue;
        }
        if detected.iter().any(|(b, _)| b == body) && scores.iter().any(|(f, _)| f == face) {
            match groups.iter_mut().find(|(b, _)| b == body) {
                Some(g) => g.1.push(i),
                None => groups.push((*body, vec![i])),
            }
        }
    }
    let mut out: Vec<(usize, JoinMotion)> = Vec::new();
    if groups.is_empty() {
        return out;
    }
    // Lower sliders let weak people in. Keep the sampling of the GPU worker's
    // own people (bodies from 0.5, faces from 0.35) and let them claim first,
    // so a weak extra never changes or takes a confident person's axis.
    let body_of = |b: &Box4| bodies.iter().filter(|(_, x)| x == b).map(|(s, _)| *s).fold(0f32, f32::max);
    groups.sort_by(|a, b| body_of(&b.0).total_cmp(&body_of(&a.0)));
    let strong = groups
        .iter()
        .filter(|(b, g)| body_of(b) >= 0.5 && g.iter().any(|&i| faces.iter().any(|(s, f)| *f == chars[i].0 && *s >= 0.35)))
        .count()
        .max(1);
    let mut size = 192.;
    if strong > 1 {
        let (mx, mn) = (image.w.max(image.h) as f64, image.w.min(image.h) as f64);
        size = ((192. * (mx / mn).sqrt()) as i64).clamp(256, 512) as f64;
    }
    let links = if allow_joins { panel_links(image, size) } else { Vec::new() };
    let grid = (192f64).min((384. / (strong as f64).sqrt()) as i64 as f64);
    let mut claimed: Vec<(f64, f64, f64)> = Vec::new();
    let mut unmatched: Vec<usize> = Vec::new();
    let (w, h) = (image.w, image.h);
    let place = |i: usize, axis: Prop, support: Option<Support>, joined: bool, claimed: &mut Vec<(f64, f64, f64)>, out: &mut Vec<(usize, JoinMotion)>| {
        let [ax, ay, bx, by, radius] = axis;
        let (cx, cy) = ((ax + bx) / 2., (ay + by) / 2.);
        if claimed.iter().any(|(x, y, r)| (cx - x).hypot(cy - y) <= radius.max(*r)) {
            return;
        }
        let body = chars[i].1.map(|v| v as f64);
        let Some(pair) = lower_body_rig(body, w, h, sil, &[], Some(axis), support.as_ref(), !joined) else { return };
        if !joined && scores.iter().any(|(f, _)| overlaps_motion((f[0] as f64, f[1] as f64, (f[2] - f[0]) as f64, (f[3] - f[1]) as f64), &pair, Some(axis))) {
            return;
        }
        out.push((i, JoinMotion { rig: pair, axis, joined }));
        claimed.push((cx, cy, radius));
    };
    for (body, group) in &groups {
        let own: Vec<(f32, Box4)> = group.iter().map(|&i| (scores.iter().find(|(f, _)| *f == chars[i].0).unwrap().1, chars[i].0)).collect();
        let bscore = detected.iter().find(|(b, _)| b == body).unwrap().1;
        let mut matched = None;
        if !links.is_empty() {
            if let Some(contact) = contact_point(&own, (bscore, *body), &links) {
                matched = first_assembly(image, body.map(|v| v as f64), Some(sil), grid, Search { with_support: true, ..Default::default() }, Some(contact));
            }
        }
        if let Some((axis, support)) = matched {
            place(group[0], axis, support, true, &mut claimed, &mut out);
        } else if contours || (colour && large_body(*body, w as f64, h as f64)) {
            unmatched.push(group[0]);
        }
    }
    for p in occupied {
        claimed.push(((p[0] + p[2]) / 2., (p[1] + p[3]) / 2., p[4]));
    }
    let area = |i: &usize| {
        let b = chars[*i].1;
        ((b[2] - b[0]) * (b[3] - b[1])) as f64
    };
    let strong_body = |i: &usize| body_of(&chars[*i].1) >= 0.5;
    unmatched.sort_by(|a, b| strong_body(b).cmp(&strong_body(a)).then(area(b).total_cmp(&area(a))));
    // As above: weak extras do not count against the single-person retry.
    let n = match unmatched.iter().filter(|&&i| body_of(&chars[i].1) >= 0.5).count() {
        0 => unmatched.len(),
        k => k,
    };
    for &i in unmatched.iter().take(limit) {
        let body = chars[i].1;
        let large = large_body(body, w as f64, h as f64);
        if let Some((axis, support)) = body_axis(image, body.map(|v| v as f64), Some(sil), contours, colour && large, !colour && !large && n == 1) {
            place(i, axis, support, false, &mut claimed, &mut out);
        }
    }
    out
}

/// puppets.secondary_region: one unassigned, panel-sized weak body.
pub fn secondary_region(bodies: &[(f32, Box4)], chars: &[(Box4, bool)], width: f64, height: f64) -> Option<Box4> {
    if chars.is_empty() || chars.len() >= 10 || chars.iter().any(|(_, lower)| *lower) {
        return None;
    }
    let visible = |r: Box4| {
        let (l, t, rr, b) = (r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64);
        (l.max(0.), t.max(0.), (rr.min(width) - l.max(0.)).max(0.), (b.min(height) - t.max(0.)).max(0.))
    };
    let mut sorted: Vec<&(f32, Box4)> = bodies.iter().collect();
    sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (score, rect) in sorted {
        if !(0.35 <= *score && *score < 0.5) {
            continue;
        }
        let bx = visible(*rect);
        let area = bx.2 * bx.3;
        if area < 0.45 * width * height {
            continue;
        }
        if chars.iter().any(|(b, _)| overlap(bx, visible(*b)) >= 0.5 * area) {
            continue;
        }
        return Some(*rect);
    }
    None
}

/// puppets.graphic_assemblies: separate shapes on a page with no person found.
pub fn graphic_assemblies(image: &Rgb) -> Vec<(Prop, Option<Support>)> {
    let (w, h) = (image.w as f64, image.h as f64);
    let mut found: Vec<(Prop, Option<Support>)> = Vec::new();
    assemblies(image, [0., 0., w, h], None, 320., Search { with_support: true, ..Default::default() }, None, &mut |prop, support| {
        let [x, y, tx, ty, radius] = prop;
        if (tx - x).hypot(ty - y) < 0.18 * w.min(h) || radius < 0.018 * w.min(h) {
            return false;
        }
        if found.iter().any(|(p, _)| (x - p[0]).hypot(y - p[1]) < 3. * radius.max(p[4])) {
            return false;
        }
        found.push((prop, support));
        found.len() == 8
    });
    found.sort_by(|a, b| ((a.0[1] / (0.25 * h)).round(), -a.0[0]).partial_cmp(&((b.0[1] / (0.25 * h)).round(), -b.0[0])).unwrap());
    found
}

/// puppets._detached_rig
fn detached_rig(image: &Rgb, faces: &[Box4], sil: &Silhouette, bx: [f64; 4], hint: Option<Prop>) -> Option<Rig> {
    let (w, h) = (image.w, image.h);
    let mn = w.min(h) as f64;
    let mut result = None;
    assemblies(image, bx, None, 240., Search { with_support: true, bounded: true, detached: true }, None, &mut |prop, support| {
        let Some(support) = support else { return false };
        let [x, y, tx, ty, radius] = prop;
        let length = (tx - x).hypot(ty - y);
        if length < (0.14 * mn).max(20.) || radius < (0.015 * mn).max(3.) {
            return false;
        }
        if let Some(hn) = hint {
            let (dx, dy) = (hn[0] - x, (hn[1] + hn[3]) * 0.5 - y);
            let d = dx * (tx - x) + dy * (ty - y);
            if !(0. <= d && d <= length * length) || (dx * (ty - y) - dy * (tx - x)).abs() > radius * length {
                return false;
            }
        }
        let (ox, oy, ex, ey) = support.crop;
        let Some((l, t, r, b)) = bbox(&support.mask) else { return false };
        let (sx, sy) = ((ex - ox) as f64 / support.mask.w as f64, (ey - oy) as f64 / support.mask.h as f64);
        let pad = (96f64.min(0.28 * length)).ceil() as i64 + 8 + CELL as i64;
        let left = (ox + (l as f64 * sx) as i64 - pad).max(0);
        let top = (oy + (t as f64 * sy) as i64 - pad).max(0);
        let right = (ox + (r as f64 * sx).ceil() as i64 + pad).min(w as i64);
        let bottom = (oy + (b as f64 * sy).ceil() as i64 + pad).min(h as i64);
        let (rw, rh) = (right - left, bottom - top);
        let rect = (left as f64, top as f64, rw as f64, rh as f64);
        if faces.iter().any(|f| overlap(rect, (f[0] as f64, f[1] as f64, (f[2] - f[0]) as f64, (f[3] - f[1]) as f64)) > 0.) {
            return false;
        }
        let mut smax = 0f32;
        for yy in top..bottom {
            for xx in left..right {
                smax = smax.max(sil.at(xx as usize, yy as usize));
            }
        }
        if smax >= 0.5 {
            return false;
        }
        let (cols, rows) = (((rw as usize) / CELL).min(240), ((rh as usize) / CELL).min(240));
        if cols == 0 || rows == 0 {
            return false;
        }
        let weights = affine(&support.mask, cols, rows, rw as f64 / cols as f64 / sx, (left - ox) as f64 / sx, rh as f64 / rows as f64 / sy, (top - oy) as f64 / sy);
        if !weights.v.iter().any(|v| *v > 0.) || !(left as f64 <= x && x < right as f64 && top as f64 <= y && y < bottom as f64) {
            return false;
        }
        let scale = ((w.max(h) as f64 / 240.).clamp(0.6, 4.) * 100.) as i64;
        let head: Vec<u8> = weights.v.iter().map(|v| *v as u8).collect();
        result = Some(Rig {
            kind: "ice_bar",
            area: crate::frame::Area { x: left as u32, y: top as u32, w: rw as u32, h: rh as u32 },
            cols,
            rows,
            body: vec![0; head.len()],
            head,
            pivot: (x as i64 - left, y as i64 - top),
            scale,
            prop: Some(prop),
            face: None,
            face_score: 0.,
            drops: "",
        });
        true
    });
    result
}

/// puppets.separate_panel_axis: one independent, base-mounted object.
pub fn separate_panel_axis(image: &Rgb, chars: &[(Box4, Box4, bool, bool)], sil: &Silhouette, retry_bodies: &[(f32, Box4)]) -> Option<Rig> {
    let faces: Vec<Box4> = chars.iter().filter(|c| c.2).map(|c| c.0).collect();
    if faces.is_empty() {
        return None;
    }
    let (w, h) = (image.w as f64, image.h as f64);
    let r = detached_rig(image, &faces, sil, [0., 0., w, h], None);
    if r.is_some() || retry_bodies.is_empty() || chars.iter().any(|c| c.3) {
        return r;
    }
    let paired: Vec<Box4> = chars.iter().filter(|c| c.2).map(|c| c.1).collect();
    let cut = (image.h / 4) as f64;
    let mut sorted: Vec<&(f32, Box4)> = retry_bodies.iter().collect();
    sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (score, body) in sorted {
        if *score < 0.5 || !paired.contains(body) {
            continue;
        }
        let [l, t, rr, b] = body.map(|v| v as f64);
        let area = overlap((l, t, rr - l, b - t), (0., 0., w, h));
        if area < 0.45 * w * h || t > cut || b < 0.975 * h {
            continue;
        }
        let left = ((l + 0.38 * (rr - l)) as i64).max(0);
        let right = ((rr - 0.38 * (rr - l)) as i64).min(image.w as i64);
        let hint = strip_geometry(image, left, right, (cut + 0.76 * (b - cut)) as i64)?;
        let (x, y, ty) = (hint[0] as usize, hint[1] as usize, hint[3] as usize);
        let mut m = 0f32;
        for yy in y..=ty.min(sil.h - 1) {
            m = m.max(sil.at(x.min(sil.w - 1), yy));
        }
        if m >= 0.5 {
            return None;
        }
        return detached_rig(image, &faces, sil, [0., cut, w, h], Some(hint));
    }
    None
}

/// puppets.axis_area_clear
pub fn axis_area_clear(axis: &Rig, rigs: &[Rig], protect: &[f32], pw: usize) -> bool {
    let a = axis.area;
    let (x, y, w, h) = (a.x as usize, a.y as usize, a.w as usize, a.h as usize);
    if !protect.is_empty() {
        for yy in y..y + h {
            for xx in x..x + w {
                if protect[yy * pw + xx] >= 0.2 {
                    return false;
                }
            }
        }
    }
    for r in rigs {
        let (l, t, rw, rh) = (r.area.x as usize, r.area.y as usize, r.area.w as usize, r.area.h as usize);
        let (a0, b0) = (x.max(l), y.max(t));
        let (c0, d0) = ((x + w).min(l + rw), (y + h).min(t + rh));
        if a0 >= c0 || b0 >= d0 {
            continue;
        }
        if r.prop.is_some() && overlaps_motion((x as f64, y as f64, w as f64, h as f64), r, r.prop) {
            return false;
        }
        let rows = ((b0 - t) / CELL).saturating_sub(1)..((d0 - t + CELL - 1) / CELL + 1).min(r.rows);
        let cols = ((a0 - l) / CELL).saturating_sub(1)..((c0 - l + CELL - 1) / CELL + 1).min(r.cols);
        for rr in rows {
            for cc in cols.clone() {
                if r.head[rr * r.cols + cc] > 0 || r.body[rr * r.cols + cc] > 0 {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain upright bar standing on a wide base, as a filled shape.
    fn bar_on_base() -> Mask {
        Mask::from_fn(120, 160, |x, y| {
            let base = y >= 110 && y < 150 && (20..100).contains(&x);
            let bar = (50..66).contains(&x) && (30..110).contains(&y);
            base || bar
        })
    }

    #[test]
    fn upright_bar_has_a_supported_axis() {
        let m = bar_on_base();
        let runs = straight_runs(&m);
        let found = runs.iter().filter_map(|(mid, dir, r)| supported_axis(&m, *mid, *dir, *r, false)).next();
        let (_, start, end, radius) = found.expect("axis");
        // Joint at the base (bottom), tip at the top.
        assert!(start[1] > end[1], "{start:?} {end:?}");
        assert!((radius - 8.).abs() < 1.5, "{radius}");
    }

    #[test]
    fn lower_body_sway_without_axis() {
        let sil = vec![1f32; 200 * 300];
        let s = Silhouette { v: &sil, w: 200, h: 300 };
        let r = lower_body_rig([20., 20., 180., 290.], 200, 300, &s, &[], None, None, true).expect("rig");
        assert_eq!(r.kind, "ice_bar");
        assert!(r.area.y as f64 >= 20. + 0.35 * 270. - 1.);
    }
}
