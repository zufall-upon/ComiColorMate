//! Model-free stand-in for anime-seg (isnetis.onnx, 176 MB): everything that
//! is not paper reachable from the panel edge. Closed outlines keep a white
//! face or shirt inside the figure; a small dilation of the ink closes gaps.
use crate::frame::Luma;

fn max_filter(src: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut tmp = vec![false; w * h];
    for y in 0..h {
        let row = &src[y * w..][..w];
        let mut last: isize = -(r as isize) - 1;
        // Distance to the nearest set pixel on the left, then on the right.
        for x in 0..w {
            if row[x] {
                last = x as isize;
            }
            tmp[y * w + x] = x as isize - last <= r as isize;
        }
        let mut next: isize = (w + r + 1) as isize;
        for x in (0..w).rev() {
            if row[x] {
                next = x as isize;
            }
            tmp[y * w + x] |= next - x as isize <= r as isize;
        }
    }
    let mut out = vec![false; w * h];
    for x in 0..w {
        let mut last: isize = -(r as isize) - 1;
        for y in 0..h {
            if tmp[y * w + x] {
                last = y as isize;
            }
            out[y * w + x] = y as isize - last <= r as isize;
        }
        let mut next: isize = (h + r + 1) as isize;
        for y in (0..h).rev() {
            if tmp[y * w + x] {
                next = y as isize;
            }
            out[y * w + x] |= next - y as isize <= r as isize;
        }
    }
    out
}

/// A model that cuts the characters out of a panel (the GPU pack's
/// anime-seg): 0..1 per pixel, the panel's size.
pub trait Segmenter {
    fn segment(&mut self, image: &crate::img::Rgb) -> Result<Vec<f32>, String>;
}

/// Three box passes approximate PIL's GaussianBlur(radius).
pub fn blur(a: &mut [f32], w: usize, h: usize, radius: usize) {
    let r = radius.max(1);
    let mut tmp = vec![0f32; w * h];
    for _ in 0..3 {
        for y in 0..h {
            let row = &a[y * w..][..w];
            let mut acc = 0f32;
            let mut count = 0f32;
            for x in 0..(r + 1).min(w) {
                acc += row[x];
                count += 1.;
            }
            for x in 0..w {
                tmp[y * w + x] = acc / count;
                if x + r + 1 < w {
                    acc += row[x + r + 1];
                    count += 1.;
                }
                if x >= r {
                    acc -= row[x - r];
                    count -= 1.;
                }
            }
        }
        for x in 0..w {
            let mut acc = 0f32;
            let mut count = 0f32;
            for y in 0..(r + 1).min(h) {
                acc += tmp[y * w + x];
                count += 1.;
            }
            for y in 0..h {
                a[y * w + x] = acc / count;
                if y + r + 1 < h {
                    acc += tmp[(y + r + 1) * w + x];
                    count += 1.;
                }
                if y >= r {
                    acc -= tmp[(y - r) * w + x];
                    count -= 1.;
                }
            }
        }
    }
}

/// Soft silhouette in 0..1, the same size as the panel.
pub fn silhouette(panel: &Luma) -> Vec<f32> {
    let (w, h) = (panel.w, panel.h);
    let ink: Vec<bool> = panel.px.iter().map(|&v| v < 128).collect();
    let closed = max_filter(&ink, w, h, 2);
    let mut background = vec![false; w * h];
    let mut stack = Vec::new();
    let margin = 8.min(w / 4).min(h / 4).max(1);
    for y in 0..h {
        for x in 0..w {
            if (x < margin || y < margin || x + margin >= w || y + margin >= h) && !closed[y * w + x] {
                background[y * w + x] = true;
                stack.push(y * w + x);
            }
        }
    }
    while let Some(i) = stack.pop() {
        let (x, y) = (i % w, i / w);
        let mut visit = |j: usize| {
            if !background[j] && !closed[j] {
                background[j] = true;
                stack.push(j);
            }
        };
        if x > 0 {
            visit(i - 1);
        }
        if x + 1 < w {
            visit(i + 1);
        }
        if y > 0 {
            visit(i - w);
        }
        if y + 1 < h {
            visit(i + w);
        }
    }
    let mut mask: Vec<f32> = background.iter().map(|&b| if b { 0. } else { 1. }).collect();
    blur(&mut mask, w, h, 3);
    mask
}
