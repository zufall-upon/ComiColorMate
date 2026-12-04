use super::*;

#[repr(C)]
struct Vertex {
    x: i32,
    y: i32,
    r: u16,
    g: u16,
    b: u16,
    a: u16,
}
#[link(name = "msimg32")]
unsafe extern "system" {
    fn GradientFill(
        dc: Handle,
        vertices: *const Vertex,
        count: u32,
        rectangles: *const [u32; 2],
        pairs: u32,
        mode: u32,
    ) -> Bool;
}
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(hwnd: Handle, attribute: u32, value: *mut Rect, bytes: u32) -> i32;
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) -> Handle;
    fn CombineRgn(destination: Handle, first: Handle, second: Handle, mode: i32) -> i32;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowRgn(hwnd: Handle, region: Handle, redraw: Bool) -> i32;
    fn GetDpiForWindow(hwnd: Handle) -> u32;
    fn IsZoomed(hwnd: Handle) -> Bool;
}

pub(super) fn paint(hwnd: Handle, dc: Handle) {
    let mut rect = Rect::default();
    unsafe { GetClientRect(hwnd, &mut rect) };
    let vertex = |x, y, [r, g, b]: [u8; 3]| Vertex {
        x,
        y,
        r: u16::from(r) << 8,
        g: u16::from(g) << 8,
        b: u16::from(b) << 8,
        a: 0,
    };
    let mid = rect.right / 2;
    let lavender = [190, 169, 219];
    let vertices = [
        vertex(0, 0, [126, 205, 192]),
        vertex(mid, rect.bottom, lavender),
        vertex(mid, 0, lavender),
        vertex(rect.right, rect.bottom, [245, 194, 155]),
    ];
    unsafe { GradientFill(dc, vertices.as_ptr(), 4, [[0, 1], [2, 3]].as_ptr(), 2, 0) };
}

impl Platform {
    pub fn show_reference_border(&mut self, view: &View) -> Result<(), String> {
        let mut rect = Rect::default();
        unsafe {
            if DwmGetWindowAttribute(view.hwnd, 9, &mut rect, size_of::<Rect>() as u32) < 0 {
                rect = Rect {
                    left: view.x,
                    top: view.y,
                    right: view.x + view.width as i32,
                    bottom: view.y + view.height as i32,
                };
            }
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            let dpi = GetDpiForWindow(view.hwnd).max(96) as i32;
            let line = (2 * dpi + 48) / 96;
            if w <= 2 * line || h <= 2 * line || GetForegroundWindow() != view.hwnd {
                return Ok(());
            }
            let diameter = if IsZoomed(view.hwnd) == 0 {
                16 * dpi / 96
            } else {
                0
            };
            let inner_diameter = (diameter - 2 * line).max(0);
            let ring = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
            let inner = CreateRoundRectRgn(
                line,
                line,
                w - line + 1,
                h - line + 1,
                inner_diameter,
                inner_diameter,
            );
            let shaped = ring != 0 && inner != 0 && CombineRgn(ring, ring, inner, 4) != 0;
            if inner != 0 {
                DeleteObject(inner);
            }
            if !shaped || SetWindowRgn(self.overlay, ring, 0) == 0 {
                if ring != 0 {
                    DeleteObject(ring);
                }
                return Err("配色取り込み枠の形状を設定できません".into());
            }
            // Windows owns the ring after SetWindowRgn succeeds. The hole also
            // excludes the entire reader interior from painting and hit testing.
            self.surface.reference_border = true;
            self.set_opacity(208)?;
            if SetWindowPos(
                self.overlay,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                w,
                h,
                0x0010 | 0x0040 | 0x0200,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            InvalidateRect(self.overlay, null(), 0);
            UpdateWindow(self.overlay);
        }
        Ok(())
    }

    pub(super) fn clear_reference_shape(&mut self) -> Result<(), String> {
        if self.surface.reference_border {
            self.hide();
            if unsafe { SetWindowRgn(self.overlay, 0, 0) } == 0 {
                return Err("配色取り込み枠を解除できません".into());
            }
            self.surface.reference_border = false;
        }
        Ok(())
    }
}
