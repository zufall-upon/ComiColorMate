//! Pre- and post-processing for RT-DETRv4-X Manga109-s (Apache-2.0), shared
//! by every platform. Only `session.run` differs: DirectML or CPU on Windows,
//! CPU (XNNPACK) or NNAPI on Android. Mirrors inference.py PeopleDetector.
use crate::frame::Luma;
use crate::Detections;

/// Pages up to this many times taller than wide are framed on a square (`framed`).
const TALLEST: f32 = 1.6;

/// A page taller than wide on a white square, and how far it sits from its left edge.
/// Stretched to the model's square instead, a page alone looked wider than it is and
/// its people scored lower (a body 0.44, on the square 0.58; the same page beside
/// another 0.89). Wide pages and long strips stay stretched (None), which scored better
/// or keeps their people large enough.
pub fn framed(page: &Luma) -> Option<(Luma, usize)> {
    let (w, h) = (page.w, page.h);
    if w == 0 || w >= h || h as f32 > w as f32 * TALLEST {
        return None;
    }
    let left = (h - w) / 2;
    let mut px = vec![255; h * h];
    for (to, from) in px.chunks_exact_mut(h).zip(page.px.chunks_exact(w)) {
        to[left..left + w].copy_from_slice(from);
    }
    Some((Luma { w: h, h, px }, left))
}

/// What was found on the square of `framed`, back on the page `width` wide.
pub fn unframed(mut d: Detections, left: usize, width: usize) -> Detections {
    for list in [&mut d.faces, &mut d.bodies, &mut d.frames, &mut d.text] {
        for (_, b) in list.iter_mut() {
            b[0] = (b[0] - left as f32).max(0.);
            b[2] = (b[2] - left as f32).min(width as f32);
        }
        list.retain(|(_, b)| b[2] - b[0] >= 1.);
    }
    d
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
    fn a_tall_page_sits_on_a_white_square_and_its_boxes_come_back() {
        let page = Luma { w: 4, h: 6, px: vec![7; 24] };
        let (square, left) = framed(&page).unwrap();
        assert_eq!((square.w, square.h, left), (6, 6, 1));
        assert_eq!(square.px[..6], [255, 7, 7, 7, 7, 255]);
        let found = Detections { faces: vec![(0.9, [2., 1., 4., 3.])], bodies: vec![(0.8, [0., 0., 6., 6.]), (0.4, [5.5, 0., 6., 6.])], ..Default::default() };
        let back = unframed(found, left, page.w);
        assert_eq!(back.faces, [(0.9, [1., 1., 3., 3.])]);
        assert_eq!(back.bodies, [(0.8, [0., 0., 4., 6.])], "what is only on the margin is no person");
        assert!(framed(&Luma { w: 6, h: 4, px: vec![0; 24] }).is_none(), "a wide picture");
        assert!(framed(&Luma { w: 2, h: 12, px: vec![0; 24] }).is_none(), "a long strip");
    }
}
