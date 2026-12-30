//! Pre- and post-processing for RT-DETRv4-X Manga109-s (Apache-2.0), shared
//! by every platform. Only `session.run` differs: DirectML or CPU on Windows,
//! CPU (XNNPACK) or NNAPI on Android. Mirrors inference.py PeopleDetector.
use crate::frame::Luma;
use crate::img::{Filter, Plane};
use crate::Detections;

/// Pages this many times taller than wide are read beside themselves (`doubled`).
const TALL: std::ops::RangeInclusive<f32> = 1.1..=2.3;

/// A page taller than wide twice, side by side, and where the second one starts.
/// The model knows open books: a page alone, stretched to its square or on a white
/// one, scores its people lower (three bodies 0.38, 0.36, 0.32; beside itself 0.60,
/// 0.56, 0.53; beside its real neighbour 0.67, 0.63, 0.46). Its own copy keeps the
/// neighbour out of the result. Wide pages and long strips stay stretched (None).
pub fn doubled(page: &Luma) -> Option<(Luma, usize)> {
    let (w, h) = (page.w, page.h);
    if w == 0 || !TALL.contains(&(h as f32 / w as f32)) {
        return None;
    }
    let px = page.px.chunks_exact(w).flat_map(|row| [row, row]).flatten().copied().collect();
    Some((Luma { w: 2 * w, h, px }, w))
}

/// What was found on both pages of `doubled`, back on the one page `width` wide. The
/// same thing seen on both keeps the surer reading: the two often differ by 0.05 to 0.1.
pub fn single(mut d: Detections, width: usize) -> Detections {
    struct Seen { score: f32, area: [f32; 4], second: bool, cut: bool, twice: bool }
    let w = width as f32;
    for list in [&mut d.faces, &mut d.bodies, &mut d.frames, &mut d.text] {
        list.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut kept: Vec<Seen> = Vec::new();
        for (score, b) in list.drain(..) {
            let second = b[0] + b[2] >= 2. * w;
            let left = if second { w } else { 0. };
            // Reaches well over the seam: only its part on this page is known.
            let cut = if second { b[0] < 0.9 * w } else { b[2] > 1.1 * w };
            let area = [(b[0] - left).max(0.), b[1], (b[2] - left).min(w), b[3]];
            let same = kept.iter_mut().find(|k| (cut || k.cut || (k.second != second && !k.twice)) && overlap(&k.area, &area) > 0.5);
            match same {
                Some(k) => {
                    if k.cut && !cut {
                        // Seen whole after all; its match on the other copy may still come.
                        (k.area, k.cut, k.second) = (area, false, second);
                    } else if !cut {
                        k.twice = true;
                    }
                }
                None => kept.push(Seen { score, area, second, cut, twice: false }),
            }
        }
        list.extend(kept.into_iter().map(|k| (k.score, k.area)));
    }
    d
}

/// The 640 px model draws its boxes too small, by about the same share everywhere:
/// left, top, right and bottom to add, in parts of the box, against the 1280 px model on
/// 18 test pictures (frames then overlap its frames by 0.95 instead of 0.85, bodies by
/// 0.91 instead of 0.82).
pub fn grown(d: &mut Detections, page: &Luma) {
    let (pw, ph) = (page.w as f32, page.h as f32);
    for (list, by) in [
        (&mut d.faces, [0.02, 0.03, 0.02, 0.03]),
        (&mut d.bodies, [0.04, 0.05, 0.03, 0.04]),
        (&mut d.frames, [0.035, 0.05, 0.025, 0.045]),
    ] {
        for (_, b) in list.iter_mut() {
            let (w, h) = (b[2] - b[0], b[3] - b[1]);
            *b = [(b[0] - by[0] * w).max(0.), (b[1] - by[1] * h).max(0.), (b[2] + by[2] * w).min(pw), (b[3] + by[3] * h).min(ph)];
        }
    }
}

/// Whether the 640 px model may have missed someone: a person it is not sure of, a face
/// without a body, or nobody at all. On the test pictures every page with a miss was one.
pub fn doubtful(d: &Detections) -> bool {
    const FACE: std::ops::Range<f32> = 0.2..0.45;
    const BODY: std::ops::Range<f32> = 0.2..0.6;
    let bare = |f: &[f32; 4]| {
        let (x, y) = ((f[0] + f[2]) / 2., (f[1] + f[3]) / 2.);
        !d.bodies.iter().any(|(s, b)| *s >= BODY.end && b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3])
    };
    d.faces.iter().any(|(s, f)| FACE.contains(s) || (*s >= FACE.end && bare(f)))
        || d.bodies.iter().any(|(s, _)| BODY.contains(s))
        || !d.bodies.iter().any(|(s, _)| *s >= BODY.end)
}

/// The people of `more` (the 1280 px model) put into `first`: its box and the higher score
/// for someone in both, and those `first` missed. The frames stay, and so do the panels.
pub fn filled(first: &mut Detections, more: Detections) {
    for (list, more) in [(&mut first.faces, more.faces), (&mut first.bodies, more.bodies)] {
        let old = std::mem::take(list);
        let mut left: Vec<_> = old.into_iter().map(Some).collect();
        for (score, b) in more {
            let same = left.iter_mut().filter(|o| o.as_ref().is_some_and(|(_, a)| overlap(a, &b) > 0.5))
                .max_by(|p, q| p.as_ref().unwrap().0.total_cmp(&q.as_ref().unwrap().0));
            let was = same.and_then(Option::take).map_or(0., |(s, _)| s);
            list.push((score.max(was), b));
        }
        list.extend(left.into_iter().flatten());
        list.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
}

/// People between these scores are looked at once more (`halves`).
const UNSURE: std::ops::Range<f32> = 0.2..0.45;

/// Someone was found, but not surely.
pub fn unsure(d: &Detections) -> bool {
    d.faces.iter().chain(&d.bodies).any(|(s, _)| UNSURE.contains(s))
}

/// The upper and the lower part of a tall page side by side (they share a tenth), and
/// where the lower one starts. People are taller here, as wide as in `doubled`: three
/// bodies 0.38, 0.35, 0.43 there got 0.49, 0.55, 0.56.
pub fn halves(page: &Luma) -> (Luma, usize) {
    let (w, part) = (page.w, (page.h * 11).div_ceil(20));
    let below = page.h - part;
    let row = |y: usize| &page.px[y * w..][..w];
    let px = (0..part).flat_map(|y| [row(y), row(y + below)]).flatten().copied().collect();
    (Luma { w: 2 * w, h: part, px }, below)
}

/// Raises the scores of what `first` has by what `halves` showed there. Nothing is
/// added: people cut in two by the parts would come as people of their own.
pub fn surer(first: &mut Detections, parts: &Detections, width: usize, below: usize) {
    let (w, down) = (width as f32, below as f32);
    for (list, more) in [(&mut first.faces, &parts.faces), (&mut first.bodies, &parts.bodies)] {
        let mut raised: Vec<f32> = list.iter().map(|(s, _)| *s).collect();
        for (score, b) in more {
            let (left, top) = if b[0] + b[2] >= 2. * w { (w, down) } else { (0., 0.) };
            let area = [(b[0] - left).max(0.), b[1] + top, (b[2] - left).min(w), b[3] + top];
            // The surest one there (the list is sorted): raising a weaker box of the same
            // person would make two of them.
            if let Some(i) = list.iter().position(|e| overlap(&e.1, &area) > 0.5) {
                if list[i].0 >= UNSURE.start {
                    raised[i] = raised[i].max(*score);
                }
            }
        }
        for (e, score) in list.iter_mut().zip(raised) {
            e.0 = score;
        }
        list.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
}

/// Intersection over union.
fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let area = |r: &[f32; 4]| (r[2] - r[0]).max(0.) * (r[3] - r[1]).max(0.);
    let both = area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    both / (area(a) + area(b) - both).max(1e-6)
}

/// NCHW float input (1, 3, size, size): luminance in all three channels,
/// stretched to a square like the GPU pack, scaled to 0..1.
pub fn input(page: &Luma, size: usize) -> Vec<f32> {
    // Averages what it shrinks (PIL's bilinear), as the model was trained: picking
    // pixels instead broke thin lines and cost people their scores.
    let full = Plane { w: page.w, h: page.h, v: page.px.iter().map(|&v| f32::from(v)).collect() };
    let small = full.resize(size, size, Filter::Bilinear, None, true);
    let plane: Vec<f32> = small.v.iter().map(|v| v / 255.).collect();
    let mut out = Vec::with_capacity(3 * size * size);
    for _ in 0..3 {
        out.extend_from_slice(&plane);
    }
    out
}

/// The second input, orig_target_sizes: [[width, height]] as int64.
pub fn target_size(page: &Luma) -> [i64; 2] {
    [page.w as i64, page.h as i64]
}

/// labels (N), boxes (N×4, xyxy in page pixels), scores (N).
pub fn decode(labels: &[i64], boxes: &[f32], scores: &[f32], threshold: f32) -> Detections {
    let mut d = Detections::default();
    for (i, (&label, &score)) in labels.iter().zip(scores).enumerate() {
        let b = [boxes[4 * i], boxes[4 * i + 1], boxes[4 * i + 2], boxes[4 * i + 3]];
        if score < threshold || !b.iter().all(|v| v.is_finite()) {
            continue;
        }
        match label {
            0 => d.bodies.push((score, b)),
            1 => d.text.push((score, b)),
            2 => d.frames.push((score, b)),
            3 => d.faces.push((score, b)),
            _ => {}
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsure_people_take_the_score_of_the_halves() {
        let page = Luma { w: 1, h: 20, px: (0..20).collect() };
        let (pair, below) = halves(&page);
        assert_eq!((pair.w, pair.h, below), (2, 11, 9));
        assert_eq!((&pair.px[..2], &pair.px[20..]), (&[0, 9][..], &[10, 19][..]));
        let mut found = Detections { faces: vec![(0.5, [1., 1., 3., 3.])], bodies: vec![(0.4, [0., 0., 8., 6.]), (0.3, [0., 12., 8., 20.])], ..Default::default() };
        assert!(unsure(&found));
        let parts = Detections { faces: vec![(0.2, [1., 1., 3., 3.])], bodies: vec![(0.6, [10., 3., 18., 11.]), (0.9, [0., 8., 3., 11.])], ..Default::default() };
        surer(&mut found, &parts, 10, 9);
        assert_eq!(found.faces, [(0.5, [1., 1., 3., 3.])], "never lower");
        assert_eq!(found.bodies, [(0.6, [0., 12., 8., 20.]), (0.4, [0., 0., 8., 6.])], "the lower one is surer, and nothing new");
        let mut found = Detections { bodies: vec![(0.42, [0., 12., 8., 20.]), (0.25, [0., 13., 8., 20.]), (0.15, [0., 0., 8., 6.])], ..Default::default() };
        let parts = Detections { bodies: vec![(0.6, [10., 4., 18., 11.]), (0.9, [0., 0., 8., 6.])], ..Default::default() };
        surer(&mut found, &parts, 10, 9);
        assert_eq!(found.bodies.iter().map(|b| b.0).collect::<Vec<_>>(), [0.6, 0.25, 0.15], "one person stays one, and hardly anything stays hardly anything");
        found.bodies.clear();
        assert!(!unsure(&found));
    }

    #[test]
    fn a_tall_page_is_read_beside_itself_and_its_boxes_come_back() {
        let page = Luma { w: 2, h: 3, px: vec![1, 2, 3, 4, 5, 6] };
        let (pair, left) = doubled(&page).unwrap();
        assert_eq!((pair.w, pair.h, left), (4, 3, 2));
        assert_eq!(pair.px, [1, 2, 1, 2, 3, 4, 3, 4, 5, 6, 5, 6]);
        let found = Detections {
            faces: vec![(0.3, [12., 1., 14., 3.]), (0.4, [2., 1., 4., 3.]), (0.2, [5., 5., 7., 7.])],
            bodies: vec![(0.8, [10., 0., 16., 6.]), (0.7, [10., 0., 15., 6.]), (0.6, [0., 0., 6., 6.])],
            frames: vec![(0.9, [0., 0., 20., 20.]), (0.2, [10., 1., 20., 20.])],
            text: vec![(0.6, [0., 0., 19.9, 5.])],
        };
        let back = single(found, 10);
        assert_eq!(back.faces, [(0.4, [2., 1., 4., 3.]), (0.2, [5., 5., 7., 7.])], "the surer of both copies, and what one alone shows");
        assert_eq!(back.bodies, [(0.8, [0., 0., 6., 6.]), (0.7, [0., 0., 5., 6.])], "two people close together stay two");
        assert_eq!(back.frames, [(0.9, [0., 1., 10., 20.])], "both copies in one, and this one alone: one frame, uncut");
        assert_eq!(back.text, [(0.6, [0., 0., 10., 5.])], "over both copies only");
        let bodies = vec![(0.7, [8., 0., 16., 6.]), (0.6, [0., 0., 6., 6.]), (0.5, [10., 0., 16., 6.])];
        assert_eq!(single(Detections { bodies, ..Default::default() }, 10).bodies, [(0.7, [0., 0., 6., 6.])], "cut at the seam, then whole on both: one person");
        assert!(doubled(&Luma { w: 6, h: 4, px: vec![0; 24] }).is_none(), "a wide picture");
        assert!(doubled(&Luma { w: 2, h: 12, px: vec![0; 24] }).is_none(), "a long strip");
    }

    #[test]
    fn small_boxes_grow_within_the_page() {
        let page = Luma { w: 200, h: 100, px: vec![0; 20_000] };
        let mut d = Detections { bodies: vec![(0.9, [50., 20., 150., 60.])], frames: vec![(0.9, [2., 2., 198., 98.])], ..Default::default() };
        grown(&mut d, &page);
        assert_eq!(d.bodies[0].1.map(f32::round), [46., 18., 153., 62.]);
        assert_eq!(d.frames[0].1, [0., 0., 200., 100.]);
    }

    #[test]
    fn a_page_with_a_possible_miss_is_doubtful() {
        let body = |s| vec![(s, [0., 0., 100., 200.])];
        let face = |s| vec![(s, [30., 10., 60., 50.])];
        let page = |faces, bodies| Detections { faces, bodies, ..Default::default() };
        assert!(!doubtful(&page(face(0.8), body(0.8))));
        assert!(!doubtful(&page(Vec::new(), body(0.8))), "someone from behind");
        assert!(doubtful(&page(face(0.8), body(0.5))), "an unsure body");
        assert!(doubtful(&page(face(0.3), body(0.8))), "an unsure face");
        assert!(doubtful(&page(face(0.8), vec![(0.9, [300., 0., 400., 200.])])), "a face without its body");
        assert!(doubtful(&page(Vec::new(), Vec::new())), "nobody");
        assert!(!doubtful(&page(face(0.8), vec![(0.8, [0., 0., 100., 200.]), (0.15, [5., 0., 90., 90.])])), "hardly anything is nothing");
    }

    #[test]
    fn the_second_look_adds_who_was_missed_and_keeps_the_frames() {
        let mut first = Detections { bodies: vec![(0.5, [10., 10., 100., 200.]), (0.7, [300., 0., 400., 200.])], frames: vec![(0.9, [0., 0., 500., 300.])], ..Default::default() };
        let more = Detections { bodies: vec![(0.9, [5., 5., 105., 205.]), (0.6, [150., 0., 250., 200.])], frames: vec![(0.9, [0., 0., 250., 300.])], ..Default::default() };
        filled(&mut first, more);
        assert_eq!(first.bodies, [(0.9, [5., 5., 105., 205.]), (0.7, [300., 0., 400., 200.]), (0.6, [150., 0., 250., 200.])]);
        assert_eq!(first.frames, [(0.9, [0., 0., 500., 300.])]);
    }
}
