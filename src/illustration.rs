//! Isolated colour illustrations on a flat mat, including dark forum lightboxes.
use crate::{layout::Area, window::Frame};
use std::fmt::Write;

fn pixel(f: &Frame, x: u32, y: u32) -> [u8; 3] {
    let i = ((y as usize * f.width as usize) + x as usize) * 3;
    [f.rgb[i], f.rgb[i + 1], f.rgb[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3], distance: u8) -> bool {
    (0..3).all(|i| a[i].abs_diff(b[i]) <= distance)
}

fn swatch(f: &Frame, a: Area, x: u32, y: u32, n: u32) -> [u8; 3] {
    pixel(
        f,
        a.x + (2 * x + 1) * a.w / (2 * n),
        a.y + (2 * y + 1) * a.h / (2 * n),
    )
}

// Scan broad flat spans, then follow both boundaries. Text boxes can also
// have a solid border, so require a substantial, varied, coloured interior.
pub fn locate(f: &Frame) -> Option<Area> {
    if f.width < 144 || f.height < 144 {
        return None;
    }
    let mut best = None;
    let mut viewport = None;
    let mut checked = Vec::new();
    for y in (0..f.height).step_by((f.height / 48).max(1) as usize) {
        let mut x = 0;
        while x < f.width {
            let l = x;
            let bg = pixel(f, x, y);
            x += 1;
            while x < f.width && near(pixel(f, x, y), bg, 8) {
                x += 1;
            }
            let r = x;
            let w = r - l;
            if w < 144.max(f.width / 4)
                || checked
                    .iter()
                    .any(|&(cl, cr, t, b)| (cl, cr) == (l, r) && (t..b).contains(&y))
            {
                continue;
            }
            let edge = |yy| {
                near(pixel(f, l + 2, yy), bg, 20)
                    && near(pixel(f, r - 3, yy), bg, 20)
                    && (l == 0 || !near(pixel(f, l - 1, yy), bg, 16))
                    && (r == f.width || !near(pixel(f, r, yy), bg, 16))
            };
            if !edge(y) {
                continue;
            }
            let mut t = y;
            let mut b = y + 1;
            while t > 0 && edge(t - 1) {
                t -= 1;
            }
            while b < f.height && edge(b) {
                b += 1;
            }
            checked.push((l, r, t, b));
            let h = b - t;
            if h < 144.max(f.height / 6)
                || w > 3 * h
                || h > 4 * w
                || best.is_some_and(|a: Area| {
                    u64::from(a.w) * u64::from(a.h) >= u64::from(w) * u64::from(h)
                })
            {
                continue;
            }
            // A broken span through the middle of an image is not a border.
            let cap = |yy| {
                (0..16)
                    .filter(|i| near(pixel(f, l + (2 * i + 1) * w / 32, yy), bg, 20))
                    .count()
                    >= 14
            };
            if !cap(t) || !cap(b - 1) {
                continue;
            }
            let area = Area { x: l, y: t, w, h };
            let mut colored = 0;
            let mut bins = 0u64;
            for gy in 0..20 {
                for gx in 0..20 {
                    let p = swatch(f, area, gx, gy, 20);
                    if !near(p, bg, 32) && p.iter().max().unwrap() - p.iter().min().unwrap() >= 22 {
                        colored += 1;
                        bins |= 1 << ((p[0] >> 6) * 16 + (p[1] >> 6) * 4 + (p[2] >> 6));
                    }
                }
            }
            if colored >= 24 && bins.count_ones() >= 4 {
                if area == Area::full(f) {
                    viewport = Some(area);
                } else {
                    best = Some(area);
                }
            }
        }
    }
    best.or(viewport)
}

// For an isolated non-human subject missed by the face/body detector, move
// the largest connected silhouette. Use the original colours and keep its
// surroundings stationary. Reject ambiguous or edge-to-edge foregrounds.
pub fn idle_scene(f: &Frame) -> Option<String> {
    const N: usize = 64;
    let area = Area::full(f);
    let at = |x, y| swatch(f, area, x as u32, y as u32, N as u32);
    let bg = at(0, 0);
    let border = (0..N).flat_map(|i| [at(i, 0), at(i, N - 1), at(0, i), at(N - 1, i)]);
    if border.filter(|&p| near(p, bg, 22)).count() < N * 4 * 9 / 10 {
        return None;
    }
    let mut mask = vec![false; N * N];
    let mut colorful = 0;
    for (i, v) in mask.iter_mut().enumerate() {
        let p = at(i % N, i / N);
        *v = !near(p, bg, 35);
        if *v && p.iter().max()? - p.iter().min()? > 22 {
            colorful += 1;
        }
    }
    if colorful < N * N / 16 {
        return None;
    }
    let mut largest = Vec::new();
    let mut second = 0;
    for i in 0..mask.len() {
        if !std::mem::take(&mut mask[i]) {
            continue;
        }
        let mut cells = vec![i];
        let mut j = 0;
        while j < cells.len() {
            let id = cells[j];
            j += 1;
            let x = id % N;
            let y = id / N;
            for next in [
                (x > 0).then(|| id - 1),
                (x + 1 < N).then_some(id + 1),
                (y > 0).then(|| id - N),
                (y + 1 < N).then_some(id + N),
            ]
            .into_iter()
            .flatten()
            {
                if std::mem::take(&mut mask[next]) {
                    cells.push(next);
                }
            }
        }
        if cells.len() > largest.len() {
            std::mem::swap(&mut cells, &mut largest);
        }
        second = second.max(cells.len());
    }
    if largest.len() < N * N / 10 || largest.len() > N * N * 4 / 5 || second > largest.len() / 4 {
        return None;
    }
    let minx = largest.iter().map(|i| i % N).min()?;
    let maxx = largest.iter().map(|i| i % N).max()?;
    let miny = largest.iter().map(|i| i / N).min()?;
    let maxy = largest.iter().map(|i| i / N).max()?;
    if minx == 0 || miny == 0 || maxx + 1 == N || maxy + 1 == N {
        return None;
    }
    let mut alpha = vec![0u8; N * N];
    for i in largest {
        alpha[i] = 255;
    }
    // Keep the native repaint and its working buffers local to the subject.
    let (l, t, r, b) = (minx - 1, miny - 1, maxx + 2, maxy + 2);
    let (cols, rows) = (r - l, b - t);
    let mut head = String::new();
    let mut body = String::new();
    for y in t..b {
        let height = (maxy - miny + 1) as f32;
        let upper = ((0.56 - (y as f32 - miny as f32) / height) / 0.22).clamp(0., 1.);
        for x in l..r {
            let a = alpha[y * N + x];
            write!(head, "{:02x}", (upper * f32::from(a)) as u8).ok()?;
            write!(body, "{a:02x}").ok()?;
        }
    }
    let grid_x = |i: usize| (i as u32 * f.width) / N as u32;
    let grid_y = |i: usize| (i as u32 * f.height) / N as u32;
    let (x, y) = (grid_x(l), grid_y(t));
    let (w, h) = (grid_x(r) - x, grid_y(b) - y);
    let (px, py) = (w / 2, h / 2);
    Some(format!(
        "SCENE {x} {y} {w} {h} | P calm 0 0 {w} {h} {cols} {rows} {head} {body} {px} {py} 100 0"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_colored_subject_and_rejects_an_empty_board() {
        let mut f = Frame {
            width: 420,
            height: 380,
            rgb: [65, 32, 5].repeat(420 * 380),
        };
        assert!(locate(&f).is_none());
        let area = Area {
            x: 65,
            y: 72,
            w: 240,
            h: 240,
        };
        for y in 0..area.h {
            for x in 0..area.w {
                let i = 3 * ((area.y + y) * f.width + area.x + x) as usize;
                let p = if (x as i32 - 120).pow(2) + (y as i32 - 120).pow(2) < 80 * 80 {
                    [90 + (x / 2) as u8, (y / 2) as u8, 200]
                } else {
                    [4, 4, 4]
                };
                f.rgb[i..i + 3].copy_from_slice(&p);
            }
        }
        assert_eq!(locate(&f), Some(area));
        let reply = idle_scene(&area.extract(&f)).unwrap();
        assert!(reply.starts_with("SCENE "));
        assert!(idle_scene(&Frame {
            width: 240,
            height: 240,
            rgb: [190, 90, 220].repeat(240 * 240)
        })
        .is_none());
    }
}
