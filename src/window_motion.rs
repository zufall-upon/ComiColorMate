use super::*;
use crate::layout::Area;
use crate::panel_motion::{Cue, Kind, Scene, Shape};
use std::f32::consts::{PI, TAU};
use std::time::Duration;

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> Handle;
    fn CombineRgn(result: Handle, first: Handle, second: Handle, mode: i32) -> i32;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowRgn(hwnd: Handle, region: Handle, redraw: Bool) -> i32;
}

#[derive(Default)]
pub(super) struct Patches {
    regions: Vec<Patch>,
}

struct Patch {
    area: Area,
    info: BitmapInfo,
    clean: Vec<u8>,
    pixels: Vec<u8>,
    weight_x: Vec<f32>,
    weight_y: Vec<f32>,
    animated: bool,
    sticker: Option<Sticker>,
    scene: Option<SceneRender>,
}

/// Head rotation (radians) and body translation for a character at
/// progress `u` of its motion; every motion starts and ends at rest.
fn puppet_motion(kind: Kind, u: f32, k: f32) -> (f32, f32, f32) {
    let env = (PI * u).sin();
    let wave = (TAU * u).sin();
    match kind {
        // Two bounces with a small head wobble.
        Kind::Happy => (2.5f32.to_radians() * (2. * TAU * u).sin(), 0., -7. * k * wave.abs()),
        // A quick jump, then still.
        Kind::Surprised => {
            let jump = if u < 0.4 { (PI * u / 0.4).sin() } else { 0. };
            (-2f32.to_radians() * jump, 0., -12. * k * jump)
        }
        // A trembling burst.
        Kind::Angry => (
            1.5f32.to_radians() * (10. * TAU * u).sin() * env,
            4. * k * (11. * TAU * u).sin() * env,
            0.,
        ),
        // The head droops and recovers.
        Kind::Sad => (4f32.to_radians() * env, 0., 3. * k * env),
        // A small, quick fidget with a tiny bob.
        Kind::Nervous => (
            1f32.to_radians() * (6. * TAU * u).sin() * env,
            2. * k * (8. * TAU * u).sin() * env,
            -1.5 * k * (2. * TAU * u).sin().abs(),
        ),
        // Breathing hard: four quick, shallow breaths and a small head sway.
        Kind::Flushed => {
            let breath = 0.5 - 0.5 * (4. * TAU * u).cos();
            (1.5f32.to_radians() * (2. * TAU * u).sin() * env, 0., -4. * k * breath)
        }
        // An unhurried head tilt with a slight sway.
        _ => (3.5f32.to_radians() * wave, 1.5 * k * wave, -1.5 * k * wave.abs()),
    }
}

struct PuppetRender {
    rect: (usize, usize, usize, usize),
    head: Vec<f32>,
    body: Vec<f32>,
    pivot: (f32, f32),
    scale: f32,
    kind: Kind,
    delay: f32,
}

struct DecalRender {
    rect: (usize, usize, usize, usize),
    clean: Vec<u8>,
    buffer: Vec<u8>,
    sticker: Sticker,
    kind: Kind,
    delay: f32,
}

/// A panel scene: per-pixel displacement from all characters, then lettering.
struct SceneRender {
    puppets: Vec<PuppetRender>,
    decals: Vec<DecalRender>,
    dx: Vec<f32>,
    dy: Vec<f32>,
}

fn sub_rect(area: Area, width: usize, height: usize) -> Option<(usize, usize, usize, usize)> {
    let r = (area.x as usize, area.y as usize, area.w as usize, area.h as usize);
    (r.2 >= 2 && r.3 >= 2 && r.0 + r.2 <= width && r.1 + r.3 <= height).then_some(r)
}

fn copy_rect(src: &[u8], stride: usize, rect: (usize, usize, usize, usize)) -> Vec<u8> {
    let (x, y, w, h) = rect;
    let mut out = Vec::with_capacity(w * h * 4);
    for row in y..y + h {
        let start = 4 * (row * stride + x);
        out.extend_from_slice(&src[start..start + 4 * w]);
    }
    out
}

impl SceneRender {
    fn new(scene: &Scene, clean: &[u8], width: usize, height: usize) -> Option<Self> {
        // Per-pixel weights of a panel-sized close-up are about a million
        // coverage lookups each; split by rows like the drawing (a page of
        // scenes from the cache stalled the app for 50-85 ms on one core).
        let grid = |shape: &Shape, w: usize, h: usize| -> Vec<f32> {
            let mut out = vec![0f32; w * h];
            rows_in_parallel(&mut out, w, 0, h, |y, row| {
                for (x, value) in row.iter_mut().enumerate() {
                    *value = shape.coverage((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
                }
            });
            out
        };
        let mut puppets = Vec::new();
        for p in &scene.puppets {
            let rect = sub_rect(p.rect, width, height)?;
            puppets.push(PuppetRender {
                rect,
                head: grid(&p.head, rect.2, rect.3),
                body: grid(&p.body, rect.2, rect.3),
                pivot: (p.pivot.0 as f32, p.pivot.1 as f32),
                scale: p.scale as f32 / 100.,
                kind: p.kind,
                delay: p.delay.as_secs_f32(),
            });
        }
        let mut decals = Vec::new();
        for d in &scene.decals {
            let rect = sub_rect(d.rect, width, height)?;
            let sub = copy_rect(clean, width, rect);
            decals.push(DecalRender {
                rect,
                sticker: Sticker::new(&sub, rect.2, rect.3, &d.alpha),
                buffer: sub.clone(),
                clean: sub,
                kind: d.kind,
                delay: d.delay.as_secs_f32(),
            });
        }
        Some(Self {
            puppets,
            decals,
            dx: vec![0.; width * height],
            dy: vec![0.; width * height],
        })
    }

    /// `ramp` (0..1) scales the characters' motion as it first fades in.
    fn draw(&mut self, clean: &[u8], pixels: &mut [u8], width: usize, height: usize, seconds: f32, ramp: f32) {
        let (w, h) = ((width - 1) as f32, (height - 1) as f32);
        // Lettering areas go back to the page first; active ones redraw below.
        for d in &self.decals {
            let (x, y, dw, dh) = d.rect;
            for row in y..y + dh {
                let s = 4 * (row * width + x);
                pixels[s..s + 4 * dw].copy_from_slice(&clean[s..s + 4 * dw]);
            }
        }
        for p in &self.puppets {
            let (x, y, pw, ph) = p.rect;
            for row in y..y + ph {
                let s = row * width + x;
                self.dx[s..s + pw].fill(0.);
                self.dy[s..s + pw].fill(0.);
            }
        }
        // Both passes work row by row on several cores: a panel-sized close-up
        // is about a million pixels, which took 40-46 ms per frame on one core
        // and stalled the whole tray app.
        for p in &self.puppets {
            let length = p.kind.length().as_secs_f32();
            let local = seconds - p.delay;
            if !(0. ..length).contains(&local) {
                continue;
            }
            let scale = p.scale.min(crate::panel_motion::size_limit());
            let (angle, mx, my) = puppet_motion(p.kind, local / length, scale);
            let (angle, mx, my) = (angle * ramp, mx * ramp, my * ramp);
            let (sin, cos) = angle.sin_cos();
            let (x, y, pw, ph) = p.rect;
            let (head, body, pivot) = (&p.head, &p.body, p.pivot);
            rows_in_parallel2(&mut self.dx, &mut self.dy, width, y, y + ph, |row, dx_row, dy_row| {
                let ry = row - y;
                for rx in 0..pw {
                    let i = ry * pw + rx;
                    let (hw, bw) = (head[i], body[i]);
                    if hw + bw < 0.002 {
                        continue;
                    }
                    let (ox, oy) = (rx as f32 - pivot.0, ry as f32 - pivot.1);
                    dx_row[x + rx] += hw * ((cos - 1.) * ox - sin * oy) + bw * mx;
                    dy_row[x + rx] += hw * (sin * ox + (cos - 1.) * oy) + bw * my;
                }
            });
        }
        let (dxs, dys) = (&self.dx, &self.dy);
        for p in &self.puppets {
            let (x, y, pw, _) = p.rect;
            rows_in_parallel(pixels, 4 * width, y, y + p.rect.3, |gy, row| {
                for gx in x..x + pw {
                    let g = gy * width + gx;
                    let (dx, dy) = (dxs[g], dys[g]);
                    let o = 4 * gx;
                    if dx.abs() < 0.01 && dy.abs() < 0.01 {
                        row[o..o + 3].copy_from_slice(&clean[4 * g..4 * g + 3]);
                        continue;
                    }
                    let sx = (gx as f32 - dx).clamp(0., w);
                    let sy = (gy as f32 - dy).clamp(0., h);
                    let (x0, y0) = (sx as usize, sy as usize);
                    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
                    let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
                    for c in 0..3 {
                        let at = |xx: usize, yy: usize| clean[4 * (yy * width + xx) + c] as f32;
                        let top = at(x0, y0) + fx * (at(x1, y0) - at(x0, y0));
                        let bottom = at(x0, y1) + fx * (at(x1, y1) - at(x0, y1));
                        row[o + c] = (top + fy * (bottom - top)).round() as u8;
                    }
                }
            });
        }
        for d in &mut self.decals {
            let length = d.kind.length().as_secs_f32();
            let local = seconds - d.delay;
            if !(0. ..length).contains(&local) {
                continue;
            }
            let (x, y, dw, dh) = d.rect;
            d.sticker.draw(&d.clean, &mut d.buffer, dw, dh, d.kind, local / length);
            for row in 0..dh {
                let s = 4 * ((y + row) * width + x);
                pixels[s..s + 4 * dw].copy_from_slice(&d.buffer[4 * row * dw..4 * (row + 1) * dw]);
            }
        }
    }
}

/// Worker threads for one frame: enough to split a close-up, few enough to
/// leave cores to the reader and the GPU driver.
fn frame_threads(rows: usize) -> (usize, usize) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
    let per = rows.div_ceil(threads).max(32);
    (rows.div_ceil(per), per)
}

/// Calls `f(row, row_slice)` for rows `y0..y1` of a row-major buffer, on several threads.
fn rows_in_parallel<T: Send>(buf: &mut [T], stride: usize, y0: usize, y1: usize,
                             f: impl Fn(usize, &mut [T]) + Sync) {
    if y1 <= y0 {
        return;
    }
    let (_, per) = frame_threads(y1 - y0);
    let part = &mut buf[y0 * stride..y1 * stride];
    std::thread::scope(|s| {
        for (k, chunk) in part.chunks_mut(per * stride).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (r, row) in chunk.chunks_mut(stride).enumerate() {
                    f(y0 + k * per + r, row);
                }
            });
        }
    });
}

/// Like `rows_in_parallel` for two buffers of the same layout.
fn rows_in_parallel2(a: &mut [f32], b: &mut [f32], stride: usize, y0: usize, y1: usize,
                     f: impl Fn(usize, &mut [f32], &mut [f32]) + Sync) {
    if y1 <= y0 {
        return;
    }
    let (_, per) = frame_threads(y1 - y0);
    let (pa, pb) = (&mut a[y0 * stride..y1 * stride], &mut b[y0 * stride..y1 * stride]);
    std::thread::scope(|s| {
        for (k, (ca, cb)) in pa.chunks_mut(per * stride).zip(pb.chunks_mut(per * stride)).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (r, (ra, rb)) in ca.chunks_mut(stride).zip(cb.chunks_mut(stride)).enumerate() {
                    f(y0 + k * per + r, ra, rb);
                }
            });
        }
    });
}

/// Lettering lifted off the page: the page with the lettering filled in from
/// its surroundings, and the lettering's coverage per pixel.
struct Sticker {
    base: Vec<u8>,
    alpha: Vec<f32>,
}

impl Sticker {
    fn new(clean: &[u8], width: usize, height: usize, shape: &Shape) -> Self {
        let mut alpha = vec![0f32; width * height];
        for y in 0..height {
            for x in 0..width {
                alpha[y * width + x] = shape.coverage(
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                );
            }
        }
        // Fill covered pixels inward from uncovered neighbors (onion peeling).
        let mut base = clean.to_vec();
        let mut known: Vec<bool> = alpha.iter().map(|&a| a < 0.05).collect();
        loop {
            let mut filled = Vec::new();
            for y in 0..height {
                for x in 0..width {
                    let i = y * width + x;
                    if known[i] {
                        continue;
                    }
                    let (mut sum, mut n) = ([0u32; 3], 0);
                    let neighbors = [
                        (x > 0).then(|| i - 1),
                        (x + 1 < width).then(|| i + 1),
                        (y > 0).then(|| i - width),
                        (y + 1 < height).then(|| i + width),
                    ];
                    for j in neighbors.into_iter().flatten().filter(|&j| known[j]) {
                        for c in 0..3 {
                            sum[c] += base[4 * j + c] as u32;
                        }
                        n += 1;
                    }
                    if n > 0 {
                        filled.push((i, sum.map(|v| (v / n) as u8)));
                    }
                }
            }
            if filled.is_empty() {
                break;
            }
            for (i, color) in filled {
                base[4 * i..4 * i + 3].copy_from_slice(&color);
                known[i] = true;
            }
        }
        Self { base, alpha }
    }

    /// Draws the lettering moved by `movement` at progress `t` over the base.
    fn draw(&self, clean: &[u8], pixels: &mut [u8], width: usize, height: usize, movement: Kind, t: f32) {
        let size = width.min(height) as f32;
        let envelope = (PI * t).sin();
        let (scale, dx, dy) = match movement {
            // Grow, overshoot slightly, settle.
            Kind::Pop => (1. + 0.16 * envelope * (1. + 0.35 * (TAU * t).sin()), 0., 0.),
            // Two quick hops.
            Kind::Hop => (1., 0., -(size * 0.10).clamp(3., 14.) * (TAU * t).sin().abs()),
            // A fast tremble that fades in and out.
            Kind::Shake => (1., (size * 0.04).clamp(2., 5.) * (TAU * 6. * t).sin() * envelope, 0.),
            _ => (1., 0., 0.),
        };
        let (cx, cy) = (width as f32 / 2., height as f32 / 2.);
        let (w, h) = ((width - 1) as f32, (height - 1) as f32);
        let sample = |data: &[u8], sx: f32, sy: f32, c: usize| {
            let (x0, y0) = (sx as usize, sy as usize);
            let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let at = |x: usize, y: usize| data[4 * (y * width + x) + c] as f32;
            let top = at(x0, y0) + fx * (at(x1, y0) - at(x0, y0));
            let bottom = at(x0, y1) + fx * (at(x1, y1) - at(x0, y1));
            top + fy * (bottom - top)
        };
        let coverage = |sx: f32, sy: f32| {
            let (x0, y0) = (sx as usize, sy as usize);
            let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let at = |x: usize, y: usize| self.alpha[y * width + x];
            let top = at(x0, y0) + fx * (at(x1, y0) - at(x0, y0));
            let bottom = at(x0, y1) + fx * (at(x1, y1) - at(x0, y1));
            top + fy * (bottom - top)
        };
        for y in 0..height {
            for x in 0..width {
                let i = 4 * (y * width + x);
                let sx = (x as f32 + 0.5 - cx - dx) / scale + cx - 0.5;
                let sy = (y as f32 + 0.5 - cy - dy) / scale + cy - 0.5;
                let inside = (0. ..=w).contains(&sx) && (0. ..=h).contains(&sy);
                let a = if inside { coverage(sx, sy) } else { 0. };
                for c in 0..3 {
                    let under = self.base[i + c] as f32;
                    pixels[i + c] = if a <= 0.001 {
                        self.base[i + c]
                    } else {
                        (under + a * (sample(clean, sx, sy, c) - under)).round() as u8
                    };
                }
            }
        }
    }
}

// The zero-weight boundary keeps panel edges and neighboring lettering fixed.
// Precompute the two factors once per grounded rectangle.
fn smooth(s: f32) -> f32 {
    let s = s.clamp(0., 1.);
    s * s * (3. - 2. * s)
}

/// Breathing lifts the head and shoulders (upper part of the area) as one
/// piece and fades out toward the chest, sides and edges.
fn breathe_weight(u: f32, v: f32) -> f32 {
    let vertical = if v < 0.12 {
        smooth(v / 0.12)
    } else if v < 0.6 {
        1.
    } else {
        smooth((1. - v) / 0.4)
    };
    let side = (2. * u - 1.).abs();
    let horizontal = if side < 0.45 { 1. } else { smooth((1. - side) / 0.55) };
    vertical * horizontal
}

fn taper(length: u32) -> Vec<f32> {
    (0..length)
        .map(|i| {
            if i == 0 || i + 1 == length {
                0.
            } else {
                (PI * i as f32 / (length - 1) as f32).sin().powi(2)
            }
        })
        .collect()
}

impl Patch {
    fn from_surface(surface: &Surface, area: Area) -> Option<Self> {
        let width = u32::try_from(surface.info.width).ok()?;
        let height = surface.info.height.unsigned_abs();
        if area.w < 3
            || area.h < 3
            || area.x.checked_add(area.w)? > width
            || area.y.checked_add(area.h)? > height
        {
            return None;
        }
        let stride = area.w as usize * 4;
        let mut clean = Vec::with_capacity(stride * area.h as usize);
        for y in area.y..area.y + area.h {
            let start = (y as usize * width as usize + area.x as usize) * 4;
            clean.extend_from_slice(surface.bgra.get(start..start + stride)?);
        }
        Some(Self {
            area,
            info: BitmapInfo::rgb32(area.w, area.h),
            pixels: clean.clone(),
            clean,
            weight_x: taper(area.w),
            weight_y: taper(area.h),
            animated: false,
            sticker: None,
            scene: None,
        })
    }

    fn with_scene(mut self, scene: Option<&Scene>) -> Option<Self> {
        if let Some(scene) = scene {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            self.scene = Some(SceneRender::new(scene, &self.clean, w, h)?);
        }
        Some(self)
    }

    fn with_shape(mut self, shape: Option<&Shape>) -> Self {
        if let Some(shape) = shape {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            self.sticker = Some(Sticker::new(&self.clean, w, h, shape));
        }
        self
    }

    fn rect(&self) -> Rect {
        Rect {
            left: self.area.x as i32,
            top: self.area.y as i32,
            right: (self.area.x + self.area.w) as i32,
            bottom: (self.area.y + self.area.h) as i32,
        }
    }

    fn draw(&mut self, cue: &Cue, elapsed: Duration) -> Option<Rect> {
        // The first movement fades in over FADE_IN so a page whose scenes arrive
        // at once (from the cache) does not jump into motion.
        const FADE_IN: f32 = 0.8;
        let since = elapsed.saturating_sub(cue.delay).as_secs_f32();
        let ramp = {
            let x = (since / FADE_IN).clamp(0., 1.);
            x * x * (3. - 2. * x)
        };
        // A looping cue (continuous pace) replays its own motion from its delay on.
        let elapsed = match cue.repeat {
            Some(period) if elapsed > cue.delay && !period.is_zero() => {
                let into = (elapsed - cue.delay).as_nanos() % period.as_nanos();
                cue.delay + Duration::from_nanos(into as u64)
            }
            _ => elapsed,
        };
        let Some(time) = elapsed.checked_sub(cue.delay) else {
            return self.restore();
        };
        let duration = cue.effect.duration();
        if time.is_zero() || time >= duration {
            return self.restore();
        }

        if let Some(scene) = &mut self.scene {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            scene.draw(&self.clean, &mut self.pixels, w, h, time.as_secs_f32(), ramp);
            self.animated = true;
            return Some(self.rect());
        }
        let t = time.as_secs_f32() / duration.as_secs_f32();
        if let Some(sticker) = &self.sticker {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            sticker.draw(&self.clean, &mut self.pixels, w, h, cue.effect.movement, t);
            self.animated = true;
            return Some(self.rect());
        }
        let pulse = (PI * t).sin();
        let (width, height) = (self.area.w as usize, self.area.h as usize);
        let (w, h) = ((width - 1) as f32, (height - 1) as f32);
        let movement = cue.effect.movement;
        let amplitude = if movement == Kind::Breathe {
            // Head to chest; a few pixels of head rise is what reads as breathing.
            (self.area.h as f32 * 0.02).clamp(2., 7.)
        } else {
            (self.area.w.min(self.area.h) as f32 * 0.055).clamp(2., 16.)
        };
        let phase = match movement {
            Kind::Sway | Kind::Bob => pulse * (TAU * t).sin(),
            _ => pulse,
        };
        for (y, row) in self
            .pixels
            .chunks_exact_mut(width * 4)
            .enumerate()
            .skip(1)
            .take(height - 2)
        {
            let v = y as f32 / h;
            for (x, pixel) in row.chunks_exact_mut(4).enumerate().skip(1).take(width - 2) {
                let u = x as f32 / w;
                let weight = if movement == Kind::Breathe {
                    breathe_weight(u, v)
                } else {
                    self.weight_y[y] * self.weight_x[x]
                };
                if movement == Kind::Glint {
                    // Sweep light over the existing surface, retaining solid black ink.
                    let band = (1. - ((u + 0.20 * v) - t * 1.20).abs() * 6.).max(0.);
                    let gain = band * weight * pulse * 0.85;
                    let idx = 4 * (y * width + x);
                    for c in 0..3 {
                        let src = self.clean[idx + c] as f32;
                        pixel[c] = (src + gain * src * (1. - src / 255.)).round() as u8;
                    }
                    continue;
                }
                let step = amplitude * weight * phase;
                let (dx, dy) = match movement {
                    Kind::Swim => (step, 0.18 * (2. * u - 1.) * step),
                    Kind::Sway => (step * (1. - v), 0.12 * step),
                    Kind::Bob | Kind::Lift | Kind::Breathe | Kind::Hop => (0., -step),
                    Kind::Ripple | Kind::Pop => ((2. * u - 1.) * step, (2. * v - 1.) * step),
                    Kind::Shake => (step * (TAU * 3. * t).sin(), 0.),
                    Kind::Nod => (-0.20 * (2. * v - 1.) * step, (1. - v) * step),
                    Kind::Glint => unreachable!(),
                    Kind::Calm | Kind::Happy | Kind::Surprised | Kind::Angry | Kind::Sad | Kind::Nervous
                    | Kind::Flushed | Kind::Scene => {
                        (0., -step)
                    }
                };
                let sx = (x as f32 - dx).clamp(0., w);
                let sy = (y as f32 - dy).clamp(0., h);
                let (x0, y0) = (sx as usize, sy as usize);
                let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
                let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
                let indices = [
                    y0 * width + x0,
                    y0 * width + x1,
                    y1 * width + x0,
                    y1 * width + x1,
                ];
                for c in 0..3 {
                    let [a, b, d, e] = indices.map(|i| self.clean[4 * i + c] as f32);
                    let top = a + fx * (b - a);
                    let bottom = d + fx * (e - d);
                    pixel[c] = (top + fy * (bottom - top)).round() as u8;
                }
            }
        }
        self.animated = true;
        Some(self.rect())
    }

    fn restore(&mut self) -> Option<Rect> {
        if !self.animated {
            return None;
        }
        self.pixels.copy_from_slice(&self.clean);
        self.animated = false;
        Some(self.rect())
    }
    fn paint(&self, dc: Handle) {
        paint_bitmap(
            dc,
            self.area.x as i32,
            self.area.y as i32,
            &self.info,
            &self.pixels,
        );
    }
}

fn paint_bitmap(dc: Handle, x: i32, y: i32, info: &BitmapInfo, pixels: &[u8]) {
    let h = info.height.unsigned_abs();
    unsafe {
        SetDIBitsToDevice(
            dc,
            x,
            y,
            info.width as u32,
            h,
            0,
            0,
            0,
            h,
            pixels.as_ptr(),
            info,
            0,
        );
    }
}

/// Edge segments covering `fraction` of the perimeter, clockwise from the
/// top-left corner: top, right, bottom (right to left), left (bottom up).
fn gauge_rects(width: i32, height: i32, fraction: f32) -> Vec<Rect> {
    let line = gauge_width(width, height);
    if width <= 2 * line || height <= 2 * line {
        return Vec::new();
    }
    let mut left = ((2 * (width + height)) as f32 * fraction.clamp(0., 1.)).round() as i32;
    let mut out = Vec::new();
    let mut take = |length: i32| {
        let used = left.clamp(0, length);
        left -= used;
        used
    };
    let top = take(width);
    if top > 0 {
        out.push(Rect { left: 0, top: 0, right: top, bottom: line });
    }
    let right = take(height);
    if right > 0 {
        out.push(Rect { left: width - line, top: 0, right: width, bottom: right });
    }
    let bottom = take(width);
    if bottom > 0 {
        out.push(Rect { left: width - bottom, top: height - line, right: width, bottom: height });
    }
    let side = take(height);
    if side > 0 {
        out.push(Rect { left: 0, top: height - side, right: line, bottom: height });
    }
    out
}

fn gauge_width(width: i32, height: i32) -> i32 {
    (width.min(height) / 500).clamp(2, 3)
}

impl Surface {
    /// Final lettering and expression passes replace individual scenes. Keep
    /// prepared rigs and their live pixels for every other panel.
    fn update_patches(&mut self, cues: &[Cue], replaced: &[usize]) -> Option<Vec<Rect>> {
        let mut updates = Vec::new();
        for (i, cue) in cues.iter().enumerate() {
            if self.motion.regions.get(i).is_some_and(|p|
                p.area == cue.effect.area() && !replaced.contains(&i))
            {
                continue;
            }
            let patch = Patch::from_surface(self, cue.effect.area())?
                .with_shape(cue.effect.shape.as_deref())
                .with_scene(cue.effect.scene.as_deref())?;
            updates.push((i, patch));
        }
        let mut dirty = Vec::new();
        for (i, patch) in updates {
            if let Some(old) = self.motion.regions.get_mut(i) {
                if old.animated {
                    dirty.push(old.rect());
                }
                *old = patch;
            } else {
                self.motion.regions.push(patch);
            }
        }
        Some(dirty)
    }

    pub(super) fn paint(&self, dc: Handle, dirty: &Rect) {
        let Some(fraction) = self.gauge else {
            self.paint_content(dc, dirty);
            return;
        };
        let (width, height) = (self.info.width, self.info.height.abs());
        // Ordinary motion repaints only the inside of a panel.
        let thickness = gauge_width(width, height);
        if dirty.left >= thickness && dirty.top >= thickness
            && dirty.right <= width - thickness && dirty.bottom <= height - thickness {
            self.paint_content(dc, dirty);
            return;
        }
        // COLORREF is 0x00BBGGRR. The stock DC brush uses no pixel buffers.
        const GRAY: u32 = 0x0082_8282;
        // Leave the visible gauge intact even during the transfer of a large
        // refined scene. Otherwise the compositor can sample the bare page
        // between the bitmap blit and painting the gauge over it again.
        unsafe {
            let saved = SaveDC(dc);
            let edges = gauge_rects(width, height, fraction);
            let previous = SetDCBrushColor(dc, GRAY);
            let brush = GetStockObject(18); // DC_BRUSH
            if saved != 0 {
                for r in edges {
                    if dirty.left < r.right && dirty.right > r.left && dirty.top < r.bottom && dirty.bottom > r.top {
                        FillRect(dc, &r, brush);
                        ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom);
                    }
                }
                self.paint_content(dc, dirty);
                RestoreDC(dc, saved);
            } else {
                self.paint_content(dc, dirty);
                for r in edges {
                    FillRect(dc, &r, brush);
                }
                SetDCBrushColor(dc, previous);
            }
        }
    }

    fn paint_content(&self, dc: Handle, dirty: &Rect) {
        // Animation ticks only transfer the small, opaque-backed patch. A full
        // WM_PAINT (for instance after uncovering) also reconstructs the base.
        for patch in &self.motion.regions {
            let r = patch.rect();
            if dirty.left >= r.left
                && dirty.top >= r.top
                && dirty.right <= r.right
                && dirty.bottom <= r.bottom
            {
                patch.paint(dc);
                return;
            }
        }
        if !self.bgra.is_empty() {
            paint_bitmap(dc, 0, 0, &self.info, &self.bgra);
        }
        for patch in &self.motion.regions {
            patch.paint(dc);
        }
    }
}

impl Surface {
    fn original_rects(&self) -> Vec<Rect> {
        let mut rects = self.gauge.map(|f|
            gauge_rects(self.info.width, self.info.height.abs(), f)
        ).unwrap_or_default();
        for patch in self.motion.regions.iter().filter(|p| p.animated) {
            if let Some(scene) = &patch.scene {
                let origin = patch.rect();
                for (x, y, w, h) in scene.puppets.iter().map(|p| p.rect)
                    .chain(scene.decals.iter().map(|d| d.rect))
                {
                    rects.push(Rect {
                        left: origin.left + x as i32, top: origin.top + y as i32,
                        right: origin.left + (x + w) as i32, bottom: origin.top + (y + h) as i32,
                    });
                }
            } else {
                rects.push(patch.rect());
            }
        }
        rects
    }
}

impl Platform {
    // The original page stays live underneath a motion-only surface. At rest
    // the region is empty; while playing, expose just the characters, lettering,
    // grounded cues and progress lines that we actually draw.
    pub(super) fn update_original_shape(&self) -> Result<(), String> {
        if !self.surface.original_only {
            return Ok(());
        }
        unsafe {
            let union = CreateRectRgn(0, 0, 0, 0);
            if union == 0 {
                return Err("アニメーションの表示領域を作成できません".into());
            }
            for rect in self.surface.original_rects() {
                let part = CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom);
                let ok = part != 0 && CombineRgn(union, union, part, 2) != 0; // RGN_OR
                if part != 0 { DeleteObject(part); }
                if !ok {
                    DeleteObject(union);
                    return Err("アニメーションの表示領域を結合できません".into());
                }
            }
            // Redraw: a newly exposed part was shown unpainted (black) until the
            // next patch transfer, which read as rectangles popping in.
            if SetWindowRgn(self.overlay, union, 1) == 0 {
                DeleteObject(union);
                return Err("アニメーションの表示領域を変更できません".into());
            }
        }
        Ok(())
    }
    /// Cached pages never start a gauge. On a freshly saved plan, briefly
    /// finish the last segment before the reader clears the border.
    pub fn complete_motion_progress(&mut self) -> bool {
        if self.surface.gauge.is_none() {
            return false;
        }
        self.set_motion_progress(Some(1.));
        true
    }

    /// Shows how much of the page's motion is prepared; None removes the gauge.
    pub fn set_motion_progress(&mut self, fraction: Option<f32>) {
        let rounded = fraction.map(|f| (f.clamp(0., 1.) * 100.).round() / 100.);
        if self.surface.gauge == rounded {
            return;
        }
        let previous = std::mem::replace(&mut self.surface.gauge, rounded);
        if self.color_owner != 0 && !self.surface.reference_border {
            if self.update_original_shape().is_err() {
                self.hide();
                return;
            }
            let before = previous.unwrap_or(0.);
            let after = rounded.unwrap_or(0.);
            let segments = |f| gauge_rects(self.surface.info.width, self.surface.info.height.abs(), f);
            let smaller = segments(before.min(after));
            for (i, edge) in segments(before.max(after)).into_iter().enumerate() {
                if smaller.get(i).is_none_or(|r| (r.left, r.top, r.right, r.bottom)
                    != (edge.left, edge.top, edge.right, edge.bottom)) {
                    unsafe { InvalidateRect(self.overlay, &edge, 0); }
                }
            }
        }
    }
    pub fn prepare_motion(&mut self, cues: &[Cue], replaced: &[usize]) -> bool {
        if !self.motion_enabled()
            || self.surface.reference_border
            || self.color_owner == 0
            || !is_front(self.color_owner)
        {
            return false;
        }
        let Some(dirty) = self.surface.update_patches(cues, replaced) else {
            return false;
        };
        if !dirty.is_empty() && self.update_original_shape().is_err() {
            self.hide();
            return false;
        }
        self.repaint_patches(dirty);
        !self.surface.motion.regions.is_empty()
    }
    pub fn draw_motion(&mut self, cues: &[Cue], elapsed: Duration) {
        if self.color_owner == 0 || self.surface.reference_border {
            return;
        }
        if !is_front(self.color_owner) {
            self.hide();
            return;
        }
        let mut changed_shape = false;
        let dirty: Vec<_> = self
            .surface
            .motion
            .regions
            .iter_mut()
            .zip(cues)
            .filter_map(|(p, c)| {
                let was_active = p.animated;
                let rect = p.draw(c, elapsed);
                changed_shape |= p.animated != was_active;
                rect
            })
            .collect();
        if changed_shape && self.update_original_shape().is_err() {
            self.hide();
            return;
        }
        self.repaint_patches(dirty);
    }
    pub fn finish_motion(&mut self) {
        let dirty: Vec<_> = self
            .surface
            .motion
            .regions
            .iter_mut()
            .filter_map(Patch::restore)
            .collect();
        if !dirty.is_empty() && self.update_original_shape().is_err() {
            self.hide();
            return;
        }
        self.repaint_patches(dirty);
        self.surface.motion = Default::default();
    }
    fn repaint_patches(&self, dirty: Vec<Rect>) {
        for rect in dirty {
            unsafe {
                InvalidateRect(self.overlay, &rect, 0);
                UpdateWindow(self.overlay);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn original_page_shows_only_the_active_cue_or_progress_edge() {
        let mut surface = striped_surface();
        let area = Area { x: 6, y: 5, w: 30, h: 20 };
        let cue = Cue::grounded(area, area, "swim").unwrap();
        surface.update_patches(std::slice::from_ref(&cue), &[]).unwrap();
        assert!(surface.original_rects().is_empty());
        surface.motion.regions[0].draw(&cue, cue.end() / 2);
        let rects = surface.original_rects();
        assert_eq!(rects.len(), 1);
        let r = &rects[0];
        assert_eq!((r.left, r.top, r.right, r.bottom), (6, 5, 36, 25));
        surface.motion.regions[0].draw(&cue, cue.end());
        assert!(surface.original_rects().is_empty());
        surface.gauge = Some(0.2);
        assert!(surface.original_rects().iter().all(|r| r.top == 0 && r.bottom <= 2));
    }

    fn striped_surface() -> Surface {
        let mut surface = Surface::new();
        surface.info = BitmapInfo::rgb32(48, 32);
        for _ in 0..32 {
            for x in 0..48 {
                let v = if x % 6 < 3 { 48 } else { 192 };
                surface.bgra.extend_from_slice(&[v, v, v, 255]);
            }
        }
        surface
    }

    #[test]
    fn only_the_grounded_patch_moves_and_its_edges_and_rest_are_exact() {
        let surface = striped_surface();
        let area = Area {
            x: 6,
            y: 4,
            w: 33,
            h: 22,
        };
        let mut patch = Patch::from_surface(&surface, area).unwrap();
        let cue = Cue::grounded(area, area, "swim").unwrap();
        assert!(patch.draw(&cue, Duration::ZERO).is_none());
        for _ in 0..2 {
            assert!(patch.draw(&cue, cue.end() / 2).is_some());
            assert_ne!(patch.clean, patch.pixels);
            for y in 0..area.h {
                for x in 0..area.w {
                    if x == 0 || y == 0 || x + 1 == area.w || y + 1 == area.h {
                        let i = ((y * area.w + x) * 4) as usize;
                        assert_eq!(&patch.clean[i..i + 4], &patch.pixels[i..i + 4]);
                    }
                }
            }
            assert!(patch.draw(&cue, cue.end()).is_some());
            assert_eq!(patch.pixels, patch.clean);
        }
        assert!(Patch::from_surface(
            &surface,
            Area {
                x: u32::MAX,
                ..area
            }
        )
        .is_none());
    }

    #[test]
    fn scene_moves_only_weighted_pixels_and_returns_to_rest() {
        let surface = striped_surface();
        let area = Area { x: 4, y: 2, w: 40, h: 28 };
        // A 24x24 rig with full weight in its center 2x2 of 6x6 cells.
        let mut head = String::new();
        for cy in 0..6 {
            for cx in 0..6 {
                head += if (2..4).contains(&cx) && (2..4).contains(&cy) { "ff" } else { "00" };
            }
        }
        let body = "00".repeat(36);
        let spec = format!("P angry 4 2 24 24 6 6 {head} {body} 12 20 100 0");
        let scene = Arc::new(Scene::parse(&spec, area.w, area.h).unwrap());
        let cue = Cue::grounded(area, area, "scene").unwrap().with_scene(Some(scene));
        let mut patch = Patch::from_surface(&surface, area)
            .unwrap()
            .with_scene(cue.effect.scene.as_deref())
            .unwrap();
        let mut moved = false;
        for step in 1..12 {
            patch.draw(&cue, cue.end() * step / 12);
            moved |= patch.pixels != patch.clean;
            // Outside the rig nothing changes.
            for y in 0..area.h as usize {
                for x in 0..area.w as usize {
                    if !(4..28).contains(&x) || !(2..26).contains(&y) {
                        let i = 4 * (y * area.w as usize + x);
                        assert_eq!(&patch.clean[i..i + 4], &patch.pixels[i..i + 4]);
                    }
                }
            }
        }
        assert!(moved);
        patch.draw(&cue, cue.end());
        assert_eq!(patch.pixels, patch.clean);
    }

    #[test]
    fn gauge_runs_clockwise_along_the_edge() {
        assert!(gauge_rects(400, 300, 0.).is_empty());
        let quarter = gauge_rects(400, 300, 200. / 1400.);
        assert_eq!(quarter.len(), 1);
        assert_eq!((quarter[0].left, quarter[0].right), (0, 200));
        let half = gauge_rects(400, 300, 0.5); // top, right and 0 of the bottom
        assert_eq!(half.len(), 2);
        assert_eq!(half[1].bottom, 300);
        let full = gauge_rects(400, 300, 1.);
        assert_eq!(full.len(), 4);
        assert_eq!((full[3].top, full[3].bottom), (0, 300));
    }

    #[test]
    fn refining_one_panel_preserves_the_other_panels_live_pixels() {
        let mut surface = striped_surface();
        let area = Area { x: 2, y: 2, w: 20, h: 26 };
        let second = Area { x: 26, ..area };
        let first = Cue::grounded(area, area, "sway").unwrap();
        let other = Cue::grounded(second, second, "swim").unwrap();
        surface.update_patches(&[first.clone(), other.clone()], &[]).unwrap();
        let elapsed = other.end() / 4;
        surface.motion.regions[0].draw(&first, elapsed).unwrap();
        surface.motion.regions[1].draw(&other, elapsed).unwrap();
        let live = surface.motion.regions[1].pixels.clone();
        let address = surface.motion.regions[1].clean.as_ptr();
        let new_area = Area { x: 3, w: 18, ..area };
        let refined = Cue::grounded(area, new_area, "nod").unwrap();
        let dirty = surface.update_patches(&[refined, other], &[0]).unwrap();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].left, area.x as i32);
        assert_eq!(surface.motion.regions[1].clean.as_ptr(), address);
        assert_eq!(surface.motion.regions[1].pixels, live);
    }

    #[test]
    fn native_gauge_is_gray_on_the_edge_and_clears_on_completion() {
        let mut surface = striped_surface();
        let bitmap = unsafe { CaptureBitmap::new(0, 48, 32) }.expect("memory DIB");
        let full = Rect { left: 0, top: 0, right: 48, bottom: 32 };
        surface.gauge = Some(0.5);
        surface.paint(bitmap.dc, &full);
        unsafe { GdiFlush() };
        let pixel = |x: usize, y: usize| unsafe {
            let b = bitmap.bits.add(4 * (y * 48 + x));
            [*b, *b.add(1), *b.add(2)]
        };
        assert_eq!(pixel(10, 0), [130; 3]);
        assert_eq!(pixel(10, 1), [130; 3]);
        assert_ne!(pixel(10, 2), [130; 3]);
        assert_eq!(pixel(47, 24), [130; 3]);
        assert_ne!(pixel(10, 31), [130; 3]);
        surface.gauge = None;
        surface.paint(bitmap.dc, &full);
        unsafe { GdiFlush() };
        assert_ne!(pixel(10, 0), [130; 3]);
    }

    #[test]
    fn native_partial_repaint_keeps_all_pixels_outside_the_grounded_region() {
        let mut surface = striped_surface();
        let bitmap = unsafe { CaptureBitmap::new(0, 48, 32) }.expect("memory DIB");
        let area = Area {
            x: 6,
            y: 4,
            w: 33,
            h: 22,
        };
        let full = Rect {
            left: 0,
            top: 0,
            right: 48,
            bottom: 32,
        };
        surface.paint(bitmap.dc, &full);
        let mut patch = Patch::from_surface(&surface, area).unwrap();
        let cue = Cue::grounded(area, area, "swim").unwrap();
        let dirty = patch.draw(&cue, cue.end() / 2).unwrap();
        surface.motion.regions.push(patch);
        surface.paint(bitmap.dc, &dirty);
        unsafe { GdiFlush() };
        let pixels = unsafe { std::slice::from_raw_parts(bitmap.bits, 48 * 32 * 4) };
        let mut moved = false;
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            let x = (i % 48) as u32;
            let y = (i / 48) as u32;
            let original = &surface.bgra[4 * i..4 * i + 3];
            if (area.x..area.x + area.w).contains(&x) && (area.y..area.y + area.h).contains(&y) {
                moved |= pixel[..3] != *original;
            } else {
                assert_eq!(&pixel[..3], original);
            }
        }
        assert!(moved);
    }
}
