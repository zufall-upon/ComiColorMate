//! Pre- and post-processing for RT-DETRv4-X Manga109-s (Apache-2.0), shared
//! by every platform. Only `session.run` differs: DirectML or CPU on Windows,
//! CPU (XNNPACK) or NNAPI on Android. Mirrors inference.py PeopleDetector.
use crate::frame::Luma;
use crate::Detections;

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
