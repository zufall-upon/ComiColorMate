//! Same shapes as ComiColorMate's `layout::Area` and `window::Frame`, so the
//! copied panel detector and the host app share types without conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Frame {
    pub fn crop(&self, a: Area) -> Self {
        let row = self.width as usize * 3;
        let (x, w) = (a.x as usize * 3, a.w as usize * 3);
        let rgb = (a.y as usize..(a.y + a.h) as usize).flat_map(|y| &self.rgb[y * row + x..y * row + x + w]).copied().collect();
        Self { width: a.w, height: a.h, rgb }
    }
}

impl Area {
    pub fn full(f: &Frame) -> Self {
        Self { x: 0, y: 0, w: f.width, h: f.height }
    }
}

/// Packed RGB, row-major.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// One 8-bit luminance plane.
pub struct Luma {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Luma {
    /// OpenCV's BGR2GRAY weights, which the cascade was trained with.
    pub fn from_frame(f: &Frame) -> Self {
        let px = f
            .rgb
            .chunks_exact(3)
            .map(|p| ((p[0] as u32 * 4899 + p[1] as u32 * 9617 + p[2] as u32 * 1868 + 8192) >> 14) as u8)
            .collect();
        Self { w: f.width as usize, h: f.height as usize, px }
    }
    pub fn crop(&self, a: Area) -> Self {
        let mut px = Vec::with_capacity(a.w as usize * a.h as usize);
        for y in a.y as usize..(a.y + a.h) as usize {
            let s = y * self.w + a.x as usize;
            px.extend_from_slice(&self.px[s..s + a.w as usize]);
        }
        Self { w: a.w as usize, h: a.h as usize, px }
    }
    /// Bilinear resize with half-pixel centres (cv2.INTER_LINEAR for downscaling by < 2).
    pub fn resize(&self, nw: usize, nh: usize) -> Self {
        let (sx, sy) = (self.w as f32 / nw as f32, self.h as f32 / nh as f32);
        let cols: Vec<(usize, usize, f32)> = (0..nw)
            .map(|x| {
                let f = ((x as f32 + 0.5) * sx - 0.5).max(0.);
                let x0 = (f as usize).min(self.w - 1);
                (x0, (x0 + 1).min(self.w - 1), f - x0 as f32)
            })
            .collect();
        let mut px = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let f = ((y as f32 + 0.5) * sy - 0.5).max(0.);
            let y0 = (f as usize).min(self.h - 1);
            let y1 = (y0 + 1).min(self.h - 1);
            let fy = f - y0 as f32;
            let (r0, r1) = (&self.px[y0 * self.w..][..self.w], &self.px[y1 * self.w..][..self.w]);
            for &(x0, x1, fx) in &cols {
                let top = r0[x0] as f32 * (1. - fx) + r0[x1] as f32 * fx;
                let bot = r1[x0] as f32 * (1. - fx) + r1[x1] as f32 * fx;
                px.push((top * (1. - fy) + bot * fy + 0.5) as u8);
            }
        }
        Self { w: nw, h: nh, px }
    }
}
