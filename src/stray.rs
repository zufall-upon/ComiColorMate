//! Eyes and mouths the AI draws where there is no face: asked for a blink and
//! lips, the video model also opened a navel into a mouth in a part that shows
//! a face and a belly. Such a thing is a small red patch of a colour the draft has
//! nowhere near it, so there the draft is shown instead. Faces are left alone, and
//! so is everything that only moves: any new colour held as much as a fifth of a
//! picture (fingers, hair, folds) to the draft's smaller moves.

/// How far around a pixel the draft may hold its colour, in shares of the longer
/// side: more than the AI moves a line from the draft.
const REACH: f32 = 0.02;
/// How far outside the colours near it a patch must be (0-255, softened).
const NEW: f32 = 26.;
/// The longest side of a patch taken for a stray eye or mouth, as a share of the
/// longer side; a larger one is not touched.
const LARGEST: f32 = 0.3;
/// How much redder than the draft there the patch must be (red above the mean of green
/// and blue, 0-255): the mouths were 40 to 90, also on uncoloured pages; hands, hair
/// and shadows under 10.
const RED: f32 = 20.;

/// The parts of a face the AI may redraw, (x, y, w, h): the faces' boxes and
/// what lies around a found eye or mouth, all wide enough for a turning head.
pub fn lively(faces: impl Iterator<Item = [f64; 4]>, eyes: impl Iterator<Item = [f64; 4]>, mouths: impl Iterator<Item = [f64; 4]>) -> Vec<[f64; 4]> {
    let around = |[x, y, w, h]: [f64; 4], by: f64| {
        let m = w.max(h) * by;
        [x - m, y - m, w + 2. * m, h + 2. * m]
    };
    faces.map(|b| around(b, 0.3)).chain(eyes.map(|b| around(b, 3.))).chain(mouths.map(|b| around(b, 5.))).collect()
}

/// The smallest and largest of `src` within `r` of each pixel, on one channel.
fn range(src: &[f32], w: usize, h: usize, r: usize) -> (Vec<f32>, Vec<f32>) {
    let along = |src: &[f32], n: usize, lines: usize, step: usize, next: usize, pick: fn(f32, f32) -> f32| {
        let mut out = vec![0f32; src.len()];
        for l in 0..lines {
            for i in 0..n {
                let (a, b) = (i.saturating_sub(r), (i + r).min(n - 1));
                out[l * next + i * step] = (a + 1..=b).fold(src[l * next + a * step], |m, k| pick(m, src[l * next + k * step]));
            }
        }
        out
    };
    let both = |pick: fn(f32, f32) -> f32| along(&along(src, w, h, 1, w, pick), h, w, w, 1, pick);
    (both(f32::min), both(f32::max))
}

/// How much of the draft to show per pixel (w x h, 0-1) for the whole loop, None
/// when nothing strayed. `pairs`: each AI frame and the draft at its time, both
/// softened RGB; `free`: where faces are, in the same pixels.
pub fn hold(pairs: &[(Vec<f32>, Vec<f32>)], w: usize, h: usize, free: &[[f64; 4]]) -> Option<Vec<f32>> {
    let long = w.max(h) as f32;
    let reach = (long * REACH).ceil() as usize;
    let largest = (long * LARGEST) as usize;
    let in_face = |x: usize, y: usize| free.iter().any(|b| {
        let (x, y) = (x as f64 + 0.5, y as f64 + 0.5);
        x >= b[0] && x < b[0] + b[2] && y >= b[1] && y < b[1] + b[3]
    });
    let watched: Vec<bool> = (0..w * h).map(|i| !in_face(i % w, i / w)).collect();
    if !watched.contains(&true) {
        return None;
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 8));
    let found: Vec<Vec<usize>> = std::thread::scope(|s| {
        let jobs: Vec<_> = pairs.chunks(pairs.len().div_ceil(threads).max(1)).map(|chunk| {
            let watched = &watched;
            s.spawn(move || chunk.iter().flat_map(|(ai, draft)| strays(ai, draft, w, h, watched, reach, largest)).collect::<Vec<_>>())
        }).collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
    });
    let mut mask = vec![0f32; w * h];
    let mut any = false;
    // The patch, a margin around it, then a soft edge.
    let margin = reach as f32;
    for i in found.into_iter().flatten().collect::<std::collections::BTreeSet<_>>() {
        any = true;
        let (cx, cy) = (i % w, i / w);
        for y in cy.saturating_sub(2 * reach)..(cy + 2 * reach + 1).min(h) {
            for x in cx.saturating_sub(2 * reach)..(cx + 2 * reach + 1).min(w) {
                let far = ((x as f32 - cx as f32).powi(2) + (y as f32 - cy as f32).powi(2)).sqrt();
                let m = &mut mask[y * w + x];
                *m = m.max((2. - far / margin).clamp(0., 1.));
            }
        }
    }
    any.then_some(mask)
}

/// The pixels of one frame's stray patches.
fn strays(ai: &[f32], draft: &[f32], w: usize, h: usize, watched: &[bool], reach: usize, largest: usize) -> Vec<usize> {
    let channel = |img: &[f32], c: usize| img.iter().skip(c).step_by(3).copied().collect::<Vec<f32>>();
    let mut new = vec![false; w * h];
    for c in 0..3 {
        let (low, high) = range(&channel(draft, c), w, h, reach);
        for i in 0..w * h {
            let v = ai[i * 3 + c];
            new[i] |= v < low[i] - NEW || v > high[i] + NEW;
        }
    }
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !new[start] {
            continue;
        }
        new[start] = false;
        stack.push(start);
        let first = out.len();
        let (mut x0, mut y0, mut x1, mut y1, mut face) = (w, h, 0, 0, false);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            face |= !watched[i];
            out.push(i);
            for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if nx < w && ny < h && new[ny * w + nx] {
                    new[ny * w + nx] = false;
                    stack.push(ny * w + nx);
                }
            }
        }
        let part = &out[first..];
        let red = |img: &[f32]| part.iter().map(|&i| img[i * 3] - (img[i * 3 + 1] + img[i * 3 + 2]) / 2.).sum::<f32>() / part.len() as f32;
        // A few pixels are noise; one reaching into a face is the face's.
        if face || part.len() < 6 || (x1 - x0).max(y1 - y0) > largest || red(ai) - red(draft) < RED {
            out.truncate(first);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 100;
    const H: usize = 100;

    fn skin(marks: &[(usize, usize, usize, usize, [f32; 3])]) -> Vec<f32> {
        (0..W * H).flat_map(|i| {
            let (x, y) = (i % W, i / W);
            marks.iter().rev().find(|m| (m.0..m.0 + m.2).contains(&x) && (m.1..m.1 + m.3).contains(&y)).map_or([240., 210., 190.], |m| m.4)
        }).collect()
    }

    #[test]
    fn a_mouth_away_from_the_face_gives_way_to_the_draft() {
        let line = [120., 90., 80.];
        let draft = skin(&[(50, 70, 6, 2, line)]);
        let mouth = skin(&[(50, 70, 8, 6, [150., 30., 40.])]);
        let loop_of = |ai: &Vec<f32>| vec![(draft.clone(), draft.clone()), (ai.clone(), draft.clone())];
        let held = hold(&loop_of(&mouth), W, H, &[[20., 0., 60., 40.]]).unwrap();
        assert_eq!(held[72 * W + 53], 1.);
        assert_eq!(held[20 * W + 50], 0.);
        // The same on the face stays.
        assert!(hold(&loop_of(&mouth), W, H, &[[20., 40., 60., 60.]]).is_none());
        // A line that only moved, and a change of a large area, stay too; so does a
        // patch as dark that is not red (a finger, a lock of hair).
        assert!(hold(&loop_of(&skin(&[(50, 70, 8, 6, [90., 75., 70.])])), W, H, &[]).is_none());
        assert!(hold(&loop_of(&skin(&[(51, 71, 6, 2, line)])), W, H, &[]).is_none());
        assert!(hold(&loop_of(&skin(&[(10, 10, 70, 70, [150., 120., 110.])])), W, H, &[]).is_none());
    }

    #[test]
    fn a_faces_room_reaches_past_its_eyes_and_mouth() {
        let none = std::iter::empty::<[f64; 4]>;
        let holds = |b: &[[f64; 4]], x: f64, y: f64| b.iter().any(|b| x > b[0] && x < b[0] + b[2] && y > b[1] && y < b[1] + b[3]);
        // An eye 20 wide: the mouth some 45 under it is in, a navel 200 under is not.
        let eye = lively(none(), [[100., 100., 20., 15.]].into_iter(), none());
        assert!(holds(&eye, 130., 160.) && !holds(&eye, 110., 300.));
        let mouth = lively(none(), none(), [[100., 100., 12., 6.]].into_iter());
        assert!(holds(&mouth, 80., 60.) && !holds(&mouth, 106., 250.));
    }
}