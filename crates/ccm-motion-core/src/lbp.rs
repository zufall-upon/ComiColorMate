//! A pure-Rust evaluator for OpenCV LBP cascades (new XML format), used with
//! nagadomi/lbpcascade_animeface (MIT). No OpenCV, no model download: the XML
//! (247 KB) is compiled into the binary.
//!
//! The evaluation follows OpenCV's LBPEvaluator / predictCategoricalStump and
//! groupRectangles, so the same parameters give close to cv2's boxes.
use crate::frame::Luma;

pub const ANIMEFACE_XML: &str = include_str!("../assets/lbpcascade_animeface.xml");

struct Weak {
    feature: usize,
    subset: [i32; 8],
    leaves: [f32; 2],
}

struct Stage {
    threshold: f32,
    weak: Vec<Weak>,
}

pub struct Cascade {
    win_w: usize,
    win_h: usize,
    stages: Vec<Stage>,
    rects: Vec<[usize; 4]>,
}

/// A detection in the coordinates of the image passed to `detect`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Raw windows merged into this box (OpenCV's "neighbors").
    pub neighbors: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub scale_factor: f32,
    pub min_neighbors: u32,
    pub min_size: usize,
    pub max_size: usize,
}

impl Default for Params {
    fn default() -> Self {
        // Settings measured on the flower page in the INT8 note (1.05 / 2).
        Self { scale_factor: 1.05, min_neighbors: 2, min_size: 24, max_size: usize::MAX }
    }
}

fn between<'a>(s: &'a str, open: &str, close: &str, from: &mut usize) -> Option<&'a str> {
    let a = s[*from..].find(open)? + *from + open.len();
    let b = s[a..].find(close)? + a;
    *from = b + close.len();
    Some(&s[a..b])
}

impl Cascade {
    pub fn parse(xml: &str) -> Result<Self, String> {
        if !xml.contains("<featureType>LBP</featureType>") {
            return Err("not an LBP cascade".into());
        }
        let num = |tag: &str| -> Result<usize, String> {
            let mut p = 0;
            between(xml, &format!("<{tag}>"), &format!("</{tag}>"), &mut p)
                .and_then(|v| v.trim().parse().ok())
                .ok_or_else(|| format!("missing {tag}"))
        };
        let (win_w, win_h) = (num("width")?, num("height")?);
        let stages_at = xml.find("<stages>").ok_or("no stages")?;
        let stages_end = xml.find("</stages>").ok_or("no stages end")?;
        let body = &xml[stages_at..stages_end];
        // Stage boundaries are the stageThreshold tags.
        let marks: Vec<usize> = body.match_indices("<stageThreshold>").map(|(i, _)| i).collect();
        let mut stages = Vec::with_capacity(marks.len());
        for (k, &m) in marks.iter().enumerate() {
            let end = marks.get(k + 1).copied().unwrap_or(body.len());
            let part = &body[m..end];
            let mut p = 0;
            let threshold: f32 = between(part, "<stageThreshold>", "</stageThreshold>", &mut p)
                .and_then(|v| v.trim().parse().ok())
                .ok_or("bad stage threshold")?;
            let mut weak = Vec::new();
            while let Some(nodes) = between(part, "<internalNodes>", "</internalNodes>", &mut p) {
                let leaves = between(part, "<leafValues>", "</leafValues>", &mut p).ok_or("no leaves")?;
                let n: Vec<i64> = nodes.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                let l: Vec<f32> = leaves.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                if n.len() != 11 || l.len() != 2 {
                    return Err("only depth-1 categorical stumps are supported".into());
                }
                let mut subset = [0i32; 8];
                for (d, v) in subset.iter_mut().zip(&n[3..]) {
                    *d = *v as i32;
                }
                weak.push(Weak { feature: n[2] as usize, subset, leaves: [l[0], l[1]] });
            }
            // OpenCV subtracts THRESHOLD_EPS (1e-5) when it loads a stage.
            stages.push(Stage { threshold: threshold - 1e-5, weak });
        }
        let feats_at = xml.find("<features>").ok_or("no features")?;
        let mut p = feats_at;
        let mut rects = Vec::new();
        while let Some(r) = between(xml, "<rect>", "</rect>", &mut p) {
            let v: Vec<usize> = r.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            if v.len() != 4 {
                return Err("bad rect".into());
            }
            rects.push([v[0], v[1], v[2], v[3]]);
        }
        if stages.iter().flat_map(|s| &s.weak).any(|w| w.feature >= rects.len()) {
            return Err("feature index out of range".into());
        }
        Ok(Self { win_w, win_h, stages, rects })
    }

    pub fn animeface() -> Self {
        Self::parse(ANIMEFACE_XML).expect("bundled cascade parses")
    }

    /// Integral image with a zero first row and column, (w+1)×(h+1).
    fn integral(img: &Luma) -> Vec<u32> {
        let s = img.w + 1;
        let mut sum = vec![0u32; s * (img.h + 1)];
        for y in 0..img.h {
            let mut row = 0u32;
            for x in 0..img.w {
                row += img.px[y * img.w + x] as u32;
                sum[(y + 1) * s + x + 1] = sum[y * s + x + 1] + row;
            }
        }
        sum
    }

    /// Returns 0 when the first stage rejects, 1 for a later rejection, 2 for a hit.
    #[inline]
    fn run_at(&self, sum: &[u32], ofs: &[[usize; 16]], base: usize) -> u8 {
        for (si, stage) in self.stages.iter().enumerate() {
            let mut acc = 0f32;
            for w in &stage.weak {
                let p = &ofs[w.feature];
                let at = |i: usize| sum[base + p[i]] as i64;
                let block = |a: usize, b: usize, c: usize, d: usize| at(a) - at(b) - at(c) + at(d);
                let cval = block(5, 6, 9, 10);
                let code = ((block(0, 1, 4, 5) >= cval) as usize) << 7
                    | ((block(1, 2, 5, 6) >= cval) as usize) << 6
                    | ((block(2, 3, 6, 7) >= cval) as usize) << 5
                    | ((block(6, 7, 10, 11) >= cval) as usize) << 4
                    | ((block(10, 11, 14, 15) >= cval) as usize) << 3
                    | ((block(9, 10, 13, 14) >= cval) as usize) << 2
                    | ((block(8, 9, 12, 13) >= cval) as usize) << 1
                    | ((block(4, 5, 8, 9) >= cval) as usize);
                let hit = w.subset[code >> 5] & (1 << (code & 31)) != 0;
                acc += w.leaves[if hit { 0 } else { 1 }];
            }
            if acc < stage.threshold {
                return u8::from(si > 0);
            }
        }
        2
    }

    /// Scale factors OpenCV would visit, with the window size at each.
    fn levels(&self, img: &Luma, params: Params) -> Vec<(f32, usize, usize, (usize, usize))> {
        let mut out = Vec::new();
        let mut factor = 1f32;
        loop {
            let win = ((self.win_w as f32 * factor).round() as usize, (self.win_h as f32 * factor).round() as usize);
            let sw = (img.w as f32 / factor).round() as usize;
            let sh = (img.h as f32 / factor).round() as usize;
            if sw <= self.win_w || sh <= self.win_h || win.0 > params.max_size || win.1 > params.max_size {
                break;
            }
            if win.0 >= params.min_size && win.1 >= params.min_size {
                out.push((factor, sw, sh, win));
            }
            factor *= params.scale_factor;
        }
        out
    }

    fn scan_level(&self, img: &Luma, (factor, sw, sh, win): (f32, usize, usize, (usize, usize))) -> Vec<[f32; 4]> {
        let mut raw = Vec::new();
        let scaled = if sw == img.w && sh == img.h { None } else { Some(img.resize(sw, sh)) };
        let level = scaled.as_ref().unwrap_or(img);
        let sum = Self::integral(level);
        let stride = level.w + 1;
        let ofs: Vec<[usize; 16]> = self
            .rects
            .iter()
            .map(|&[x, y, w, h]| {
                let mut o = [0usize; 16];
                for j in 0..4 {
                    for i in 0..4 {
                        o[j * 4 + i] = (y + j * h) * stride + x + i * w;
                    }
                }
                o
            })
            .collect();
        let step = if factor > 2. { 1 } else { 2 };
        let (xe, ye) = (sw - self.win_w, sh - self.win_h);
        let mut y = 0;
        while y < ye {
            let mut x = 0;
            while x < xe {
                match self.run_at(&sum, &ofs, y * stride + x) {
                    2 => raw.push([(x as f32 * factor).round(), (y as f32 * factor).round(), win.0 as f32, win.1 as f32]),
                    0 => x += step,
                    _ => {}
                }
                x += step;
            }
            y += step;
        }
        raw
    }

    /// `threads` > 1 scans scale levels in parallel; the result is identical.
    pub fn detect_threads(&self, img: &Luma, params: Params, threads: usize) -> Vec<Face> {
        let levels = self.levels(img, params);
        let threads = threads.clamp(1, levels.len().max(1));
        let mut raw: Vec<[f32; 4]> = Vec::new();
        if threads == 1 {
            for l in levels {
                raw.extend(self.scan_level(img, l));
            }
        } else {
            // Large images (small factors) cost the most: deal levels round-robin.
            let parts: Vec<Vec<[f32; 4]>> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..threads)
                    .map(|t| {
                        let mine: Vec<_> = levels.iter().copied().skip(t).step_by(threads).collect();
                        s.spawn(move || mine.into_iter().flat_map(|l| self.scan_level(img, l)).collect::<Vec<_>>())
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            // Keep OpenCV's level order so grouping sees the same sequence.
            let mut by_level: Vec<[f32; 4]> = parts.into_iter().flatten().collect();
            by_level.sort_by(|a, b| a[2].total_cmp(&b[2]).then(a[1].total_cmp(&b[1])).then(a[0].total_cmp(&b[0])));
            raw = by_level;
        }
        group(&raw, params.min_neighbors, 0.2)
    }

    pub fn detect(&self, img: &Luma, params: Params) -> Vec<Face> {
        self.detect_threads(img, params, 1)
    }
}

/// cv::groupRectangles: cluster similar boxes, average them, drop small
/// clusters and boxes inside a stronger one.
fn group(raw: &[[f32; 4]], threshold: u32, eps: f32) -> Vec<Face> {
    let n = raw.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let similar = |a: &[f32; 4], b: &[f32; 4]| {
        let d = eps * (a[2].min(b[2]) + a[3].min(b[3])) * 0.5;
        (a[0] - b[0]).abs() <= d
            && (a[1] - b[1]).abs() <= d
            && (a[0] + a[2] - b[0] - b[2]).abs() <= d
            && (a[1] + a[3] - b[1] - b[3]).abs() <= d
    };
    for i in 0..n {
        for j in i + 1..n {
            if similar(&raw[i], &raw[j]) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    parent[a] = b;
                }
            }
        }
    }
    let mut sums: std::collections::BTreeMap<usize, ([f32; 4], u32)> = Default::default();
    for i in 0..n {
        let r = find(&mut parent, i);
        let e = sums.entry(r).or_insert(([0.; 4], 0));
        for k in 0..4 {
            e.0[k] += raw[i][k];
        }
        e.1 += 1;
    }
    let clusters: Vec<([f32; 4], u32)> = sums
        .into_values()
        .map(|(s, c)| (s.map(|v| (v / c as f32).round()), c))
        .collect();
    let mut out = Vec::new();
    for (i, (r1, n1)) in clusters.iter().enumerate() {
        if *n1 <= threshold {
            continue;
        }
        let (dx, dy) = ((r1[2] * eps).round(), (r1[3] * eps).round());
        let inside = clusters.iter().enumerate().any(|(j, (r2, n2))| {
            j != i
                && *n2 > threshold
                && r1[0] >= r2[0] - dx
                && r1[1] >= r2[1] - dy
                && r1[0] + r1[2] <= r2[0] + r2[2] + dx
                && r1[1] + r1[3] <= r2[1] + r2[3] + dy
                && (*n2 > (*n1).max(3) || *n1 < 3)
        });
        if !inside {
            out.push(Face { x: r1[0], y: r1[1], w: r1[2], h: r1[3], neighbors: *n1 });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_cascade_parses() {
        let c = Cascade::animeface();
        assert_eq!((c.win_w, c.win_h), (24, 24));
        assert_eq!(c.stages.len(), 20);
        assert!(c.rects.len() > 100);
    }
    #[test]
    fn blank_page_has_no_faces() {
        let img = Luma { w: 200, h: 200, px: vec![255; 40000] };
        assert!(Cascade::animeface().detect(&img, Params::default()).is_empty());
    }
}
