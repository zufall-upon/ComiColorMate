//! The colour picture a browser page shows, such as one enlarged over a dimmed page.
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

/// A line where the page changes across its whole length: `hits` counts the changed
/// samples before each one, `at` is the first pixel after the change.
struct Edge {
    at: u32,
    hits: Vec<u16>,
}

/// Samples along each line.
const SAMPLES: u32 = 192;
/// Pixels compared on either side of a line, so a thin rule on one background is none.
const REACH: u32 = 4;

fn sample(i: u32, length: u32) -> u32 {
    (2 * i + 1) * length / (2 * SAMPLES)
}

/// The long straight edges of the page, `upright` or level ones.
fn edges(f: &Frame, upright: bool) -> Vec<Edge> {
    let (length, along) = if upright { (f.width, f.height) } else { (f.height, f.width) };
    let at = |i: u32, s: u32| {
        let s = sample(s, along);
        if upright { pixel(f, i, s) } else { pixel(f, s, i) }
    };
    let mut changed = vec![[false; SAMPLES as usize]; length as usize];
    let mut count = vec![0u32; length as usize];
    let mut sharp = vec![0u32; length as usize];
    for s in 0..SAMPLES {
        for i in REACH..length - REACH {
            if !near(at(i - REACH, s), at(i + REACH - 1, s), 23) {
                changed[i as usize][s as usize] = true;
                count[i as usize] += 1;
                sharp[i as usize] += u32::from(!near(at(i - 1, s), at(i, s), 11));
            }
        }
    }
    let mut found: Vec<(usize, Edge)> = Vec::new();
    // A line shows up over a few pixels: where it is sharpest is where it is.
    let score = |k: usize| (sharp[k], count[k]);
    for best in 0..length as usize {
        let near_by = best.saturating_sub(REACH as usize)..(best + REACH as usize + 1).min(length as usize);
        if count[best] < SAMPLES / 5 || near_by.into_iter().any(|k| score(k) > score(best) || k < best && score(k) == score(best)) {
            continue;
        }
        // The longest stretch without a real gap.
        let (mut run, mut longest, mut gap) = (0, 0, 0);
        let mut hits = vec![0u16; SAMPLES as usize + 1];
        for (s, &hit) in changed[best].iter().enumerate() {
            hits[s + 1] = hits[s] + u16::from(hit);
            if hit {
                run += gap + 1;
                gap = 0;
                longest = longest.max(run);
            } else {
                gap += 1;
                if gap > 4 {
                    (run, gap) = (0, 0);
                }
            }
        }
        if longest >= SAMPLES as usize / 5 {
            found.push((longest, Edge { at: best as u32, hits }));
        }
    }
    found.sort_by_key(|(longest, _)| std::cmp::Reverse(*longest));
    found.truncate(32);
    let mut found: Vec<_> = found.into_iter().map(|(_, e)| e).collect();
    found.sort_by_key(|e| e.at);
    found
}

/// Whether the edge is there all the way from `from` to `to`, both ends included.
fn cut(edge: &Edge, from: u32, to: u32, along: u32) -> bool {
    let index = |p: u32| ((p * SAMPLES).div_ceil(along) as usize).min(SAMPLES as usize);
    let (a, b) = (index(from + along / SAMPLES / 2), index(to.saturating_sub(along / SAMPLES / 2)));
    if b < a + 8 {
        return false;
    }
    let part = |a: usize, b: usize, percent: usize| usize::from(edge.hits[b] - edge.hits[a]) * 100 >= (b - a) * percent;
    let end = ((b - a) / 16).max(3);
    part(a, b, 85) && part(a, a + end, 60) && part(b - end, b, 60)
}

/// A flat strip from one side of the page to the other, such as an image viewer's margin.
/// A narrow one may be the paper's own.
fn flat(f: &Frame, a: Area) -> bool {
    if a.w * 32 < f.width || a.h * 32 < f.height {
        return false;
    }
    let bg = swatch(f, a, 8, 8, 16);
    (0..256).filter(|i| near(swatch(f, a, i % 16, i / 16, 16), bg, 10)).count() >= 244
}

/// The picture a browser page shows in the first place: a large rectangle cut straight on
/// all four sides, or one that fills the page between two flat margins, with colours that
/// are no text or form. None if there is no such picture for certain.
pub fn locate(f: &Frame) -> Option<Area> {
    cuts(f).iter().take(16).find(|c| pictured(f, c.area, c.open)).map(|c| c.area).filter(|&a| apart(f, a))
}

/// A large rectangle of the page with straight edges; `open` if two of them are the page's.
struct Cut {
    area: Area,
    open: bool,
}

/// All of them, the largest first.
fn cuts(f: &Frame) -> Vec<Cut> {
    if f.width < 144 || f.height < 144 {
        return Vec::new();
    }
    let (uprights, levels) = (edges(f, true), edges(f, false));
    let mut found = Vec::new();
    let large = |w: u32, h: u32| {
        w >= 144 && h >= 144 && w <= 4 * h && h <= 4 * w
            && u64::from(w) * u64::from(h) * 5 >= u64::from(f.width) * u64::from(f.height)
    };
    for (i, l) in uprights.iter().enumerate() {
        for r in &uprights[i + 1..] {
            let w = r.at - l.at;
            if !large(w, f.height.min(4 * w)) {
                continue;
            }
            for (j, t) in levels.iter().enumerate() {
                if !cut(t, l.at, r.at, f.width) {
                    continue;
                }
                for b in &levels[j + 1..] {
                    let h = b.at - t.at;
                    if large(w, h) && cut(b, l.at, r.at, f.width)
                        && cut(l, t.at, b.at, f.height) && cut(r, t.at, b.at, f.height)
                    {
                        found.push(Cut { area: Area { x: l.at, y: t.at, w, h }, open: false });
                    }
                }
            }
            if large(w, f.height) && cut(l, 0, f.height, f.height) && cut(r, 0, f.height, f.height)
                && flat(f, Area { x: 0, y: 0, w: l.at, h: f.height })
                && flat(f, Area { x: r.at, y: 0, w: f.width - r.at, h: f.height })
            {
                found.push(Cut { area: Area { x: l.at, y: 0, w, h: f.height }, open: true });
            }
        }
    }
    for (j, t) in levels.iter().enumerate() {
        for b in &levels[j + 1..] {
            let h = b.at - t.at;
            if large(f.width, h) && cut(t, 0, f.width, f.width) && cut(b, 0, f.width, f.width)
                && flat(f, Area { x: 0, y: 0, w: f.width, h: t.at })
                && flat(f, Area { x: 0, y: b.at, w: f.width, h: f.height - b.at })
            {
                found.push(Cut { area: Area { x: 0, y: t.at, w: f.width, h }, open: true });
            }
        }
    }
    found.sort_by_key(|c| std::cmp::Reverse(u64::from(c.area.w) * u64::from(c.area.h)));
    found
}

/// The commonest colour of some points.
fn ground(points: &[[u8; 3]]) -> Option<[u8; 3]> {
    let mut tones = std::collections::HashMap::new();
    for p in points {
        *tones.entry(p.map(|v| v >> 4)).or_insert(0u32) += 1;
    }
    let (&tone, _) = tones.iter().max_by_key(|&(tone, n)| (*n, *tone))?;
    let common: Vec<_> = points.iter().filter(|p| p.map(|v| v >> 4) == tone).collect();
    Some([0, 1, 2].map(|c| (common.iter().map(|p| u32::from(p[c])).sum::<u32>() / common.len() as u32) as u8))
}

fn colorful(p: [u8; 3], bg: [u8; 3]) -> bool {
    !near(p, bg, 32) && p.iter().max().unwrap() - p.iter().min().unwrap() >= 22
}

/// Whether the rest of the page is no picture as well, as around one panel of a colour page.
fn apart(f: &Frame, a: Area) -> bool {
    const N: u32 = 48;
    let rest: Vec<_> = (0..N * N)
        .map(|i| ((2 * (i % N) + 1) * f.width / (2 * N), (2 * (i / N) + 1) * f.height / (2 * N)))
        .filter(|&(x, y)| !(a.x..a.x + a.w).contains(&x) || !(a.y..a.y + a.h).contains(&y))
        .map(|(x, y)| pixel(f, x, y))
        .collect();
    ground(&rest).is_none_or(|bg| rest.iter().filter(|p| colorful(**p, bg)).count() * 4 < rest.len())
}

/// Whether an area holds a colour picture. Text, forms and cards are mostly one flat
/// colour with small things on it; a picture may have such a mat around one large subject.
fn pictured(f: &Frame, area: Area, open: bool) -> bool {
    const N: u32 = 48;
    let points: Vec<_> = (0..N * N).map(|i| swatch(f, area, i % N, i / N, N)).collect();
    let Some(bg) = ground(&points) else {
        return false;
    };
    let (mut colored, mut bins) = (0, 0u64);
    for p in points.iter().filter(|p| colorful(**p, bg)) {
        colored += 1;
        bins |= 1 << ((p[0] >> 6) * 16 + (p[1] >> 6) * 4 + (p[2] >> 6));
    }
    if colored * 100 < 6 * N * N || bins.count_ones() < 4 {
        return false;
    }
    let mat = points.iter().filter(|p| near(**p, bg, 16)).count() as u32;
    if mat * 100 < 55 * N * N {
        return true;
    }
    let mut mask: Vec<_> = points.iter().map(|p| !near(*p, bg, 35)).collect();
    let (largest, second) = blobs(&mut mask, N as usize);
    !open && largest.len() * 10 >= points.len() && second * 4 <= largest.len()
}

/// The largest connected part of a square mask, and the size of the next one.
fn blobs(mask: &mut [bool], n: usize) -> (Vec<usize>, usize) {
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
            let x = id % n;
            let y = id / n;
            for next in [
                (x > 0).then(|| id - 1),
                (x + 1 < n).then_some(id + 1),
                (y > 0).then(|| id - n),
                (y + 1 < n).then_some(id + n),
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
    (largest, second)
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
    let (largest, second) = blobs(&mut mask, N);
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

/// Whether a saved reply is a motion made by `idle_scene`: a hard outline that turns
/// about its middle, without a face. A detected person turns about the waist.
pub fn is_idle(reply: &str) -> bool {
    let v: Vec<_> = reply.split_ascii_whitespace().collect();
    let half = |s: &str| s.parse::<u32>().map(|n| (n / 2).to_string()).unwrap_or_default();
    v.len() == 20 && v[0] == "SCENE" && v[5..10] == ["|", "P", "calm", "0", "0"] && v[10..12] == v[3..5]
        && v[15].as_bytes().chunks(2).all(|c| c == b"00" || c == b"ff")
        && v[16] == half(v[10]) && v[17] == half(v[11]) && v[18..] == ["100", "0"]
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

    /// A dark page with rows of text and small pictures, darker still where it is covered.
    fn board(w: u32, h: u32, dim: u8) -> Frame {
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let p = if y % 90 < 40 && (20..60).contains(&x) {
                    [200, 60 + (y % 90) as u8, 40]
                } else if y % 18 < 9 && x % 11 < 5 && (80..w - 60).contains(&x) {
                    [220; 3]
                } else {
                    [40, 36, 8]
                };
                rgb.extend(p.map(|v: u8| v / dim));
            }
        }
        Frame { width: w, height: h, rgb }
    }
    fn fill(f: &mut Frame, a: Area, color: impl Fn(u32, u32) -> [u8; 3]) {
        for y in 0..a.h {
            for x in 0..a.w {
                let i = 3 * ((a.y + y) * f.width + a.x + x) as usize;
                f.rgb[i..i + 3].copy_from_slice(&color(x, y));
            }
        }
    }
    /// Two colours side by side, a white box in each and a round subject over both.
    fn drawing(a: Area) -> impl Fn(u32, u32) -> [u8; 3] {
        move |x, y| {
            let (dx, dy) = (x as i32 - a.w as i32 / 2, y as i32 - a.h as i32 / 2);
            if dx * dx + dy * dy < (a.w.min(a.h) as i32 / 3).pow(2) {
                [60 + (x % 120) as u8, 90, 40 + (y % 160) as u8]
            } else if (a.h / 6..a.h * 5 / 6).contains(&y) && (a.w / 12..a.w * 11 / 12).contains(&x) {
                [252; 3]
            } else if x < a.w / 2 {
                [84, 184, 176]
            } else {
                [240, 146, 112]
            }
        }
    }
    /// Labels, dark input boxes and a small button between two rules.
    fn form(f: &mut Frame, a: Area) {
        fill(f, a, |_, _| [36, 35, 2]);
        for y in [a.y, a.y + a.h - 1] {
            fill(f, Area { y, h: 1, ..a }, |_, _| [150; 3]);
        }
        let (x, step) = (a.x + a.w / 4, a.h / 6);
        for i in 0..5 {
            let y = a.y + 12 + i * step;
            let h = step - 4;
            fill(f, Area { x, y, w: a.w / 9, h }, |x, y| if x % 9 < 4 && y % 12 < 6 { [250; 3] } else { [[122, 38, 6], [200, 60, 40], [60, 90, 230], [30, 160, 90]][i as usize % 4] });
            fill(f, Area { x: x + a.w / 9 + 4, y, w: a.w / 3, h }, |_, _| [8, 13, 14]);
        }
        fill(f, Area { x: x + a.w / 2, y: a.y + 12, w: 60, h: 14 }, |x, _| [30, 90 + x as u8, 230]);
    }

    #[test]
    fn finds_the_enlarged_picture_over_a_dimmed_page() {
        let mut f = board(520, 1000, 8);
        assert_eq!(locate(&f), None);
        let area = Area { x: 46, y: 210, w: 424, h: 590 };
        fill(&mut f, area, drawing(area));
        assert_eq!(locate(&f), Some(area));
        // No single subject to set in motion on its own.
        assert!(idle_scene(&area.extract(&f)).is_none());
    }

    #[test]
    fn finds_a_picture_as_tall_as_the_page() {
        let mut f = Frame { width: 900, height: 600, rgb: [14, 14, 16].repeat(900 * 600) };
        let area = Area { x: 250, y: 0, w: 400, h: 600 };
        fill(&mut f, area, |x, y| {
            let subject = (x as i32 - 200).pow(2) + (y as i32 - 300).pow(2) < 150 * 150;
            if subject { [60 + (x % 120) as u8, 90, 40 + (y % 160) as u8] } else if x < 200 { [84, 184, 176] } else { [240, 146, 112] }
        });
        assert_eq!(locate(&f), Some(area));
        // Something beside it: this may be the column of an ordinary page.
        fill(&mut f, Area { x: 40, y: 60, w: 150, h: 300 }, |x, y| if (x / 5 + y / 9) % 2 == 0 { [220; 3] } else { [14; 3] });
        assert_eq!(locate(&f), None);
    }

    #[test]
    fn does_not_take_one_panel_for_a_whole_colour_page() {
        let mut f = Frame { width: 600, height: 900, rgb: vec![252; 600 * 900 * 3] };
        for (x, y, w, h) in [(8, 8, 280, 420), (300, 8, 292, 420), (8, 440, 584, 452)] {
            let area = Area { x, y, w, h };
            fill(&mut f, area, drawing(area));
        }
        // The panels together at least.
        assert!(locate(&f).is_none_or(|a| a.w > 550 && a.h > 850));
    }

    #[test]
    fn leaves_out_forms_text_and_whole_pages() {
        for dim in [1, 8] {
            let mut f = board(520, 1000, dim);
            assert_eq!(locate(&f), None, "page {dim}");
            form(&mut f, Area { x: 0, y: 780, w: 520, h: 200 });
            assert_eq!(locate(&f), None, "form {dim}");
            // A card of text with a few colours, cut as straight as a picture.
            fill(&mut f, Area { x: 30, y: 100, w: 460, h: 600 }, |x, y| {
                if y % 24 < 10 && x % 13 < 6 { [30, 30, 40] } else if y > 540 && x < 90 { [220, (x * 2) as u8, 60] } else { [250, 250, 246] }
            });
            assert_eq!(locate(&f), None, "card {dim}");
        }
    }

    #[test]
    fn tells_its_own_motion_from_a_detected_one() {
        let mut f = Frame { width: 240, height: 240, rgb: vec![4; 240 * 240 * 3] };
        fill(&mut f, Area { x: 50, y: 60, w: 130, h: 120 }, |x, y| [90 + x as u8, y as u8, 200]);
        let idle = idle_scene(&f).unwrap();
        assert!(is_idle(&idle));
        assert!(!is_idle(&format!("{idle} | F 10 10 40 40")));
        assert!(!is_idle("SCENE 0 0 64 64 | P calm 0 0 64 64 2 1 ffff ff80 32 32 100 0"));
        assert!(!is_idle("SCENE 0 0 64 64 | P calm 0 0 64 64 2 1 ffff ffff 30 58 100 0"));
        assert!(!is_idle("NONE"));
    }
}
