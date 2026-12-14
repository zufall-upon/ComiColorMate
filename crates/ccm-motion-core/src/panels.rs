// Copied unchanged (except this line and the import) from ComiColorMate v0.3.16 src/panels.rs (MIT).
//! Estimate rectangular panel bounds from ruled edges with pale paper outside.
//! Whitespace cuts also give unframed scenes a reading position.
use crate::frame::{Area, Frame};
#[path = "panel_gutters.rs"]
mod enclosed;

pub(super) struct Gray {
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u8>,
    original: (u32, u32),
}

impl Gray {
    pub fn sample(f: &Frame, limit: u32) -> Option<Self> {
        let (fw, fh) = (f.width as usize, f.height as usize);
        if fw.min(fh) < 16 || fw.checked_mul(fh)?.checked_mul(3)? != f.rgb.len() {
            return None;
        }
        let scale = (f.width.max(f.height) as f32 / limit as f32).max(1.);
        let w = ((fw as f32 / scale).round() as usize).max(1);
        let h = ((fh as f32 / scale).round() as usize).max(1);
        let xs: Vec<_> = (0..w).map(|x| (x * fw / w, (x + 1) * fw / w)).collect();
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            let (y0, y1) = (y * fh / h, (y + 1) * fh / h);
            for &(x0, x1) in &xs {
                let mut sum = 0u64;
                for yy in y0..y1 {
                    for p in f.rgb[3 * (yy * fw + x0)..3 * (yy * fw + x1)].chunks_exact(3) {
                        sum += u64::from(p[0]) + 2 * u64::from(p[1]) + u64::from(p[2]);
                    }
                }
                pixels.push((sum / (4 * (x1 - x0) * (y1 - y0)) as u64) as u8);
            }
        }
        Some(Self {
            w,
            h,
            pixels,
            original: (f.width, f.height),
        })
    }

    pub fn pixel(&self, x: usize, y: usize) -> u8 {
        self.pixels[y * self.w + x]
    }

    pub fn original_area(&self, a: Area) -> Area {
        let map = |p: u32, grid: usize, src: u32| {
            ((u64::from(p) * u64::from(src) + grid as u64 / 2) / grid as u64) as u32
        };
        let x = map(a.x, self.w, self.original.0);
        let y = map(a.y, self.h, self.original.1);
        Area {
            x,
            y,
            w: map(a.x + a.w, self.w, self.original.0) - x,
            h: map(a.y + a.h, self.h, self.original.1) - y,
        }
    }

    pub fn components(&self, dark: bool, threshold: u8, mut visit: impl FnMut(Area, &[usize])) {
        let mut pending: Vec<u8> = self
            .pixels
            .iter()
            .map(|&p| u8::from((p < threshold) == dark))
            .collect();
        let mut group = Vec::new();
        for start in 0..pending.len() {
            if pending[start] == 0 {
                continue;
            }
            pending[start] = 0;
            group.clear();
            group.push(start);
            let (mut x0, mut x1) = (start % self.w, start % self.w);
            let (mut y0, mut y1) = (start / self.w, start / self.w);
            let mut head = 0;
            while head < group.len() {
                let i = group[head];
                head += 1;
                let (x, y) = (i % self.w, i / self.w);
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
                for yy in y.saturating_sub(1)..=(y + 1).min(self.h - 1) {
                    for xx in x.saturating_sub(1)..=(x + 1).min(self.w - 1) {
                        let j = yy * self.w + xx;
                        if pending[j] != 0 {
                            pending[j] = 0;
                            group.push(j);
                        }
                    }
                }
            }
            visit(
                Area {
                    x: x0 as u32,
                    y: y0 as u32,
                    w: (x1 - x0 + 1) as u32,
                    h: (y1 - y0 + 1) as u32,
                },
                &group,
            );
        }
    }
}

fn border(g: &Gray, bb: Area, horizontal: bool, high: bool) -> (f32, usize) {
    let (x, y, w, h, limit) = if horizontal {
        (bb.x, bb.y, bb.w, bb.h, g.h)
    } else {
        (bb.y, bb.x, bb.h, bb.w, g.w)
    };
    let position = (y + if high { h - 1 } else { 0 }) as usize;
    let radius = (h as usize * 7 / 100).clamp(3, 14);
    let at = |along: usize, perp: usize| {
        if horizontal {
            g.pixel(along, perp)
        } else {
            g.pixel(perp, along)
        }
    };
    let mut best = (-1., position);
    for p in position.saturating_sub(radius).max(1)..=(position + radius).min(limit - 2) {
        let outside = if high {
            (p + 5).min(limit - 1)
        } else {
            p.saturating_sub(5)
        };
        let mut hits = 0;
        for i in 0..40 {
            let along = (x + w * (45 + 18 * i) / 800) as usize;
            if at(along, outside) > 215 && (p - 1..=p + 1).any(|yy| at(along, yy) < 148) {
                hits += 1;
            }
        }
        let score = hits as f32 / 40. - 0.006 * p.abs_diff(position) as f32;
        if score > best.0 {
            best = (score, p);
        }
    }
    best
}

fn insert(out: &mut Vec<Area>, a: Area, tolerance: u32) {
    if !out.iter().any(|b| {
        a.x.abs_diff(b.x) <= tolerance
            && a.y.abs_diff(b.y) <= tolerance
            && a.w.abs_diff(b.w) <= tolerance
            && a.h.abs_diff(b.h) <= tolerance
    }) {
        out.push(a);
    }
}

fn gutters(g: &Gray, a: Area, depth: usize, out: &mut Vec<Area>) {
    let mut best = None;
    if depth < 7 {
        for vertical in [true, false] {
            let (length, cross) = if vertical { (a.w, a.h) } else { (a.h, a.w) };
            let counts: Vec<_> = (0..length)
                .map(|p| {
                    (0..48)
                        .filter(|&i| {
                            let q = cross * (2 * i + 1) / 96;
                            let (x, y) = if vertical { (p, q) } else { (q, p) };
                            g.pixel((a.x + x) as usize, (a.y + y) as usize) < 170
                        })
                        .count()
                })
                .collect();
            let mut l = 0;
            while l < counts.len() {
                if counts[l] > 1 {
                    l += 1;
                    continue;
                }
                let mut r = l + 1;
                while r < counts.len() && counts[r] <= 1 {
                    r += 1;
                }
                if r - l >= 2 && l.min(counts.len() - r) >= 22 {
                    let left = counts[l.saturating_sub(3)..l]
                        .iter()
                        .max()
                        .copied()
                        .unwrap_or(0);
                    let right = counts[r..(r + 3).min(counts.len())]
                        .iter()
                        .max()
                        .copied()
                        .unwrap_or(0);
                    if left.min(right) >= 10 {
                        let score = (r - l).min(8) * left.min(right).min(36);
                        if best.is_none_or(|(s, _, _, _)| score > s) {
                            best = Some((score, vertical, l as u32, r as u32));
                        }
                    }
                }
                l = r;
            }
        }
    }
    match best {
        Some((_, true, l, r)) => {
            gutters(g, Area { w: l, ..a }, depth + 1, out);
            gutters(
                g,
                Area {
                    x: a.x + r,
                    w: a.w - r,
                    ..a
                },
                depth + 1,
                out,
            );
        }
        Some((_, false, l, r)) => {
            gutters(g, Area { h: l, ..a }, depth + 1, out);
            gutters(
                g,
                Area {
                    y: a.y + r,
                    h: a.h - r,
                    ..a
                },
                depth + 1,
                out,
            );
        }
        None => insert(out, a, 4),
    }
}

// A speech balloon crossing the gutter can join a wide top panel to one
// column underneath. Only repair the T-junction when the printed horizontal
// border actually continues through the purported column.
fn horizontal_ink(g: &Gray, x0: u32, x1: u32, y: u32) -> usize {
    let y = y as usize;
    (0..64)
        .filter(|i| {
            let x = (x0 + (x1 - x0 - 1) * (2 * i + 1) / 128) as usize;
            (y.saturating_sub(1)..=(y + 1).min(g.h - 1)).any(|yy| g.pixel(x, yy) < 155)
        })
        .count()
}

fn repair_joined_panels(g: &Gray, boxes: &mut [Area]) {
    let source = boxes.to_vec();
    let tolerance = (g.h as u32 / 80).max(3);
    for (i, a) in source.iter().copied().enumerate() {
        // Look for a horizontal panel whose side stops inside a tall panel.
        if a.w < a.h {
            continue;
        }
        for (j, b) in source.iter().copied().enumerate() {
            let bottom = a.y + a.h;
            let left = a.x.min(b.x);
            let right = (a.x + a.w).max(b.x + b.w);
            let overlap = (a.x + a.w).min(b.x + b.w).saturating_sub(a.x.max(b.x));
            if a.y.abs_diff(b.y) > tolerance
                || b.h < a.h + a.h / 2
                || b.w >= b.h
                || overlap == 0
                || overlap > a.w.min(b.w) / 2
                || horizontal_ink(g, left, right, a.y) < 55
                || horizontal_ink(g, left, right, bottom - 1) < 55
            {
                continue;
            }
            // A neighboring panel's top supplies a new row. Check for actual
            // border ink at the same height in the lower column before cutting.
            let next_top = source
                .iter()
                .map(|p| p.y)
                .filter(|&y| y >= bottom && y < b.y + b.h && y - bottom <= g.h as u32 / 10)
                .filter(|&y| horizontal_ink(g, b.x, b.x + b.w, y) >= 30)
                .min();
            if let Some(y) = next_top {
                boxes[i] = Area {
                    x: left,
                    w: right - left,
                    ..a
                };
                boxes[j] = Area {
                    y,
                    h: b.y + b.h - y,
                    ..b
                };
            }
        }
    }
}

pub fn detect(frame: &Frame) -> Vec<Area> {
    let full = Area {
        x: 0,
        y: 0,
        w: frame.width,
        h: frame.height,
    };
    let Some(g) = Gray::sample(frame, 900) else {
        return vec![full];
    };
    let mut boxes = Vec::new();
    for dark in [true, false] {
        g.components(dark, 148, |a, pts| {
            if a.w.min(a.h) < 25
                || a.w * a.h < 2200
                || pts.len() < (a.w + a.h) as usize
                || boxes.len() >= 40
            {
                return;
            }
            let [(s0, l), (s1, r), (s2, t), (s3, b)] =
                [(false, false), (false, true), (true, false), (true, true)]
                    .map(|(h, high)| border(&g, a, h, high));
            let mut scores = [s0, s1, s2, s3];
            scores.sort_by(f32::total_cmp);
            if scores[0] < 0.39
                || scores[1] < 0.71
                || scores.iter().sum::<f32>() < 3.12
                || r < l + 25
                || b < t + 25
            {
                return;
            }
            insert(
                &mut boxes,
                Area {
                    x: l as u32,
                    y: t as u32,
                    w: (r - l + 1) as u32,
                    h: (b - t + 1) as u32,
                },
                7,
            );
        });
    }
    enclosed::find(&g, &mut boxes);
    gutters(
        &g,
        Area {
            x: 0,
            y: 0,
            w: g.w as u32,
            h: g.h as u32,
        },
        0,
        &mut boxes,
    );
    repair_joined_panels(&g, &mut boxes);
    // A whitespace cut can enclose a ruled strip followed by a borderless
    // scene. Give the latter its own row instead of reusing the strip's top.
    let candidates = boxes.clone();
    for parent in &candidates {
        for strip in &candidates {
            let bottom = strip.y + strip.h;
            let end = parent.y + parent.h;
            if strip.x.abs_diff(parent.x) <= 4
                && (strip.x + strip.w).abs_diff(parent.x + parent.w) <= 4
                && strip.y.abs_diff(parent.y) <= 4
                && bottom < end
                && end - bottom >= (parent.h / 4).max(24)
                && horizontal_ink(&g, strip.x, strip.x + strip.w, bottom - 1) >= 48
            {
                insert(
                    &mut boxes,
                    Area {
                        y: bottom,
                        h: end - bottom,
                        ..*parent
                    },
                    4,
                );
            }
        }
    }
    // A center gutter distinguishes a spread from a single wide page. Sort
    // each page in horizontal bands; slanted borders need a little tolerance.
    let mut streak = 0;
    let mut spread = false;
    if g.w > g.h {
        for x in g.w * 45 / 100..g.w * 55 / 100 {
            let samples = (0..64).map(|i| g.pixel(x, (2 * i + 1) * g.h / 128));
            if samples.clone().filter(|v| *v > 233).count() >= 63
                || samples.filter(|v| *v < 20).count() >= 63
            {
                streak += 1;
            } else {
                streak = 0;
            }
            if streak >= (g.w / 90).max(4) {
                spread = true;
                break;
            }
        }
    }
    let page = |a: &Area| u8::from(spread && a.x + a.w / 2 < g.w as u32 / 2);
    boxes.sort_by_key(|a| (page(a), a.y));
    let mut start = 0;
    while start < boxes.len() {
        let first = boxes[start];
        let mut end = start + 1;
        while end < boxes.len()
            && page(&boxes[end]) == page(&first)
            && boxes[end].y - first.y <= (g.h / 32).max(5) as u32
        {
            end += 1;
        }
        boxes[start..end].sort_by_key(|a| std::cmp::Reverse(a.x));
        start = end;
    }
    boxes.into_iter().map(|a| g.original_area(a)).collect()
}

#[cfg(test)]
fn at(panels: &[Area], x: u32, y: u32) -> Option<Area> {
    panels
        .iter()
        .filter(|a| x >= a.x && y >= a.y && x - a.x < a.w && y - a.y < a.h)
        .min_by_key(|a| u64::from(a.w) * u64::from(a.h))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tall_column_starts_below_a_running_full_width_border() {
        let wide = Area {
            x: 4,
            y: 5,
            w: 150,
            h: 60,
        };
        let column = Area {
            x: 98,
            y: 72,
            w: 56,
            h: 95,
        };
        let middle = Area {
            x: 4,
            y: 72,
            w: 87,
            h: 35,
        };
        let mut g = Gray {
            w: 160,
            h: 172,
            pixels: vec![255; 160 * 172],
            original: (160, 172),
        };
        for a in [wide, column, middle] {
            for y in [a.y, a.y + a.h - 1] {
                let start = y as usize * g.w + a.x as usize;
                g.pixels[start..start + a.w as usize].fill(0);
            }
        }
        let mut joined = [
            Area { w: 110, ..wide },
            Area {
                y: wide.y,
                h: column.y + column.h - wide.y,
                ..column
            },
            middle,
        ];
        repair_joined_panels(&g, &mut joined);
        assert_eq!(joined, [wide, column, middle]);
    }

    #[test]
    fn rows_run_right_to_left_on_each_page() {
        // Four panels per page; the two-page spread has a dark central spine.
        for spread in [false, true] {
            let (w, h) = (if spread { 980 } else { 475 }, 640);
            let mut f = Frame {
                width: w,
                height: h,
                rgb: vec![252; (w * h * 3) as usize],
            };
            let mut centers = Vec::new();
            let offsets: &[u32] = if spread { &[505, 0] } else { &[0] };
            for &offset in offsets {
                for top in [15, 326] {
                    for left in [252 + offset, 16 + offset] {
                        let a = Area {
                            x: left,
                            y: top,
                            w: 208,
                            h: 284,
                        };
                        for y in a.y..a.y + a.h {
                            for x in a.x..a.x + a.w {
                                if x - a.x < 3
                                    || a.x + a.w - x <= 3
                                    || y - a.y < 3
                                    || a.y + a.h - y <= 3
                                {
                                    let i = (y * w + x) as usize * 3;
                                    f.rgb[i..i + 3].fill(0);
                                }
                            }
                        }
                        centers.push((a.x + a.w / 2, a.y + a.h / 2));
                    }
                }
            }
            if spread {
                for row in f.rgb.chunks_exact_mut(w as usize * 3) {
                    row[475 * 3..505 * 3].fill(0);
                }
            }
            let found = detect(&f);
            let order: Vec<_> = centers
                .iter()
                .map(|&(x, y)| {
                    let panel = at(&found, x, y).unwrap();
                    found.iter().position(|p| *p == panel).unwrap()
                })
                .collect();
            assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        }
    }

    #[test]
    fn separated_frames_receive_distinct_right_to_left_reading_positions() {
        let mut f = Frame {
            width: 640,
            height: 380,
            rgb: vec![253; 640 * 380 * 3],
        };
        for x in 20..620 {
            for y in 24..350 {
                let local = if x < 300 {
                    x - 20
                } else if x >= 340 {
                    x - 340
                } else {
                    continue;
                };
                if local < 3 || local >= 277 || y < 27 || y >= 347 {
                    f.rgb[(y * 640 + x) * 3..(y * 640 + x) * 3 + 3].fill(21);
                }
            }
        }
        let panels = detect(&f);
        let left = at(&panels, 150, 120).unwrap();
        let right = at(&panels, 460, 120).unwrap();
        assert_ne!(left, right);
        assert!(panels.iter().position(|a| *a == right) < panels.iter().position(|a| *a == left));
        assert_eq!(at(&panels, 500, 230), Some(right));
    }
}
