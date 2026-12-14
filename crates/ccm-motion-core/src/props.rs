//! Things held at the mouth: port of the shape readings in
//! tools/qwen_motion/puppets.py (mouth_stick, clipped_bar, mouth_object,
//! mouth_direction, mouth_mass_detail, figure_share). No model runs here.
//! A prop is (lip x, lip y, far end x, far end y, radius) in panel pixels.
use crate::img::{percentile, pyround, Filter, Mask, Plane, Rgb};

pub type Prop = [f64; 5];
/// (x0, y0, x1, y1) in panel pixels.
pub type Face = [f64; 4];

pub const ALL_READINGS: &[&str] = &["tone", "two-tone", "mosaic"];

fn rint(v: f64) -> i64 {
    // np.rint: halves to even.
    pyround(v)
}

/// Crop `image` to the box (clamped to the image) as RGB.
fn crop_rgb(image: &Rgb, x0: i64, y0: i64, x1: i64, y1: i64) -> Rgb {
    image.crop(x0, y0, x1, y1)
}

/// worker.ice_detail_crop: the visible bar and its ends.
pub fn ice_detail_crop(image: &Rgb, prop: Prop, face_width: f64) -> Rgb {
    let [mx, my, tx, ty, radius] = prop;
    let pad = radius + 0.20 * face_width;
    let x0 = pyround(mx.min(tx) - pad).max(0);
    let y0 = pyround(my.min(ty) - pad).max(0);
    let x1 = pyround(mx.max(tx) + pad).min(image.w as i64);
    let y1 = pyround(my.max(ty) + pad).min(image.h as i64);
    crop_rgb(image, x0, y0, x1, y1)
}

fn shaft_coverage(small: &Rgb, seg: Prop, width: f64) -> Prop {
    let [lx, ly, tx, ty, radius] = seg;
    let length = (tx - lx).hypot(ty - ly);
    let (ux, uy) = ((tx - lx) / length, (ty - ly) / length);
    let (vx, vy) = (-uy, ux);
    let limit = (0.45 * width).ceil() as i64;
    let mut bounds: Vec<(f64, f64)> = Vec::new();
    for k in 0..7 {
        let t = 0.22 + (0.78 - 0.22) * k as f64 / 6.;
        let row: Vec<[i16; 3]> = (-limit..=limit)
            .map(|o| {
                let px = rint(lx + t * (tx - lx) + o as f64 * vx).clamp(0, small.w as i64 - 1) as usize;
                let py = rint(ly + t * (ty - ly) + o as f64 * vy).clamp(0, small.h as i64 - 1) as usize;
                let c = small.at(px, py);
                [c[0] as i16, c[1] as i16, c[2] as i16]
            })
            .collect();
        let mid = row[limit as usize];
        let similar: Vec<bool> = row.iter().map(|c| (0..3).map(|i| (c[i] - mid[i]).abs()).max().unwrap() <= 55).collect();
        let n = similar.len();
        let mut bridged = similar.clone();
        for gap in 1..=2usize {
            if n <= gap + 1 {
                continue;
            }
            let both: Vec<bool> = (0..n - gap - 1).map(|i| similar[i] && similar[i + gap + 1]).collect();
            for offset in 1..=gap {
                for (i, b) in both.iter().enumerate() {
                    if *b {
                        bridged[offset + i] = true;
                    }
                }
            }
        }
        let l = limit as usize;
        let before = (0..l).rev().find(|&i| !bridged[i]);
        let after = (l + 1..n).find(|&i| !bridged[i]).map(|i| i - (l + 1));
        if let (Some(b), Some(a)) = (before, after) {
            bounds.push((b as f64 - limit as f64, a as f64 + 1.));
        }
    }
    if bounds.len() < 6 {
        return seg;
    }
    let lo = percentile(&mut bounds.iter().map(|b| b.0).collect::<Vec<_>>(), 50.);
    let hi = percentile(&mut bounds.iter().map(|b| b.1).collect::<Vec<_>>(), 50.);
    let full_radius = (hi - lo) * 0.5;
    let dlo = percentile(&mut bounds.iter().map(|b| (b.0 - lo).abs()).collect::<Vec<_>>(), 50.);
    let dhi = percentile(&mut bounds.iter().map(|b| (b.1 - hi).abs()).collect::<Vec<_>>(), 50.);
    if full_radius < radius + 1.5 || full_radius > 0.23 * width || dlo.max(dhi) > 2. {
        return seg;
    }
    let shift = (hi + lo) * 0.5;
    [lx + shift * vx, ly + shift * vy, tx + shift * vx, ty + shift * vy, full_radius]
}

/// puppets.mouth_stick
pub fn mouth_stick(image: &Rgb, face: Face, allow_wide: bool, ice_bar: bool, lips: bool) -> Option<Prop> {
    let mut prop = locate_shaft(image, face, allow_wide, ice_bar, 100., false, lips);
    if prop.is_none() && ice_bar && (face[2] - face[0]).max((face[3] - face[1]) / 1.15) > 100. {
        prop = locate_shaft(image, face, allow_wide, ice_bar, 110., false, lips);
    }
    prop
}

/// puppets.clipped_bar: a broad bar cut off by the panel edge.
pub fn clipped_bar(image: &Rgb, face: Face) -> Option<Prop> {
    let [left, top, right, bottom] = face;
    let (fw, fh) = (right - left, bottom - top);
    let (cx, cy) = (left + 0.5 * fw, top + 0.74 * fh);
    if cx.min(cy).min(image.w as f64 - 1. - cx).min(image.h as f64 - 1. - cy) > 2. * fw.max(fh) {
        return None;
    }
    for sample_width in [105., 150.] {
        let Some(prop) = locate_shaft(image, face, true, true, sample_width, true, true) else { continue };
        if 2. * prop[4] + 0.5 < 0.20 * fw {
            continue;
        }
        let [mx, my, tx, ty, radius] = prop;
        let (dx, dy) = (tx - mx, ty - my);
        let length = dx.hypot(dy);
        let mut end = f64::INFINITY;
        for (origin, delta, size) in [(mx, dx, image.w as f64), (my, dy, image.h as f64)] {
            if delta != 0. {
                let border = if delta > 0. { size - 1. } else { 0. };
                end = end.min((border - origin) / delta);
            }
        }
        if !(0. <= mx && mx < image.w as f64) || !(0. <= my && my < image.h as f64) {
            continue;
        }
        if end < 1. || (end - 1.) * length > 1.5 * radius + 2. {
            continue;
        }
        let pad = pyround(0.20 * radius).max(1);
        let filling = |t: f64| -> [i16; 3] {
            let (x, y) = (pyround(mx + t * dx), pyround(my + t * dy));
            let b = [(x - pad).max(0) as f64, (y - pad).max(0) as f64, (x + pad + 1).min(image.w as i64) as f64, (y + pad + 1).min(image.h as i64) as f64];
            if b[2] <= b[0] || b[3] <= b[1] {
                return [0, 0, 0];
            }
            let p = image.resize(1, 1, Filter::Box, Some(b)).px;
            [p[0] as i16, p[1] as i16, p[2] as i16]
        };
        let reference = filling(0.65);
        let close = |c: [i16; 3]| (0..3).all(|i| (c[i] - reference[i]).abs() <= 35);
        if [1., (1. + end) / 2., end].iter().all(|&t| close(filling(t))) {
            return Some([mx, my, pyround(mx + end * dx) as f64, pyround(my + end * dy) as f64, radius]);
        }
    }
    None
}

fn lower_face(x: f64, y: f64, fx: f64, fy: f64, sfw: f64, sfh: f64, below: f64) -> bool {
    (x - (fx + 0.5 * sfw)).abs() <= 0.35 * sfw && y >= fy + 0.55 * sfh && y <= fy + below * sfh
}

/// The crop around a face that the shape readings sample, as luminance.
struct Sample {
    lum: Plane,
    ox: i64,
    oy: i64,
    scale: f64,
}

fn sample_l(image: &Rgb, ox: i64, oy: i64, ex: i64, ey: i64, scale: f64) -> Sample {
    let crop = crop_rgb(image, ox, oy, ex, ey).luma();
    let nw = (pyround((ex - ox) as f64 * scale)).max(1) as usize;
    let nh = (pyround((ey - oy) as f64 * scale)).max(1) as usize;
    Sample { lum: crop.resize(nw, nh, Filter::Box, None, true), ox, oy, scale }
}

/// puppets.mouth_object: an outlined region held at the lips, of any fill.
pub fn mouth_object(image: &Rgb, face: Face, sample_width: f64) -> Option<Prop> {
    let [left, top, right, bottom] = face;
    let (fw, fh) = (right - left, bottom - top);
    if fw.min(fh) < 32. {
        return None;
    }
    let (ox, oy) = (((left - 1.2 * fw) as i64).max(0), ((top + 0.2 * fh) as i64).max(0));
    let (ex, ey) = (((right + 1.2 * fw) as i64).min(image.w as i64), ((bottom + 1.4 * fh) as i64).min(image.h as i64));
    let scale = (sample_width / fw).min(1.);
    let s = sample_l(image, ox, oy, ex, ey, scale);
    let lum = &s.lum;
    let local = lum.box_blur_8(3);
    let (w, h) = (lum.w, lum.h);
    let free = Mask::from_fn(w, h, |x, y| lum.at(x, y) >= local.at(x, y) - 18. && lum.at(x, y) >= 60.);
    let (sfw, sfh) = (fw * scale, fh * scale);
    let (fx, fy) = ((left - ox as f64) * scale, (top - oy as f64) * scale);
    let mx = fx + 0.5 * sfw;
    let limit = 2 * (w + h);
    let cheeks = Mask::from_fn(w, h, |x, y| (x as f64 - mx).abs() < 0.25 * sfw && (y as f64 - (fy + 0.45 * sfh)).abs() < 0.08 * sfh);
    let skin = Mask::grow(&cheeks, &free, limit);
    let near = Mask::from_fn(w, h, |x, y| lower_face(x as f64, y as f64, fx, fy, sfw, sfh, 1.));
    let open = free.and(&skin.not());
    let mut left_over = near.and(&open);
    let (cx, cy) = (fx + 0.5 * sfw, fy + 0.5 * sfh);
    let mut best = 0.;
    let mut picked: Option<Prop> = None;
    for _ in 0..8 {
        if left_over.count() < 2 {
            break;
        }
        let first = left_over.v.iter().position(|&b| b).unwrap();
        let mut seed = Mask::new(w, h);
        seed.v[first] = true;
        let region = Mask::grow(&seed, &open, limit);
        for (lo, r) in left_over.v.iter_mut().zip(&region.v) {
            *lo &= !*r;
        }
        let pts: Vec<(f64, f64)> = region.v.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| ((i % w) as f64, (i / w) as f64)).collect();
        let area = pts.len() as f64;
        if !(0.01 * sfw * sfh <= area && area <= 1.2 * sfw * sfh) {
            continue;
        }
        let n = area;
        let (mxr, myr) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
        let (mut sxx, mut syy, mut sxy) = (0., 0., 0.);
        for p in &pts {
            let (a, b) = (p.0 - mxr, p.1 - myr);
            sxx += a * a;
            syy += b * b;
            sxy += a * b;
        }
        // Largest eigenvector of the 2x2 covariance.
        let tr = sxx + syy;
        let det = sxx * syy - sxy * sxy;
        let l1 = tr / 2. + ((tr * tr / 4. - det).max(0.)).sqrt();
        let (mut ux, mut uy) = if sxy.abs() > 1e-12 { (l1 - syy, sxy) } else if sxx >= syy { (1., 0.) } else { (0., 1.) };
        let norm = ux.hypot(uy);
        ux /= norm;
        uy /= norm;
        let proj: Vec<f64> = pts.iter().map(|p| (p.0 - mxr) * ux + (p.1 - myr) * uy).collect();
        let (pmin, pmax) = proj.iter().fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
        let span = pmax - pmin;
        let end_of = |sel: &dyn Fn(f64) -> bool| {
            let chosen: Vec<&(f64, f64)> = pts.iter().zip(&proj).filter(|(_, p)| sel(**p)).map(|(q, _)| q).collect();
            let k = chosen.len() as f64;
            (chosen.iter().map(|p| p.0).sum::<f64>() / k, chosen.iter().map(|p| p.1).sum::<f64>() / k)
        };
        let mut ends = [end_of(&|p| p <= pmin + 0.05 * span), end_of(&|p| p >= pmax - 0.05 * span)];
        ends.sort_by(|a, b| (a.0 - cx).hypot(a.1 - cy).total_cmp(&(b.0 - cx).hypot(b.1 - cy)));
        let ((lx, ly), (tx, ty)) = (ends[0], ends[1]);
        let (ix, iy) = ((pyround(lx).max(0) as usize).min(w - 1), (pyround(ly).max(0) as usize).min(h - 1));
        if !near.at(ix, iy) {
            continue;
        }
        let length = (tx - lx).hypot(ty - ly);
        if length < 0.25 * sfw {
            continue;
        }
        if (tx - cx).hypot(ty - cy) < (lx - cx).hypot(ly - cy) + 0.20 * sfw {
            continue;
        }
        let (ux, uy) = ((tx - lx) / length, (ty - ly) / length);
        let along: Vec<f64> = pts.iter().map(|p| (p.0 - lx) * ux + (p.1 - ly) * uy).collect();
        let across: Vec<f64> = pts.iter().map(|p| ((p.0 - lx) * uy - (p.1 - ly) * ux).abs()).collect();
        let mut mid: Vec<f64> = along.iter().zip(&across).filter(|(a, _)| **a > 0.2 * length && **a < 0.8 * length).map(|(_, c)| *c).collect();
        if mid.is_empty() {
            continue;
        }
        let radius = percentile(&mut mid, 90.);
        if !(0.02 * sfw <= radius && radius <= 0.40 * sfw) || length < 2.2 * radius {
            continue;
        }
        let inside = along.iter().zip(&across).filter(|(a, c)| **a >= -radius && **a <= length + radius && **c <= 1.3 * radius).count() as f64 / n;
        if inside < 0.75 {
            continue;
        }
        let score = inside * (length / sfw).min(1.);
        if score > best {
            best = score;
            picked = Some([lx, ly, tx, ty, radius]);
        }
    }
    let [lx, ly, tx, ty, radius] = picked?;
    let sc = s.scale;
    Some([
        pyround(ox as f64 + lx / sc) as f64,
        pyround(oy as f64 + ly / sc) as f64,
        pyround(ox as f64 + tx / sc) as f64,
        pyround(oy as f64 + ty / sc) as f64,
        pyround(radius / sc).max(1) as f64,
    ])
}

struct Edges {
    x: Vec<f64>,
    y: Vec<f64>,
    nx: Vec<f64>,
    ny: Vec<f64>,
}

fn edge_points(gx: &Plane, gy: &Plane, threshold: f32) -> Edges {
    let mut e = Edges { x: vec![], y: vec![], nx: vec![], ny: vec![] };
    for y in 0..gx.h {
        for x in 0..gx.w {
            let (a, b) = (gx.at(x, y), gy.at(x, y));
            let m = a.hypot(b);
            if m > threshold {
                e.x.push(x as f64);
                e.y.push(y as f64);
                e.nx.push((a / m) as f64);
                e.ny.push((b / m) as f64);
            }
        }
    }
    e
}

fn convolve3(v: &[i64]) -> Vec<i64> {
    let n = v.len();
    (0..n).map(|i| v[i] + if i > 0 { v[i - 1] } else { 0 } + if i + 1 < n { v[i + 1] } else { 0 }).collect()
}

/// puppets.mouth_direction: the strongest pair of parallel edges leaving the lips.
pub fn mouth_direction(image: &Rgb, face: Face, sample_width: f64, min_strength: f64) -> Option<Prop> {
    let [left, top, right, bottom] = face;
    let (fw, fh) = (right - left, bottom - top);
    if fw.min(fh) < 32. {
        return None;
    }
    let (ox, oy) = (((left - 1.2 * fw) as i64).max(0), ((top + 0.2 * fh) as i64).max(0));
    let (ex, ey) = (((right + 1.2 * fw) as i64).min(image.w as i64), ((bottom + 1.4 * fh) as i64).min(image.h as i64));
    let scale = (sample_width / fw).min(1.);
    let s = sample_l(image, ox, oy, ex, ey, scale);
    let (gy, gx) = s.lum.gradient();
    let e = edge_points(&gx, &gy, 20.);
    if e.x.len() < 12 {
        return None;
    }
    let (sfw, sfh) = (fw * scale, fh * scale);
    let (mx, my) = ((left - ox as f64) * scale + 0.5 * sfw, (top - oy as f64) * scale + 0.74 * sfh);
    let reach = (0.5 * sfw).ceil() as i64;
    let narrow = pyround(0.04 * sfw).max(2);
    let wide = pyround(0.8 * sfw).min(2 * reach);
    let mut best = 0i64;
    let mut picked: Option<(f64, f64, f64, f64, f64)> = None;
    let n = e.x.len();
    let mut along = vec![0f64; n];
    let mut across = vec![0f64; n];
    for k in 0..144 {
        let angle = (k as f64 * 2.5).to_radians();
        let (ux, uy) = (angle.cos(), angle.sin());
        if uy < -0.5 {
            continue;
        }
        let mut keep = vec![false; n];
        let mut counts = vec![0i64; (2 * reach + 1) as usize];
        for i in 0..n {
            along[i] = (e.x[i] - mx) * ux + (e.y[i] - my) * uy;
            across[i] = (e.x[i] - mx) * uy - (e.y[i] - my) * ux;
            keep[i] = along[i] >= 0.10 * sfw && along[i] <= 0.9 * sfw && (e.nx[i] * ux + e.ny[i] * uy).abs() < 0.25 && across[i].abs() < reach as f64;
            if keep[i] {
                let b = rint(across[i]) + reach;
                if b >= 0 && (b as usize) < counts.len() {
                    counts[b as usize] += 1;
                }
            }
        }
        let lines = convolve3(&counts);
        for gap in narrow..=wide {
            let gap = gap as usize;
            if gap >= lines.len() {
                break;
            }
            let mut bi = 0usize;
            let mut bv = i64::MIN;
            for i in 0..lines.len() - gap {
                let v = lines[i].min(lines[i + gap]);
                if v > bv {
                    bv = v;
                    bi = i;
                }
            }
            if bv > best {
                let (a, b) = (bi as f64 - reach as f64, (bi + gap) as f64 - reach as f64);
                let mut sides: Vec<f64> = (0..n).filter(|&i| keep[i] && (across[i] - a).abs().min((across[i] - b).abs()) <= 1.5).map(|i| along[i]).collect();
                if sides.is_empty() {
                    continue;
                }
                best = bv;
                picked = Some((ux, uy, bi as f64 + gap as f64 / 2. - reach as f64, gap as f64 / 2., percentile(&mut sides, 5.)));
            }
        }
    }
    let (ux, uy, offset, radius, start) = picked?;
    if (best as f64) < min_strength * sfw {
        return None;
    }
    let start = if start > 0.15 * sfw { start } else { 0. };
    let (lx, ly) = (mx + offset * uy + start * ux, my - offset * ux + start * uy);
    let sc = s.scale;
    let to_panel = |px: f64, py: f64| (pyround(ox as f64 + px / sc) as f64, pyround(oy as f64 + py / sc) as f64);
    let (plx, ply) = to_panel(lx, ly);
    let (ptx, pty) = to_panel(lx + 0.6 * sfw * ux, ly + 0.6 * sfw * uy);
    Some([plx, ply, ptx, pty, pyround(radius / sc).max(1) as f64])
}

/// puppets._held_shape, sample pixels.
#[allow(clippy::too_many_arguments)]
fn held_shape(grown: &Mask, seed: &Mask, edge: &Mask, cx: f64, cy: f64, sfw: f64, strict: bool) -> Option<Prop> {
    let w = grown.w;
    let pts: Vec<(f64, f64)> = (0..grown.v.len()).filter(|&i| seed.v[i] && grown.v[i]).map(|i| ((i % w) as f64, (i / w) as f64)).collect();
    if pts.is_empty() {
        return None;
    }
    let mut reach: Vec<f64> = pts.iter().map(|p| (p.0 - cx).hypot(p.1 - cy)).collect();
    let r20 = percentile(&mut reach.clone(), 20.);
    reach = pts.iter().map(|p| (p.0 - cx).hypot(p.1 - cy)).collect();
    let inner: Vec<&(f64, f64)> = pts.iter().zip(&reach).filter(|(_, r)| **r <= r20).map(|(p, _)| p).collect();
    let k = inner.len() as f64;
    let (lx, ly) = (inner.iter().map(|p| p.0).sum::<f64>() / k, inner.iter().map(|p| p.1).sum::<f64>() / k);
    let mut window: Vec<(f64, f64)> = Vec::new();
    let (mut ex, mut ey, mut en) = (0., 0., 0.);
    for i in 0..grown.v.len() {
        if !grown.v[i] {
            continue;
        }
        let (x, y) = ((i % w) as f64, (i / w) as f64);
        let d = (x - lx).hypot(y - ly);
        if d <= 0.75 * sfw {
            window.push((x, y));
            if d > 0.70 * sfw || edge.v[i] {
                ex += x;
                ey += y;
                en += 1.;
            }
        }
    }
    if en < 0.04 * sfw || en == 0. {
        return None;
    }
    let (tx, ty) = (ex / en, ey / en);
    let length = (tx - lx).hypot(ty - ly);
    if length < (if strict { 0.40 } else { 0.30 }) * sfw {
        return None;
    }
    if (tx - cx).hypot(ty - cy) < (lx - cx).hypot(ly - cy) + 0.20 * sfw {
        return None;
    }
    let (ux, uy) = ((tx - lx) / length, (ty - ly) / length);
    let along: Vec<f64> = window.iter().map(|p| (p.0 - lx) * ux + (p.1 - ly) * uy).collect();
    let across: Vec<f64> = window.iter().map(|p| ((p.0 - lx) * uy - (p.1 - ly) * ux).abs()).collect();
    let mut mid: Vec<f64> = along.iter().zip(&across).filter(|(a, _)| **a > 0.25 * length && **a < 0.75 * length).map(|(_, c)| *c).collect();
    if mid.is_empty() {
        return None;
    }
    let radius = percentile(&mut mid, 90.);
    if !(0.04 * sfw <= radius && radius <= 0.45 * sfw) {
        return None;
    }
    let inside = along.iter().zip(&across).filter(|(a, c)| **a >= -radius && **a <= length + radius && **c <= 1.3 * radius).count() as f64;
    let total = window.len() as f64;
    if inside / total < (if strict { 0.85 } else { 0.80 }) || inside < 0.55 * 2. * radius * (length + radius) {
        return None;
    }
    Some([lx, ly, tx, ty, radius])
}

fn capsule_contains(prop: Prop, x: f64, y: f64, share: f64) -> bool {
    let [lx, ly, tx, ty, radius] = prop;
    let length = (tx - lx).hypot(ty - ly).max(1e-6);
    let (ux, uy) = ((tx - lx) / length, (ty - ly) / length);
    let along = (x - lx) * ux + (y - ly) * uy;
    along >= 0. && along <= length && ((x - lx) * uy - (y - ly) * ux).abs() <= share * radius
}

/// puppets._blocky: the straight, axis-aligned block edges of a mosaic.
fn blocky(image: &Rgb, prop: Prop) -> bool {
    let [lx, ly, tx, ty, radius] = prop;
    let x0 = (lx.min(tx) - radius).max(0.) as i64;
    let y0 = (ly.min(ty) - radius).max(0.) as i64;
    let x1 = ((lx.max(tx) + radius + 1.).min(image.w as f64)) as i64;
    let y1 = ((ly.max(ty) + radius + 1.).min(image.h as f64)) as i64;
    if x1 - x0 < 3 || y1 - y0 < 3 {
        return false;
    }
    let (gy, gx) = crop_rgb(image, x0, y0, x1, y1).luma().gradient();
    let (mut edges, mut straight) = (0, 0);
    for y in 0..gx.h {
        for x in 0..gx.w {
            let (a, b) = (gx.at(x, y).abs(), gy.at(x, y).abs());
            if capsule_contains(prop, (x0 + x as i64) as f64, (y0 + y as i64) as f64, 0.8) && a.hypot(b) > 12. {
                edges += 1;
                if a.min(b) <= 0.25 * a.max(b) {
                    straight += 1;
                }
            }
        }
    }
    edges >= 8 && straight as f64 >= 0.7 * edges as f64
}

/// puppets.figure_share: share of the bar inside the silhouette (panel-sized).
pub fn figure_share(silhouette: &[f32], w: usize, h: usize, prop: Prop) -> f64 {
    let [lx, ly, tx, ty, radius] = prop;
    let x0 = (lx.min(tx) - radius).max(0.) as usize;
    let y0 = (ly.min(ty) - radius).max(0.) as usize;
    let x1 = ((lx.max(tx) + radius + 1.).min(w as f64)) as usize;
    let y1 = ((ly.max(ty) + radius + 1.).min(h as f64)) as usize;
    if x1 <= x0 || y1 <= y0 {
        return 0.;
    }
    let (mut sum, mut n) = (0f64, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            if capsule_contains(prop, x as f64, y as f64, 1.) {
                sum += silhouette[y * w + x] as f64;
                n += 1;
            }
        }
    }
    if n == 0 {
        0.
    } else {
        sum / n as f64
    }
}

/// Bins of `values // 16` in descending count (stable ascending argsort, reversed).
fn tone_bands(values: &[f32]) -> (Vec<usize>, Vec<usize>) {
    let mut bins = vec![0usize; 16];
    for v in values {
        let b = ((*v / 16.).floor() as usize).min(15);
        bins[b] += 1;
    }
    let mut order: Vec<usize> = (0..16).collect();
    order.sort_by_key(|&b| bins[b]);
    order.reverse();
    (order, bins)
}

/// puppets.mouth_mass_detail: a filled region held at the lips, no outline needed.
#[allow(clippy::too_many_arguments)]
pub fn mouth_mass_detail(image: &Rgb, face: Face, sample_width: f64, readings: &[&str], strict: bool, blocks: bool, strict_tone: bool) -> (Option<Prop>, Option<&'static str>) {
    let [left, top, right, bottom] = face;
    let (fw, fh) = (right - left, bottom - top);
    if fw.min(fh) < 32. {
        return (None, None);
    }
    let (ox, oy) = (((left - 1.5 * fw) as i64).max(0), (top as i64).max(0));
    let (ex, ey) = (((right + 1.5 * fw) as i64).min(image.w as i64), ((bottom + 2. * fh) as i64).min(image.h as i64));
    let scale = (sample_width / fw).min(1.);
    let s = sample_l(image, ox, oy, ex, ey, scale);
    let lum = s.lum.median(5);
    let (w, h) = (lum.w, lum.h);
    let (sfw, sfh) = (fw * scale, fh * scale);
    let (fx, fy) = ((left - ox as f64) * scale, (top - oy as f64) * scale);
    let (cx, cy) = (fx + 0.5 * sfw, fy + 0.5 * sfh);
    let near = Mask::from_fn(w, h, |x, y| lower_face(x as f64, y as f64, fx, fy, sfw, sfh, 1.1));
    let mut cheek_vals: Vec<f64> = (0..w * h)
        .filter(|&i| ((i % w) as f64 - cx).abs() < 0.25 * sfw && ((i / w) as f64 - (fy + 0.45 * sfh)).abs() < 0.08 * sfh)
        .map(|i| lum.v[i] as f64)
        .collect();
    let skin = if cheek_vals.is_empty() { 255. } else { percentile(&mut cheek_vals, 50.) };
    let mut edge = Mask::new(w, h);
    for x in 0..w {
        if oy == 0 {
            edge.v[x] = true;
        }
        if ey == image.h as i64 {
            edge.v[(h - 1) * w + x] = true;
        }
    }
    for y in 0..h {
        if ox == 0 {
            edge.v[y * w] = true;
        }
        if ex == image.w as i64 {
            edge.v[y * w + w - 1] = true;
        }
    }
    let below_eyes = Mask::from_fn(w, h, |x, y| y as f64 >= fy + 0.62 * sfh && (x as f64 - cx).hypot(y as f64 - (fy + 0.8 * sfh)) <= 1.3 * sfw);
    let limit = 2 * (w + h);
    let to_panel = |p: Prop| -> Prop {
        let sc = s.scale;
        [
            pyround(ox as f64 + p[0] / sc) as f64,
            pyround(oy as f64 + p[1] / sc) as f64,
            pyround(ox as f64 + p[2] / sc) as f64,
            pyround(oy as f64 + p[3] / sc) as f64,
            pyround(p[4] / sc).max(1) as f64,
        ]
    };
    let found = |similar: &Mask, seed: &Mask, parts: &[&Mask], require_strict: bool| -> Option<Prop> {
        let grown = Mask::grow(seed, &similar.and(&below_eyes), limit).close(2);
        let prop = held_shape(&grown, seed, &edge, cx, cy, sfw, require_strict)?;
        if !parts.is_empty() {
            let [lx, ly, tx, ty, radius] = prop;
            let length = (tx - lx).hypot(ty - ly);
            let (ux, uy) = ((tx - lx) / length, (ty - ly) / length);
            let bar = Mask::from_fn(w, h, |x, y| {
                let (x, y) = (x as f64, y as f64);
                let along = (x - lx) * ux + (y - ly) * uy;
                along >= 0. && along <= length && ((x - lx) * uy - (y - ly) * ux).abs() <= radius
            })
            .and(&grown);
            let total = bar.count().max(1) as f64;
            if parts.iter().map(|p| p.and(&bar).count()).min().unwrap_or(0) as f64 * 1. < 0.15 * total {
                return None;
            }
        }
        Some(to_panel(prop))
    };
    let (gy, gx) = lum.gradient();
    let candidates = Mask::from_fn(w, h, |x, y| near.at(x, y) && gx.at(x, y).hypot(gy.at(x, y)) < 6. && (lum.at(x, y) as f64 - skin).abs() > 25.);
    let mut tones: Vec<f64> = Vec::new();
    if candidates.count() as f64 >= 0.003 * sfw * sfh {
        let vals: Vec<f32> = (0..w * h).filter(|&i| candidates.v[i]).map(|i| lum.v[i]).collect();
        let (order, bins) = tone_bands(&vals);
        for band in order.into_iter().take(4) {
            if (bins[band] as f64) < 0.003 * sfw * sfh {
                continue;
            }
            let mut sel: Vec<f64> = vals.iter().filter(|v| ((**v / 16.).floor() as usize).min(15) == band).map(|v| *v as f64).collect();
            tones.push(percentile(&mut sel, 50.));
        }
    }
    let similar_to = |tone: f64| Mask::from_fn(w, h, |x, y| if tone < 50. { lum.at(x, y) < 70. } else { (lum.at(x, y) as f64 - tone).abs() <= 20. });
    if readings.contains(&"tone") {
        for &tone in &tones {
            let similar = similar_to(tone);
            if let Some(p) = found(&similar, &candidates.and(&similar), &[], strict || strict_tone) {
                return (Some(p), Some("tone"));
            }
        }
    }
    let reach = pyround(0.12 * sfw).max(2) as usize;
    if readings.contains(&"two-tone") {
        for &base in &tones {
            let body = similar_to(base);
            let beside = body.dilate(reach);
            for &mark in &tones {
                if (base - mark).abs() < 40. {
                    continue;
                }
                let bands = similar_to(mark).and(&beside);
                let both = body.or(&bands);
                if let Some(p) = found(&both, &candidates.and(&both), &[&body, &bands], strict) {
                    return (Some(p), Some("two-tone"));
                }
            }
        }
    }
    if readings.contains(&"mosaic") {
        for (i, share) in [0.05, 0.10, 0.15, 0.20].iter().enumerate() {
            let k = (pyround(share * sfw) as usize).max(2 + i);
            let coarse = lum.box_mean(k);
            let rough = Mask::from_fn(w, h, |x, y| near.at(x, y) && (coarse.at(x, y) as f64 - skin).abs() > 25.);
            if (rough.count() as f64) < 0.003 * sfw * sfh {
                continue;
            }
            let vals: Vec<f32> = (0..w * h).filter(|&i| rough.v[i]).map(|i| coarse.v[i]).collect();
            let (order, bins) = tone_bands(&vals);
            for band in order.into_iter().take(3) {
                if (bins[band] as f64) < 0.003 * sfw * sfh {
                    continue;
                }
                let mut sel: Vec<f64> = vals.iter().filter(|v| ((**v / 16.).floor() as usize).min(15) == band).map(|v| *v as f64).collect();
                let tone = percentile(&mut sel, 50.);
                let similar = Mask::from_fn(w, h, |x, y| (coarse.at(x, y) as f64 - tone).abs() <= 25.);
                let prop = found(&similar, &rough.and(&similar), &[], strict);
                if let Some(p) = prop {
                    if !blocks || blocky(image, p) {
                        return (Some(p), Some("mosaic"));
                    }
                }
            }
        }
    }
    (None, None)
}

/// puppets._locate_shaft: a straight shaft ending at the lips.
fn locate_shaft(image: &Rgb, face: Face, allow_wide: bool, ice_bar: bool, sample_width: f64, clipped: bool, lips: bool) -> Option<Prop> {
    let [left, top, right, bottom] = face;
    let (fw0, fh0) = (right - left, bottom - top);
    if fw0.min(fh0) < 32. || !(0.4..=2.2).contains(&(fw0 / fh0)) {
        return None;
    }
    let scale = (sample_width / fw0).min(sample_width * 115. / 100. / fh0).min(1.);
    let (ox, oy) = (((left - 0.95 * fw0) as i64).max(0), ((top + 0.15 * fh0) as i64).max(0));
    let (ex, ey) = (((right + 0.95 * fw0) as i64).min(image.w as i64), ((bottom + 1.05 * fh0) as i64).min(image.h as i64));
    if ((ex - ox).min(ey - oy)) as f64 * scale < 16. {
        return None;
    }
    let (sw, sh) = (pyround((ex - ox) as f64 * scale) as usize, pyround((ey - oy) as f64 * scale) as usize);
    let small = crop_rgb(image, ox, oy, ex, ey).resize(sw, sh, Filter::Bilinear, None);
    let (gy, gx) = small.luma().gradient();
    let e = edge_points(&gx, &gy, 17.);
    if e.x.len() < 24 {
        return None;
    }
    let (sx, sy) = (small.w as f64 / (ex - ox) as f64, small.h as f64 / (ey - oy) as f64);
    let (fw, fh) = (fw0 * sx, fh0 * sy);
    let (mx, my) = ((left - ox as f64) * sx + fw * 0.5, (top - oy as f64) * sy + fh * 0.74);
    let min_length = if clipped { (0.16 * fw).max(12.) } else { (0.43 * fw).max(16.) };
    let min_radius = (0.015 * fw).max(1.5);
    let max_radius = ((if allow_wide { 0.19 } else { 0.065 }) * fw).max(3.);
    let n = e.x.len();
    let dx: Vec<f64> = e.x.iter().map(|x| x - mx).collect();
    let dy: Vec<f64> = e.y.iter().map(|y| y - my).collect();
    // (rank, ux, uy, vx, vy, offset, radius, sign)
    let mut hyps: Vec<[f64; 8]> = Vec::new();
    for k in 0..120 {
        let angle = (k as f64 * 1.5).to_radians();
        let (ux, uy) = (angle.cos(), angle.sin());
        let (vx, vy) = (-uy, ux);
        let reach = (vx.abs() * 0.37 * fw + vy.abs() * 0.19 * fh + max_radius + 1.).ceil() as i64;
        let len = (2 * reach + 1) as usize;
        let mut pos = vec![0i64; len];
        let mut neg = vec![0i64; len];
        for i in 0..n {
            let d = dx[i] * vx + dy[i] * vy;
            let al = e.nx[i] * vx + e.ny[i] * vy;
            if d.abs() <= reach as f64 && al.abs() > 0.87 {
                let b = (rint(d) + reach) as usize;
                if b < len {
                    if al > 0. {
                        pos[b] += 1;
                    } else {
                        neg[b] += 1;
                    }
                }
            }
        }
        let (p, q) = (convolve3(&pos), convolve3(&neg));
        let pa: Vec<usize> = (0..len).filter(|&i| p[i] as f64 >= 0.74 * min_length && pos[i] > 0).collect();
        let nb: Vec<usize> = (0..len).filter(|&i| q[i] as f64 >= 0.74 * min_length && neg[i] > 0).collect();
        if pa.is_empty() || nb.is_empty() {
            continue;
        }
        let mut cand: Vec<(f64, usize, usize)> = Vec::new();
        for &a in &pa {
            for &b in &nb {
                let gap = (b as f64 - a as f64).abs();
                if gap >= 2. * min_radius && gap <= 2. * max_radius {
                    let rank = p[a].min(q[b]) as f64 + 0.5 * pos[a].min(neg[b]) as f64;
                    cand.push((rank, a, b));
                }
            }
        }
        if cand.is_empty() {
            continue;
        }
        let mut order: Vec<usize> = (0..cand.len()).collect();
        order.sort_by(|&i, &j| cand[i].0.total_cmp(&cand[j].0));
        for &i in order.iter().rev().take(4).rev() {
            let (rank, a, b) = cand[i];
            hyps.push([rank, ux, uy, vx, vy, (a + b) as f64 * 0.5 - reach as f64, (b as f64 - a as f64).abs() * 0.5, (b as f64 - a as f64).signum()]);
        }
    }
    hyps.sort_by(|a, b| {
        for k in 0..8 {
            let c = b[k].total_cmp(&a[k]);
            if c != std::cmp::Ordering::Equal {
                return c;
            }
        }
        std::cmp::Ordering::Equal
    });
    hyps.truncate(if clipped { 160 } else { 80 });

    let at = |p: &Plane, x: i64, y: i64| p.at(x.clamp(0, p.w as i64 - 1) as usize, y.clamp(0, p.h as i64 - 1) as usize) as f64;
    let span = small.w.max(small.h) as f64 * 1.5;
    let ts: Vec<f64> = {
        let mut v = Vec::new();
        let mut t = -span;
        while t < span {
            v.push(t);
            t += 1.;
        }
        v
    };
    let mut best = 0.;
    let mut picked: Option<Prop> = None;
    for h in &hyps {
        let [_, ux, uy, vx, vy, offset, radius, sign] = *h;
        let pad_x = if clipped { (radius + 1.) * vx.abs() + 0.5 } else { radius + 2. };
        let pad_y = if clipped { (radius + 1.) * vy.abs() + 0.5 } else { radius + 2. };
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for &t in &ts {
            let (tx, ty) = (mx + offset * vx + t * ux, my + offset * vy + t * uy);
            if tx >= pad_x && tx < small.w as f64 - pad_x && ty >= pad_y && ty < small.h as f64 - pad_y {
                xs.push(tx);
                ys.push(ty);
            }
        }
        if (xs.len() as f64) < min_length {
            continue;
        }
        let m = xs.len();
        let mut supported = vec![true; m];
        let mut center_delta = vec![0f64; m];
        for side in [-1f64, 1.] {
            for j in 0..m {
                let mut st = [0f64; 3];
                for (k, dd) in [-1f64, 0., 1.].iter().enumerate() {
                    let d = side * radius + dd;
                    let (px, py) = (rint(xs[j] + d * vx), rint(ys[j] + d * vy));
                    let normal = at(&gx, px, py) * vx + at(&gy, px, py) * vy;
                    st[k] = (-side * sign * normal).max(0.);
                }
                supported[j] &= st.iter().cloned().fold(f64::MIN, f64::max) > 13.;
                center_delta[j] += 0.5 * (st[2] - st[0]) / (st[0] + st[1] + st[2]).max(1.);
            }
        }
        let idx: Vec<usize> = (0..m).filter(|&j| supported[j]).collect();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for &j in &idx {
            match groups.last_mut() {
                Some(g) if j - *g.last().unwrap() <= 4 => g.push(j),
                _ => groups.push(vec![j]),
            }
        }
        for group in &groups {
            if (group.len() as f64) < 0.8 * min_length {
                continue;
            }
            let (a, b) = (group[0], *group.last().unwrap());
            let length = (b - a) as f64;
            if length < min_length.max((if clipped { 1.3 } else { 4.8 }) * radius) || (group.len() as f64) < 0.8 * length {
                continue;
            }
            let quarter = (group.len() / 4).max(2);
            if radius > 0.065 * fw {
                let mean = |s: &[usize]| s.iter().map(|&j| center_delta[j]).sum::<f64>() / s.len() as f64;
                let tail = &group[group.len().saturating_sub(quarter)..];
                let head = &group[..quarter.min(group.len())];
                if (mean(tail) - mean(head)).abs() > 0.9 {
                    continue;
                }
            }
            for (start, end) in [(a, b), (b, a)] {
                let (lx, ly, tipx, tipy) = (xs[start], ys[start], xs[end], ys[end]);
                let error = ((lx - mx) / (0.37 * fw)).powi(2) + ((ly - my) / (0.19 * fh)).powi(2);
                if error > 1. {
                    continue;
                }
                let tip_error = ((tipx - mx) / ((if clipped { 0.35 } else { 0.46 }) * fw)).powi(2) + ((tipy - my) / ((if clipped { 0.20 } else { 0.32 }) * fh)).powi(2);
                if tip_error < 1. {
                    continue;
                }
                let direction = (end as f64 - start as f64).signum();
                let mut cont = 0;
                for bi in 0..9 {
                    let behind = -direction * (7. + bi as f64);
                    let mut ok = true;
                    for side in [-1f64, 1.] {
                        let mut mxv = f64::MIN;
                        for dd in -3..=3 {
                            let d = side * radius + dd as f64;
                            let ix = rint(lx + behind * ux + d * vx).clamp(0, small.w as i64 - 1);
                            let iy = rint(ly + behind * uy + d * vy).clamp(0, small.h as i64 - 1);
                            let g = at(&gx, ix, iy) * vx + at(&gy, ix, iy) * vy;
                            mxv = mxv.max(-side * sign * g);
                        }
                        ok &= mxv > 13.;
                    }
                    if ok {
                        cont += 1;
                    }
                }
                if cont >= 4 {
                    continue;
                }
                if lips {
                    let (mut joints, mut behind_ink) = (0, 0);
                    let lim = (0.09 * fw).max(8.);
                    let wide = radius + (0.06 * fw).max(4.);
                    for i in 0..n {
                        let la = ((e.x[i] - lx) * ux + (e.y[i] - ly) * uy) * direction;
                        let lc = ((e.x[i] - lx) * vx + (e.y[i] - ly) * vy).abs();
                        let lip = la > -lim && la < 2. && lc < wide;
                        if lip && lc > radius + 1.5 && (e.nx[i] * ux + e.ny[i] * uy).abs() > 0.55 {
                            joints += 1;
                        }
                        if lip && la < -3.5 {
                            behind_ink += 1;
                        }
                    }
                    if joints < 2 || behind_ink < 3 {
                        continue;
                    }
                }
                let score = group.len() as f64 / length * (length / fw).min(1.2) * (1. - 0.28 * error);
                if score > best {
                    best = score;
                    picked = Some([lx, ly, tipx, tipy, radius]);
                }
            }
        }
    }
    let mut p = picked?;
    if allow_wide && p[4] >= (if ice_bar { 0.035 } else { 0.055 }) * fw {
        p = shaft_coverage(&small, p, fw);
    }
    let [lx, ly, tx, ty, radius] = p;
    Some([
        pyround(ox as f64 + lx / sx) as f64,
        pyround(oy as f64 + ly / sy) as f64,
        pyround(ox as f64 + tx / sx) as f64,
        pyround(oy as f64 + ty / sy) as f64,
        pyround((radius + 1.) / scale).max(1) as f64,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain face outline with a dark straw from the mouth down-right.
    fn face_with_straw() -> (Rgb, Face) {
        let (w, h) = (400usize, 400usize);
        let mut px = vec![255u8; w * h * 3];
        let mut put = |x: i64, y: i64, v: u8| {
            if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                let i = (y as usize * w + x as usize) * 3;
                px[i] = v;
                px[i + 1] = v;
                px[i + 2] = v;
            }
        };
        // Face ellipse outline centred at (150, 150), 100x110.
        for a in 0..720 {
            let t = (a as f64 / 2.).to_radians();
            for r in 0..3 {
                put((150. + (50. + r as f64) * t.cos()) as i64, (150. + (55. + r as f64) * t.sin()) as i64, 0);
            }
        }
        // Lips: a short dark line at the mouth.
        for x in 140..162 {
            for y in 180..184 {
                put(x, y, 0);
            }
        }
        // Straw: two parallel dark lines from the mouth (152,182) towards (260, 290).
        for s in 0..150 {
            let t = s as f64;
            let (cx, cy) = (152. + t * 0.7071, 182. + t * 0.7071);
            for side in [-5f64, 5.] {
                for k in 0..2 {
                    let d = side + k as f64 * side.signum();
                    put((cx - d * 0.7071) as i64, (cy + d * 0.7071) as i64, 0);
                }
            }
        }
        (Rgb::new(w, h, px), [100., 95., 200., 205.])
    }

    #[test]
    fn straw_is_found() {
        let (img, face) = face_with_straw();
        let p = mouth_stick(&img, face, false, false, true).or_else(|| mouth_stick(&img, face, true, false, false));
        let p = p.or_else(|| mouth_direction(&img, face, 96., 0.2));
        let p = p.expect("a prop");
        // The far end lies down-right of the lips.
        assert!(p[2] > p[0] && p[3] > p[1], "{p:?}");
    }

    #[test]
    fn blank_face_has_no_prop() {
        let img = Rgb::new(300, 300, vec![255u8; 300 * 300 * 3]);
        let face = [100., 100., 180., 180.];
        assert!(mouth_stick(&img, face, true, true, true).is_none());
        assert!(mouth_object(&img, face, 96.).is_none());
        assert!(mouth_mass_detail(&img, face, 160., ALL_READINGS, false, true, false).0.is_none());
    }
}
