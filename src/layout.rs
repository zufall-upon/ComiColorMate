//! Find a paper rectangle inside solid viewer margins, and split clear two-page spreads.
use crate::window::Frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Area {
    pub fn full(f: &Frame) -> Self {
        Self {
            x: 0,
            y: 0,
            w: f.width,
            h: f.height,
        }
    }
    pub fn extract(self, frame: &Frame) -> Frame {
        let mut rgb = Vec::with_capacity(self.w as usize * self.h as usize * 3);
        for y in self.y..self.y + self.h {
            let start = (y as usize * frame.width as usize + self.x as usize) * 3;
            rgb.extend_from_slice(&frame.rgb[start..start + self.w as usize * 3]);
        }
        Frame {
            width: self.w,
            height: self.h,
            rgb,
        }
    }
    pub fn write(self, target: &mut Frame, image: &Frame) {
        debug_assert_eq!((self.w, self.h), (image.width, image.height));
        for (dy, line) in image.rgb.chunks_exact(self.w as usize * 3).enumerate() {
            let start = ((self.y as usize + dy) * target.width as usize + self.x as usize) * 3;
            target.rgb[start..start + line.len()].copy_from_slice(line);
        }
    }
}

fn light(frame: &Frame, x: u32, y: u32) -> bool {
    let p = (y as usize * frame.width as usize + x as usize) * 3;
    u32::from(frame.rgb[p]) + u32::from(frame.rgb[p + 1]) * 2 + u32::from(frame.rgb[p + 2]) > 565
}

// Ignore short, isolated stretches of bright pixels e.g. viewer buttons on a dark toolbar.
fn interval(length: u32, mut active: impl FnMut(u32) -> bool) -> (u32, u32) {
    let mut best = (0, 0);
    let mut start = None;
    let mut last = 0;
    let max_gap = (length / 32).max(3);
    for i in 0..length {
        if active(i) {
            if start.is_none() {
                start = Some(i);
            }
            last = i;
        } else if let Some(s) = start {
            if i - last > max_gap {
                if last + 1 - s > best.1 - best.0 {
                    best = (s, last + 1);
                }
                start = None;
            }
        }
    }
    if let Some(s) = start {
        if last + 1 - s > best.1 - best.0 {
            best = (s, last + 1);
        }
    }
    best
}

// A dark NeeView caption contains enough bright glyphs to pass the ordinary
// paper detector. Find the end of its continuous flat background before
// cropping, so changing caption text isn't painted or included in cache keys.
fn caption_bottom(f: &Frame, first_bright: u32) -> u32 {
    let limit = (f.height / 10).min(80);
    if first_bright == 0 || first_bright >= limit {
        return 0;
    }
    let offset = |x: u32, y: u32| 3 * (y as usize * f.width as usize + x as usize);
    let anchor = offset(f.width * 7 / 8, 3);
    let bg = &f.rgb[anchor..anchor + 3];
    if bg.iter().copied().max().unwrap() > 110 {
        return 0;
    }
    let matches = |y| {
        (0..64)
            .filter(|x| {
                let i = offset((2 * x + 1) * f.width / 128, y);
                (0..3).all(|c| f.rgb[i + c].abs_diff(bg[c]) <= 3)
            })
            .count()
    };
    if matches(3) < 58 || matches(first_bright) < 32 {
        return 0;
    }
    (first_bright..limit)
        .find(|&y| matches(y) < 16 && matches(y + 1) < 16)
        .unwrap_or(0)
}

/// Height of a reader's own flat bar at the top (title and menu) or at the bottom
/// (page slider): 0 without one, None when a page of the same color hides its end.
pub fn bar(f: &Frame, bottom: bool) -> Option<u32> {
    // Row 3 is above the bar's text; its text and slider leave short gaps.
    const FIRST: u32 = 3;
    const GAP: u32 = 8;
    let limit = (f.height / 10).min(80);
    if f.width < 96 || limit < 2 * GAP {
        return Some(0);
    }
    let offset = |x: u32, d: u32| {
        let y = if bottom { f.height - 1 - d } else { d };
        3 * (y as usize * f.width as usize + x as usize)
    };
    let bg = [0, 1, 2].map(|c| {
        let mut row: Vec<u8> = (0..64).map(|x| f.rgb[offset((2 * x + 1) * f.width / 128, FIRST) + c]).collect();
        row.sort_unstable();
        row[32]
    });
    let matches = |d| {
        (0..64)
            .filter(|x| {
                let i = offset((2 * x + 1) * f.width / 128, d);
                (0..3).all(|c| f.rgb[i + c].abs_diff(bg[c]) <= 3)
            })
            .count()
    };
    if matches(FIRST) < 48 {
        return Some(0);
    }
    let mut last = FIRST;
    for d in FIRST..limit + GAP {
        if matches(d) >= 16 {
            last = d;
        } else if d - last >= GAP {
            return Some(last + 1);
        }
    }
    None
}

/// A quick number for the pixels in the rows of `rows`, to tell two captures apart.
pub fn print(f: &Frame, rows: Area) -> u64 {
    let line = f.width as usize * 3;
    let end = ((rows.y + rows.h) as usize * line).min(f.rgb.len());
    let bytes = &f.rgb[(rows.y as usize * line).min(end)..end];
    let mix = |sum: u64, v: u64| (sum ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    let chunks = bytes.chunks_exact(8);
    let rest = chunks.remainder().iter().fold(rows.h as u64, |s, b| mix(s, u64::from(*b)));
    chunks.fold(rest, |s, c| mix(s, u64::from_le_bytes(c.try_into().unwrap())))
}

pub fn paper(f: &Frame, neeview: bool) -> Area {
    if f.width < 96 || f.height < 96 {
        return Area::full(f);
    }
    // A conservative crop avoids chopping off a dark half of the artwork. A
    // completely dark page continues through the full-client fallback.
    let samples = 48;
    let (x0, x1) = interval(f.width, |x| {
        (0..samples)
            .filter(|&j| light(f, x, f.height * (12 + j * 76 / samples) / 100))
            .count()
            >= 6
    });
    if x1 - x0 < f.width / 4 {
        return Area::full(f);
    }
    let (y0, y1) = interval(f.height, |y| {
        (0..samples)
            .filter(|&j| light(f, x0 + (x1 - x0) * (4 + j * 92 / samples) / 100, y))
            .count()
            >= 9
    });
    if y1 - y0 < f.height / 2 {
        return Area::full(f);
    }
    // Only discard outside strips if predominantly flat, or dark all through
    // like a viewer's textured background (NeeView's while it has the focus,
    // grays 19-49: left in, it split the page wrongly); dark objects are still art.
    let flat_column = |x: u32| {
        let at = |j: u32| ((y0 + (y1 - y0 - 1) * j / 31) as usize * f.width as usize + x as usize) * 3;
        let b = (y0 as usize * f.width as usize + x as usize) * 3;
        let flat = (0..32).filter(|&j| (0..3).all(|c| f.rgb[at(j) + c].abs_diff(f.rgb[b + c]) < 15)).count() > 25;
        let dark = (0..32).filter(|&j| (0..3).all(|c| f.rgb[at(j) + c] <= 64)).count() > 30;
        flat || dark
    };
    let left = if x0 > 1 && flat_column(x0 / 2) { x0 } else { 0 };
    let right = if x1 + 1 < f.width && flat_column((x1 + f.width) / 2) {
        x1
    } else {
        f.width
    };
    // Horizontal cropping is only appropriate near the top/bottom UI bars.
    let top = if y0 < f.height / 5 { y0 } else { 0 };
    let top = if neeview {
        top.max(caption_bottom(f, top))
    } else {
        top
    };
    let bottom = if f.height - y1 < f.height / 7 {
        y1
    } else {
        f.height
    };
    Area {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    }
}

pub fn halves(frame: &Frame) -> [Area; 2] {
    let mid = frame.width / 2;
    [
        Area {
            x: 0,
            y: 0,
            w: mid,
            h: frame.height,
        },
        Area {
            x: mid,
            y: 0,
            w: frame.width - mid,
            h: frame.height,
        },
    ]
}

// Look for a continuous sheet in a browser page. The side samples distinguish
// a reader's dark surround from a white episode list directly below it.
pub fn embedded_paper(f: &Frame) -> Option<Area> {
    if f.width < 144 || f.height < 144 {
        return None;
    }
    let pixel = |x: u32, y: u32| {
        let i = 3 * (y as usize * f.width as usize + x as usize);
        let p = &f.rgb[i..i + 3];
        (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]))
    };
    let light_paper = |x, y| {
        let (lo, hi) = pixel(x, y);
        lo >= 92 && hi - lo <= 15
    };
    let surround = |x, y| {
        let (lo, hi) = pixel(x, y);
        hi <= 80 || hi - lo >= 22
    };
    const SAMPLES: u32 = 96;
    let has_margins = |y| {
        let side = |right: bool| {
            (1..=4)
                .filter(|&i| {
                    let x = f.width * i / 128;
                    surround(if right { f.width - 1 - x } else { x }, y)
                })
                .count()
                >= 2
        };
        side(false) && side(true)
    };
    let row_paper = |y| {
        (0..SAMPLES)
            .filter(|&i| light_paper((2 * i + 1) * f.width / (2 * SAMPLES), y))
            .count()
    };
    let (mut y0, mut y1) = interval(f.height, |y| has_margins(y) && row_paper(y) >= 15);
    if y1 - y0 < (f.height / 9).max(100) {
        return None;
    }
    // Tapered art may occupy just a few samples near either end of the sheet.
    while y0 > 0 && has_margins(y0 - 1) && row_paper(y0 - 1) >= 2 {
        y0 -= 1;
    }
    while y1 < f.height && has_margins(y1) && row_paper(y1) >= 2 {
        y1 += 1;
    }
    let (x0, x1) = interval(f.width, |x| {
        (0..SAMPLES)
            .filter(|&i| light_paper(x, y0 + (2 * i + 1) * (y1 - y0) / (2 * SAMPLES)))
            .count()
            >= 5
    });
    let w = x1 - x0;
    if w < (f.width / 6).max(100) {
        return None;
    }
    // A bright reply or label close to the image may have joined its vertical span.
    // Now that the sheet width is known, remove those colored-background rows.
    let neutral_row = |y| {
        (0..48)
            .filter(|i| {
                let (lo, hi) = pixel(x0 + (2 * i + 1) * w / 96, y);
                hi - lo <= 15
            })
            .count()
            >= 40
    };
    let untrimmed = y1 - y0;
    while y0 < y1 && !neutral_row(y0) {
        y0 += 1;
    }
    while y1 > y0 && !neutral_row(y1 - 1) {
        y1 -= 1;
    }
    let h = y1 - y0;
    if h < (f.height / 9).max(100)
        || h * 4 < untrimmed * 3
        || u64::from(w) * u64::from(h) * 24 < u64::from(f.width) * u64::from(f.height)
    {
        return None;
    }
    // Small light pictures of the page beneath can look out on a side and widen the sheet.
    let column = |x| (0..SAMPLES).filter(|&i| light_paper(x, y0 + (2 * i + 1) * h / (2 * SAMPLES))).count();
    let left = overhang(w / 32, |i| column(x0 + i));
    let right = overhang(w / 32, |i| column(x1 - 1 - i));
    Some(Area { x: x0 + left, y: y0, w: w - left - right, h })
}

/// How far to go in from a side until its lines, of 96 samples, turn to paper at once.
/// 0 if it is paper already, or if dark art reaches the side.
fn overhang(limit: u32, light: impl Fn(u32) -> usize) -> u32 {
    if light(0) >= 58 {
        return 0;
    }
    (1..=limit).find(|&i| light(i) >= 86).filter(|&i| light(i.saturating_sub(3)) < 58).unwrap_or(0)
}

#[cfg(test)]
mod embedded_tests {
    use super::*;

    #[test]
    fn isolates_embedded_paper_from_reply_text_and_episode_list() {
        let (w, h) = (420, 480);
        let mut frame = Frame {
            width: w,
            height: h,
            rgb: Vec::with_capacity((w * h * 3) as usize),
        };
        let art = Area {
            x: 26,
            y: 82,
            w: 368,
            h: 220,
        };
        for y in 0..h {
            for x in 0..w {
                let pixel =
                    if (art.y..art.y + art.h).contains(&y) && (art.x..art.x + art.w).contains(&x) {
                        if x % 31 < 3 && y % 19 > 5 {
                            [42; 3]
                        } else {
                            [240; 3]
                        }
                    } else if y >= 336 {
                        if (90..155).contains(&x) && y > 370 {
                            [200, 70, 50]
                        } else {
                            [255; 3]
                        }
                    } else if (y < 70 && x % 80 < 10 && y % 15 < 3)
                        || ((308..312).contains(&y) && x % 8 < 3)
                    {
                        [245; 3]
                    } else {
                        [38, 27, 12]
                    };
                frame.rgb.extend_from_slice(&pixel);
            }
        }
        assert_eq!(embedded_paper(&frame), Some(art));
        // A light picture of the page beneath looks out on the left.
        let mut wide = frame.clone();
        for y in 120..200 {
            for x in 17..26 {
                let i = 3 * (y * w + x) as usize;
                wide.rgb[i..i + 3].fill(240);
            }
        }
        assert_eq!(embedded_paper(&wide), Some(art));
        // Dark art up to the side of the sheet is part of it.
        for y in 82..230 {
            for x in 26..60 {
                let i = 3 * (y * w + x) as usize;
                frame.rgb[i..i + 3].fill(if x % 3 == 0 { 120 } else { 60 });
            }
        }
        assert_eq!(embedded_paper(&frame).map(|a| a.x), Some(27));
        frame.rgb.fill(255);
        assert_eq!(embedded_paper(&frame), None);
    }
    #[test]
    fn crops_a_dark_textured_viewer_background_like_a_flat_one() {
        // A white page on the left 60%, then NeeView's background: flat 28 gray
        // without the focus, a dark 19-49 texture with it. Both crop the same.
        let (w, h) = (500, 400);
        for textured in [false, true] {
            let mut frame = Frame { width: w, height: h, rgb: Vec::with_capacity((w * h * 3) as usize) };
            for y in 0..h {
                for x in 0..w {
                    let pixel = if x < 300 {
                        if x % 37 == 20 { [30; 3] } else { [245; 3] }
                    } else if textured {
                        [19 + ((x * 7 + y * 13) % 31) as u8, 19 + ((x * 5 + y * 3) % 23) as u8, 20 + ((x + y * 11) % 19) as u8]
                    } else {
                        [28; 3]
                    };
                    frame.rgb.extend_from_slice(&pixel);
                }
            }
            let area = paper(&frame, false);
            assert_eq!((area.x, area.w), (0, 300), "textured={textured}");
        }
    }
    #[test]
    fn finds_a_readers_own_bars_over_any_page() {
        let (w, h) = (1200, 900);
        let make = |bars: bool, page: &dyn Fn(u32, u32) -> [u8; 3]| {
            let mut f = Frame { width: w, height: h, rgb: Vec::with_capacity((w * h * 3) as usize) };
            for y in 0..h {
                for x in 0..w {
                    f.rgb.extend_from_slice(&match y {
                        // A long title, and a slider across the window.
                        0..=30 if bars => if (9..22).contains(&y) && x > 40 && (x / 3 + y / 2) % 2 == 0 { [230; 3] } else { [51; 3] },
                        874.. if bars => if (885..889).contains(&y) { [90; 3] } else { [51; 3] },
                        _ => page(x, y),
                    });
                }
            }
            (bar(&f, false), bar(&f, true))
        };
        let art = |x: u32, y: u32| -> [u8; 3] { [(x * 7 + y * 3) as u8, (x * 5 + y * 11) as u8, (x + y * 5) as u8] };
        let both = (Some(31), Some(26));
        assert_eq!(make(true, &art), both);
        assert_eq!(make(true, &|_, _| [0; 3]), both, "a black page");
        assert_eq!(make(true, &|_, _| [255; 3]), both, "a white page");
        assert_eq!(make(true, &|_, _| [51; 3]), (None, None), "a page like the bars");
        assert_eq!(make(false, &art), (Some(0), Some(0)));
    }
}
