//! Keep a large face anchored to the drawing. Measure drift outside the
//! expression itself so a blink does not switch its own protection on.
use super::{in_box, Eye, Mouth};

type Rect = (usize, usize, usize, usize);

#[derive(Clone)]
pub struct Face {
    // Centre and size as fractions of the part. The face can straddle an edge.
    bounds: [f32; 4],
    // Soft openings for the eyes and lips, relative to the face.
    features: Vec<[f32; 4]>,
}

pub fn find(part: Rect, known: &[Rect], eyes: &[Eye], mouths: &[Mouth]) -> Vec<Face> {
    let (x, y, w, h) = part;
    let mut faces = Vec::new();
    for &b @ (l, t, fw, fh) in known {
        let vw = (l + fw).min(x + w).saturating_sub(l.max(x));
        let vh = (t + fh).min(y + h).saturating_sub(t.max(y));
        // A cropped sliver, an eye on its own, or a distant face is not a portrait.
        if vw * vh * 2 < fw * fh || vw * vh * 8 < w * h || (vw * 2 < w && vh * 2 < h) {
            continue;
        }
        let (fw, fh) = (fw as f32, fh as f32);
        let bounds = [
            (l as f32 + fw * 0.5 - x as f32) / w as f32,
            (t as f32 + fh * 0.5 - y as f32) / h as f32,
            fw / w as f32, fh / h as f32,
        ];
        let feature = |(a, b, c, d): Rect| [
            (a as f32 + c as f32 * 0.5 - l as f32) / fw,
            (b as f32 + d as f32 * 0.5 - t as f32) / fh,
            (c as f32 * 0.90 / fw).clamp(0.10, 0.23),
            (d as f32 * 1.05 / fh).clamp(0.075, 0.17),
        ];
        let mut features: Vec<_> = eyes.iter().map(|e| (e.x, e.y, e.w, e.h))
            .filter(|&r| in_box(b, r)).map(feature).collect();
        // The local landmark finder can miss even a confident face. These
        // windows only admit generated changes. They never draw new features.
        if features.is_empty() {
            features.extend([[0.30, 0.48, 0.21, 0.16], [0.70, 0.48, 0.21, 0.16]]);
        }
        let mouth = mouths.iter().map(|m| (m.x, m.y, m.w, m.h))
            .filter(|&r| in_box(b, r)).max_by_key(|r| r.2 * r.3);
        features.push(mouth.map(feature).unwrap_or([0.50, 0.76, 0.19, 0.13]));
        faces.push(Face { bounds, features });
    }
    faces
}

fn fade(r: f32, inner: f32, outer: f32) -> f32 {
    let t = ((outer - r) / (outer - inner)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Compute once at the AI resolution. The normal finishing pass interpolates
// these weights while restoring the full-resolution lines.
pub struct Guard {
    pixels: Vec<(usize, f32, f32)>,
    ring: Vec<usize>,
}

impl Face {
    pub fn guard(&self, w: usize, h: usize) -> Guard {
        let [cx, cy, fw, fh] = self.bounds;
        let mut pixels = Vec::new();
        let mut ring = Vec::new();
        for y in 0..h {
            let v = ((y as f32 + 0.5) / h as f32 - cy) / fh;
            for x in 0..w {
                let u = ((x as f32 + 0.5) / w as f32 - cx) / fw;
                // Include the hairline and feather out beyond the jaw.
                let r = (u * u + (v + 0.06).powi(2) * 0.84).sqrt();
                let anchor = fade(r, 0.52, 0.74);
                if anchor == 0. { continue; }
                let window = self.features.iter().map(|[a, b, rx, ry]| {
                    let d = (((u + 0.5 - a) / rx).powi(2) + ((v + 0.5 - b) / ry).powi(2)).sqrt();
                    fade(d, 0.55, 1.)
                }).fold(0., f32::max);
                let i = y * w + x;
                if r < 0.47 && window == 0. {
                    ring.push(i);
                }
                pixels.push((i, anchor, window));
            }
        }
        Guard { pixels, ring }
    }
}

impl Guard {
    /// Large changes around the eyes and lips mean the generated head moved
    /// away. Close the windows gradually instead of pasting in misplaced eyes.
    pub fn apply(&self, original: &[f32], generated: &[f32], held: &mut [f32]) {
        let mut error = 0.;
        for &i in &self.ring {
            for c in 0..3 {
                error += (original[i * 3 + c] - generated[i * 3 + c]).abs();
            }
        }
        let trust = fade(error / (3 * self.ring.len()).max(1) as f32, 9., 32.);
        for &(i, anchor, window) in &self.pixels {
            held[i] = held[i].max(anchor * (1. - window * trust));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_large_visible_faces_are_anchored_in_part_coordinates() {
        let part = (200, 40, 2424, 1680);
        let boxes = [(921, 422, 942, 1019), (800, 520, 270, 265), (2330, 420, 900, 970)];
        let faces = find(part, &boxes, &[], &[]);
        assert_eq!(faces.len(), 1);
        assert!((faces[0].bounds[0] - 1192. / 2424.).abs() < 1e-5);
        assert!(find(part, &[], &[], &[]).is_empty());
    }

    #[test]
    fn expression_can_move_inside_an_anchored_face_but_a_displaced_face_cannot_leak_through() {
        let lip = Mouth { x: 28, y: 61, w: 14, h: 8 };
        let guard = find((0, 0, 100, 100), &[(20, 20, 60, 60)], &[], &[lip])[0].guard(100, 100);
        let mut held = vec![0.; 10000];
        let original = vec![90.; 30000];
        let mut made = original.clone();
        let (eye, mouth, hair, cheek) = (4838, 6535, 1550, 5822);
        for i in [eye, mouth, hair, cheek] {
            made[3 * i..3 * i + 3].fill(180.);
        }
        guard.apply(&original, &made, &mut held);
        assert_eq!((held[eye], held[mouth], held[hair], held[cheek], held[0]), (0., 0., 1., 1., 0.));
        guard.apply(&original, &vec![155.; 30000], &mut held);
        assert_eq!((held[eye], held[mouth], held[0]), (1., 1., 0.));
    }
}
