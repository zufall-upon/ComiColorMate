//! The detection check shown for a few seconds after a light-mode threshold
//! changes: a faint box per detected face and body with its score, and for
//! people above the threshold whether the "auto" modes count them (H = head,
//! S = shaft, P = hip; a ring means yes, a cross means no). No setting turns
//! it on: it appears by itself after a slider moves and fades out.

/// One page's raw detector output, in the analysed frame's pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Judged {
    pub exact: String,
    pub width: u32,
    pub height: u32,
    pub faces: Vec<(f32, [f32; 4])>,
    pub bodies: Vec<(f32, [f32; 4])>,
}

/// The values the boxes are judged against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub face_score: f32,
    pub body_score: f32,
    /// Score at which the auto modes trust a person.
    pub auto_score: f32,
}

/// How long the boxes stay, then how long they take to fade.
pub const HOLD_SECONDS: f32 = 3.0;
pub const FADE_SECONDS: f32 = 1.0;

/// Opacity `seconds` after the boxes appeared; None once they are gone.
pub fn opacity(seconds: f32) -> Option<f32> {
    if seconds < HOLD_SECONDS {
        Some(1.)
    } else if seconds < HOLD_SECONDS + FADE_SECONDS {
        Some(1. - (seconds - HOLD_SECONDS) / FADE_SECONDS)
    } else {
        None
    }
}

const FACE: [u8; 3] = [90, 205, 255];
const BODY: [u8; 3] = [120, 225, 120];
const BELOW: [u8; 3] = [170, 170, 170];
const YES: [u8; 3] = [110, 235, 120];
const NO: [u8; 3] = [255, 110, 100];
const TEXT: [u8; 3] = [240, 240, 240];

/// Glyphs: width, then rows (high bit first).
fn glyph(c: char) -> (usize, [u8; 5]) {
    match c {
        '0' => (3, [0b111, 0b101, 0b101, 0b101, 0b111]),
        '1' => (3, [0b010, 0b110, 0b010, 0b010, 0b111]),
        '2' => (3, [0b111, 0b001, 0b111, 0b100, 0b111]),
        '3' => (3, [0b111, 0b001, 0b111, 0b001, 0b111]),
        '4' => (3, [0b101, 0b101, 0b111, 0b001, 0b001]),
        '5' => (3, [0b111, 0b100, 0b111, 0b001, 0b111]),
        '6' => (3, [0b111, 0b100, 0b111, 0b101, 0b111]),
        '7' => (3, [0b111, 0b001, 0b001, 0b001, 0b001]),
        '8' => (3, [0b111, 0b101, 0b111, 0b101, 0b111]),
        '9' => (3, [0b111, 0b101, 0b111, 0b001, 0b111]),
        '.' => (1, [0, 0, 0, 0, 1]),
        'H' => (3, [0b101, 0b101, 0b111, 0b101, 0b101]),
        'S' => (3, [0b011, 0b100, 0b010, 0b001, 0b110]),
        'P' => (3, [0b110, 0b101, 0b110, 0b100, 0b100]),
        'o' => (5, [0b01110, 0b10001, 0b10001, 0b10001, 0b01110]),
        'x' => (5, [0b10001, 0b01010, 0b00100, 0b01010, 0b10001]),
        _ => (2, [0; 5]),
    }
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    /// Premultiplied BGRA, source over.
    fn put(&mut self, x: i64, y: i64, rgb: [u8; 3], a: u8) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let i = (y as usize * self.w + x as usize) * 4;
        let keep = 255 - a as u32;
        let pre = |c: u8| (c as u32 * a as u32 / 255) as u8;
        let px = &mut self.px;
        px[i] = pre(rgb[2]) + (px[i] as u32 * keep / 255) as u8;
        px[i + 1] = pre(rgb[1]) + (px[i + 1] as u32 * keep / 255) as u8;
        px[i + 2] = pre(rgb[0]) + (px[i + 2] as u32 * keep / 255) as u8;
        px[i + 3] = a + (px[i + 3] as u32 * keep / 255) as u8;
    }
    fn fill(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, rgb: [u8; 3], a: u8) {
        for y in y0.max(0)..y1.min(self.h as i64) {
            for x in x0.max(0)..x1.min(self.w as i64) {
                self.put(x, y, rgb, a);
            }
        }
    }
    /// An outline `t` pixels thick; dashed for boxes below the threshold.
    fn outline(&mut self, b: [i64; 4], t: i64, rgb: [u8; 3], a: u8, dashed: bool) {
        let dash = |p: i64| !dashed || (p / (4 * t)) % 2 == 0;
        for x in b[0]..b[2] {
            if dash(x - b[0]) {
                self.fill(x, b[1], x + 1, b[1] + t, rgb, a);
                self.fill(x, b[3] - t, x + 1, b[3], rgb, a);
            }
        }
        for y in b[1]..b[3] {
            if dash(y - b[1]) {
                self.fill(b[0], y, b[0] + t, y + 1, rgb, a);
                self.fill(b[2] - t, y, b[2], y + 1, rgb, a);
            }
        }
    }
    fn text_width(parts: &[(String, [u8; 3])], s: i64) -> i64 {
        let chars: Vec<char> = parts.iter().flat_map(|(t, _)| t.chars()).collect();
        chars.iter().map(|&c| (glyph(c).0 as i64 + 1) * s).sum::<i64>() - s
    }
    fn text(&mut self, x: i64, y: i64, parts: &[(String, [u8; 3])], s: i64) {
        let mut cx = x;
        for (t, rgb) in parts {
            for c in t.chars() {
                let (gw, rows) = glyph(c);
                for (gy, bits) in rows.iter().enumerate() {
                    for gx in 0..gw {
                        if bits >> (gw - 1 - gx) & 1 == 1 {
                            self.fill(cx + gx as i64 * s, y + gy as i64 * s, cx + (gx as i64 + 1) * s, y + (gy as i64 + 1) * s, *rgb, 235);
                        }
                    }
                }
                cx += (gw as i64 + 1) * s;
            }
        }
    }
    /// A label on a faint dark plate at the box's top left, inside the page.
    fn label(&mut self, b: [i64; 4], parts: &[(String, [u8; 3])], s: i64) {
        let (tw, th) = (Self::text_width(parts, s), 5 * s);
        let pad = s;
        let x = b[0].clamp(0, (self.w as i64 - tw - 2 * pad).max(0));
        let y = if b[1] - th - 2 * pad >= 0 { b[1] - th - 2 * pad } else { b[1] };
        self.fill(x, y, x + tw + 2 * pad, y + th + 2 * pad, [0, 0, 0], 130);
        self.text(x + pad, y + pad, parts, s);
    }
}

fn mark(on: bool) -> (String, [u8; 3]) {
    (if on { "o" } else { "x" }.to_owned(), if on { YES } else { NO })
}

/// The boxes for an area of `w` x `h` screen pixels showing the analysed
/// frame, with letters `scale` pixels per design pixel. Premultiplied BGRA.
pub fn draw(j: &Judged, limits: Limits, w: usize, h: usize, scale: usize) -> Vec<u8> {
    let mut c = Canvas { w, h, px: vec![0; w * h * 4] };
    let (sx, sy) = (w as f32 / j.width.max(1) as f32, h as f32 / j.height.max(1) as f32);
    let to_screen = |b: &[f32; 4]| -> [i64; 4] {
        [(b[0] * sx) as i64, (b[1] * sy) as i64, (b[2] * sx) as i64, (b[3] * sy) as i64]
    };
    let s = scale.max(1) as i64;
    let t = s / 2 + 1;
    // Candidates far below the threshold would only clutter the page.
    let shown = |score: f32, limit: f32| score >= (limit - 0.2).max(0.1);
    let score = |v: f32| format!("{:.2}", v.clamp(0., 0.99));
    for &(v, b) in j.bodies.iter().filter(|(v, _)| shown(*v, limits.body_score)) {
        let b = to_screen(&b);
        let used = v >= limits.body_score;
        c.outline(b, t, if used { BODY } else { BELOW }, if used { 150 } else { 110 }, !used);
        let mut parts = vec![(score(v), if used { TEXT } else { BELOW })];
        if used {
            let sure = v >= limits.auto_score;
            parts.extend([(" S".into(), TEXT), mark(sure), (" P".into(), TEXT), mark(sure)]);
        }
        c.label(b, &parts, s);
    }
    for &(v, b) in j.faces.iter().filter(|(v, _)| shown(*v, limits.face_score)) {
        let b = to_screen(&b);
        let used = v >= limits.face_score;
        c.outline(b, t, if used { FACE } else { BELOW }, if used { 160 } else { 110 }, !used);
        let mut parts = vec![(score(v), if used { TEXT } else { BELOW })];
        if used {
            parts.extend([(" H".into(), TEXT), mark(v >= limits.auto_score)]);
        }
        c.label(b, &parts, s);
    }
    c.px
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

    type Key = (i32, i32, u32, u32, String, [u32; 3]);

    #[derive(Default)]
    struct State {
        hwnd: Handle,
        /// What the window holds now, and the opacity it was last given.
        shown: Option<(Key, u8)>,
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
                    let name = wide("ComiColorMateJudge");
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

    fn hide() {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            if s.hwnd != 0 && s.shown.take().is_some() {
                unsafe {
                    ShowWindow(s.hwnd, 0);
                }
            }
        });
    }

    /// Lays the boxes over the reader's page area (screen pixels, owned by
    /// `reader`) at `opacity`, or hides them for None.
    pub fn show(target: Option<(Handle, i32, i32, u32, u32)>, judged: Option<(&Judged, Limits)>, opacity: f32) {
        let (Some((reader, x, y, w, h)), Some((j, limits))) = (target, judged) else {
            hide();
            return;
        };
        if w == 0 || h == 0 || opacity <= 0. {
            hide();
            return;
        }
        let hwnd = window();
        if hwnd == 0 {
            return;
        }
        let alpha = (opacity.clamp(0., 1.) * 255.).round() as u8;
        let key: Key = (x, y, w, h, j.exact.clone(), [limits.face_score.to_bits(), limits.body_score.to_bits(), limits.auto_score.to_bits()]);
        let same = STATE.with(|s| s.borrow().shown.as_ref().map(|(k, a)| (*k == key, *a)));
        match same {
            Some((true, a)) if a == alpha => return,
            Some((true, _)) => unsafe {
                // Same picture: only the opacity changes.
                let blend = Blend { op: 0, flags: 0, alpha, format: 1 };
                UpdateLayeredWindow(hwnd, 0, std::ptr::null(), std::ptr::null(), 0, std::ptr::null(), 0, &blend, 2);
                STATE.with(|s| s.borrow_mut().shown = Some((key, alpha)));
                return;
            },
            _ => {}
        }
        let dpi = unsafe { GetDpiForWindow(reader) }.max(96);
        let scale = ((dpi as f32 / 96. * 2.).round() as usize).max(2);
        let pixels = draw(j, limits, w as usize, h as usize, scale);
        unsafe {
            let screen = GetDC(0);
            let mem = CreateCompatibleDC(screen);
            let info = BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32, width: w as i32, height: -(h as i32),
                planes: 1, bit_count: 32, compression: 0, size_image: 0, x_ppm: 0, y_ppm: 0, clr_used: 0, clr_important: 0,
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem, &info, 0, &mut bits, 0, 0);
            if bitmap != 0 && !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits, pixels.len());
                let old = SelectObject(mem, bitmap);
                let pos = Point { x, y };
                let size = Size { cx: w as i32, cy: h as i32 };
                let origin = Point { x: 0, y: 0 };
                let blend = Blend { op: 0, flags: 0, alpha, format: 1 }; // AC_SRC_ALPHA
                UpdateLayeredWindow(hwnd, screen, &pos, &size, mem, &origin, 0, &blend, 2); // ULW_ALPHA
                SelectObject(mem, old);
                DeleteObject(bitmap);
            }
            DeleteDC(mem);
            ReleaseDC(0, screen);
            // Above the overlay, without taking focus.
            SetWindowPos(hwnd, -1, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010 | 0x0040);
        }
        STATE.with(|s| s.borrow_mut().shown = Some((key, alpha)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Judged {
        Judged {
            exact: "p".into(),
            width: 200,
            height: 100,
            faces: vec![(0.72, [20., 20., 60., 60.]), (0.30, [120., 20., 150., 50.]), (0.05, [0., 0., 5., 5.])],
            bodies: vec![(0.55, [10., 10., 90., 95.])],
        }
    }
    const LIMITS: Limits = Limits { face_score: 0.35, body_score: 0.5, auto_score: 0.6 };

    #[test]
    fn draws_boxes_for_people_near_or_above_the_threshold() {
        let px = draw(&page(), LIMITS, 400, 200, 2);
        assert_eq!(px.len(), 400 * 200 * 4);
        let at = |x: usize, y: usize| &px[(y * 400 + x) * 4..(y * 400 + x) * 4 + 4];
        // The used face's left edge (x 40 on screen) is drawn in the face color.
        assert!(at(40, 100)[3] > 0 && at(40, 100)[0] > at(40, 100)[2]);
        // Nothing inside the face box away from its edges.
        assert_eq!(at(80, 100)[3], 0);
        // Premultiplied throughout.
        assert!(px.chunks(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        // The tiny 0.05 candidate in the corner is left out.
        assert_eq!(at(2, 6)[3], 0);
    }

    #[test]
    fn holds_then_fades() {
        assert_eq!(opacity(0.), Some(1.));
        assert_eq!(opacity(2.9), Some(1.));
        assert!(opacity(3.5).is_some_and(|a| (a - 0.5).abs() < 1e-4));
        assert_eq!(opacity(4.1), None);
    }
}
