//! A small, faint meter at the top right of the reader while the app works:
//! one row per job, a gauge and a number, no words. It ignores the mouse and
//! never takes focus. The picture is drawn here pixel by pixel and handed to
//! a layered window, so it needs no fonts.

/// One row: the gauge's color, how full it is (None: busy, length unknown)
/// and the number shown beside it.
/// With `stages` the row is the stage strip instead of a gauge.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub color: [u8; 3],
    pub fraction: Option<f32>,
    pub number: u32,
    pub stages: Option<[Stage; 3]>,
    pub parts: Option<usize>,
    pub generation: bool,
}

/// One step of coloring -> motion -> AI loop, for the stage strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Turned off, or nothing to do on this page.
    Off,
    Waiting,
    Active,
    Done,
}

pub const COLOR: [u8; 3] = [255, 176, 64];
pub const MOTION: [u8; 3] = [80, 200, 230];
pub const AI: [u8; 3] = [240, 110, 220];
pub const AHEAD: [u8; 3] = [190, 190, 190];
/// `number` drawn as an "x": the job was skipped (read ahead refused for this book).
pub const SKIPPED: u32 = u32::MAX;
const BUSY: u32 = u32::MAX - 1;

impl Row {
    pub fn generation(fraction: Option<f32>) -> Self {
        Self { color: AI, fraction, number: BUSY, stages: None, parts: None, generation: true }
    }
    /// Show the total planned parts after the worker percentage.
    pub fn with_total_parts(mut self, total: Option<usize>) -> Self {
        self.parts = total.filter(|&n| (1..=99).contains(&n));
        self
    }

    fn is_generation(&self) -> bool { self.generation }

    fn label(&self) -> String {
        if self.is_generation() {
            let pct = self.fraction.filter(|f| f.is_finite() && *f >= 0.01).map(|f| (f.clamp(0., 1.) * 100.).floor().min(99.) as u32);
            return match (pct, self.parts) {
                (Some(pct), Some(total)) => format!("{pct}%/{total}"),
                (Some(pct), None) => format!("{pct}%"),
                (None, Some(total)) => format!("-/{total}"),
                (None, None) => String::new(),
            };
        }
        if self.number == BUSY {
            String::new()
        } else if self.number == SKIPPED {
            "x".to_string()
        } else {
            self.number.min(999).to_string()
        }
    }
}

/// The strip's colors, in stage order.
pub const STAGE_COLORS: [[u8; 3]; 3] = [COLOR, MOTION, AI];

const PAD: usize = 3;
const GAUGE_W: usize = 40;
const GAUGE_H: usize = 3;
const DIGIT_W: usize = 3;
const DIGIT_H: usize = 5;
const DIGITS: usize = 3;
const AI_DIGITS: usize = 5;
const ROW_H: usize = 7;
const GAP: usize = 2;

const FONT: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// Size in pixels at `scale` (whole pixels per design pixel).
fn columns(rows: &[Row]) -> usize {
    let wide = rows.iter().any(|r| r.parts.is_some_and(|n| n > 9));
    if rows.iter().any(Row::is_generation) { AI_DIGITS + usize::from(wide) } else { DIGITS }
}

pub fn size(rows: &[Row], scale: usize) -> (usize, usize) {
    let w = PAD + GAUGE_W + PAD + columns(rows) * (DIGIT_W + 1) - 1 + PAD;
    let h = PAD + rows.len() * ROW_H + rows.len().saturating_sub(1) * GAP + PAD;
    (w * scale, h * scale)
}

/// Premultiplied BGRA, top row first. `phase` (0..1) moves the busy gauges.
pub fn draw(rows: &[Row], scale: usize, phase: f32) -> (usize, usize, Vec<u8>) {
    let (w, h) = size(rows, scale);
    let mut px = vec![0u8; w * h * 4];
    let mut put = |x: usize, y: usize, rgb: [u8; 3], a: u8| {
        for dy in 0..scale {
            for dx in 0..scale {
                let (x, y) = (x * scale + dx, y * scale + dy);
                if x < w && y < h {
                    let i = (y * w + x) * 4;
                    let pre = |c: u8| (c as u32 * a as u32 / 255) as u8;
                    // Source over what is there (only the backdrop).
                    let keep = 255 - a as u32;
                    px[i] = pre(rgb[2]) + (px[i] as u32 * keep / 255) as u8;
                    px[i + 1] = pre(rgb[1]) + (px[i + 1] as u32 * keep / 255) as u8;
                    px[i + 2] = pre(rgb[0]) + (px[i + 2] as u32 * keep / 255) as u8;
                    px[i + 3] = a + (px[i + 3] as u32 * keep / 255) as u8;
                }
            }
        }
    };
    // A faint dark backdrop so it reads on white and black pages alike.
    let (dw, dh) = (w / scale, h / scale);
    for y in 0..dh {
        for x in 0..dw {
            let corner = (x == 0 || x == dw - 1) && (y == 0 || y == dh - 1);
            if !corner {
                put(x, y, [0, 0, 0], 96);
            }
        }
    }
    for (r, row) in rows.iter().enumerate() {
        let top = PAD + r * (ROW_H + GAP);
        if let Some(stages) = row.stages {
            // Three blocks with a gap: dim slot, color pulsing while active, solid when done.
            let (bw, bh) = ((GAUGE_W - 2 * 2) / 3, DIGIT_H);
            let by = top + (ROW_H - bh) / 2;
            let pulse = 0.5 + 0.5 * (phase * std::f32::consts::TAU).sin();
            for (i, stage) in stages.iter().enumerate() {
                let (rgb, a) = match stage {
                    Stage::Off => ([255, 255, 255], 22),
                    Stage::Waiting => ([255, 255, 255], 60),
                    Stage::Active => (STAGE_COLORS[i], (90. + 150. * pulse) as u8),
                    Stage::Done => (STAGE_COLORS[i], 235),
                };
                let bx = PAD + i * (bw + 2);
                for y in by..by + bh {
                    for x in bx..bx + bw {
                        put(x, y, rgb, a);
                    }
                }
            }
        } else {
            let gy = top + (ROW_H - GAUGE_H) / 2;
            for y in gy..gy + GAUGE_H {
                for x in PAD..PAD + GAUGE_W {
                    put(x, y, [255, 255, 255], 50);
                }
            }
            let (from, to) = match row.fraction {
                Some(f) => (0, (f.clamp(0., 1.) * GAUGE_W as f32).round() as usize),
                None => {
                    let len = GAUGE_W / 4;
                    let start = (phase.fract() * (GAUGE_W + len) as f32) as usize;
                    (start.saturating_sub(len), start.min(GAUGE_W))
                }
            };
            for y in gy..gy + GAUGE_H {
                for x in PAD + from..PAD + to {
                    put(x, y, row.color, 220);
                }
            }
        }
        let text = row.label();
        let dx0 = PAD + GAUGE_W + PAD + (columns(rows) - text.len()) * (DIGIT_W + 1);
        let dy0 = top + (ROW_H - DIGIT_H) / 2;
        for (i, ch) in text.bytes().enumerate() {
            let glyph = match ch {
                b'x' => [0b101, 0b101, 0b010, 0b101, 0b101],
                b'/' => [0b001, 0b001, 0b010, 0b100, 0b100],
                b'-' => [0, 0, 0b111, 0, 0],
                b'%' => [0b101, 0b001, 0b010, 0b100, 0b101],
                b'0'..=b'9' => FONT[(ch - b'0') as usize],
                _ => [0; 5],
            };
            for (y, bits) in glyph.iter().enumerate() {
                for x in 0..DIGIT_W {
                    if bits >> (DIGIT_W - 1 - x) & 1 == 1 {
                        put(dx0 + i * (DIGIT_W + 1) + x, dy0 + y, [235, 235, 235], 230);
                    }
                }
            }
        }
    }
    (w, h, px)
}

/// How far a job of unknown length has come, from how long the last ones took.
#[derive(Debug)]
pub struct Estimate {
    since: Option<std::time::Instant>,
    average: f32,
}

impl Estimate {
    pub fn new(seconds: f32) -> Self {
        Self { since: None, average: seconds }
    }
    /// Tracks `busy`; returns the progress while busy. Short jobs (cached
    /// pages) are not learned from and stay hidden.
    pub fn update(&mut self, busy: bool, now: std::time::Instant) -> Option<f32> {
        match (busy, self.since) {
            (true, None) => {
                self.since = Some(now);
                None
            }
            (true, Some(at)) => {
                let t = now.duration_since(at).as_secs_f32();
                (t >= 0.4).then(|| {
                    let relative = t / self.average.max(0.5);
                    // Soften the tail for slow pages instead of parking at 95%.
                    if relative <= 0.5 { relative } else { 1. - 0.25 / relative }
                })
            }
            (false, Some(at)) => {
                let t = now.duration_since(at).as_secs_f32();
                if t >= 0.4 {
                    self.average = self.average * 0.6 + t * 0.4;
                }
                self.since = None;
                None
            }
            (false, None) => None,
        }
    }
}

#[cfg(windows)]
pub use platform::show;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::cell::RefCell;

    type Handle = isize;
    type WndProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;

    #[repr(C)]
    struct WinClass {
        style: u32,
        proc_: Option<WndProc>,
        class_extra: i32,
        window_extra: i32,
        instance: Handle,
        icon: Handle,
        cursor: Handle,
        brush: Handle,
        menu: *const u16,
        name: *const u16,
    }
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Size {
        cx: i32,
        cy: i32,
    }
    #[repr(C)]
    struct Blend {
        op: u8,
        flags: u8,
        alpha: u8,
        format: u8,
    }
    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const WinClass) -> u16;
        fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                           parent: Handle, menu: Handle, instance: Handle, param: *mut std::ffi::c_void) -> Handle;
        fn DefWindowProcW(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> isize;
        fn ShowWindow(hwnd: Handle, how: i32) -> i32;
        fn UpdateLayeredWindow(hwnd: Handle, dst: Handle, pos: *const Point, size: *const Size, src: Handle,
                               src_pos: *const Point, key: u32, blend: *const Blend, flags: u32) -> i32;
        fn GetDC(hwnd: Handle) -> Handle;
        fn ReleaseDC(hwnd: Handle, dc: Handle) -> i32;
        fn GetDpiForWindow(hwnd: Handle) -> u32;
        fn SetWindowPos(hwnd: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(dc: Handle) -> Handle;
        fn CreateDIBSection(dc: Handle, info: *const BitmapInfoHeader, usage: u32, bits: *mut *mut u8,
                            section: Handle, offset: u32) -> Handle;
        fn SelectObject(dc: Handle, object: Handle) -> Handle;
        fn DeleteObject(object: Handle) -> i32;
        fn DeleteDC(dc: Handle) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Handle;
    }

    unsafe extern "system" fn proc_(hwnd: Handle, msg: u32, wp: usize, lp: isize) -> isize {
        if msg == 0x0084 {
            return -1; // WM_NCHITTEST: HTTRANSPARENT
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    #[derive(Default)]
    struct State {
        hwnd: Handle,
        shown: Option<(i32, i32, Vec<Row>, usize, u32)>,
    }
    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn window() -> Handle {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            if s.hwnd == 0 {
                unsafe {
                    let instance = GetModuleHandleW(std::ptr::null());
                    let name = wide("ComiColorMateMeter");
                    let class = WinClass {
                        style: 0, proc_: Some(proc_), class_extra: 0, window_extra: 0, instance,
                        icon: 0, cursor: 0, brush: 0, menu: std::ptr::null(), name: name.as_ptr(),
                    };
                    RegisterClassW(&class);
                    // LAYERED | TRANSPARENT | TOPMOST | TOOLWINDOW | NOACTIVATE, WS_POPUP
                    s.hwnd = CreateWindowExW(0x0008_0000 | 0x20 | 0x8 | 0x80 | 0x0800_0000, name.as_ptr(), name.as_ptr(),
                        0x8000_0000, 0, 0, 1, 1, 0, 0, instance, std::ptr::null_mut());
                }
            }
            s.hwnd
        })
    }

    /// Shows `rows` at the top right of `area` (screen pixels of the reader's
    /// page area, owned by `reader`), or hides the meter for None or no rows.
    pub fn show(target: Option<(Handle, i32, i32, u32, u32)>, rows: &[Row], phase: f32) {
        let Some((reader, x, y, w, _)) = target.filter(|_| !rows.is_empty()) else {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.hwnd != 0 && s.shown.take().is_some() {
                    unsafe {
                        ShowWindow(s.hwnd, 0);
                    }
                }
            });
            return;
        };
        let hwnd = window();
        if hwnd == 0 {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(reader) }.max(96);
        let scale = ((dpi as f32 / 96. * 2.).round() as usize).max(2);
        let (mw, _) = size(rows, scale);
        let margin = (8 * dpi / 96) as i32;
        let px = x + w as i32 - mw as i32 - margin;
        let py = y + margin;
        let step = (phase * 20.).floor() as u32;
        let moving = rows.iter().any(|r| r.fraction.is_none() || r.stages.is_some_and(|s| s.contains(&Stage::Active)));
        let key = (px, py, rows.to_vec(), scale, if moving { step } else { 0 });
        if STATE.with(|s| s.borrow().shown.as_ref() == Some(&key)) {
            return;
        }
        let (bw, bh, pixels) = draw(rows, scale, step as f32 / 20.);
        unsafe {
            let screen = GetDC(0);
            let mem = CreateCompatibleDC(screen);
            let info = BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32, width: bw as i32, height: -(bh as i32),
                planes: 1, bit_count: 32, compression: 0, size_image: 0, x_ppm: 0, y_ppm: 0, clr_used: 0, clr_important: 0,
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem, &info, 0, &mut bits, 0, 0);
            if bitmap != 0 && !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits, pixels.len());
                let old = SelectObject(mem, bitmap);
                let pos = Point { x: px, y: py };
                let size = Size { cx: bw as i32, cy: bh as i32 };
                let origin = Point { x: 0, y: 0 };
                let blend = Blend { op: 0, flags: 0, alpha: 255, format: 1 }; // AC_SRC_ALPHA
                UpdateLayeredWindow(hwnd, screen, &pos, &size, mem, &origin, 0, &blend, 2); // ULW_ALPHA
                SelectObject(mem, old);
                DeleteObject(bitmap);
            }
            DeleteDC(mem);
            ReleaseDC(0, screen);
            // Above the overlay, without taking focus.
            SetWindowPos(hwnd, -1, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010 | 0x0040); // TOPMOST; NOSIZE|NOMOVE|NOACTIVATE|SHOWWINDOW
        }
        STATE.with(|s| s.borrow_mut().shown = Some(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_gauges_and_digits() {
        let rows = [Row { color: COLOR, fraction: Some(0.5), number: 42, stages: None, parts: None, generation: false }, Row { color: AHEAD, fraction: None, number: 7, stages: None, parts: None, generation: false }];
        let (w, h, px) = draw(&rows, 2, 0.3);
        assert_eq!((w, h), size(&rows, 2));
        assert_eq!(px.len(), w * h * 4);
        // Premultiplied: no channel above alpha.
        assert!(px.chunks(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        // The first gauge is filled at its start and empty at its end.
        let at = |x: usize, y: usize| &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
        let gy = (PAD + (ROW_H - GAUGE_H) / 2) * 2;
        assert!(at((PAD + 1) * 2, gy)[2] > at((PAD + GAUGE_W - 2) * 2, gy)[2]);
    }

    #[test]
    fn a_skipped_job_shows_an_x_in_the_last_digit() {
        let (w, _, px) = draw(&[Row { color: MOTION, fraction: Some(0.), number: SKIPPED, stages: None, parts: None, generation: false }], 1, 0.);
        let lit = |x: usize, y: usize| px[(y * w + x) * 4 + 3] > 200;
        let (x0, y0) = (PAD + GAUGE_W + PAD + (DIGITS - 1) * (DIGIT_W + 1), PAD + (ROW_H - DIGIT_H) / 2);
        // Corners and the middle lit, the top middle dark.
        assert!(lit(x0, y0) && lit(x0 + 2, y0) && lit(x0 + 1, y0 + 2) && lit(x0, y0 + 4));
        assert!(!lit(x0 + 1, y0));
    }

    #[test]
    fn stage_strip_shows_done_active_and_off() {
        let strip = Row { color: AI, fraction: None, number: 2, stages: Some([Stage::Done, Stage::Active, Stage::Off]), parts: None, generation: false };
        let (w, _, px) = draw(&[strip], 2, 0.25);
        let at = |x: usize, y: usize| &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
        let (bw, y) = ((GAUGE_W - 4) / 3, (PAD + 3) * 2);
        let (done, active, off) = (at((PAD + 1) * 2, y), at((PAD + bw + 3) * 2, y), at((PAD + 2 * bw + 5) * 2, y));
        // Done is the coloring orange (red over blue, BGRA), active the motion cyan at full pulse, off barely lit.
        assert!(done[2] > done[0] + 60);
        assert!(active[0] > active[2] + 60);
        assert!(off[3] < done[3] && off[3] < active[3]);
    }

    #[test]
    fn estimates_from_earlier_jobs() {
        use std::time::{Duration, Instant};
        let mut e = Estimate::new(4.);
        let t0 = Instant::now();
        assert_eq!(e.update(true, t0), None);
        assert_eq!(e.update(true, t0 + Duration::from_millis(200)), None);
        assert_eq!(e.update(true, t0 + Duration::from_secs(2)), Some(0.5));
        let late = e.update(true, t0 + Duration::from_secs(9)).unwrap();
        assert!(late < e.update(true, t0 + Duration::from_secs(10)).unwrap());
        e.update(false, t0 + Duration::from_secs(10));
        assert!((e.average - 6.4).abs() < 1e-4);
    }
}

#[cfg(test)]
#[test]
fn part_count_fits_meter_even_when_worker_has_no_estimate() {
    let row = Row::generation(None).with_total_parts(Some(3));
    assert_eq!(row.label(), "-/3");
    assert!(!draw(&[row], 1, 0.).2.is_empty());
    assert_eq!(Row::generation(Some(0.5)).with_total_parts(None).label(), "50%");
}

#[cfg(test)]
#[test]
fn worker_progress_is_visible_before_the_first_part_finishes() {
    let row = Row::generation(Some(0.63)).with_total_parts(Some(4));
    assert_eq!(row.label(), "63%/4");
    let (w, h, px) = draw(&[row], 2, 0.);
    assert_eq!(px.len(), w * h * 4);
    let finishing = Row::generation(Some(1.)).with_total_parts(Some(4));
    assert_eq!(finishing.label(), "99%/4");
    assert_eq!(size(&[finishing], 2), (w, h));
    // Ten parts or more take one more column.
    let many = Row::generation(Some(0.63)).with_total_parts(Some(12));
    assert_eq!(many.label(), "63%/12");
    assert_eq!(columns(std::slice::from_ref(&many)), many.label().len());
    let (w2, h2, px) = draw(&[many], 2, 0.);
    assert_eq!((w2, h2, px.len()), (w + 2 * (DIGIT_W + 1), h, w2 * h2 * 4));
    assert_eq!(size(&[Row::generation(None).with_total_parts(Some(4))], 2), (w, h));
}

#[cfg(test)]
#[test]
fn pending_or_skipped_ai_rows_are_not_generation_percentages() {
    let waiting = Row { color: AI, fraction: Some(0.), number: 4, stages: None, parts: None, generation: false };
    let skipped = Row { number: SKIPPED, ..waiting.clone() };
    assert_eq!(waiting.label(), "4");
    assert_eq!(skipped.label(), "x");
    assert_eq!(columns(&[waiting, skipped]), DIGITS);
    assert_eq!(Row::generation(Some(0.009)).with_total_parts(Some(4)).label(), "-/4");
}
