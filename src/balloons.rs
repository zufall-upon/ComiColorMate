//! Speech balloons and lettering in a part whose motion is left to the AI: nothing leads
//! the picture back to the original there, and a balloon turned into a face. The app's own
//! lettering detector finds them, the video model gets the picture without the balloons
//! (one it saw it also moved, beside the original put back), and the original's pixels go
//! back there in every frame.
//! Lettering outside a balloon may be print on a thing that moves (a flower on a paddle
//! was taken for one, and stood still beside itself): only where nothing round it moves.
use ccm_motion_core::img::Rgb;
use ccm_motion_core::sfx::{Letter, Letters};

/// Lettering outside a balloon counts from here.
const TEXT_SURE: f32 = 0.5;
/// A balloon nobody speaks in must be a sure one: a flower was taken for one at 0.4.
const EMPTY_SURE: f32 = 0.7;
/// How far the picture round such lettering may change (mean of 255) and still be at rest.
const AT_REST: f32 = 10.;

/// Where a picture's balloons and its other lettering are.
pub struct Found {
    size: (usize, usize),
    /// 0 or 1 per pixel.
    balloons: Vec<f32>,
    /// Boxes (x0, y0, x1, y1).
    texts: Vec<(usize, usize, usize, usize)>,
}

/// None where there are neither.
pub fn find(page: &Rgb, letters: &Letters) -> Option<Found> {
    let mut balloons = vec![0f32; page.w * page.h];
    let mut light = luma(page, (0, 0, page.w, page.h));
    let last = light.len() * 98 / 100;
    let white = if light.is_empty() { 255 } else { *light.select_nth_unstable(last).1 };
    let speaks = |b: &Letter| letters.text.iter().any(|t| (b.x..b.x + b.w).contains(&(t.x + t.w / 2)) && (b.y..b.y + b.h).contains(&(t.y + t.h / 2)) && t.w * t.h * 20 > b.w * b.h && t.w * t.h * 10 < b.w * b.h * 9);
    for l in letters.bubble.iter().filter(|l| l.score >= EMPTY_SURE || speaks(l)) {
        balloon(page, white, l, &mut balloons);
    }
    let texts: Vec<_> = letters.text.iter().filter(|l| l.score >= TEXT_SURE).filter_map(|l| inside(page, l, l.w.min(l.h) / 12 + 1))
        .filter(|&(x0, y0, x1, y1)| balloons[(y0 + y1) / 2 * page.w + (x0 + x1) / 2] == 0.).collect();
    (!texts.is_empty() || balloons.iter().any(|&v| v > 0.)).then_some(Found { size: (page.w, page.h), balloons, texts })
}

impl Found {
    /// Lettering the video model still sees.
    pub fn lettering(&self) -> bool {
        !self.texts.is_empty()
    }
}

fn inside(page: &Rgb, l: &Letter, grow: i64) -> Option<(usize, usize, usize, usize)> {
    let edge = |v: i64, end: usize| v.clamp(0, end as i64) as usize;
    let (x0, y0) = (edge(l.x - grow, page.w), edge(l.y - grow, page.h));
    let (x1, y1) = (edge(l.x + l.w + grow, page.w), edge(l.y + l.h + grow, page.h));
    (x1 >= x0 + 4 && y1 >= y0 + 4).then_some((x0, y0, x1, y1))
}

/// The balloon's own shape in its box: its paper (the largest even, bright area), the
/// lettering in it, and its outline. The corners of the box belong to the picture behind.
/// Where no paper is found (a dark or a see-through balloon): the ellipse in the box.
/// Its tail often reaches out of the box: looked for round it too, unless the paper
/// runs on into something else there.
fn balloon(page: &Rgb, page_white: u8, l: &Letter, out: &mut [f32]) {
    let Some(own) = inside(page, l, 0) else { return };
    let (w, h) = (own.2 - own.0, own.3 - own.1);
    let light = luma(page, own);
    let mut sorted = light.clone();
    let bright = *sorted.select_nth_unstable(w * h * 8 / 10).1;
    // As light as the page's own paper, or black: a grey flower with ink in it was taken
    // for a balloon, more surely than some real ones.
    if bright > 70 && bright < page_white.saturating_sub(30) {
        return;
    }
    let level = bright.saturating_sub(22);
    let paper = if bright > 70 { largest(w, h, |i| light[i] >= level) } else { Vec::new() };
    let shape = filled(w, h, &paper);
    let area = |s: &[bool]| s.iter().filter(|&&s| s).count();
    if area(&shape) * 10 < w * h * 3 {
        let at = |v: usize, n: usize| (v as f32 + 0.5) / n as f32 * 2. - 1.;
        let round: Vec<bool> = (0..w * h).map(|i| at(i % w, w).powi(2) + at(i / w, h).powi(2) <= 1.).collect();
        return draw(page, own, &round, own, out);
    }
    if let Some(b) = inside(page, l, l.w.min(l.h) * 6 / 10) {
        let (ww, wh) = (b.2 - b.0, b.3 - b.1);
        let light = luma(page, b);
        let mut seen = vec![false; ww * wh];
        let start = (own.1 - b.1 + paper[0] / w) * ww + own.0 - b.0 + paper[0] % w;
        let with_tail = filled(ww, wh, &spread(start, ww, wh, &mut seen, &|i| light[i] >= level));
        if area(&with_tail) * 4 <= area(&shape) * 5 {
            return draw(page, b, &with_tail, own, out);
        }
    }
    draw(page, own, &shape, own, out);
}

fn luma(page: &Rgb, (x0, y0, x1, y1): (usize, usize, usize, usize)) -> Vec<u8> {
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| (y * page.w + x) * 3))
        .map(|p| ((u32::from(page.px[p]) * 77 + u32::from(page.px[p + 1]) * 150 + u32::from(page.px[p + 2]) * 29) >> 8) as u8).collect()
}

/// The paper and what it goes round: the lettering is the balloon's too.
fn filled(w: usize, h: usize, paper: &[usize]) -> Vec<bool> {
    if paper.is_empty() {
        return vec![false; w * h];
    }
    let mut on = vec![false; w * h];
    paper.iter().for_each(|&i| on[i] = true);
    let mut shape = vec![true; w * h];
    let mut todo: Vec<usize> = (0..w * h).filter(|i| (i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1) && !on[*i]).collect();
    todo.iter().for_each(|&i| shape[i] = false);
    while let Some(i) = todo.pop() {
        for j in beside(i, w, h) {
            if shape[j] && !on[j] {
                shape[j] = false;
                todo.push(j);
            }
        }
    }
    shape
}

/// The shape and its outline, whose width goes by the balloon's `own` box.
fn draw(page: &Rgb, (x0, y0, x1, y1): (usize, usize, usize, usize), shape: &[bool], own: (usize, usize, usize, usize), out: &mut [f32]) {
    let (w, h) = (x1 - x0, y1 - y0);
    let line = ((own.2 - own.0).min(own.3 - own.1) / 40).max(2) as i64;
    for (i, _) in shape.iter().enumerate().filter(|(_, s)| **s) {
        let (x, y) = ((x0 + i % w) as i64, (y0 + i / w) as i64);
        // Only the edge has anything to add round it.
        let edge = beside(i, w, h).any(|j| !shape[j]) || i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1;
        let r = if edge { line } else { 0 };
        for yy in (y - r).max(0)..=(y + r).min(page.h as i64 - 1) {
            let row = yy as usize * page.w;
            out[row + (x - r).max(0) as usize..=row + ((x + r) as usize).min(page.w - 1)].fill(1.);
        }
    }
}

fn beside(i: usize, w: usize, h: usize) -> impl Iterator<Item = usize> {
    let (x, y) = (i % w, i / w);
    [(x > 0).then(|| i - 1), (x + 1 < w).then_some(i + 1), (y > 0).then(|| i - w), (y + 1 < h).then_some(i + w)].into_iter().flatten()
}

/// The largest connected area of the pixels that `fit`.
fn largest(w: usize, h: usize, fit: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut seen = vec![false; w * h];
    let mut best: Vec<usize> = Vec::new();
    for start in 0..w * h {
        if !seen[start] && fit(start) {
            let area = spread(start, w, h, &mut seen, &fit);
            if area.len() > best.len() {
                best = area;
            }
        }
    }
    best
}

/// The pixels that `fit`, connected with `start`.
fn spread(start: usize, w: usize, h: usize, seen: &mut [bool], fit: &impl Fn(usize) -> bool) -> Vec<usize> {
    seen[start] = true;
    let mut area = vec![start];
    let mut next = 0;
    while next < area.len() {
        for j in beside(area[next], w, h) {
            if !seen[j] && fit(j) {
                seen[j] = true;
                area.push(j);
            }
        }
        next += 1;
    }
    area
}

/// The masked pixels in the colours from round them, smoothly: averages of ever larger
/// blocks of what is known, the smallest that has any.
fn fill_in(picture: &[u8], w: usize, h: usize, gone: &[bool]) -> Vec<u8> {
    let mut levels: Vec<(usize, usize, Vec<[f32; 4]>)> = vec![(w, h, (0..w * h).map(|i| if gone[i] { [0.; 4] } else {
        [f32::from(picture[i * 3]), f32::from(picture[i * 3 + 1]), f32::from(picture[i * 3 + 2]), 1.]
    }).collect())];
    while let Some((lw, lh, px)) = levels.last().filter(|(lw, lh, _)| *lw > 1 || *lh > 1) {
        let (nw, nh) = (lw.div_ceil(2), lh.div_ceil(2));
        let mut next = vec![[0f32; 4]; nw * nh];
        for (i, p) in px.iter().enumerate() {
            let to = &mut next[i / lw / 2 * nw + i % lw / 2];
            (0..4).for_each(|c| to[c] += p[c]);
        }
        // Colour sums stay weighted; a block counts at most once.
        for p in next.iter_mut().filter(|p| p[3] > 1.) {
            let by = 1. / p[3];
            p.iter_mut().for_each(|v| *v *= by);
        }
        levels.push((nw, nh, next));
    }
    let (_, _, mut upper) = levels.pop().unwrap_or_default();
    let mut uw = 1;
    let mut uh = 1;
    while let Some((lw, lh, mut px)) = levels.pop() {
        for (i, p) in px.iter_mut().enumerate().filter(|(_, p)| p[3] < 1.) {
            // The upper level between its blocks' middles.
            let at = |v: usize, n: usize| { let f = ((v as f32 + 0.5) / 2. - 0.5).clamp(0., (n - 1) as f32); (f as usize, (f as usize + 1).min(n - 1), f.fract()) };
            let ((x0, x1, fx), (y0, y1, fy)) = (at(i % lw, uw), at(i / lw, uh));
            for c in 0..3 {
                let v = |x: usize, y: usize| upper[y * uw + x][c];
                let above = (v(x0, y0) * (1. - fx) + v(x1, y0) * fx) * (1. - fy) + (v(x0, y1) * (1. - fx) + v(x1, y1) * fx) * fy;
                p[c] += above * (1. - p[3]);
            }
            p[3] = 1.;
        }
        (upper, uw, uh) = (px, lw, lh);
    }
    let mut out = picture.to_vec();
    for i in (0..w * h).filter(|&i| gone[i]) {
        (0..3).for_each(|c| out[i * 3 + c] = upper[i][c].round().clamp(0., 255.) as u8);
    }
    out
}

/// What stays of the original in the frames made of a part.
pub struct Kept {
    size: (usize, usize),
    mask: Vec<f32>,
    texts: Vec<(usize, usize, usize, usize)>,
    picture: Vec<u8>,
}

impl Kept {
    /// `picture`: the original as it was sent, `size` large.
    pub fn new(found: &Found, picture: Vec<u8>, size: (usize, usize)) -> Self {
        let (mask, from) = (&found.balloons, found.size);
        let texts = found.texts.iter().map(|&(x0, y0, x1, y1)| (x0 * size.0 / from.0, y0 * size.1 / from.1,
            (x1 * size.0).div_ceil(from.0).min(size.0), (y1 * size.1).div_ceil(from.1).min(size.1))).collect();
        let span = |i: usize, n: usize, m: usize| (i * m / n, ((i + 1) * m).div_ceil(n).min(m));
        let mut small: Vec<f32> = (0..size.0 * size.1).map(|i| {
            let ((x0, x1), (y0, y1)) = (span(i % size.0, size.0, from.0), span(i / size.0, size.1, from.1));
            let sum: f32 = (y0..y1).map(|y| mask[y * from.0 + x0..y * from.0 + x1].iter().sum::<f32>()).sum();
            sum / ((x1 - x0) * (y1 - y0)).max(1) as f32
        }).collect();
        // Whole pixels, a little larger than the balloon: nothing of its outline is left
        // in the picture sent. The edge is soft outside of that.
        ccm_motion_core::silhouette::blur(&mut small, size.0, size.1, 1);
        small.iter_mut().for_each(|v| *v = if *v > 0.01 { 1. } else { 0. });
        let gone = small.clone();
        ccm_motion_core::silhouette::blur(&mut small, size.0, size.1, 1);
        small.iter_mut().zip(&gone).for_each(|(v, g)| *v = v.max(*g));
        Self { size, mask: small, texts, picture }
    }

    /// The picture for the video model: without the balloons, which are put back.
    pub fn cleared(&self) -> Vec<u8> {
        let gone: Vec<bool> = self.mask.iter().map(|&m| m >= 1.).collect();
        if gone.iter().all(|&g| g) { self.picture.clone() } else { fill_in(&self.picture, self.size.0, self.size.1, &gone) }
    }

    /// Puts the original back in a part's frames; those of another size stay as they are.
    pub fn put_back(&self, frames: &mut [Vec<u8>], size: (usize, usize)) {
        if size != self.size || frames.iter().any(|f| f.len() != self.picture.len()) {
            return;
        }
        let mut mask = self.mask.clone();
        for &(x0, y0, x1, y1) in self.texts.iter().filter(|b| frames.iter().all(|f| self.round(f, **b) <= AT_REST)) {
            (y0..y1).for_each(|y| mask[y * size.0 + x0..y * size.0 + x1].fill(1.));
        }
        for frame in frames {
            for (i, &m) in mask.iter().enumerate().filter(|(_, m)| **m > 0.) {
                for c in i * 3..i * 3 + 3 {
                    frame[c] = (f32::from(frame[c]) * (1. - m) + f32::from(self.picture[c]) * m).round() as u8;
                }
            }
        }
    }

    /// How much a frame differs from the original in a band round the box.
    fn round(&self, frame: &[u8], (x0, y0, x1, y1): (usize, usize, usize, usize)) -> f32 {
        const BAND: usize = 4;
        let (mut sum, mut n) = (0u32, 0u32);
        for y in y0.saturating_sub(BAND)..(y1 + BAND).min(self.size.1) {
            for x in x0.saturating_sub(BAND)..(x1 + BAND).min(self.size.0) {
                if !((x0..x1).contains(&x) && (y0..y1).contains(&y)) {
                    let i = (y * self.size.0 + x) * 3;
                    sum += (i..i + 3).map(|c| u32::from(frame[c].abs_diff(self.picture[c]))).sum::<u32>();
                    n += 3;
                }
            }
        }
        if n == 0 { 0. } else { sum as f32 / n as f32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey picture with a white, outlined, lettered balloon round (60, 40).
    fn page() -> Rgb {
        let (w, h) = (120, 80);
        let px = (0..w * h).flat_map(|i| {
            let (x, y) = ((i % w) as f32 - 60., (i / w) as f32 - 40.);
            let r = (x / 30.).powi(2) + (y / 20.).powi(2);
            let v = if x.abs() < 6. && y.abs() < 6. || (0.88..=1.).contains(&r) { 10 } else if r < 0.88 { 250 } else { 120 };
            [v; 3]
        }).collect();
        Rgb { w, h, px }
    }

    #[test]
    fn a_balloon_is_kept_in_its_own_shape_and_the_rest_moves() {
        let page = page();
        let letters = Letters { bubble: vec![Letter::boxed(0.9, 30, 20, 60, 40)], ..Default::default() };
        let found = find(&page, &letters).unwrap();
        let at = |x: usize, y: usize| found.balloons[y * 120 + x];
        assert_eq!((at(60, 40), at(40, 40), at(31, 40)), (1., 1., 1.), "lettering, paper, outline");
        assert_eq!((at(32, 22), at(87, 57), at(10, 10)), (0., 0., 0.), "the corners of its box and the picture");
        let small = image::imageops::resize(&image::RgbImage::from_raw(120, 80, page.px.clone()).unwrap(), 60, 40, image::imageops::FilterType::Triangle).into_raw();
        let kept = Kept::new(&found, small.clone(), (60, 40));
        let mut frames = vec![vec![77u8; 60 * 40 * 3]];
        kept.put_back(&mut frames, (60, 40));
        assert_eq!(frames[0][(20 * 60 + 30) * 3], small[(20 * 60 + 30) * 3]);
        assert_eq!(frames[0][(5 * 60 + 5) * 3], 77);
        // Sent without it: grey all over, and untouched beside it.
        let sent = kept.cleared();
        assert!((18..22).all(|y| (20..40).all(|x| sent[(y * 60 + x) * 3].abs_diff(120) < 6)), "{}", sent[(20 * 60 + 30) * 3]);
        assert_eq!(sent[(5 * 60 + 5) * 3], small[(5 * 60 + 5) * 3]);
        let mut other = vec![vec![77u8; 30 * 20 * 3]];
        kept.put_back(&mut other, (30, 20));
        assert!(other[0].iter().all(|&v| v == 77));
    }

    #[test]
    fn a_dark_balloon_is_an_ellipse_and_unsure_lettering_moves() {
        let page = Rgb { w: 80, h: 60, px: vec![20; 80 * 60 * 3] };
        let mut letters = Letters { bubble: vec![Letter::boxed(0.9, 10, 10, 40, 40)], ..Default::default() };
        let round = find(&page, &letters).unwrap().balloons;
        assert_eq!((round[30 * 80 + 30], round[11 * 80 + 11]), (1., 0.));
        letters = Letters { text: vec![Letter::boxed(0.4, 10, 10, 40, 40)], ..Default::default() };
        assert!(find(&page, &letters).is_none());
    }

    #[test]
    fn a_thing_that_only_looks_like_a_balloon_moves() {
        let page = page();
        let mut letters = Letters { bubble: vec![Letter::boxed(0.5, 30, 20, 60, 40)], ..Default::default() };
        assert!(find(&page, &letters).is_none());
        letters.text.push(Letter::boxed(0.4, 48, 30, 24, 20));
        assert!(find(&page, &letters).is_some_and(|f| !f.lettering()));
        // Grey, with ink in it, on a page with white paper.
        let mut grey = page;
        grey.px.iter_mut().filter(|v| **v == 250).for_each(|v| *v = 190);
        grey.px[..120 * 6 * 3].fill(255);
        letters.bubble[0].score = 0.95;
        assert!(find(&grey, &letters).is_none());
    }

    #[test]
    fn a_tail_out_of_the_box_belongs_to_the_balloon() {
        let mut page = page();
        // From the balloon's right edge on, 12 pixels out of its box.
        for y in 38..42 {
            for x in 85..102 {
                page.px[(y * 120 + x) * 3..][..3].fill(250);
            }
        }
        let letters = Letters { bubble: vec![Letter::boxed(0.9, 30, 20, 60, 40)], ..Default::default() };
        let found = find(&page, &letters).unwrap().balloons;
        assert_eq!((found[40 * 120 + 98], found[22 * 120 + 98]), (1., 0.));
    }

    #[test]
    fn other_lettering_is_kept_only_where_all_round_it_is_at_rest() {
        let page = Rgb { w: 80, h: 60, px: vec![200; 80 * 60 * 3] };
        let letters = Letters { text: vec![Letter::boxed(0.9, 20, 20, 24, 24)], ..Default::default() };
        let kept = Kept::new(&find(&page, &letters).unwrap(), page.px.clone(), (80, 60));
        let spot = (30 * 80 + 30) * 3;
        // Only the lettering itself was redrawn: it comes back.
        let mut redrawn = page.px.clone();
        redrawn[spot] = 0;
        let mut frames = vec![page.px.clone(), redrawn];
        kept.put_back(&mut frames, (80, 60));
        assert_eq!(frames[1][spot], 200);
        // What it is printed on moved: it goes with it, in every frame.
        let mut frames = vec![page.px.iter().map(|_| 90).collect(), page.px.clone()];
        frames[1][spot] = 0;
        kept.put_back(&mut frames, (80, 60));
        assert_eq!((frames[0][spot], frames[1][spot]), (90, 0));
    }
}
