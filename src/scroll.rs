//! Colors that go along with a browser page while it is scrolled slowly. The page
//! painted last (`Base`) is looked for in each new capture; where it is found, its
//! colors are laid over that capture, moved by as much. Only the pixels decide:
//! a page that cannot be placed with certainty is not followed.
use crate::layout::Area;
use crate::window::Frame;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The colors are taken away when they would trail the page by more than this...
pub const HIDE_PX: f32 = 10.;
/// ...and come back once they would trail by no more than this for a moment.
pub const SHOW_PX: f32 = 6.;
const CALM: Duration = Duration::from_millis(100);
/// That moment after colors that had only just come back were taken away again: the
/// notches of a mouse wheel would make them blink.
const RESTLESS: Duration = Duration::from_millis(300);
const JUST_BACK: Duration = Duration::from_millis(600);
/// A page that has not moved for this long has come to rest.
pub const REST: Duration = Duration::from_millis(120);

const BANDS: usize = 16;
const TILE: usize = 32;
/// Rows of the new part over which the kept colors run into the new ones.
const SEAM: i64 = 24;
type Row = [u8; BANDS];

fn green(line: &[u8], x: usize) -> u8 {
    line[x * 3 + 1]
}
fn line(frame: &Frame, area: Area, row: usize) -> &[u8] {
    let at = ((area.y as usize + row) * frame.width as usize + area.x as usize) * 3;
    &frame.rgb[at..at + area.w as usize * 3]
}
/// The mean brightness of each row in 16 columns.
fn rows_of(frame: &Frame, area: Area) -> Vec<Row> {
    let mut rows = vec![[0u8; BANDS]; area.h as usize];
    let w = area.w as usize;
    crate::par::rows(&mut rows, 1, |first, part| {
        for (k, row) in part.iter_mut().enumerate() {
            let line = line(frame, area, first + k);
            for (b, mean) in row.iter_mut().enumerate() {
                let part = &line[b * w / BANDS * 3..(b + 1) * w / BANDS * 3];
                let sum: u32 = part.chunks_exact(6).map(|p| u32::from(p[1])).sum();
                *mean = (sum / (part.len() / 6).max(1) as u32) as u8;
            }
        }
    });
    rows
}
fn inside(area: Area, frame: &Frame) -> bool {
    area.w >= 64
        && area.h >= 64
        && u64::from(area.x) + u64::from(area.w) <= u64::from(frame.width)
        && u64::from(area.y) + u64::from(area.h) <= u64::from(frame.height)
        && frame.rgb.len() == frame.width as usize * frame.height as usize * 3
}

/// A painted page: where it was in the window, its own pixels and the colored ones.
pub struct Base {
    pub area: Area,
    page: Arc<Frame>,
    color: Frame,
    rows: Vec<Row>,
    /// Rows that differ from the ones near them: only these tell where the page is.
    busy: Vec<bool>,
    /// Some pixels on horizontal edges: they change when the page moves at all.
    marks: Vec<(u32, u32)>,
}

/// The base page in a capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The row of the strip where the base page's first row is (can be negative).
    pub at: i32,
    /// Per tile of the strip: it shows the base page there.
    tiles: Vec<bool>,
}

impl Base {
    pub fn new(area: Area, page: Arc<Frame>, color: Frame) -> Option<Self> {
        let full = Area::full(&page);
        if (full.w, full.h) != (area.w, area.h) || !inside(full, &page) || color.rgb.len() != page.rgb.len() {
            return None;
        }
        let rows = rows_of(&page, full);
        let apart = |a: &Row, b: &Row| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) >= 8);
        let busy = (0..rows.len())
            .map(|i| apart(&rows[i.saturating_sub(4)], &rows[(i + 4).min(rows.len() - 1)]))
            .collect();
        let mut marks = Vec::new();
        for y in (2..area.h as usize - 2).step_by(6) {
            let (above, below) = (line(&page, full, y - 1), line(&page, full, y + 1));
            for x in (0..area.w as usize).step_by(13) {
                if green(above, x).abs_diff(green(below, x)) >= 40 {
                    marks.push((x as u32, y as u32));
                }
            }
        }
        Some(Self { area, page, color, rows, busy, marks })
    }

    /// The part of the window the page can move in: its columns, all of the viewport's rows.
    pub fn strip(&self, viewport: Area) -> Area {
        Area { x: self.area.x, y: viewport.y, w: self.area.w, h: viewport.h }
    }

    /// The page is still at row `at` of the strip, whatever else changed. Cheap.
    pub fn still(&self, now: &Frame, strip: Area, at: i32) -> bool {
        if !inside(strip, now) {
            return false;
        }
        let (mut seen, mut same) = (0, 0);
        for &(x, y) in &self.marks {
            let row = i64::from(y) + i64::from(at);
            if (0..i64::from(strip.h)).contains(&row) {
                seen += 1;
                let old = green(line(&self.page, Area::full(&self.page), y as usize), x as usize);
                same += usize::from(green(line(now, strip, row as usize), x as usize).abs_diff(old) <= 12);
            }
        }
        seen >= 16 && same * 10 >= seen * 9
    }

    /// Finds the page in a capture. None when it is not there, or not certainly at one
    /// place only: other content, zoomed, moved sideways, blank or a repeated pattern.
    pub fn locate(&self, now: &Frame, strip: Area) -> Option<Found> {
        if !inside(strip, now) || strip.w != self.area.w {
            return None;
        }
        let rows = rows_of(now, strip);
        let (own, h) = (self.rows.len() as i32, rows.len() as i32);
        let least = (own / 8).max(96).min(own).min(h);
        let first = least - own;
        let mut scores = vec![0i32; usize::try_from(h - least - first + 1).ok()?];
        // Every fourth row of the capture against the row it would be: a row that
        // agrees counts for a place, one that differs against it, a plain one not at all.
        const GOOD: i32 = 8 * BANDS as i32;
        crate::par::rows(&mut scores, 1, |start, part| {
            for (k, score) in part.iter_mut().enumerate() {
                let at = first + (start + k) as i32;
                for y in (at.max(0)..h.min(at + own)).step_by(4) {
                    let i = (y - at) as usize;
                    if self.busy[i] {
                        let gap: u32 = rows[y as usize].iter().zip(&self.rows[i]).map(|(a, b)| u32::from(a.abs_diff(*b))).sum();
                        *score += GOOD - (gap as i32).min(2 * GOOD);
                    }
                }
            }
        });
        let (best, &top) = scores.iter().enumerate().max_by_key(|(_, s)| **s)?;
        let next = scores.iter().enumerate().filter(|(i, _)| i.abs_diff(best) > 8).map(|(_, s)| *s).max().unwrap_or(0);
        if top < 12 * GOOD || next * 2 > top {
            return None;
        }
        self.check(now, strip, first + best as i32)
    }

    /// Compares the pixels tile by tile: a fixed header, an advertisement or a pop-up
    /// over the page keeps its own look, and too many differences mean another page.
    fn check(&self, now: &Frame, strip: Area, at: i32) -> Option<Found> {
        #[derive(Clone, Copy, PartialEq)]
        enum Tile { Outside, Plain, Drawn, Other, Changed }
        let (w, h) = (strip.w as usize, strip.h as usize);
        let (across, down) = (w.div_ceil(TILE), h.div_ceil(TILE));
        let own = Area::full(&self.page);
        let mut tiles = vec![Tile::Outside; across * down];
        crate::par::rows(&mut tiles, across, |first, part| {
            for (k, tiles) in part.chunks_mut(across).enumerate() {
                let top = ((first + k) * TILE) as i32;
                let rows = top.max(at)..(top + TILE as i32).min(h as i32).min(at + own.h as i32);
                if rows.is_empty() {
                    continue;
                }
                // Per tile: samples, summed differences, clearly different ones, own texture.
                let mut sums = vec![[0u32; 4]; across];
                for y in rows.step_by(2) {
                    let (a, b) = (line(now, strip, y as usize), line(&self.page, own, (y - at) as usize));
                    for (tile, sum) in sums.iter_mut().enumerate() {
                        for x in (tile * TILE..((tile + 1) * TILE).min(w) - 2).step_by(2) {
                            let gap = green(a, x).abs_diff(green(b, x));
                            sum[0] += 1;
                            sum[1] += u32::from(gap);
                            sum[2] += u32::from(gap > 40);
                            sum[3] += u32::from(green(b, x).abs_diff(green(b, x + 2)));
                        }
                    }
                }
                for (tile, [n, gap, far, texture]) in tiles.iter_mut().zip(sums) {
                    let same = gap <= 6 * n && far * 50 <= n;
                    *tile = match (n == 0, texture >= 2 * n, same) {
                        (true, ..) => Tile::Outside,
                        (_, false, true) => Tile::Plain,
                        (_, true, true) => Tile::Drawn,
                        (_, false, false) => Tile::Other,
                        (_, true, false) => Tile::Changed,
                    };
                }
            }
        });
        let count = |kind: Tile| tiles.iter().filter(|t| **t == kind).count();
        let (plain, drawn, other, changed) = (count(Tile::Plain), count(Tile::Drawn), count(Tile::Other), count(Tile::Changed));
        if drawn < 8 || drawn * 10 < (drawn + changed) * 6 || plain + drawn < other + changed {
            return None;
        }
        Some(Found { at, tiles: tiles.iter().map(|t| matches!(t, Tile::Plain | Tile::Drawn)).collect() })
    }

    /// The strip as captured, with the page's colors where the page is (32-bit BGRX).
    /// Everything in it is of one moment, so lines never show twice.
    pub fn compose(&self, now: &Frame, strip: Area, found: &Found, alpha: u8, out: &mut Vec<u8>) {
        let w = strip.w as usize;
        out.resize(w * strip.h as usize * 4, 255);
        let across = w.div_ceil(TILE);
        let own = Area { x: 0, y: 0, ..self.area };
        let (a, rest) = (u16::from(alpha), 255 - u16::from(alpha));
        let mix = |c: u8, p: u8| ((u16::from(c) * a + u16::from(p) * rest + 127) / 255) as u8;
        crate::par::rows(out, w * 4, |first, part| {
            for (k, out) in part.chunks_mut(w * 4).enumerate() {
                let y = first + k;
                let page = line(now, strip, y);
                let i = y as i64 - i64::from(found.at);
                let color = (0..i64::from(own.h)).contains(&i).then(|| line(&self.color, own, i as usize));
                let tiles = &found.tiles[y / TILE * across..][..across];
                for (tile, &follows) in tiles.iter().enumerate() {
                    let span = tile * TILE..((tile + 1) * TILE).min(w);
                    let out = out[span.start * 4..span.end * 4].chunks_exact_mut(4);
                    let page = page[span.start * 3..span.end * 3].chunks_exact(3);
                    if let Some(color) = color.filter(|_| follows) {
                        for ((o, p), c) in out.zip(page).zip(color[span.start * 3..span.end * 3].chunks_exact(3)) {
                            o.copy_from_slice(&[mix(c[2], p[2]), mix(c[1], p[1]), mix(c[0], p[0]), 255]);
                        }
                    } else {
                        for (o, p) in out.zip(page) {
                            o.copy_from_slice(&[p[2], p[1], p[0], 255]);
                        }
                    }
                }
            }
        });
    }

    /// Puts the colors already seen back into a newly painted page (`area` of the
    /// window), so only what the scroll brought in gets new ones.
    pub fn keep(&self, strip: Area, found: &Found, area: Area, fresh: &mut Frame) {
        if (area.w, area.h) != (fresh.width, fresh.height) || !inside(Area::full(fresh), fresh) {
            return;
        }
        let across = (strip.w as usize).div_ceil(TILE);
        let own = Area { x: 0, y: 0, ..self.area };
        // The rows of the strip both have, and whether each end is inside the new page.
        let (top, bottom) = (i64::from(found.at), i64::from(found.at) + i64::from(own.h));
        let new_top = i64::from(area.y) - i64::from(strip.y);
        let new_bottom = new_top + i64::from(area.h);
        let columns = area.x.max(strip.x)..(area.x + area.w).min(strip.x + strip.w);
        let w = fresh.width as usize;
        crate::par::rows(&mut fresh.rgb, w * 3, |first, part| {
            for (k, out) in part.chunks_mut(w * 3).enumerate() {
                let y = new_top + (first + k) as i64;
                if y < top.max(0) || y >= bottom.min(i64::from(strip.h)) {
                    continue;
                }
                let mut near = SEAM;
                if top > new_top {
                    near = near.min(y - top + 1);
                }
                if bottom < new_bottom {
                    near = near.min(bottom - y);
                }
                let color = line(&self.color, own, (y - top) as usize);
                let (a, rest) = (near as u32, (SEAM - near) as u32);
                for x in columns.clone() {
                    let own_x = (x - strip.x) as usize;
                    if found.tiles[y as usize / TILE * across + own_x / TILE] {
                        let o = &mut out[(x - area.x) as usize * 3..][..3];
                        for (o, c) in o.iter_mut().zip(&color[own_x * 3..][..3]) {
                            *o = ((u32::from(*c) * a + u32::from(*o) * rest + SEAM as u32 / 2) / SEAM as u32) as u8;
                        }
                    }
                }
            }
        });
    }
}

/// How fast the page moves and how late its colors are, measured as it goes.
pub struct Pace {
    /// (time of the capture in 100 ns, row of the page)
    seen: VecDeque<(i64, i32)>,
    delay_ms: f32,
}
impl Default for Pace {
    fn default() -> Self {
        Self { seen: VecDeque::new(), delay_ms: 20. }
    }
}
impl Pace {
    pub fn seen(&mut self, stamp: i64, at: i32) {
        if self.seen.back().is_none_or(|(last, _)| stamp > *last) {
            self.seen.push_back((stamp, at));
            while self.seen.len() > 2 && stamp - self.seen[0].0 > 600_000 {
                self.seen.pop_front();
            }
        }
    }
    /// From the capture to the colors on the screen: a longer time counts at once, a
    /// shorter one little by little.
    pub fn drawn(&mut self, delay_ms: f32) {
        self.delay_ms = if delay_ms > self.delay_ms { delay_ms } else { self.delay_ms + (delay_ms - self.delay_ms) * 0.1 };
    }
    /// Pixels the colors would trail the page by: the faster of the last step and the
    /// last few together, so starting to scroll fast shows at once.
    pub fn lag(&self) -> f32 {
        let Some(&(stamp, at)) = self.seen.back() else { return 0. };
        let speed = |from: &(i64, i32)| (at - from.1).abs() as f32 / ((stamp - from.0) as f32 / 10_000.).max(1.);
        let n = self.seen.len();
        if n < 2 {
            return 0.;
        }
        speed(&self.seen[n - 2]).max(speed(&self.seen[0])) * self.delay_ms
    }
}

/// Whether the colors show, from how far they would trail the page.
pub struct Gate {
    shown: bool,
    calm: Option<Instant>,
    since: Option<Instant>,
    wait: Duration,
}
impl Gate {
    pub fn new(shown: bool) -> Self {
        Self { shown, calm: None, since: None, wait: CALM }
    }
    pub fn shown(&self) -> bool {
        self.shown
    }
    pub fn step(&mut self, lag: f32, now: Instant) -> bool {
        if self.shown {
            if lag > HIDE_PX {
                self.shown = false;
                self.wait = if self.since.is_some_and(|t| now.duration_since(t) < JUST_BACK) { RESTLESS } else { CALM };
                self.calm = None;
            }
        } else if lag > SHOW_PX {
            self.calm = None;
        } else if now.duration_since(*self.calm.get_or_insert(now)) >= self.wait {
            self.shown = true;
            self.since = Some(now);
        }
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Area = Area { x: 0, y: 20, w: 400, h: 480 };
    const AREA: Area = Area { x: 40, y: 20, w: 320, h: 480 };

    /// A long page of panels with lines in them, `mark` making another one.
    fn long(mark: u32) -> Frame {
        let (w, h) = (AREA.w, 1600);
        let mut rgb = vec![250u8; (w * h * 3) as usize];
        let mut seed = 77 + mark;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        for _ in 0..700 {
            let (x, y, len, tall, v) = (next(w - 60), next(h - 30), 8 + next(50), 2 + next(24), next(200) as u8);
            for y in y..y + tall {
                for x in x..x + len {
                    let at = ((y * w + x) * 3) as usize;
                    rgb[at..at + 3].fill(v);
                }
            }
        }
        Frame { width: w, height: h, rgb }
    }
    /// The window with the page scrolled to row `top`, a dark surround, and what `over` draws.
    fn window(page: &Frame, top: u32, over: impl Fn(u32, u32) -> Option<[u8; 3]>) -> Frame {
        let (w, h) = (VIEW.w, VIEW.y + VIEW.h);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let inside = (AREA.x..AREA.x + AREA.w).contains(&x) && y >= VIEW.y;
                let own = inside.then(|| {
                    let at = (((y - VIEW.y + top) * page.width + x - AREA.x) * 3) as usize;
                    [page.rgb[at], page.rgb[at + 1], page.rgb[at + 2]]
                });
                rgb.extend(over(x, y).or(own).unwrap_or([24; 3]));
            }
        }
        Frame { width: w, height: h, rgb }
    }
    fn tinted(page: &Frame, by: [u8; 3]) -> Frame {
        let rgb = page.rgb.chunks_exact(3).flat_map(|p| [0, 1, 2].map(|c| (u16::from(p[c]) * u16::from(by[c]) / 255) as u8)).collect();
        Frame { width: page.width, height: page.height, rgb }
    }
    const RED: [u8; 3] = [255, 160, 160];
    const BLUE: [u8; 3] = [160, 160, 255];
    fn base(page: &Frame, top: u32) -> Base {
        let own = AREA.extract(&window(page, top, |_, _| None));
        let color = tinted(&own, RED);
        Base::new(AREA, Arc::new(own), color).unwrap()
    }
    fn plain(_: u32, _: u32) -> Option<[u8; 3]> {
        None
    }

    #[test]
    fn the_scrolled_page_is_found_to_the_pixel_in_both_directions() {
        let page = long(0);
        let base = base(&page, 500);
        let strip = base.strip(VIEW);
        for top in [500u32, 501, 497, 510, 463, 600, 380, 850, 150] {
            let now = window(&page, top, plain);
            let found = base.locate(&now, strip).unwrap_or_else(|| panic!("{top}"));
            assert_eq!(found.at, 500 - top as i32);
            assert_eq!(base.still(&now, strip, 0), top == 500, "{top}");
            assert!(base.still(&now, strip, found.at), "{top}");
        }
        // Next to nothing of it is left.
        assert!(base.locate(&window(&page, 960, plain), strip).is_none());
    }

    #[test]
    fn what_cannot_be_placed_for_certain_is_not_followed() {
        let page = long(0);
        let known = base(&page, 500);
        let strip = known.strip(VIEW);
        assert!(known.locate(&window(&long(5), 500, plain), strip).is_none(), "another page");
        let mut aside = window(&page, 480, plain);
        aside.rgb.rotate_right(9 * 3);
        assert!(known.locate(&aside, strip).is_none(), "moved sideways");
        let now = window(&page, 480, plain);
        let zoomed = window(&page, 480, |x, y| {
            let (x, y) = (200 + (x as i32 - 200) * 10 / 11, 260 + (y as i32 - 260) * 10 / 11);
            let at = ((y * VIEW.w as i32 + x) * 3) as usize;
            Some([now.rgb[at], now.rgb[at + 1], now.rgb[at + 2]])
        });
        assert!(known.locate(&zoomed, strip).is_none(), "zoomed");
        let blank = Frame { width: AREA.w, height: 1600, rgb: vec![245; (AREA.w * 1600 * 3) as usize] };
        assert!(base(&blank, 500).locate(&window(&blank, 480, plain), strip).is_none(), "blank");
        let bars = Frame {
            width: AREA.w,
            height: 1600,
            rgb: (0..1600 * AREA.w).flat_map(|i| [if i / AREA.w % 40 < 12 { 30 } else { 240 }; 3]).collect(),
        };
        assert!(base(&bars, 500).locate(&window(&bars, 490, plain), strip).is_none(), "a repeated pattern");
        assert!(known.locate(&window(&page, 480, |_, _| Some([0; 3])), strip).is_none(), "covered");
    }

    #[test]
    fn colors_move_with_the_page_and_stay_off_what_does_not() {
        let page = long(0);
        // A fixed header across the page, and a video changing in the middle of it.
        let over = |shade: u8| move |x: u32, y: u32| {
            if (20..84).contains(&y) {
                Some([if x / 7 % 2 == 0 { 200 } else { 60 }; 3])
            } else {
                ((136..232).contains(&x) && (276..340).contains(&y)).then(|| [((x * 7 + y * 13) as u8).wrapping_mul(shade); 3])
            }
        };
        let own = AREA.extract(&window(&page, 500, over(3)));
        let color = tinted(&own, RED);
        let base = Base::new(AREA, Arc::new(own), color).unwrap();
        let strip = base.strip(VIEW);
        let now = window(&page, 540, over(11));
        let found = base.locate(&now, strip).unwrap();
        assert_eq!(found.at, -40);
        let mut out = Vec::new();
        base.compose(&now, strip, &found, 255, &mut out);
        let pixel = |x: u32, y: u32| {
            let at = ((y * strip.w + x) * 4) as usize;
            [out[at + 2], out[at + 1], out[at]]
        };
        let captured = |x: u32, y: u32| {
            let at = (((y + strip.y) * now.width + x + strip.x) * 3) as usize;
            [now.rgb[at], now.rgb[at + 1], now.rgb[at + 2]]
        };
        let (mut colored, mut inside) = (0, 0);
        for y in 0..strip.h {
            for x in 0..strip.w {
                let (o, c) = (pixel(x, y), captured(x, y));
                let fixed = y < 64 || (96..192).contains(&x) && (256..320).contains(&y);
                if fixed || y >= 440 {
                    assert_eq!(o, c, "{x} {y}: not the page, or new");
                } else {
                    // Its lines are those of this capture, its color the page's.
                    assert_eq!(o[0], c[0], "{x} {y}");
                    inside += 1;
                    colored += u32::from(o != c || c[0] == 0);
                }
            }
        }
        assert!(colored * 100 > inside * 75, "{colored} of {inside}");
    }

    #[test]
    fn only_the_part_the_scroll_brought_in_is_painted_anew() {
        let page = long(0);
        let base = base(&page, 500);
        let strip = base.strip(VIEW);
        let now = window(&page, 620, plain);
        let found = base.locate(&now, strip).unwrap();
        let own = AREA.extract(&now);
        let mut fresh = tinted(&own, BLUE);
        base.keep(strip, &found, AREA, &mut fresh);
        let (old, new) = (tinted(&own, RED), tinted(&own, BLUE));
        let row = |f: &Frame, y: usize| f.rgb[y * f.width as usize * 3..][..f.width as usize * 3].to_vec();
        for y in 0..480 {
            let expected = if y < 360 - SEAM as usize { &old } else if y >= 360 { &new } else { continue };
            assert!(row(&fresh, y) == row(expected, y), "{y}");
        }
        // Scrolled back up: the new part is above, and the page is narrower now.
        let now = window(&page, 400, plain);
        let found = base.locate(&now, strip).unwrap();
        let narrow = Area { x: AREA.x + 10, y: AREA.y + 5, w: 200, h: 470 };
        let own = narrow.extract(&now);
        let mut fresh = tinted(&own, BLUE);
        base.keep(strip, &found, narrow, &mut fresh);
        assert!(row(&fresh, 94) == row(&tinted(&own, BLUE), 94));
        assert!(row(&fresh, 100 - 5 + SEAM as usize) == row(&tinted(&own, RED), 100 - 5 + SEAM as usize));
    }

    #[test]
    fn colors_go_when_they_would_trail_too_far_and_do_not_blink() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Ten captures 60 times a second at so many pixels each, drawn after so long.
        let lag = |step: i32, delay: f32| {
            let mut pace = Pace::default();
            for i in 0..10 {
                pace.seen(i64::from(i) * 166_667, i * step);
                pace.drawn(delay);
            }
            pace.lag()
        };
        assert!(lag(5, 17.) < SHOW_PX, "300 px/s in a small window");
        assert!(lag(30, 17.) > HIDE_PX, "1800 px/s");
        assert!(lag(5, 70.) > HIDE_PX, "the same 300 px/s where drawing takes longer");
        assert_eq!(lag(0, 70.), 0.);

        let mut gate = Gate::new(true);
        // Between the two limits nothing changes, whichever side it came from.
        assert!(gate.step(9.9, at(0)) && !gate.step(10.1, at(16)));
        for ms in 32..400 {
            assert!(!gate.step(if ms % 2 == 0 { 9. } else { 6.5 }, at(ms)));
        }
        assert!(!gate.step(0., at(400)) && !gate.step(3., at(499)) && gate.step(0., at(500)));
        // Taken away again right after coming back: it takes longer to return.
        assert!(!gate.step(20., at(700)) && !gate.step(0., at(720)) && !gate.step(0., at(1019)));
        assert!(gate.step(0., at(1020)));
        assert!(gate.shown());

        // One fast step counts at once, one late frame too, and it wears off.
        let mut pace = Pace::default();
        for i in 0..6 {
            pace.seen(i * 166_667, 2 * i as i32);
        }
        pace.seen(6 * 166_667, 40);
        assert!(pace.lag() > HIDE_PX);
        pace.drawn(60.);
        assert_eq!(pace.delay_ms, 60.);
        for _ in 0..40 {
            pace.drawn(17.);
        }
        assert!(pace.delay_ms < 18.);
    }
}