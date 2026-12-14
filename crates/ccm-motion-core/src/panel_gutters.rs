// Copied unchanged from ComiColorMate v0.3.16 src/panel_gutters.rs (MIT).
//! Recover panels whose printed borders touch a balloon or a neighboring panel.
//! The white gutter is reachable from the edge of the page, even when the paper
//! inside a ruled panel is the same shade. Thin bridges disappear on erosion.
use super::{border, insert, Area, Gray};

fn interiors(g: &Gray, radius: usize) -> Gray {
    let (w, h) = (g.w, g.h);
    let mut outside = vec![false; w * h];
    let mut todo = Vec::new();
    let mut push = |i: usize, todo: &mut Vec<usize>| {
        if !outside[i] && g.pixels[i] > 216 {
            outside[i] = true;
            todo.push(i);
        }
    };
    for x in 0..w {
        push(x, &mut todo);
        push((h - 1) * w + x, &mut todo);
    }
    for y in 0..h {
        push(y * w, &mut todo);
        push(y * w + w - 1, &mut todo);
    }
    while let Some(i) = todo.pop() {
        let (x, y) = (i % w, i / w);
        if x > 0 {
            push(i - 1, &mut todo);
        }
        if x + 1 < w {
            push(i + 1, &mut todo);
        }
        if y > 0 {
            push(i - w, &mut todo);
        }
        if y + 1 < h {
            push(i + w, &mut todo);
        }
    }
    let stride = w + 1;
    let mut sums = vec![0u32; (h + 1) * stride];
    for y in 0..h {
        let mut row = 0;
        for x in 0..w {
            row += u32::from(outside[y * w + x]);
            sums[(y + 1) * stride + x + 1] = sums[y * stride + x + 1] + row;
        }
    }
    let mut pixels = vec![255; w * h];
    for y in radius..h.saturating_sub(radius) {
        let (a, b) = ((y - radius) * stride, (y + radius + 1) * stride);
        for x in radius..w.saturating_sub(radius) {
            let (l, r) = (x - radius, x + radius + 1);
            if sums[b + r] - sums[a + r] == sums[b + l] - sums[a + l] {
                pixels[y * w + x] = 0;
            }
        }
    }
    Gray {
        w,
        h,
        pixels,
        original: g.original,
    }
}

fn ruled(g: &Gray, a: Area, radius: u32, beside_panel: bool) -> Option<Area> {
    let bounds = Area {
        x: a.x - radius,
        y: a.y - radius,
        w: a.w + 2 * radius,
        h: a.h + 2 * radius,
    };
    let [(sl, l), (sr, r), (st, t), (sb, b)] =
        [(false, false), (false, true), (true, false), (true, true)]
            .map(|(horizontal, high)| border(g, bounds, horizontal, high));
    let mut evidence = [sl, sr, st, sb];
    evidence.sort_by(f32::total_cmp);
    if r <= l + 24
        || b <= t + 24
        || evidence[1] < 0.50
        || evidence.iter().sum::<f32>() < if beside_panel { 2.12 } else { 2.58 }
    {
        return None;
    }
    Some(Area {
        x: l as u32,
        y: t as u32,
        w: (r - l + 1) as u32,
        h: (b - t + 1) as u32,
    })
}

fn split_at_step(g: &Gray, bounds: Area, points: &[usize], radius: u32, out: &mut Vec<Area>) {
    // Two adjoining panels can form an L shape around an inset panel. Find the
    // sharp change in column or row height and require ruled edges on both halves.
    for vertical in [true, false] {
        let (start, len, cross) = if vertical {
            (bounds.x, bounds.w, bounds.h)
        } else {
            (bounds.y, bounds.h, bounds.w)
        };
        if len < 50 {
            continue;
        }
        let coordinate = |i: usize| if vertical { i % g.w } else { i / g.w };
        let mut counts = vec![0i32; len as usize];
        for &i in points {
            counts[coordinate(i) - start as usize] += 1;
        }
        let gap = 4;
        let change = |k: usize| {
            (counts[k - gap..k].iter().sum::<i32>() - counts[k..k + gap].iter().sum::<i32>()).abs()
        };
        let Some(k) = (18..counts.len() - 18).max_by_key(|&k| change(k)) else {
            continue;
        };
        if change(k) < (gap as i32 * cross as i32) / 3 {
            continue;
        }
        let cut = start as usize + k;
        let mut extents = [(g.w, g.h, 0, 0); 2];
        for &i in points {
            let side = usize::from(coordinate(i) >= cut);
            let (x, y) = (i % g.w, i / g.w);
            let e = &mut extents[side];
            e.0 = e.0.min(x);
            e.1 = e.1.min(y);
            e.2 = e.2.max(x);
            e.3 = e.3.max(y);
        }
        let boxes = extents.map(|(l, t, r, b)| {
            ruled(
                g,
                Area {
                    x: l as u32,
                    y: t as u32,
                    w: (r - l + 1) as u32,
                    h: (b - t + 1) as u32,
                },
                radius,
                true,
            )
        });
        if let [Some(a), Some(b)] = boxes {
            insert(out, a, 7);
            insert(out, b, 7);
            return;
        }
    }
}

pub(super) fn find(g: &Gray, out: &mut Vec<Area>) {
    let radius = (g.w.max(g.h) / 48).clamp(3, 19);
    if g.w.min(g.h) < 4 * radius {
        return;
    }
    interiors(g, radius).components(true, 128, |a, points| {
        if a.w < 16 || a.h < 16 || points.len() < 400 {
            return;
        }
        let density = points.len() as f32 / (a.w as f32 * a.h as f32);
        if density >= 0.52 {
            if let Some(rect) = ruled(g, a, radius as u32, false) {
                insert(out, rect, 7);
                return;
            }
        }
        if density < 0.76 {
            split_at_step(g, a, points, radius as u32, out);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gutter_keeps_two_ruled_panels_even_when_ink_joins_them() {
        let (w, h) = (480, 240);
        let mut g = Gray {
            w,
            h,
            pixels: vec![255; w * h],
            original: (w as u32, h as u32),
        };
        for (l, r) in [(12, 226), (239, 461)] {
            for y in 18..=215 {
                for x in l..=r {
                    if x - l < 3 || r - x < 3 || y < 21 || y > 212 {
                        g.pixels[y * w + x] = 18;
                    }
                }
            }
        }
        for y in 106..113 {
            g.pixels[y * w + 222..y * w + 246].fill(22);
        }
        let mut panels = Vec::new();
        find(&g, &mut panels);
        let a = super::super::at(&panels, 95, 100).unwrap();
        let b = super::super::at(&panels, 350, 100).unwrap();
        assert!(a.x + a.w <= b.x);
    }
}
