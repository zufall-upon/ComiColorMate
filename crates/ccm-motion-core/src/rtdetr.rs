//! Pre- and post-processing for RT-DETRv4-X Manga109-s (Apache-2.0), shared
//! by every platform. Only `session.run` differs: DirectML or CPU on Windows,
//! CPU (XNNPACK) or NNAPI on Android. Mirrors inference.py PeopleDetector.
use crate::frame::Luma;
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

/// What was found on the second page of `doubled`, back on the page.
pub fn single(mut d: Detections, width: usize) -> Detections {
    let w = width as f32;
    for list in [&mut d.faces, &mut d.bodies, &mut d.frames, &mut d.text] {
        // On this copy, or over nearly all of both.
        list.retain(|(_, b)| b[0] + b[2] >= 2. * w || (b[0] < 0.1 * w && b[2] > 1.9 * w));
        // Something seen across both copies is often there once more, on this one.
        let across: Vec<bool> = list.iter().map(|(_, b)| b[0] < 0.9 * w).collect();
        for (_, b) in list.iter_mut() {
            b[0] = (b[0] - w).max(0.);
            b[2] = (b[2] - w).min(w);
        }
        // The one that stays takes the higher score.
        let mut gone = vec![false; list.len()];
        for i in (0..list.len()).filter(|&i| across[i]) {
            let (score, b) = list[i];
            if let Some(j) = (0..list.len()).find(|&j| !across[j] && overlap(&b, &list[j].1) > 0.5) {
                list[j].0 = list[j].0.max(score);
                gone[i] = true;
            }
        }
        let mut gone = gone.into_iter();
        list.retain(|_| !gone.next().unwrap_or(false));
    }
    d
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
    let small = page.resize(size, size);
    let plane: Vec<f32> = small.px.iter().map(|&v| v as f32 / 255.).collect();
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
    fn a_tall_page_is_read_beside_itself_and_its_boxes_come_back() {
        let page = Luma { w: 2, h: 3, px: vec![1, 2, 3, 4, 5, 6] };
        let (pair, left) = doubled(&page).unwrap();
        assert_eq!((pair.w, pair.h, left), (4, 3, 2));
        assert_eq!(pair.px, [1, 2, 1, 2, 3, 4, 3, 4, 5, 6, 5, 6]);
        let found = Detections {
            faces: vec![(0.9, [2., 1., 4., 3.]), (0.9, [12., 1., 14., 3.])],
            bodies: vec![(0.8, [9.5, 0., 16., 6.]), (0.7, [4., 0., 20., 9.])],
            frames: vec![(0.9, [0., 0., 20., 20.]), (0.2, [10., 0., 20., 20.])],
            text: vec![(0.6, [0., 0., 19.9, 5.]), (0.6, [3., 0., 14., 5.])],
            ..Default::default()
        };
        let back = single(found, 10);
        assert_eq!(back.faces, [(0.9, [2., 1., 4., 3.])], "once, from the second copy");
        assert_eq!(back.bodies, [(0.8, [0., 0., 6., 6.]), (0.7, [0., 0., 10., 9.])], "kept, cut at the page's edge");
        assert_eq!(back.frames, [(0.9, [0., 0., 10., 20.])], "both copies in one, and this one alone: the surer score");
        assert_eq!(back.text, [(0.6, [0., 0., 9.9, 5.])], "over both copies only; the other is on the first");
        assert!(doubled(&Luma { w: 6, h: 4, px: vec![0; 24] }).is_none(), "a wide picture");
        assert!(doubled(&Luma { w: 2, h: 12, px: vec![0; 24] }).is_none(), "a long strip");
    }
}
