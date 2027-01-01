use super::*;
use crate::layout::Area;
use crate::panel_motion::{Cue, HeldStick, Kind, Scene, Shape};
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

#[path = "window_gpu.rs"]
pub(super) mod gpu;

/// Time the last frame spent moving pixels (the rest is painting), for the log.
pub static LAST_WARP_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[derive(Default)]
pub(super) struct Patches {
    regions: Vec<Patch>,
}

struct Patch {
    /// Unique for the life of the app: the GPU keeps its copies by this.
    id: u64,
    area: Area,
    info: BitmapInfo,
    clean: Vec<u8>,
    pixels: Vec<u8>,
    weight_x: Vec<f32>,
    weight_y: Vec<f32>,
    animated: bool,
    sticker: Option<Sticker>,
    scene: Option<SceneRender>,
    /// Experimental AI loop parts played over the scene.
    ai: Vec<crate::ai_loop::Part>,
    /// The last frame was the page at rest with the AI loop over it.
    resting: bool,
    /// Drawn tears and sweat of the scene's faces, played with the AI loop,
    /// and the boxes (x0, y0, x1, y1) the last frame drew them in.
    fx: Vec<crate::effects::FaceFx>,
    fx_drawn: Vec<(usize, usize, usize, usize)>,
    /// (time, length) of an animation that repeats (PageMotion): the tears and
    /// sweat are timed to it instead of the cue, to meet at its seam.
    fx_loop: Option<(f32, f32)>,
    /// The higher quality's drafts: a move never drags the patch's edge row or
    /// column along (`ease_inside`).
    pinned: bool,
}

/// Head rotation (radians) and body translation for a character at
/// progress `u` of its motion; every motion starts and ends at rest.
fn puppet_motion(kind: Kind, u: f32, k: f32) -> (f32, f32, f32) {
    if u <= 0. || u >= 1. {
        return (0., 0., 0.);
    }
    let env = (PI * u).sin();
    let wave = (TAU * u).sin();
    match kind {
        // Two bounces with a small head wobble. sin² eases into each landing; |sin|
        // reversed sharply at the bottom and read as a flash.
        Kind::Happy => (2.5f32.to_radians() * (2. * TAU * u).sin(), 0., -7. * k * wave * wave),
        // A quick recoil to one side, then settle back into the drawing.
        Kind::Surprised => {
            let recoil = motion_beat(u, 0., 0.16, 0.53);
            (-2f32.to_radians() * recoil, 2. * k * recoil, -8. * k * recoil)
        }
        // Two separate flinches, the second smaller and in the other direction.
        Kind::Twitch => {
            let first = motion_beat(u, 0.13, 0.24, 0.39);
            let second = 0.72 * motion_beat(u, 0.45, 0.56, 0.73);
            let side = first - second;
            (0.8f32.to_radians() * side, 3.8 * k * side, -2.4 * k * (first + second))
        }
        // Draw in the shoulders slowly; the head tucks down towards them.
        Kind::Shy => {
            let tuck = motion_beat(u, 0., 0.58, 1.);
            (1.6f32.to_radians() * tuck, -1.8 * k * tuck, -3. * k * tuck)
        }
        // Three shoulder lifts on a laughing exhale, then a rest before repeating.
        Kind::Laugh => {
            let beats = motion_beat(u, 0.05, 0.17, 0.30)
                + 0.85 * motion_beat(u, 0.31, 0.43, 0.57)
                + 0.65 * motion_beat(u, 0.58, 0.70, 0.86);
            (-1.2f32.to_radians() * beats, 0.7 * k * beats, -5. * k * beats)
        }
        // A trembling burst. v0.4.0fix1: 10-11 swings in 1.2 s gave two or three frames
        // per swing at 20-25 fps and flickered between two poses; keep it slower and smaller.
        Kind::Angry => (
            1.2f32.to_radians() * (3. * TAU * u).sin() * env,
            3. * k * (3.5 * TAU * u).sin() * env,
            0.,
        ),
        // hip_bob with no axis: three bounces of the hips, straight up and down.
        Kind::HipBob => {
            let bob = (3. * PI * u).sin();
            (0., 0., -7. * k * bob * bob)
        }
        // The head droops and recovers.
        Kind::Sad => (4f32.to_radians() * env, 0., 3. * k * env),
        // A small fidget with a tiny bob (v0.4.0fix1: 3 and 4 swings instead of 6 and 8).
        Kind::Nervous => (
            1f32.to_radians() * (3. * TAU * u).sin() * env,
            2. * k * (4. * TAU * u).sin() * env,
            -1.5 * k * (2. * TAU * u).sin().abs(),
        ),
        // Breathing hard: four quick, shallow breaths and a small head sway.
        Kind::Flushed => {
            let breath = 0.5 - 0.5 * (4. * TAU * u).cos();
            (1.5f32.to_radians() * (2. * TAU * u).sin() * env, 0., -4. * k * breath)
        }
        // An unhurried head tilt with a slight sway.
        _ => (3.5f32.to_radians() * wave, 1.5 * k * wave, -1.5 * k * wave * wave),
    }
}

/// One eased movement with independent attack and recovery.
fn motion_beat(t: f32, start: f32, peak: f32, end: f32) -> f32 {
    let x = if t < peak { (t - start) / (peak - start) } else { (end - t) / (end - peak) };
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

struct PuppetRender {
    rect: (usize, usize, usize, usize),
    head: Vec<f32>,
    body: Vec<f32>,
    empty_body: bool,
    pivot: (f32, f32),
    scale: f32,
    /// Scene::unit.
    unit: f32,
    kind: Kind,
    also: Option<Kind>,
    delay: f32,
    stick: Option<StickGuard>,
    /// The part of `rect` (rect-local x, y, w, h) a frame can move: where the
    /// weights are not zero, or all of it for a held or lower-body bar.
    active: (usize, usize, usize, usize),
}

/// Bounding box of the weights a frame uses, rect-local.
fn active_box(head: &[f32], body: &[f32], w: usize, h: usize) -> (usize, usize, usize, usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if head[i] + body[i] >= 0.002 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 { (0, 0, 0, 0) } else { (x0, y0, x1 - x0, y1 - y0) }
}

struct DecalRender {
    /// Scene::unit.
    unit: f32,
    rect: (usize, usize, usize, usize),
    clean: Vec<u8>,
    sticker: Sticker,
    kind: Kind,
    delay: f32,
    fixed_pixels: Vec<usize>,
}

/// Capsule covering the drawn shaft, in scene pixels. Keep a bilinear
/// sampling footprint clear of its ink even when another rig overlaps it.
#[derive(Clone, Copy)]
struct StickGuard {
    mouth: (f32, f32),
    axis: (f32, f32),
    length: f32,
    radius: f32,
    bounds: (f32, f32, f32, f32),
}

impl StickGuard {
    fn new(stick: HeldStick, rect: Area, ice_bar: bool) -> Self {
        let mouth = (rect.x as f32 + stick.mouth.0 as f32, rect.y as f32 + stick.mouth.1 as f32);
        let tip = (rect.x as f32 + stick.tip.0 as f32, rect.y as f32 + stick.tip.1 as f32);
        let (dx, dy) = (tip.0 - mouth.0, tip.1 - mouth.1);
        let full_length = dx.hypot(dy);
        let axis = (dx / full_length, dy / full_length);
        let mut length = full_length;
        if ice_bar {
            // If a panel crops off the handle, anchor the visible end at the
            // edge of the drawable rig instead of stretching across the seam.
            for (pos, dir, extent) in [(stick.mouth.0, axis.0, rect.w), (stick.mouth.1, axis.1, rect.h)] {
                if dir > 0. { length = length.min((extent as f32 - 1. - pos as f32) / dir); }
                if dir < 0. { length = length.min(-(pos as f32) / dir); }
            }
        }
        let radius = stick.radius as f32 + 1.5;
        Self {
            mouth, axis, length, radius,
            bounds: (mouth.0.min(tip.0) - radius, mouth.1.min(tip.1) - radius,
                     mouth.0.max(tip.0) + radius, mouth.1.max(tip.1) + radius),
        }
    }

    fn clearance(&self, x: f32, y: f32, reach: f32) -> f32 {
        let (l, t, r, b) = self.bounds;
        if x + reach < l || x - reach > r || y + reach < t || y - reach > b {
            return f32::INFINITY;
        }
        let (x, y) = (x - self.mouth.0, y - self.mouth.1);
        let along = (x * self.axis.0 + y * self.axis.1).clamp(0., self.length);
        (x - along * self.axis.0).hypot(y - along * self.axis.1) - self.radius
    }

    fn limit(&self, x: f32, y: f32, dx: &mut f32, dy: &mut f32) {
        // The shaft stays put and nearby pixels cannot pull a second copy of
        // it into the face. Ease displacement over the remaining clearance.
        let clearance = self.clearance(x, y, 2. * (dx.abs() + dy.abs()));
        if clearance == f32::INFINITY {
            return;
        }
        let allowed = (0.65 * clearance).max(0.);
        let travel_squared = *dx * *dx + *dy * *dy;
        if travel_squared > allowed * allowed {
            let k = allowed / travel_squared.sqrt();
            *dx *= k;
            *dy *= k;
        }
    }
}

/// A panel scene: per-pixel displacement from all characters, then lettering.
struct SceneRender {
    puppets: Vec<PuppetRender>,
    decals: Vec<DecalRender>,
    dx: Vec<f32>,
    dy: Vec<f32>,
    sticks: Vec<StickGuard>,
    /// The puppets' moving parts in panel pixels, overlapping ones merged so
    /// a pixel is cleared and resampled once per frame, not once per rig.
    warp: Vec<(usize, usize, usize, usize)>,
    /// Patch::pinned, or a part of the higher quality over it, as last drawn.
    pinned: bool,
}

/// Merges overlapping boxes (x, y, w, h) until none overlap.
fn merge_boxes(boxes: impl IntoIterator<Item = (usize, usize, usize, usize)>) -> Vec<(usize, usize, usize, usize)> {
    let mut out: Vec<(usize, usize, usize, usize)> = boxes.into_iter().filter(|b| b.2 > 0 && b.3 > 0).collect();
    loop {
        let mut merged = false;
        'outer: for i in 0..out.len() {
            for j in i + 1..out.len() {
                let (a, b) = (out[i], out[j]);
                if a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3 {
                    let (x0, y0) = (a.0.min(b.0), a.1.min(b.1));
                    let (x1, y1) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
                    out[i] = (x0, y0, x1 - x0, y1 - y0);
                    out.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            return out;
        }
    }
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

// Extend the head's displacement into its surroundings with a bounded slope.
// This makes room for the translated silhouette without duplicating its outline.
fn soften_head_boundary(head: &mut [f32], width: usize, travel: f32) {
    let falloff = 1. / (2. * travel).max(1.);
    for row in head.chunks_exact_mut(width) {
        for x in 1..width { row[x] = row[x].max(row[x - 1] - falloff); }
        for x in (0..width - 1).rev() { row[x] = row[x].max(row[x + 1] - falloff); }
    }
    for i in width..head.len() { head[i] = head[i].max(head[i - width] - falloff); }
    for i in (0..head.len() - width).rev() { head[i] = head[i].max(head[i + width] - falloff); }
}

/// Where one character is at a moment of its motion: the head's rotation and
/// the body's shift. The CPU and the GPU drawing take it from here alike.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PuppetFrame {
    pub sin: f32,
    pub cos: f32,
    pub mx: f32,
    pub my: f32,
    pub chin_drop: f32,
    pub head_x: f32,
    pub head_y: f32,
}

impl PuppetRender {
    /// None while this rig rests at `seconds` (or is a held bar, drawn on its own).
    fn frame(&self, seconds: f32, ramp: f32) -> Option<PuppetFrame> {
        let p = self;
        let (kind, weight) = match (p.kind, p.also) {
            (Kind::IceBar | Kind::SlideBar, Some(also)) => (also, 0.5),
            (Kind::IceBar | Kind::SlideBar, None) if p.stick.is_some() => return None,
            (kind, _) => (kind, 1.),
        };
        let length = kind.length().as_secs_f32();
        let local = seconds - p.delay;
        if !(0. ..length).contains(&local) {
            return None;
        }
        let mut scale = p.scale.min(crate::panel_motion::size_limit()) * weight * p.unit;
        if kind == Kind::HipBob {
            scale *= crate::panel_motion::mode_size(crate::panel_motion::HIP);
        }
        let phase = local / length;
        // A lower-body rig ("ice_bar" with no shaft) sways on its own.
        let swaying = matches!(p.kind, Kind::IceBar) && p.stick.is_none();
        let (angle, mx, my, head_x, head_y) = if let (Kind::Straw, Some(stick)) = (p.kind, p.stick) {
            let (ax, ay) = stick.axis;
            let distance = 4. * scale * crate::panel_motion::mode_size(crate::panel_motion::HEAD) * motion_beat(phase, 0., 0.55, 1.);
            (0., 0., 0., ax * distance * ramp, ay * distance * ramp)
        } else {
            let (angle, mx, my) = if swaying {
                // An unhurried side-to-side sway with a slight bob.
                let wave = (TAU * phase).sin();
                let hip = crate::panel_motion::mode_size(crate::panel_motion::HIP);
                (2.5f32.to_radians() * wave * hip, 3. * scale * hip * wave, -2. * scale * hip * wave * wave)
            } else {
                puppet_motion(kind, phase, scale)
            };
            if kind == Kind::HipBob {
                // A lower-body rig carries its mask as head weights: move
                // that area straight up and down.
                (0., 0., 0., 0., my * ramp)
            } else {
                (angle * weight, mx, my, 0., 0.)
            }
        };
        let (angle, mx, my) = (angle * ramp, mx * ramp, my * ramp);
        // The head mask also has body weight. Lower the chin relative to the
        // rising shoulders so a shy shrug does not lift the entire face.
        let chin_drop = if kind == Kind::Shy { -1.8 * my } else { 0. };
        let (sin, cos) = angle.sin_cos();
        Some(PuppetFrame { sin, cos, mx, my, chin_drop, head_x, head_y })
    }
}

impl PuppetRender {
    /// How far the head is along its held bar at `seconds`; None without a bar or
    /// while it rests. The CPU and the GPU drawing take it from here alike.
    fn bar_advance(&self, seconds: f32, ramp: f32) -> Option<(StickGuard, f32)> {
        let p = self;
        let bar = p.stick.filter(|_| matches!(p.kind, Kind::IceBar | Kind::SlideBar))?;
        let phase = (seconds - p.delay) / p.kind.length().as_secs_f32();
        if !(0. ..1.).contains(&phase) {
            return None;
        }
        // Rigid assemblies run 1.5x faster than the old three cycles per
        // slot. Finish four trips and rest, so the slot never cuts a
        // fifth trip off at full extension.
        let phase = if matches!(p.kind, Kind::IceBar) && p.empty_body {
            let cycles = phase * 4.5;
            if cycles >= 4. {
                return None;
            }
            cycles.fract()
        } else {
            phase
        };
        // The head travels along a held bar; a lower-body rig thrusts along it.
        let mode = crate::panel_motion::mode_size(if p.empty_body { crate::panel_motion::SHAFT } else { crate::panel_motion::HEAD });
        let travel = (24. * mode * p.scale.min(crate::panel_motion::size_limit()) * p.unit).min(0.28 * mode.min(1.4) * bar.length);
        Some((bar, travel * ramp * motion_beat(phase, 0., 0.55, 1.)))
    }
    /// The bar's soft edge.
    fn bar_feather(bar: &StickGuard) -> f32 {
        (bar.radius * 0.25).clamp(4., 24.)
    }
    fn draw_ice_bar(&self, bar: StickGuard, dx: &mut [f32], dy: &mut [f32], width: usize, advance: f32) {
        if advance <= 0. { return; }
        let (x, y, pw, ph) = self.rect;
        let (ax, ay) = bar.axis;
        let shift_x = (advance * ax).round() as isize;
        let shift_y = (advance * ay).round() as isize;
        let feather = Self::bar_feather(&bar);
        let empty_body = self.empty_body;
        let (ox, oy, ow, oh) = self.active;
        rows_in_parallel2(dx, dy, width, y + oy, y + oy + oh, |row, dx_row, dy_row| {
            let ry = row - y;
            let sy = ry as isize - shift_y;
            let v = row as f32 - bar.mouth.1;
            for rx in ox..ox + ow {
                let gx = x + rx;
                let sx = rx as isize - shift_x;
                let mut head = self.head[ry * pw + rx];
                if (0..pw as isize).contains(&sx) && (0..ph as isize).contains(&sy) {
                    // A facial feature occupies both its original position and
                    // its destination over the course of the movement.
                    head = head.max(self.head[sy as usize * pw + sx as usize]);
                }
                let u = gx as f32 - bar.mouth.0;
                let along = u * ax + v * ay;
                let across = (u * ay - v * ax).abs();
                let mut travel = advance * head;
                // A lower-body rig's shaft has no handle end to hold: the whole
                // capsule slides along its axis (a thrust), driven by the hips.
                if empty_body {
                    if across < bar.radius + feather && along > -bar.radius && along < bar.length + 2. * bar.radius {
                        let cover = smooth((bar.radius + feather - across) / feather)
                            * smooth(1. + along / bar.radius)
                            * smooth((bar.length + 2. * bar.radius - along) / bar.radius);
                        travel += cover * (advance - travel);
                        dx_row[gx] *= 1. - cover;
                        dy_row[gx] *= 1. - cover;
                    }
                } else if across < bar.radius + feather && along > -bar.radius && along < bar.length + 2. * bar.radius {
                    let cover = smooth((bar.radius + feather - across) / feather)
                        * smooth(1. + along / bar.radius)
                        * smooth((bar.length + 2. * bar.radius - along) / bar.radius);
                    // Inverse of compressing [0, length] into [advance, length].
                    // Mouth and face travel together; the handle end stays put.
                    let edible = advance * ((bar.length - along) / (bar.length - advance)).clamp(0., 1.);
                    travel += cover * (edible - travel);
                    dx_row[gx] *= 1. - cover;
                    dy_row[gx] *= 1. - cover;
                }
                let edge = rx.min(pw - 1 - rx).min(ry.min(ph - 1 - ry));
                travel *= smooth(edge as f32 / 8.);
                dx_row[gx] += ax * travel;
                dy_row[gx] += ay * travel;
            }
        });
    }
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
        let mut sticks = Vec::new();
        for p in &scene.puppets {
            let rect = sub_rect(p.rect, width, height)?;
            let mut head = grid(&p.head, rect.2, rect.3);
            let stick = p.stick.map(|geometry| {
                let bar = StickGuard::new(geometry, p.rect, matches!(p.kind, Kind::IceBar | Kind::SlideBar));
                if matches!(p.kind, Kind::IceBar | Kind::SlideBar) {
                    soften_head_boundary(&mut head, rect.2, (24. * p.scale as f32 / 100. * scene.unit()).min(0.28 * bar.length));
                } else {
                    sticks.push(bar);
                }
                bar
            });
            // The interpolated weights are immutable for the life of this rig.
            // Test the same weights as the renderer, once when they are built.
            let body = grid(&p.body, rect.2, rect.3);
            let empty_body = stick.is_some() && body.iter().all(|&v| v == 0.);
            let mut active = active_box(&head, &body, rect.2, rect.3);
            if let (Some(bar), true) = (stick, matches!(p.kind, Kind::IceBar | Kind::SlideBar)) {
                // A held bar also moves the head by up to its travel and the
                // bar's own capsule; take both with a margin.
                let reach = (0.4 * bar.length + 8.).ceil() as usize;
                let (ax, ay, aw, ah) = active;
                let (mut x0, mut y0) = (ax.saturating_sub(reach), ay.saturating_sub(reach));
                let (mut x1, mut y1) = ((ax + aw + reach).min(rect.2), (ay + ah + reach).min(rect.3));
                if aw == 0 {
                    (x0, y0, x1, y1) = (rect.2, rect.3, 0, 0);
                }
                let pad = bar.radius + (bar.radius * 0.25).clamp(4., 24.) + 2.;
                let (l, t, r, bt) = bar.bounds;
                let local = |v: f32, o: usize, max: usize| ((v - o as f32).max(0.) as usize).min(max);
                x0 = x0.min(local(l - pad, rect.0, rect.2));
                y0 = y0.min(local(t - pad, rect.1, rect.3));
                x1 = x1.max(local(r + pad + 1., rect.0, rect.2));
                y1 = y1.max(local(bt + pad + 1., rect.1, rect.3));
                active = if x1 > x0 && y1 > y0 { (x0, y0, x1 - x0, y1 - y0) } else { (0, 0, rect.2, rect.3) };
            }
            puppets.push(PuppetRender {
                active,
                rect,
                head,
                body,
                empty_body,
                pivot: (p.pivot.0 as f32, p.pivot.1 as f32),
                scale: p.scale as f32 / 100.,
                unit: scene.unit(),
                kind: p.kind,
                also: p.also,
                delay: p.delay.as_secs_f32(),
                stick,
            });
        }
        let mut decals = Vec::new();
        for d in &scene.decals {
            let rect = sub_rect(d.rect, width, height)?;
            let sub = copy_rect(clean, width, rect);
            let mut sticker = Sticker::new(&sub, rect.2, rect.3, &d.alpha);
            let mut fixed_pixels = Vec::new();
            if !sticks.is_empty() {
                for (i, alpha) in sticker.alpha.iter_mut().enumerate() {
                    let (x, y) = (rect.0 + i % rect.2, rect.1 + i / rect.2);
                    if sticks.iter().any(|s| s.clearance(x as f32, y as f32, 0.) <= 0.) {
                        *alpha = 0.;
                        fixed_pixels.push(i);
                    }
                }
            }
            decals.push(DecalRender {
                unit: scene.unit(),
                rect,
                sticker,
                fixed_pixels,
                clean: sub,
                kind: d.kind,
                delay: d.delay.as_secs_f32(),
            });
        }
        let warp = merge_boxes(puppets.iter().map(|p| (p.rect.0 + p.active.0, p.rect.1 + p.active.1, p.active.2, p.active.3)));
        Some(Self {
            puppets,
            decals,
            sticks,
            warp,
            dx: vec![0.; width * height],
            dy: vec![0.; width * height],
            pinned: false,
        })
    }

    /// The part of the panel a frame can change: its characters and lettering.
    fn bounds(&self) -> Option<(usize, usize, usize, usize)> {
        let mut it = self.puppets.iter().map(|p| p.rect).chain(self.decals.iter().map(|d| d.rect));
        let (x, y, w, h) = it.next()?;
        let (mut x0, mut y0, mut x1, mut y1) = (x, y, x + w, y + h);
        for (x, y, w, h) in it {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + w);
            y1 = y1.max(y + h);
        }
        Some((x0, y0, x1, y1))
    }

    /// How far the characters' motion carries the face at (x, y), as `draw` leaves it in
    /// dx, dy there. Along a held bar the face goes as the head does; that the bar's own
    /// picture is compressed is left out.
    fn shift_at(&self, x: usize, y: usize, seconds: f32, ramp: f32) -> (f32, f32) {
        let (mut dx, mut dy) = (0., 0.);
        for p in &self.puppets {
            let (px, py, pw, _) = p.rect;
            let (ax, ay, aw, ah) = p.active;
            if !(px + ax..px + ax + aw).contains(&x) || !(py + ay..py + ay + ah).contains(&y) {
                continue;
            }
            let (rx, ry) = (x - px, y - py);
            let (hw, bw) = (p.head[ry * pw + rx], p.body[ry * pw + rx]);
            if let Some(f) = p.frame(seconds, ramp).filter(|_| hw + bw >= 0.002) {
                let (ox, oy) = (rx as f32 - p.pivot.0, ry as f32 - p.pivot.1);
                dx += hw * ((f.cos - 1.) * ox - f.sin * oy + f.head_x) + bw * f.mx;
                dy += hw * (f.sin * ox + (f.cos - 1.) * oy + f.chin_drop + f.head_y) + bw * f.my;
            }
            if let Some((bar, advance)) = p.bar_advance(seconds, ramp) {
                dx += bar.axis.0 * advance.max(0.) * hw;
                dy += bar.axis.1 * advance.max(0.) * hw;
            }
        }
        (dx, dy)
    }

    /// `ramp` (0..1) scales the characters' motion as it first fades in.
    fn draw(&mut self, clean: &[u8], pixels: &mut [u8], width: usize, height: usize, seconds: f32, ramp: f32) {
        let (w, h) = ((width - 1) as f32, (height - 1) as f32);
        let pinned = self.pinned;
        // Lettering areas go back to the page first; active ones redraw below.
        for d in &self.decals {
            let (x, y, dw, dh) = d.rect;
            for row in y..y + dh {
                let s = 4 * (row * width + x);
                pixels[s..s + 4 * dw].copy_from_slice(&clean[s..s + 4 * dw]);
            }
        }
        for &(x, y, aw, ah) in &self.warp {
            for row in y..y + ah {
                let s = row * width + x;
                self.dx[s..s + aw].fill(0.);
                self.dy[s..s + aw].fill(0.);
            }
        }
        // Both passes work row by row on several cores: a panel-sized close-up
        // is about a million pixels, which took 40-46 ms per frame on one core
        // and stalled the whole tray app.
        for p in &self.puppets {
            // A held bar moves the head along it below; its expression, if
            // any, plays on top at half size so the lips stay on the bar.
            // A lower-body rig ("ice_bar" with no shaft) sways on its own.
            let Some(PuppetFrame { sin, cos, mx, my, chin_drop, head_x, head_y }) = p.frame(seconds, ramp) else {
                continue;
            };
            let (x, y, pw, _) = p.rect;
            let (ax, ay, aw, ah) = p.active;
            let (head, body, pivot) = (&p.head, &p.body, p.pivot);
            rows_in_parallel2(&mut self.dx, &mut self.dy, width, y + ay, y + ay + ah, |row, dx_row, dy_row| {
                let ry = row - y;
                for rx in ax..ax + aw {
                    let i = ry * pw + rx;
                    let (hw, bw) = (head[i], body[i]);
                    if hw + bw < 0.002 {
                        continue;
                    }
                    let (ox, oy) = (rx as f32 - pivot.0, ry as f32 - pivot.1);
                    dx_row[x + rx] += hw * ((cos - 1.) * ox - sin * oy + head_x) + bw * mx;
                    dy_row[x + rx] += hw * (sin * ox + (cos - 1.) * oy + chin_drop + head_y) + bw * my;
                }
            });
        }
        for p in &self.puppets {
            // A slide bar is cut by the panel: the head travels along it and
            // the visible part compresses toward the cut end, as for an ice bar.
            if let Some((bar, advance)) = p.bar_advance(seconds, ramp) {
                p.draw_ice_bar(bar, &mut self.dx, &mut self.dy, width, advance);
            }
        }
        let (dxs, dys) = (&self.dx, &self.dy);
        // Clean page pixels as 0xAABBGGRR words for the bilinear lookups.
        let px = |i: usize| u32::from_le_bytes([clean[4 * i], clean[4 * i + 1], clean[4 * i + 2], clean[4 * i + 3]]);
        // Two channels per lane pair in fixed point (f in 0..=256): each 16-bit
        // lane holds at most 255 * 256 + 128, so the channels never mix.
        let lerp = |a: u32, b: u32, f: u32| -> u32 {
            let lo = (((a & 0x00ff_00ff) * (256 - f) + (b & 0x00ff_00ff) * f + 0x0080_0080) >> 8) & 0x00ff_00ff;
            let hi = (((a >> 8) & 0x00ff_00ff) * (256 - f) + ((b >> 8) & 0x00ff_00ff) * f + 0x0080_0080) & 0xff00_ff00;
            lo | hi
        };
        for &(x, y, aw, ah) in &self.warp {
            // Only the moving part: outside it nothing is displaced, so the
            // page stays as `clean` (this pass was most of a frame's time).
            rows_in_parallel(pixels, 4 * width, y, y + ah, |gy, row| {
                for gx in x..x + aw {
                    let g = gy * width + gx;
                    let (mut dx, mut dy) = (dxs[g], dys[g]);
                    let o = 4 * gx;
                    // A twentieth of a pixel does not show.
                    if dx.abs() < 0.05 && dy.abs() < 0.05 {
                        row[o..o + 3].copy_from_slice(&clean[4 * g..4 * g + 3]);
                        continue;
                    }
                    for stick in &self.sticks {
                        stick.limit(gx as f32, gy as f32, &mut dx, &mut dy);
                    }
                    if dx.abs() < 0.05 && dy.abs() < 0.05 {
                        row[o..o + 3].copy_from_slice(&clean[4 * g..4 * g + 3]);
                        continue;
                    }
                    if pinned {
                        (dx, dy) = (ease_inside(dx, gx as f32, w), ease_inside(dy, gy as f32, h));
                    }
                    let sx = (gx as f32 - dx).clamp(0., w);
                    let sy = (gy as f32 - dy).clamp(0., h);
                    let (x0, y0) = (sx as usize, sy as usize);
                    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
                    let fx = ((sx - x0 as f32) * 256.) as u32;
                    let fy = ((sy - y0 as f32) * 256.) as u32;
                    let top = lerp(px(y0 * width + x0), px(y0 * width + x1), fx);
                    let bottom = lerp(px(y1 * width + x0), px(y1 * width + x1), fx);
                    row[o..o + 3].copy_from_slice(&lerp(top, bottom, fy).to_le_bytes()[..3]);
                }
            });
        }
        for d in &self.decals {
            let length = d.kind.length().as_secs_f32();
            let local = seconds - d.delay;
            if !(0. ..length).contains(&local) {
                continue;
            }
            let (x, y, dw, _) = d.rect;
            d.sticker.draw_over(&d.clean, pixels, width, d.rect, d.kind, local / length, d.unit);
            for &i in &d.fixed_pixels {
                let dst = 4 * ((y + i / dw) * width + x + i % dw);
                pixels[dst..dst + 4].copy_from_slice(&d.clean[4 * i..4 * i + 4]);
            }
        }
    }
}

/// The move `d` of the pixel at `at` (0..=`max`) along one axis, which samples
/// `at - d`. A move that would take in pixels past the edge repeats the edge row
/// into streaks; here it eases to nothing at the edge instead, so the picture
/// near it is stretched at most 1.5 times.
fn ease_inside(d: f32, at: f32, max: f32) -> f32 {
    let room = if d < 0. { max - at } else { at };
    let need = 3. * d.abs();
    if room < need { d * room / need } else { d }
}

/// Worker threads for one frame: enough to split a close-up, few enough to
/// leave cores to the reader and the GPU driver.
fn frame_threads(rows: usize) -> (usize, usize) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 16);
    let per = rows.div_ceil(threads).max(32);
    (rows.div_ceil(per), per)
}

/// Calls `f(row, row_slice)` for rows `y0..y1` of a row-major buffer, on several threads.
/// The threads are long-lived workers (v0.4.0fix1): spawning them per call cost more than
/// the pixel work once a page had several characters.
fn rows_in_parallel<T: Send>(buf: &mut [T], stride: usize, y0: usize, y1: usize,
                             f: impl Fn(usize, &mut [T]) + Sync) {
    if y1 <= y0 {
        return;
    }
    let (_, per) = frame_threads(y1 - y0);
    let part = &mut buf[y0 * stride..y1 * stride];
    let chunks: Vec<std::sync::Mutex<&mut [T]>> =
        part.chunks_mut(per * stride).map(std::sync::Mutex::new).collect();
    crate::frame_pool::run(chunks.len(), &|k| {
        let mut chunk = chunks[k].lock().unwrap();
        for (r, row) in chunk.chunks_mut(stride).enumerate() {
            f(y0 + k * per + r, row);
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
    let chunks: Vec<std::sync::Mutex<(&mut [f32], &mut [f32])>> = pa
        .chunks_mut(per * stride)
        .zip(pb.chunks_mut(per * stride))
        .map(std::sync::Mutex::new)
        .collect();
    crate::frame_pool::run(chunks.len(), &|k| {
        let mut guard = chunks[k].lock().unwrap();
        let (ca, cb) = &mut *guard;
        for (r, (ra, rb)) in ca.chunks_mut(stride).zip(cb.chunks_mut(stride)).enumerate() {
            f(y0 + k * per + r, ra, rb);
        }
    });
}

/// `v.round()` for a value of at least 0, and 0 below it. Without SSE4.1 the
/// plain `round` is a library call for every color of every pixel.
#[inline(always)]
fn nearest(v: f32) -> usize {
    let whole = v as i32;
    (whole + i32::from(v - whole as f32 >= 0.5)).max(0) as usize
}

/// One pixel of the AI loop over the live scene: `p0` and `p1` mixed by `t`, at
/// strength `a`.
#[inline(always)]
fn lay(live: &mut [u8], p0: &[u8], p1: &[u8], t: f32, a: f32) {
    if a <= 0. {
        return;
    }
    for c in 0..3 {
        let ai = f32::from(p0[c]) * (1. - t) + f32::from(p1[c]) * t;
        let under = f32::from(live[c]);
        live[c] = nearest(under + a * (ai - under)) as u8;
    }
}

/// Lettering lifted off the page: the page with the lettering filled in from
/// its surroundings, and the lettering's coverage per pixel.
/// The lettering's (scale, dx, dy) at progress `t` of its motion, for a crop
/// this size; the CPU and the GPU drawing take it from here alike.
fn sticker_motion(movement: Kind, t: f32, unit: f32, width: usize, height: usize) -> (f32, f32, f32) {
    let size = width.min(height) as f32;
    let envelope = (PI * t).sin();
    match movement {
        // Grow, overshoot slightly, settle.
        Kind::Pop => (1. + 0.16 * envelope * (1. + 0.35 * (TAU * t).sin()), 0., 0.),
        // Two quick hops.
        Kind::Hop => (1., 0., -(size * 0.10).clamp(3. * unit, 14. * unit) * (TAU * t).sin().abs()),
        // A tremble that fades in and out (v0.4.0fix1: 2 swings, not 6 in 0.65 s).
        Kind::Shake => (1., (size * 0.04).clamp(2. * unit, 5. * unit) * (TAU * 2. * t).sin() * envelope, 0.),
        _ => (1., 0., 0.),
    }
}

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

    /// Sample the lettering in its local crop and composite over this frame.
    fn draw_over(&self, clean: &[u8], pixels: &mut [u8], stride: usize,
                 rect: (usize, usize, usize, usize), movement: Kind, t: f32, unit: f32) {
        let (left, top, width, height) = rect;
        let (scale, dx, dy) = sticker_motion(movement, t, unit, width, height);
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
                // Only the original ink needs the inpainted background. Keep
                // the moving characters in the spaces between the strokes.
                let lift = self.alpha[i / 4] >= 0.05;
                if !lift && a <= 0.001 {
                    continue;
                }
                let dst = 4 * ((top + y) * stride + left + x);
                for c in 0..3 {
                    let under = if lift { self.base[i + c] } else { pixels[dst + c] };
                    pixels[dst + c] = if a <= 0.001 {
                        under
                    } else {
                        let under = under as f32;
                        (under + a * (sample(clean, sx, sy, c) - under)).round() as u8
                    };
                }
            }
        }
    }
}

// The zero-weight boundary keeps panel edges and neighboring lettering fixed.
// Precompute the two factors once per grounded rectangle.

/// The union of two boxes (x0, y0, x1, y1), either may be missing.
fn union(a: Option<(usize, usize, usize, usize)>, b: Option<(usize, usize, usize, usize)>) -> Option<(usize, usize, usize, usize)> {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))),
        (a, b) => a.or(b),
    }
}

/// Where the AI loop of `cue` is, `since` seconds after its start: its
/// frames hold one loop period of the cue (ai_loop::draft_time). A cue played
/// once holds the end of that period, its rest, until it plays again.
/// With the AI window's double speed (set_ai_fast) the frames play twice a period.
fn ai_time(cue: &Cue, since: f32) -> AiTime {
    let times = if crate::panel_motion::Tuning::current().ai_fast { 2. } else { 1. };
    let repeats = cue.repeat.is_some();
    AiTime { phase: loop_phase(since, cue.loop_period().as_secs_f32(), repeats, times), since: Some(since), repeats, times }
}

/// Where a cue's AI loops are.
#[derive(Clone, Copy)]
struct AiTime {
    /// Of those stretched over the cue's loop.
    phase: f32,
    /// Seconds since the cue began.
    since: Option<f32>,
    /// It goes on without a pause.
    repeats: bool,
    times: f32,
}

impl From<f32> for AiTime {
    fn from(phase: f32) -> Self {
        Self { phase, since: None, repeats: false, times: 1. }
    }
}

impl AiTime {
    /// The phase of a loop that takes `own` seconds by itself (`Part::own_loop`).
    /// `looped`: the time into a page's file and its length, which it fits in whole
    /// numbers. With pauses between the movements it plays once to its end, where it is as it
    /// began, and waits there (`Cue::length` keeps the time for it).
    fn of(self, own: Option<f32>, looped: Option<(f32, f32)>) -> f32 {
        match (own, looped, self.since) {
            (Some(own), Some((at, length)), _) => (at * whole_loops(length, own) * self.times / length).rem_euclid(1.),
            (Some(own), None, Some(since)) if self.repeats || since < own => loop_phase(since, own, true, self.times),
            (Some(_), None, Some(_)) => 0.999,
            _ => self.phase,
        }
    }
}

/// How often a loop of `own` seconds plays in `length`.
fn whole_loops(length: f32, own: f32) -> f32 {
    (length / own).round().max(1.)
}

/// The phase of a loop of `period` seconds played `times` a period.
fn loop_phase(since: f32, period: f32, repeats: bool, times: f32) -> f32 {
    let period = period.max(0.1);
    if repeats {
        (since * times / period).rem_euclid(1.)
    } else if since / period >= 0.97 {
        0.97
    } else {
        (since * times / period).rem_euclid(1.).min(0.97)
    }
}

/// The AI parts at double speed (settings::MotionProfile::ai_fast).
static AI_FAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_ai_fast(on: bool) {
    AI_FAST.store(on, std::sync::atomic::Ordering::Relaxed);
}
static AI_BLEND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(100);
pub fn set_ai_blend(percent: u8) {
    AI_BLEND.store(percent.min(100), std::sync::atomic::Ordering::Relaxed);
}
/// Only the largest parts are made (settings::MotionProfile::ai_few).
static AI_FEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_ai_few(on: bool) {
    AI_FEW.store(on, std::sync::atomic::Ordering::Relaxed);
}
/// (double speed, blend percent, only the largest) as the app last set them
/// (panel_motion::Tuning).
pub fn ai_look() -> (bool, u8, bool) {
    use std::sync::atomic::Ordering::Relaxed;
    (AI_FAST.load(Relaxed), AI_BLEND.load(Relaxed), AI_FEW.load(Relaxed))
}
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

/// For a cue at `elapsed` into the page: seconds since it began, the fade-in
/// of its first movement (0..=1), and how far into its motion it is (None at rest).
fn cue_timing(cue: &Cue, elapsed: Duration) -> (f32, f32, Option<Duration>) {
    // The first movement fades in over FADE_IN so a page whose scenes arrive
    // at once (from the cache) does not jump into motion.
    const FADE_IN: f32 = 0.20;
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
    let duration = cue.effect.duration();
    (since, ramp, elapsed.checked_sub(cue.delay).filter(|t| !t.is_zero() && *t < duration))
}

impl Patch {
    fn from_surface(surface: &Surface, area: Area) -> Option<Self> {
        let width = u32::try_from(surface.info.width).ok()?;
        Self::from_pixels(&surface.bgra, width, surface.info.height.unsigned_abs(), area)
    }

    /// A patch of any BGRA picture (the screen, or one drawn from page files).
    fn from_pixels(bgra: &[u8], width: u32, height: u32, area: Area) -> Option<Self> {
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
            clean.extend_from_slice(bgra.get(start..start + stride)?);
        }
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Some(Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            area,
            info: BitmapInfo::rgb32(area.w, area.h),
            pixels: clean.clone(),
            clean,
            weight_x: taper(area.w),
            weight_y: taper(area.h),
            animated: false,
            sticker: None,
            scene: None,
            ai: Vec::new(),
            resting: false,
            fx: Vec::new(),
            fx_drawn: Vec::new(),
            fx_loop: None,
            pinned: false,
        })
    }

    fn with_scene(mut self, scene: Option<&Scene>) -> Option<Self> {
        if let Some(scene) = scene {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            self.scene = Some(SceneRender::new(scene, &self.clean, w, h)?);
            self.fx = crate::effects::for_scene(scene);
            crate::effects::set_glints(&mut self.fx, &self.clean, w);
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
        self.draw_scaled(cue, elapsed, 1.)
    }

    fn draw_scaled(&mut self, cue: &Cue, elapsed: Duration, strength: f32) -> Option<Rect> {
        let (since, ramp, time) = cue_timing(cue, elapsed);
        let duration = cue.effect.duration();
        let Some(time) = time else {
            // The AI loop runs on through the rests: its frames were drawn
            // from the looping motion, rests included, from the cue's start.
            if self.scene.is_some() && !self.ai.is_empty() {
                return self.rest_with_ai(ai_time(cue, since), since);
            }
            return self.restore();
        };

        // AI parts reach past the warped boxes: start them from the page each frame.
        let old_fx = if self.scene.is_some() {
            self.clear_ai_rects();
            self.resting = false;
            self.clear_fx()
        } else {
            None
        };
        // The motion under a part of the higher quality is kept inside as its drafts were.
        let pinned = self.pinned || self.ai.iter().any(|p| p.pinned);
        if let Some(scene) = &mut self.scene {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            scene.pinned = pinned;
            scene.draw(&self.clean, &mut self.pixels, w, h, time.as_secs_f32(), ramp * strength);
            let bounds = scene.bounds();
            let bounds = union(bounds, self.blend_ai(ai_time(cue, since)));
            let bounds = union(union(bounds, old_fx), self.draw_fx(since, true));
            let first = !self.animated;
            self.animated = true;
            // Only the characters and lettering change; repainting the whole
            // panel every frame (a million pixels for a close-up) made frames
            // take 50-60 ms. The first frame still covers the whole panel.
            if !first {
                if let Some((x0, y0, x1, y1)) = bounds {
                    let r = self.rect();
                    return Some(Rect {
                        left: (r.left + x0 as i32 - 2).max(r.left),
                        top: (r.top + y0 as i32 - 2).max(r.top),
                        right: (r.left + x1 as i32 + 2).min(r.right),
                        bottom: (r.top + y1 as i32 + 2).min(r.bottom),
                    });
                }
            }
            return Some(self.rect());
        }
        let t = time.as_secs_f32() / duration.as_secs_f32();
        if let Some(sticker) = &self.sticker {
            let (w, h) = (self.area.w as usize, self.area.h as usize);
            self.pixels.copy_from_slice(&self.clean);
            sticker.draw_over(&self.clean, &mut self.pixels, w, (0, 0, w, h), cue.effect.movement, t, 1.);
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
                    | Kind::Flushed | Kind::Twitch | Kind::Shy | Kind::Laugh | Kind::Straw | Kind::IceBar
                    | Kind::SlideBar | Kind::HipBob | Kind::Scene => {
                        (0., -step)
                    }
                };
                let (dx, dy) = if pinned { (ease_inside(dx, x as f32, w), ease_inside(dy, y as f32, h)) } else { (dx, dy) };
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

    /// The boxes the last frame drew tears and sweat in back to the page;
    /// their union (x0, y0, x1, y1).
    fn clear_fx(&mut self) -> Option<(usize, usize, usize, usize)> {
        let w = self.area.w as usize;
        let mut out = None;
        for b in std::mem::take(&mut self.fx_drawn) {
            for row in b.1..b.3 {
                let s = (row * w + b.0) * 4;
                let e = (row * w + b.2) * 4;
                self.pixels[s..e].copy_from_slice(&self.clean[s..e]);
            }
            out = union(out, Some(b));
        }
        out
    }

    /// The pictures of the tears and sweat to lay over this patch (patch-local boxes,
    /// see effects::overlay), as draw_fx draws them; `motion`: the scene's time and
    /// strength while it moves. For the GPU, which has no displacement to look up.
    fn fx_overlays(&self, seconds: f32, motion: Option<(f32, f32)>) -> Vec<((usize, usize, usize, usize), Vec<u8>)> {
        if self.ai.is_empty() {
            return Vec::new();
        }
        let (w, h) = (self.area.w as usize, self.area.h as usize);
        self.fx.iter().filter(|fx| fx.glistens()).filter_map(|fx| {
            let (x, y, fw, fh) = fx.face;
            let (cx, cy) = (((x + fw / 2.) as usize).min(w - 1), ((y + fh / 2.) as usize).min(h - 1));
            let shift = match (&self.scene, motion) {
                (Some(scene), Some((at, ramp))) => scene.shift_at(cx, cy, at, ramp),
                _ => (0., 0.),
            };
            let time = self.fx_loop.map_or(seconds, |(at, length)| crate::effects::looped(fx, at, length));
            crate::effects::overlay(w, h, fx, shift, time)
        }).collect()
    }

    /// Tears and sweat over the faces, `seconds` from the cue's start, once the
    /// AI loop plays here; a moving face carries them along (`moving`: the
    /// scene's displacement at the face's centre). Their union (x0, y0, x1, y1).
    fn draw_fx(&mut self, seconds: f32, moving: bool) -> Option<(usize, usize, usize, usize)> {
        if self.ai.is_empty() || self.fx.is_empty() {
            return None;
        }
        let (w, h) = (self.area.w as usize, self.area.h as usize);
        let mut out = None;
        for fx in &self.fx {
            let shift = match (&self.scene, moving) {
                (Some(scene), true) => {
                    let (x, y, fw, fh) = fx.face;
                    let (cx, cy) = (((x + fw / 2.) as usize).min(w - 1), ((y + fh / 2.) as usize).min(h - 1));
                    (scene.dx[cy * w + cx], scene.dy[cy * w + cx])
                }
                _ => (0., 0.),
            };
            let time = self.fx_loop.map_or(seconds, |(at, length)| crate::effects::looped(fx, at, length));
            if let Some(b) = crate::effects::draw(&mut self.pixels, w, h, fx, shift, time) {
                self.fx_drawn.push(b);
                out = union(out, Some(b));
            }
        }
        out
    }

    /// The AI parts' boxes back to the page.
    fn clear_ai_rects(&mut self) {
        let w = self.area.w as usize;
        for part in &self.ai {
            let (x, y, pw, ph) = part.rect;
            for row in y..y + ph {
                let s = (row * w + x) * 4;
                self.pixels[s..s + pw * 4].copy_from_slice(&self.clean[s..s + pw * 4]);
            }
        }
    }

    /// A rest of the cue: the page, with the AI loop playing on over it. Only
    /// the first rest frame after the movement repaints the whole patch.
    fn rest_with_ai(&mut self, time: AiTime, seconds: f32) -> Option<Rect> {
        let full = !self.resting || !self.animated;
        let old_fx = if full {
            self.pixels.copy_from_slice(&self.clean);
            self.fx_drawn.clear();
            self.resting = true;
            None
        } else {
            self.clear_ai_rects();
            self.clear_fx()
        };
        let union = union(union(self.blend_ai(time), old_fx), self.draw_fx(seconds, false));
        self.animated = true;
        let r = self.rect();
        match union {
            Some((x0, y0, x1, y1)) if !full => Some(Rect {
                left: r.left + x0 as i32,
                top: r.top + y0 as i32,
                right: r.left + x1 as i32,
                bottom: r.top + y1 as i32,
            }),
            _ => Some(r),
        }
    }

    /// Lays the AI loop frames over the live scene at `phase` (0..1) of the
    /// cue's loop (the loop does not stop at the movement's rests): neighbouring
    /// frames are blended for smooth playback at any frame rate, each part fades
    /// in once when it arrives and toward its edges. Returns the parts' union
    /// (x0, y0, x1, y1), patch-local.
    /// The AI parts to lay at `phase` (0..1 of the cue's loop), in order: the
    /// part's index, its frame, the way to the next frame and its strength (the
    /// fade-in). Drops a part replaced by a later one on the same rect once that one
    /// has faded in, and gives a part RIFE's motion that came after it went on
    /// screen at its loop's start again (or while the loop holds still), so nothing
    /// jumps. blend_ai and the GPU (window_gpu) draw from it alike.
    /// A part with a loop of its own length keeps its own time (`AiTime::of`).
    fn ai_plan(&mut self, time: impl Into<AiTime>) -> Vec<(usize, usize, f32, f32)> {
        let time = time.into();
        let looped = self.fx_loop;
        let gone: Vec<bool> = (0..self.ai.len())
            .map(|i| self.ai[i + 1..].iter().any(|q| q.rect == self.ai[i].rect && q.shown.elapsed().as_secs_f32() >= 0.3))
            .collect();
        let mut gone = gone.into_iter();
        self.ai.retain(|_| !gone.next().unwrap_or(false));
        let blend = f32::from(crate::panel_motion::Tuning::current().ai_blend) * 0.01;
        let mut plan = Vec::with_capacity(self.ai.len());
        for (k, part) in self.ai.iter_mut().enumerate() {
            let phase = time.of(part.own_loop(), looped);
            if part.next.is_some() && (phase < part.last_phase - 1e-4 || (phase - part.last_phase).abs() < 1e-6) {
                if let Some((flows, times)) = part.next.take() {
                    part.flows = flows;
                    part.times = times;
                }
            }
            part.last_phase = phase;
            let env = blend * smooth(part.shown.elapsed().as_secs_f32() / 0.3);
            if part.frames.is_empty() || env <= 0. {
                continue;
            }
            // The frames' times follow their motion when RIFE gave them (interp::retime).
            let (i0, t) = part.at(phase);
            plan.push((k, i0, t, env));
        }
        plan
    }

    fn blend_ai(&mut self, time: impl Into<AiTime>) -> Option<(usize, usize, usize, usize)> {
        let plan = self.ai_plan(time);
        let width = self.area.w as usize;
        let mut union: Option<(usize, usize, usize, usize)> = None;
        for part in &self.ai {
            let (x, y, w, h) = part.rect;
            union = Some(match union {
                None => (x, y, x + w, y + h),
                Some((a, b, c, e)) => (a.min(x), b.min(y), c.max(x + w), e.max(y + h)),
            });
        }
        for (k, i0, t, env) in plan {
            let part = &self.ai[k];
            let (x, y, w, h) = part.rect;
            let n = part.frames.len();
            let (f0, f1) = (&part.frames[i0], &part.frames[(i0 + 1) % n]);
            // A face crop: both frames moved along the motion between them (interp), so
            // the head goes between them instead of two heads cross-fading (GIF
            // 2026-12-19 115056: the AI moves it tens of pixels a frame, ~8 frames a second).
            let flow = part.flows.get(i0 % n).filter(|_| part.flows.len() == n);
            let feather = (w.min(h) / 8).max(4) as f32;
            let edge = |i: usize, len: usize| smooth((i.min(len - 1 - i) as f32 + 0.5) / feather);
            let across: Vec<f32> = (0..w).map(|xx| edge(xx, w)).collect();
            // The rows are independent, so they are split like the warp's.
            rows_in_parallel(&mut self.pixels, width * 4, y, y + h, |row, line| {
                let yy = row - y;
                let ey = env * edge(yy, h);
                let line = &mut line[x * 4..(x + w) * 4];
                let Some(flow) = flow else {
                    let at = yy * w * 4..(yy + 1) * w * 4;
                    let ai = f0[at.clone()].chunks_exact(4).zip(f1[at].chunks_exact(4));
                    for ((live, (p0, p1)), e) in line.chunks_exact_mut(4).zip(ai).zip(&across) {
                        lay(live, p0, p1, t, ey * e);
                    }
                    return;
                };
                let (last_x, last_y) = (w - 1, h - 1);
                let mut step = [0f32; 2];
                for (xx, (live, e)) in line.chunks_exact_mut(4).zip(&across).enumerate() {
                    // The motion is smooth: looked up every 4 pixels of a row.
                    if xx % 4 == 0 {
                        step = flow.at(xx as f32 + 2., yy as f32 + 0.5);
                    }
                    let at = |s: f32| {
                        let sx = nearest(xx as f32 + s * step[0]).min(last_x);
                        let sy = nearest(yy as f32 + s * step[1]).min(last_y);
                        (sy * w + sx) * 4
                    };
                    let (k0, k1) = (at(-t), at(1. - t));
                    lay(live, &f0[k0..k0 + 4], &f1[k1..k1 + 4], t, ey * e);
                }
            });
        }
        union
    }

    fn restore(&mut self) -> Option<Rect> {
        if !self.animated {
            return None;
        }
        self.pixels.copy_from_slice(&self.clean);
        self.fx_drawn.clear();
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
    /// Plays a finished AI part over its cue; false when that patch has changed since.
    fn add_ai_part(&mut self, part: crate::ai_loop::Part, instant: bool) -> bool {
        match self.motion.regions.get_mut(part.cue) {
            Some(p) if p.area == part.area && p.scene.is_some() => {
                // An earlier part on the same rect (the draft's preview) stays
                // until this one has faded in over it (blend_ai).
                crate::effects::set_eyes(&mut p.fx, &part.eyes);
                let now = std::time::Instant::now();
                let shown = if instant { now.checked_sub(Duration::from_millis(300)).unwrap_or(now) } else { now };
                p.ai.push(crate::ai_loop::Part { shown, ..part });
                true
            }
            _ => false,
        }
    }

    /// RIFE's motion for the part on screen with these frames (Event::Motion).
    fn ai_motion(&mut self, frames: &std::sync::Arc<[Vec<u8>]>, flows: &std::sync::Arc<[crate::interp::Flow]>, times: &std::sync::Arc<[f32]>) -> bool {
        let mut found = false;
        for p in &mut self.motion.regions {
            for part in p.ai.iter_mut().filter(|part| std::sync::Arc::ptr_eq(&part.frames, frames)) {
                part.take_motion(flows.clone(), times.clone(), true);
                found = true;
            }
        }
        found
    }

    /// Validate every destination before changing any of the live parts.
    fn replace_ai_parts(&mut self, parts: Vec<crate::ai_loop::Part>, planned: Option<usize>, instant: bool) -> bool {
        if !planned.is_some_and(|n| n > 0 && parts.len() == n) || !parts.iter().all(|part| self.motion.regions.get(part.cue)
            .is_some_and(|patch| patch.area == part.area && patch.scene.is_some()))
        {
            return false;
        }
        for part in parts {
            self.add_ai_part(part, instant);
        }
        true
    }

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
        for (i, mut patch) in updates {
            if let Some(old) = self.motion.regions.get_mut(i) {
                if old.animated {
                    dirty.push(old.rect());
                }
                // A fuller scene of the same panel keeps the AI parts drafted from it.
                if old.area == patch.area && patch.scene.is_some() && !old.ai.is_empty() {
                    patch.ai = std::mem::take(&mut old.ai);
                    if let Some(last) = patch.ai.last() {
                        let eyes = last.eyes.clone();
                        crate::effects::set_eyes(&mut patch.fx, &eyes);
                    }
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
        // A larger panel can contain an animated inset. Start at the topmost
        // active opaque patch covering this repaint and retain later overlays.
        let regions = &self.motion.regions;
        let covers = |patch: &Patch| {
            let r = patch.rect();
            dirty.left >= r.left && dirty.top >= r.top && dirty.right <= r.right && dirty.bottom <= r.bottom
        };
        let start = if let Some(i) = regions.iter().rposition(|p| p.animated && covers(p)) {
            regions[i].paint(dc);
            i + 1
        } else if let Some(resting) = regions.iter().find(|p| covers(p)) {
            // A resting patch contains the original pixels. Use this small
            // copy instead of a full-page transfer, then draw active patches.
            resting.paint(dc);
            0
        } else {
            if !self.bgra.is_empty() {
                paint_bitmap(dc, 0, 0, &self.info, &self.bgra);
            }
            0
        };
        for patch in regions[start..].iter().filter(|p| p.animated) {
            let r = patch.rect();
            if dirty.left < r.right && dirty.right > r.left && dirty.top < r.bottom && dirty.bottom > r.top {
                patch.paint(dc);
            }
        }
    }
}

impl Surface {
    fn original_rects(&self) -> Vec<Rect> {
        let mut rects = self.gauge.map(|f|
            gauge_rects(self.info.width, self.info.height.abs(), f)
        ).unwrap_or_default();
        rects.extend(self.motion.regions.iter().filter(|p| p.animated).flat_map(Patch::moving_rects));
        rects
    }
}

impl Patch {
    /// Where on the page it can differ from what is there: all an uncolored page shows of it.
    pub(super) fn moving_rects(&self) -> Vec<Rect> {
        let Some(scene) = &self.scene else { return vec![self.rect()] };
        let origin = self.rect();
        scene.puppets.iter().map(|p| p.rect).chain(scene.decals.iter().map(|d| d.rect)).map(|(x, y, w, h)| Rect {
            left: origin.left + x as i32, top: origin.top + y as i32,
            right: origin.left + (x + w) as i32, bottom: origin.top + (y + h) as i32,
        }).collect()
    }
}

/// Which face squares to make (faces only): a face found by two areas (the
/// boxes on the screen overlap by half, or one's centre is in the other) is made
/// once, in the area whose square holds more of it; on a tie the later area,
/// which is painted over the earlier one.
fn one_square_per_face(faces: &[(usize, [f64; 4], (usize, usize, usize, usize))]) -> Vec<bool> {
    let same = |a: [f64; 4], b: [f64; 4]| {
        let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
        let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
        let inter = (x1 - x0).max(0.) * (y1 - y0).max(0.);
        let iou = inter / (a[2] * a[3] + b[2] * b[3] - inter).max(1.);
        let inside = |p: [f64; 4], q: [f64; 4]| {
            let (cx, cy) = (p[0] + p[2] / 2., p[1] + p[3] / 2.);
            cx >= q[0] && cx <= q[0] + q[2] && cy >= q[1] && cy <= q[1] + q[3]
        };
        iou >= 0.5 || inside(a, b) || inside(b, a)
    };
    let mut keep = vec![true; faces.len()];
    for i in 0..faces.len() {
        for j in i + 1..faces.len() {
            let ((ci, fi, si), (cj, fj, sj)) = (faces[i], faces[j]);
            if ci == cj || !keep[i] || !keep[j] || !same(fi, fj) {
                continue;
            }
            // The later area (j) wins unless its square is smaller.
            if si.2 * si.3 > sj.2 * sj.3 {
                keep[j] = false;
            } else {
                keep[i] = false;
            }
        }
    }
    keep
}

/// The least rest between two plays of a cue in an exported loop (seconds).
const MIN_REST: f64 = 0.15;

struct PageCue {
    cue: Cue,
    patch: Patch,
    /// How often the cue plays in one loop of the page.
    times: f64,
}

/// A page's cues drawn off screen for the book export, looping without a seam:
/// each cue moves at its own speed, and only its rests are lengthened or
/// shortened so that it plays a whole number of times in `period`. The longest
/// motion decides that, with the shortest rest the reader has: a longer loop
/// only makes the file larger.
pub struct PageMotion {
    /// The page at rest, RGB.
    page: Vec<u8>,
    width: usize,
    period: Duration,
    cues: Vec<PageCue>,
}

impl PageMotion {
    /// `rgb` is the page as it is shown (colored), `cues` in its pixels, `parts`
    /// the AI loop parts saved for them. None: nothing on it can move.
    pub fn new(rgb: &[u8], width: u32, height: u32, cues: &[Cue], parts: Vec<crate::ai_loop::Part>) -> Option<Self> {
        if rgb.len() != width as usize * height as usize * 3 {
            return None;
        }
        let bgra: Vec<u8> = rgb.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let mut drawn: Vec<(usize, Cue, Patch)> = cues
            .iter()
            .enumerate()
            .filter_map(|(i, cue)| {
                let patch = Patch::from_pixels(&bgra, width, height, cue.effect.area())?
                    .with_shape(cue.effect.shape.as_deref())
                    .with_scene(cue.effect.scene.as_deref())?;
                let mut cue = cue.clone();
                cue.delay = Duration::ZERO;
                cue.repeat = Some(cue.loop_period());
                Some((i, cue, patch))
            })
            .collect();
        // Saved parts play at once (on screen they fade in).
        let now = std::time::Instant::now();
        let shown = now.checked_sub(Duration::from_millis(300)).unwrap_or(now);
        for part in parts {
            if let Some((_, _, patch)) = drawn.iter_mut().find(|(i, _, p)| *i == part.cue && p.area == part.area && p.scene.is_some()) {
                crate::effects::set_eyes(&mut patch.fx, &part.eyes);
                patch.ai.push(crate::ai_loop::Part { shown, ..part });
            }
        }
        let period = drawn.iter().map(|(_, cue, _)| cue.effect.duration()).max()? + crate::panel_motion::SHORTEST_REST;
        // A longer AI loop plays whole (AiTime::of).
        let own = drawn.iter().flat_map(|(.., patch)| patch.ai.iter().filter_map(crate::ai_loop::Part::own_loop)).fold(0., f32::max);
        let period = period.max(Duration::from_millis((own * 1000.).round() as u64));
        let cues = drawn
            .into_iter()
            .map(|(_, cue, patch)| {
                let total = period.as_secs_f64();
                let most = (total / (cue.effect.duration().as_secs_f64() + MIN_REST)).floor();
                let times = (total / cue.loop_period().as_secs_f64()).round().min(most).max(1.);
                PageCue { cue, patch, times }
            })
            .collect();
        Some(Self { page: rgb.to_vec(), width: width as usize, period, cues })
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    /// The page `at` into the loop, written to `out`. False: it is at rest.
    pub fn frame(&mut self, at: Duration, out: &mut Vec<u8>) -> bool {
        out.clear();
        out.extend_from_slice(&self.page);
        let mut moved = false;
        for PageCue { cue, patch, times } in &mut self.cues {
            let (own, motion) = (cue.loop_period(), cue.effect.duration().as_secs_f64());
            let slot = self.period.as_secs_f64() / *times;
            let into = at.as_secs_f64() % slot;
            // The cue's own time: the motion as it is, the rest after it stretched.
            let time = if into <= motion {
                into
            } else {
                motion + (into - motion) * (own.as_secs_f64() - motion) / (slot - motion)
            };
            patch.fx_loop = Some(((at.as_secs_f64() % self.period.as_secs_f64()) as f32, self.period.as_secs_f32()));
            // Drawn in the cue's second play: the first one fades in.
            patch.draw(cue, own + Duration::from_secs_f64(time));
            let (area, stride) = (patch.area, patch.area.w as usize * 4);
            for (row, (live, clean)) in patch.pixels.chunks_exact(stride).zip(patch.clean.chunks_exact(stride)).enumerate() {
                if live == clean {
                    continue;
                }
                let start = ((area.y as usize + row) * self.width + area.x as usize) * 3;
                let line = &mut out[start..start + area.w as usize * 3];
                for ((pixel, new), old) in line.chunks_exact_mut(3).zip(live.chunks_exact(4)).zip(clean.chunks_exact(4)) {
                    if new[..3] != old[..3] {
                        pixel.copy_from_slice(&[new[2], new[1], new[0]]);
                        moved = true;
                    }
                }
            }
        }
        moved
    }
}

/// Experimental AI loop: draws the moving parts of the page's rigged cues
/// off screen on a thread, `FRAMES` frames `FRAME_MS` apart, each cue
/// looping from its start. Every part found is drafted, or the largest (Tuning::ai_few);
/// `whole`, for each cue (a CG moving as one panel): its whole picture as one part;
/// `make`: for the faces only, a square around each instead (the bodies keep the app's motion),
/// overlapping squares as one. Saved parts never change the requested mode.
/// Drawn from `bgra` (`width` x `height`): the screen, or one drawn off screen from page files.
///
/// `snap`: the screen's page files; parts made for those pages before (off screen) give
/// the drafts their rects (ai_loop::snap_rect) in the requested mode only. `places`: the
/// same for the page of a book export, already looked up.
pub fn ai_drafts_from(bgra: &[u8], width: u32, height: u32, cues: &[Cue], whole: &[bool], make: crate::settings::AiMake, expression: u8, data: std::path::PathBuf,
                      snap: Option<crate::ai_loop::ScreenFiles>, places: Vec<[f64; 4]>) -> std::sync::mpsc::Receiver<crate::ai_loop::Drafting> {
    use crate::ai_loop::{Draft, Drafting, FRAMES};
    let faces = make.faces();
    let expression = crate::ai_loop::strength(&data, make, expression);
    // Page-sized drafts: at most one waits for the AI loop job.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let jobs: Vec<_> = cues
        .iter()
        .enumerate()
        .filter_map(|(i, cue)| {
            let scene = cue.effect.scene.clone()?;
            let patch = Patch::from_pixels(bgra, width, height, cue.effect.area())?;
            let mut cue = cue.clone();
            cue.delay = Duration::ZERO;
            cue.repeat = Some(cue.loop_period());
            Some((i, cue, patch, scene))
        })
        .collect();
    // A book export draws with its own speed and sizes, on every thread here.
    let fixed = crate::panel_motion::Tuning::fixed();
    let whole = whole.to_vec();
    let most = if crate::panel_motion::Tuning::current().ai_few { crate::ai_loop::FEW } else { usize::MAX };
    std::thread::spawn(move || {
        let whole = |cue: usize| whole.get(cue).copied().unwrap_or(false);
        // The rigs and their moving boxes first, then the parts are drawn.
        let mut rigged = Vec::new();
        let mut ranked = Vec::new();
        let mut ranked_faces = Vec::new();
        // The face-part finder (CPU) finds the eyes that blink and the mouths that open.
        let finder = if crate::ai_loop::BLINK { crate::ai_loop::face_parts(&data) } else { None };
        // Each cue's rig and face parts on its own thread (they were most of the
        // drafting time one after another), kept in the cues' order.
        let rigs: Vec<_> = std::thread::scope(|sc| {
            let work: Vec<_> = jobs
                .into_iter()
                .map(|(i, cue, patch, scene)| {
                    let finder = finder.as_deref();
                    sc.spawn(move || {
                        let mut patch = patch.with_scene(Some(&scene))?;
                        // ComfyUI's drafts keep their moves inside the panel (ease_inside): a
                        // move past the edge dragged a frame line into a black band. This PC's
                        // drafts stay as they were, so its saved parts are still found.
                        patch.pinned = make.comfy();
                        let (pw, ph) = (patch.area.w as usize, patch.area.h as usize);
                        let (eyes, mouths) = match finder {
                            Some(model) => {
                                let boxes: Vec<_> = scene.faces.iter().map(|f| (f.x as usize, f.y as usize, f.w as usize, f.h as usize)).collect();
                                let (eyes, mouths, notes) = crate::ai_loop::face_parts_in(model, &patch.clean, pw, ph, &boxes);
                                crate::ai_loop::record_blinks(&patch.clean, pw, ph, &eyes, &notes, i);
                                (eyes, mouths)
                            }
                            None => (Vec::new(), Vec::new()),
                        };
                        // For ComfyUI only what is a face for sure: asked for a blink and
                        // a mouth where a head was only guessed, it drew them on backs and
                        // hands. (This PC's drafts stay as they were, see above.)
                        let boxes = scene.faces.iter().map(|f| (f.x as usize, f.y as usize, f.w as usize, f.h as usize));
                        let (known, mouths) = if make.comfy() {
                            let known = crate::ai_loop::sure_faces(boxes.zip(scene.scores.iter().copied()), &eyes);
                            let mouths = crate::ai_loop::mouths_in(&known, mouths);
                            (known, mouths)
                        } else {
                            (boxes.collect::<Vec<_>>(), mouths)
                        };
                        Some((i, cue, patch, known, eyes, mouths))
                    })
                })
                .collect();
            work.into_iter().map(|h| h.join().ok().flatten()).collect()
        });
        // Every face on the screen, by its box and the eyes and mouths the finder found: ComfyUI is asked for a blink and mouth movement
        // for a part holding any of them. Not only where open eyes were found: the
        // finder misses most drawn faces, and those then hardly blinked or spoke.
        let seen: Vec<[f64; 4]> = rigs.iter().flatten().flat_map(|(_, _, patch, known, eyes, mouths)| {
            let (ax, ay) = (f64::from(patch.area.x), f64::from(patch.area.y));
            crate::ai_loop::face_word_boxes(known.iter().copied(), eyes, mouths).map(move |(x, y, w, h)| [ax + x as f64, ay + y as f64, w as f64, h as f64])
        }).collect();
        let lively: Vec<[f64; 4]> = rigs.iter().flatten().flat_map(|(_, _, patch, known, eyes, mouths)| {
            let (ax, ay) = (f64::from(patch.area.x), f64::from(patch.area.y));
            let on_screen = move |x: usize, y: usize, w: usize, h: usize| [ax + x as f64, ay + y as f64, w as f64, h as f64];
            crate::stray::lively(
                known.iter().map(|f| on_screen(f.0, f.1, f.2, f.3)),
                eyes.iter().map(|e| on_screen(e.x, e.y, e.w, e.h)),
                mouths.iter().map(|m| on_screen(m.x, m.y, m.w, m.h)),
            )
        }).collect();
        // Faces only: (draft cue, the face on the screen, its square in the cue).
        let mut face_squares: Vec<(usize, [f64; 4], (usize, usize, usize, usize))> = Vec::new();
        for (i, cue, patch, known, eyes, mouths) in rigs.into_iter().flatten() {
            let (pw, ph) = (patch.area.w as usize, patch.area.h as usize);
            if faces {
                // Faces only: a square around each.
                for f in known {
                    if let Some(r) = crate::ai_loop::face_rect(f, pw, ph) {
                        let on_screen = [f64::from(patch.area.x) + f.0 as f64, f64::from(patch.area.y) + f.1 as f64, f.2 as f64, f.3 as f64];
                        face_squares.push((rigged.len(), on_screen, r));
                    }
                }
            }
            // Only collect full panels when they were requested.
            if whole(i) && !faces {
                // A CG: the whole picture as one part.
                ranked.push((rigged.len(), (0, 0, pw, ph)));
            }
            for b in patch.scene.as_ref().map(|s| s.warp.clone()).unwrap_or_default().into_iter().filter(|_| !whole(i) && !faces) {
                if let Some(r) = crate::ai_loop::fit_rect(b, pw, ph) {
                    ranked.push((rigged.len(), r));
                }
            }
            rigged.push((i, cue, patch, eyes, mouths));
        }
        // A face in the overlap of two areas is found by both: made once (NOTES 2026-12-19,
        // one face made twice on a picture split in two), then the squares of a cue merged.
        let face_count = face_squares.len();
        let keep = one_square_per_face(&face_squares);
        let twice = keep.iter().filter(|k| !**k).count();
        for (j, (pw, ph)) in rigged.iter().map(|r| (r.2.area.w as usize, r.2.area.h as usize)).enumerate() {
            let squares: Vec<_> = face_squares.iter().zip(&keep).filter(|((k, _, _), kept)| *k == j && **kept).map(|((_, _, r), _)| *r).collect();
            for r in crate::ai_loop::merge_faces(squares, pw, ph) {
                ranked_faces.push((j, r));
            }
        }
        let before = ranked.len() + ranked_faces.len();
        if make.comfy() {
            for list in [&mut ranked, &mut ranked_faces] {
                list.retain(|&(j, r)| whole(rigged[j].0) || !crate::ai_loop::tiny((r.2, r.3), width, height));
            }
        }
        let tiny = before - ranked.len() - ranked_faces.len();
        ranked.sort_by_key(|&(_, r)| std::cmp::Reverse(r.2 * r.3));
        ranked_faces.sort_by_key(|&(_, r)| std::cmp::Reverse(r.2 * r.3));
        // Rects of the parts made for these pages before, taken by the drafts near them.
        let (saved, saved_faces) = snap.as_ref().map(|sf| crate::ai_loop::saved_rects(sf, &data, make)).unwrap_or_default();
        let snapped = |list: &mut Vec<(usize, (usize, usize, usize, usize))>, saved: &[[f64; 4]], face: bool| -> usize {
            let mut n = 0;
            let mut placed = Vec::new();
            for (j, r) in list.iter_mut() {
                let a = rigged[*j].2.area;
                let area = (f64::from(a.x), f64::from(a.y), f64::from(a.w), f64::from(a.h));
                let found = crate::ai_loop::snap_rect(*r, area, saved, whole(rigged[*j].0) && !face).or_else(|| face.then(|| crate::ai_loop::snap_face(*r, area, saved)).flatten());
                if let Some(s) = found {
                    *r = s;
                    n += 1;
                    placed.push((*j, s));
                }
            }
            // Two drafts on one saved part: one draft.
            let mut seen = Vec::new();
            list.retain(|e| !seen.contains(e) && {
                seen.push(*e);
                true
            });
            // The largest only: still largest first, each part once.
            if list.len() > most {
                list.truncate(most);
                n = list.iter().filter(|e| placed.contains(e)).count();
            }
            n
        };
        if faces { ranked = ranked_faces; }
        let hit = snapped(&mut ranked, if !places.is_empty() { &places } else if faces { &saved_faces } else { &saved }, faces);
        let note = if faces && ranked.is_empty() {
            "顔のみ: 顔を検出できなかったのでAI生成しません".into()
        } else if hit > 0 {
            format!("作り置きの枠に合わせました（{hit}個）")
        } else if faces && twice > 0 {
            format!("顔のみ: 顔{face_count}個 → パーツ{}個（重なった範囲の同じ顔{twice}個は1回だけ作ります）", ranked.len())
        } else if faces && face_count != ranked.len() {
            format!("顔のみ: 顔{face_count}個 → パーツ{}個（重なりをまとめました）", ranked.len())
        } else {
            String::new()
        };
        let note = match (tiny, note.is_empty()) {
            (0, _) => note,
            (_, true) => format!("ごく小さいパーツ{tiny}個はアプリの動きのまま"),
            _ => format!("{note} ごく小さいパーツ{tiny}個はアプリの動きのまま"),
        };
        if tx.send(Drafting::Count(ranked.len(), note, hit)).is_err() {
            return;
        }
        // The drafted cues side by side; their parts go out in the cues' order.
        let (seen, lively) = (&seen, &lively);
        let drawn: Vec<Vec<Draft>> = std::thread::scope(|sc| {
            let work: Vec<_> = rigged.iter_mut().enumerate().filter_map(|(j, (i, cue, patch, eyes, mouths))| {
            let rects: Vec<_> = ranked.iter().filter(|(k, _)| *k == j).map(|(_, r)| *r).collect();
            if rects.is_empty() {
                return None;
            }
            Some(sc.spawn(move || {
            let _fixed = fixed.map(crate::panel_motion::Tuning::apply);
            let pw = patch.area.w as usize;
            let rgb = |src: &[u8], (x, y, w, h): (usize, usize, usize, usize)| {
                let mut out = Vec::with_capacity(w * h * 3);
                for row in y..y + h {
                    for p in src[(row * pw + x) * 4..(row * pw + x + w) * 4].chunks_exact(4) {
                        out.extend_from_slice(&[p[2], p[1], p[0]]);
                    }
                }
                out
            };
            let mut parts: Vec<Draft> = rects
                .iter()
                .map(|&r| Draft { face: faces || crate::ai_loop::shows_face([f64::from(patch.area.x) + r.0 as f64, f64::from(patch.area.y) + r.1 as f64, r.2 as f64, r.3 as f64], seen), cue: *i, area: patch.area, rect: r, clean: rgb(&patch.clean, r), frames: Vec::with_capacity(FRAMES), eyes: eyes.len(), mouths: mouths.len(), eye_rects: eyes.iter().map(|e| (e.x, e.y, e.w, e.h)).collect(), whole: whole(*i) && !faces,
                    lively: lively.iter().map(|b| [b[0] - f64::from(patch.area.x), b[1] - f64::from(patch.area.y), b[2], b[3]]).collect(),
                    faces: crate::ai_loop::faces_shown([f64::from(patch.area.x) + r.0 as f64, f64::from(patch.area.y) + r.1 as f64, r.2 as f64, r.3 as f64], seen).max(usize::from(faces)),
                    motions: if make.act() { motions_in(cue, r) } else { Vec::new() } })
                .collect();
            for k in 0..FRAMES {
                // A blink or an open mouth: the warp reads from a page with the
                // eyes shut or the mouth opened, so they follow the head.
                // ComfyUI's eyes blink in their own time: the draft's lids left lines on them.
                let shut = if make.comfy() { 0. } else { crate::ai_loop::blink_amount(k) };
                let opened = crate::ai_loop::mouth_amount(k) * crate::ai_loop::mouth_strength(make, expression);
                let (blink, talk) = (shut > 0. && !eyes.is_empty(), opened > 0. && !mouths.is_empty());
                let open = (blink || talk).then(|| {
                    let mut page = if blink { crate::ai_loop::close_eyes(&patch.clean, pw, eyes, shut) } else { patch.clean.clone() };
                    if talk {
                        page = crate::ai_loop::open_mouth(&page, pw, mouths, opened);
                    }
                    std::mem::replace(&mut patch.clean, page)
                });
                patch.draw(cue, crate::ai_loop::draft_time(k, cue.loop_period()));
                // At rest the patch is not redrawn: show its page (shut or open).
                if !patch.animated {
                    patch.pixels.copy_from_slice(&patch.clean);
                }
                if let Some(open) = open {
                    patch.clean = open;
                }
                for d in &mut parts {
                    d.frames.push(rgb(&patch.pixels, d.rect));
                }
                // Leave the frame workers to the motion on screen in between.
                std::thread::sleep(Duration::from_millis(2));
            }
            parts
            }))
            }).collect();
            work.into_iter().map(|h| h.join().unwrap_or_default()).collect()
        });
        for d in drawn.into_iter().flatten() {
            if tx.send(Drafting::Part(d)).is_err() {
                return;
            }
        }
    });
    rx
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
                return Err(crate::i18n::tr("アニメーションの表示領域を作成できません").into());
            }
            for rect in self.surface.original_rects() {
                let part = CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom);
                let ok = part != 0 && CombineRgn(union, union, part, 2) != 0; // RGN_OR
                if part != 0 { DeleteObject(part); }
                if !ok {
                    DeleteObject(union);
                    return Err(crate::i18n::tr("アニメーションの表示領域を結合できません").into());
                }
            }
            // Redraw: a newly exposed part was shown unpainted (black) until the
            // next patch transfer, which read as rectangles popping in.
            if SetWindowRgn(self.overlay, union, 1) == 0 {
                DeleteObject(union);
                return Err(crate::i18n::tr("アニメーションの表示領域を変更できません").into());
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
    pub fn draw_motion(&mut self, cues: &[Cue], elapsed: Duration, strength: f32) {
        if self.color_owner == 0 || self.surface.reference_border {
            return;
        }
        if !is_front(self.color_owner) {
            self.hide();
            return;
        }
        if self.gpu_motion_frame(cues, elapsed, strength) {
            return;
        }
        let mut changed_shape = false;
        let warp = std::time::Instant::now();
        let dirty: Vec<_> = self
            .surface
            .motion
            .regions
            .iter_mut()
            .zip(cues)
            .filter_map(|(p, c)| {
                let was_active = p.animated;
                let rect = if strength == 1. { p.draw(c, elapsed) } else { p.draw_scaled(c, elapsed, strength) };
                changed_shape |= p.animated != was_active;
                rect
            })
            .collect();
        LAST_WARP_MS.store(warp.elapsed().as_millis() as u32, std::sync::atomic::Ordering::Relaxed);
        if changed_shape && self.update_original_shape().is_err() {
            self.hide();
            return;
        }
        self.repaint_patches(dirty);
    }
    pub fn finish_motion(&mut self) {
        self.stop_gpu_motion(false);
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

    /// Experimental AI loop: draws the moving parts of the page's rigged cues
    /// off screen on a thread, `FRAMES` frames `FRAME_MS` apart, each cue
    /// looping from its start. Every part found is drafted, or the largest (Tuning::ai_few);
    /// `whole`, for each cue (a CG moving as one panel): its whole picture as one part;
    /// `make`: for the faces only, a square around each instead (the bodies keep the app's motion),
    /// overlapping squares as one. Saved parts never change the requested mode.
    pub fn ai_drafts(&self, cues: &[Cue], whole: &[bool], make: crate::settings::AiMake, expression: u8, data: std::path::PathBuf, snap: Option<crate::ai_loop::ScreenFiles>) -> std::sync::mpsc::Receiver<crate::ai_loop::Drafting> {
        let width = u32::try_from(self.surface.info.width).unwrap_or(0);
        ai_drafts_from(&self.surface.bgra, width, self.surface.info.height.unsigned_abs(), cues, whole, make, expression, data, snap, Vec::new())
    }

    /// For each cue, the longest AI loop on it that plays at its own speed (`Cue::ai`).
    pub fn ai_lengths(&self) -> impl Iterator<Item = Duration> + '_ {
        self.surface.motion.regions.iter().map(|p| Duration::from_secs_f32(p.ai.iter().filter_map(crate::ai_loop::Part::own_loop).fold(0., f32::max)))
    }

    pub fn add_ai_part(&mut self, part: crate::ai_loop::Part, instant: bool) -> bool {
        self.surface.add_ai_part(part, instant)
    }

    pub fn replace_ai_parts(&mut self, parts: Vec<crate::ai_loop::Part>, planned: Option<usize>) -> bool {
        self.surface.replace_ai_parts(parts, planned, false)
    }

    /// RIFE's motion for a part on screen (it takes it at its loop's next start).
    pub fn ai_motion(&mut self, frames: &std::sync::Arc<[Vec<u8>]>, flows: &std::sync::Arc<[crate::interp::Flow]>, times: &std::sync::Arc<[f32]>) -> bool {
        self.surface.ai_motion(frames, flows, times)
    }

    pub fn replay_ai_parts(&mut self, parts: Vec<crate::ai_loop::Part>) -> bool {
        let planned = Some(parts.len());
        self.surface.replace_ai_parts(parts, planned, true)
    }

    /// Fingerprint the immutable pixels, not the overlay's currently animated pixels.
    pub fn animation_base(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.surface.info.width.hash(&mut h);
        self.surface.info.height.hash(&mut h);
        self.surface.original_only.hash(&mut h);
        self.surface.bgra.hash(&mut h);
        h.finish()
    }

    fn repaint_patches(&self, dirty: Vec<Rect>) {
        // v0.4.0fix1: paint each changed area on its own. Invalidating them all
        // before one UpdateWindow merged them into one bounding box, which
        // repainted the whole page under every frame.
        unsafe {
            for rect in &dirty {
                InvalidateRect(self.overlay, rect, 0);
                UpdateWindow(self.overlay);
            }
        }
    }
}

/// A rig belongs to the part containing its centre, in cue-local coordinates.
/// For each moving region use the largest rig. A head and a lower body can
/// both be IceBar, with independent axes in a single part.
fn motions_in(cue: &Cue, (x, y, w, h): (usize, usize, usize, usize)) -> Vec<String> {
    let Some(scene) = &cue.effect.scene else { return Vec::new() };
    let mut rigs: Vec<_> = scene.puppets.iter().filter(|p| {
        (x..x + w).contains(&((p.rect.x + p.rect.w / 2) as usize))
            && (y..y + h).contains(&((p.rect.y + p.rect.h / 2) as usize))
    }).collect();
    rigs.sort_by_key(|p| std::cmp::Reverse(u64::from(p.rect.w) * u64::from(p.rect.h)));
    let mut motions = Vec::new();
    let mut sides: [Option<(u8, Area, String)>; 2] = [None, None];
    for &kind in crate::scene_words::MOTIONS {
        for p in rigs.iter().filter(|p| p.kind == kind || p.also == Some(kind)) {
            if let Some(name) = crate::scene_words::motion_name(kind, p) {
                // Only a wide crop with two distinct outer bodies qualifies.
                // Centre detections on a spread are often duplicate boxes.
                let rank = crate::scene_words::Hip::from_name(&name).map_or(0, |hip| hip.priority());
                let cx = (p.rect.x + p.rect.w / 2) as usize - x;
                if w > h && rank > 0 && (cx * 5 <= 2 * w || cx * 5 >= 3 * w) {
                    let side = &mut sides[usize::from(cx * 2 >= w)];
                    if side.as_ref().is_none_or(|(best, _, _)| rank > *best) {
                        *side = Some((rank, p.rect, name.clone()));
                    }
                }
                if !motions.contains(&name) {
                    motions.push(name);
                }
            }
        }
    }
    if let [Some((_, l, left)), Some((_, r, right))] = sides {
        let overlap = (l.x + l.w).min(r.x + r.w).saturating_sub(l.x.max(r.x));
        if overlap * 2 < l.w.min(r.w) {
            motions.retain(|name| crate::scene_words::Hip::from_name(name).is_none());
            motions.push(format!("{left}@left"));
            motions.push(format!("{right}@right"));
        }
    }
    // Use the visible face in this crop, never a guessed head or the size
    // of a puppet. This is a wording cue only, with no mask or motion limit.
    if scene.faces.iter().zip(&scene.scores).any(|(f, &score)| {
        let (l, t, fw, fh) = (f.x as usize, f.y as usize, f.w as usize, f.h as usize);
        let vw = (l + fw).min(x + w).saturating_sub(l.max(x));
        let vh = (t + fh).min(y + h).saturating_sub(t.max(y));
        score >= 70 && vw * vh * 10 >= fw * fh * 7 && vw * vh * 5 >= w * h
            && (vw * 100 >= w * 55 || vh * 100 >= h * 55)
    }) {
        motions.push("close_up".to_owned());
    }
    motions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_words_belong_to_the_part_even_when_a_rig_has_an_expression() {
        let area = Area { x: 70, y: 40, w: 160, h: 80 };
        let scene = Scene::parse(
            "P slide_bar+flushed 0 0 80 80 1 1 ff ff 40 40 100 0 40 40 55 45 3 | \
             P hip_bob 80 0 80 80 1 1 00 ff 40 40 100 0 | P hip_bob 90 5 30 50 1 1 00 ff 15 20 100 0",
            area.w, area.h).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        assert_eq!(motions_in(&cue, (0, 0, 80, 80)), ["slide_bar:right"]);
        assert_eq!(motions_in(&cue, (80, 0, 80, 80)), ["hip_bob"]);
        assert_eq!(motions_in(&cue, (0, 0, 160, 80)), ["slide_bar:right", "hip_bob"]);
        assert!(motions_in(&cue, (0, 0, 40, 80)).is_empty());
    }

    #[test]
    fn ice_bar_keeps_its_axis_and_the_region_that_moves() {
        let area = Area { x: 0, y: 0, w: 240, h: 80 };
        let scene = Scene::parse(
            "P ice_bar 0 0 80 80 1 1 ff ff 40 40 100 0 40 40 15 65 3 | \
             P ice_bar 80 0 80 80 1 1 ff 00 40 40 100 0 40 40 40 10 3 | \
             P ice_bar 160 0 80 80 1 1 ff 00 40 40 100 0",
            area.w, area.h).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        assert_eq!(motions_in(&cue, (0, 0, 80, 80)), ["ice_bar:head:down-left"]);
        assert_eq!(motions_in(&cue, (80, 0, 80, 80)), ["ice_bar:body:up"]);
        assert_eq!(motions_in(&cue, (160, 0, 80, 80)), ["ice_bar"]);
        let motions = motions_in(&cue, (0, 0, 240, 80));
        let names: Vec<_> = motions.iter().map(String::as_str).collect();
        let prompt = crate::scene_words::words(|_| 0., 1, &names, None);
        assert!(prompt.contains("head slides diagonally down and left") && prompt.contains("hips drive straight up and back"));
        assert!(!prompt.contains("drive from side to side"));
    }

    #[test]
    fn a_slide_and_lower_body_log_their_scales_but_only_prompt_for_direction() {
        let area = Area { x: 0, y: 0, w: 1188, h: 1578 };
        let scene = Scene::parse(
            "P slide_bar+flushed 0 13 1188 1564 1 1 ff ff 677 446 303 0 691 374 776 405 77 | \
             P ice_bar 0 490 1188 1088 1 1 ff 00 594 744 400 250 594 744 594 1065 34",
            area.w, area.h).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        let motions = motions_in(&cue, (0, 0, 1188, 1578));
        assert_eq!(motions, ["slide_bar:right~303", "ice_bar:body:down~400"]);
        let text = crate::scene_words::words(|_| 0., 1, &motions.iter().map(String::as_str).collect::<Vec<_>>(), None);
        assert_eq!(text, crate::scene_words::words(|_| 0., 1, &["slide_bar:right", "ice_bar:body:down"], None));
    }

    #[test]
    fn spread_hips_lead_and_keep_the_slide_and_two_repeats() {
        // Two outer bodies plus a duplicate in the middle of one wide part.
        let area = Area { x: 0, y: 0, w: 2707, h: 1685 };
        let scene = Scene::parse(
            "P hip_bob 1208 590 556 1088 1 1 ff 00 280 0 400 250 | \
             P slide_bar 1383 0 1324 1684 1 1 ff ff 983 592 400 500 1017 475 941 585 136 | \
             P hip_bob 1383 620 1288 1064 1 1 ff 00 645 0 400 750 | \
             P hip_bob 1208 590 556 1088 1 1 ff 00 280 0 400 1250 | \
             P hip_bob 0 597 1496 1088 1 1 ff 00 748 0 400 1750",
            area.w, area.h).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        let motions = motions_in(&cue, (0, 0, 2707, 1685));
        assert_eq!(motions, ["slide_bar:down-left~400", "hip_bob~400@left", "hip_bob~400@right"]);
        let say = |m: &[&str]| crate::scene_words::words(|_| 0., 2, m, None);
        let before = say(&["slide_bar:down-left~400", "hip_bob~400"]);
        let now = say(&motions.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(now, before.replace("The hips", "On both the left and the right, the hips"));
        assert!(now.starts_with("On both the left and the right, the hips drive back and forth along the direction they face"));
        assert!(now.contains("firm, full strokes") && now.contains("head slides diagonally down and left") && now.contains("twice"));
        assert_eq!(motions_in(&cue, (0, 0, 1350, 1685)), ["hip_bob~400"]);
    }

    #[test]
    fn only_a_large_confident_face_inside_the_current_part_gets_the_expression_cue() {
        let area = Area { x: 0, y: 0, w: 2424, h: 1680 };
        let has_cue = |face: &str, crop| {
            let spec = format!("P calm 0 0 2424 1680 1 1 ff ff 1200 700 100 0 | F {face}");
            let scene = Scene::parse(&spec, area.w, area.h).unwrap();
            let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
            motions_in(&cue, crop).iter().any(|m| m == "close_up")
        };
        let full = (0, 0, 2424, 1680);
        assert!(has_cue("721 382 942 1019 s83", full));
        assert!(!has_cue("721 382 942 1019 s44", full));
        assert!(!has_cue("297 357 617 647 s74", full));
        assert!(!has_cue("721 382 942 1019 s83", (1350, 300, 800, 1100)));
        assert!(has_cue("297 357 617 647 s74", (220, 240, 900, 960)));
    }

    #[test]
    fn spread_with_different_hips_keeps_each_direction_and_does_not_split_one_body() {
        let area = Area { x: 0, y: 0, w: 2452, h: 1680 };
        let words = |spec: &str| {
            let scene = Scene::parse(spec, area.w, area.h).unwrap();
            let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
            motions_in(&cue, (0, 0, 2452, 1680))
        };
        let pair = words("P ice_bar 1092 588 1360 1092 1 1 ff 00 680 0 400 0 | \
                          P hip_bob 1 588 1340 1092 1 1 ff 00 671 0 400 500 | \
                          P slide_bar+flushed 0 0 1416 1680 1 1 ff ff 606 1101 400 750 530 812 699 981 259 | \
                          P hip_bob 1 588 1340 1092 1 1 ff 00 671 0 400 1000");
        assert_eq!(pair, ["slide_bar:down-right~400", "hip_bob~400@left", "ice_bar~400@right"]);
        assert_eq!(words("P hip_bob 0 588 1920 1092 1 1 ff 00 970 0 400 0 | \
                          P hip_bob 520 588 1900 1092 1 1 ff 00 950 0 400 250"), ["hip_bob~400"]);
        let axis = words("P ice_bar 40 500 960 1000 1 1 ff 00 480 0 400 0 480 20 480 160 8 | \
                          P hip_bob 1400 500 960 1000 1 1 ff 00 480 0 400 250");
        assert_eq!(axis, ["ice_bar:body:down~400@left", "hip_bob~400@right"]);
    }

    #[test]
    fn first_frame_is_already_generated_when_replayed_and_plain_when_off() {
        let area = Area { x: 0, y: 0, w: 48, h: 32 };
        let scene = Scene::parse("P calm 0 0 48 32 1 1 ff ff 24 16 100 0", 48, 32).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        let pixel = (15 * 48 + 20) * 4;
        let mut normal = striped_surface();
        normal.update_patches(std::slice::from_ref(&cue), &[]).unwrap();
        normal.motion.regions[0].draw(&cue, Duration::ZERO);
        let plain = normal.motion.regions[0].pixels[pixel];

        let mut warm = striped_surface();
        warm.update_patches(std::slice::from_ref(&cue), &[]).unwrap();
        let rect = (8, 5, 32, 24);
        let part = crate::ai_loop::Part {
            cue: 0, area, rect, frame_ms: 80,
            frames: vec![vec![230; 32 * 24 * 4]].into(), shown: std::time::Instant::now(),
            eyes: Vec::new(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false,
        };
        assert!(warm.replace_ai_parts(vec![part], Some(1), true));
        assert!(warm.motion.regions[0].draw(&cue, Duration::ZERO).is_some());
        assert_ne!(plain, 230);
        assert_eq!(warm.motion.regions[0].pixels[pixel], 230);
        assert!(normal.motion.regions[0].ai.is_empty());
    }

    /// The single-threaded loop blend_ai replaced, kept to compare the picture.
    fn blend_plain(pixels: &mut [u8], width: usize, part: &crate::ai_loop::Part, phase: f32) {
        let (x, y, w, h) = part.rect;
        let n = part.frames.len();
        let (i0, t) = part.at(phase);
        let (f0, f1) = (&part.frames[i0], &part.frames[(i0 + 1) % n]);
        let flow = part.flows.get(i0 % n).filter(|_| part.flows.len() == n);
        let feather = (w.min(h) / 8).max(4) as f32;
        let edge = |i: usize, len: usize| smooth((i.min(len - 1 - i) as f32 + 0.5) / feather);
        for yy in 0..h {
            let ey = edge(yy, h);
            let row = ((y + yy) * width + x) * 4;
            let mut step = [0f32; 2];
            for xx in 0..w {
                let a = ey * edge(xx, w);
                if a <= 0. {
                    continue;
                }
                let o = row + xx * 4;
                let (k0, k1) = match flow {
                    Some(fl) => {
                        if xx % 4 == 0 {
                            step = fl.at(xx as f32 + 2., yy as f32 + 0.5);
                        }
                        let at = |s: f32| {
                            let (sx, sy) = (xx as f32 + s * step[0], yy as f32 + s * step[1]);
                            let (sx, sy) = (sx.round().clamp(0., (w - 1) as f32) as usize, sy.round().clamp(0., (h - 1) as f32) as usize);
                            (sy * w + sx) * 4
                        };
                        (at(-t), at(1. - t))
                    }
                    None => ((yy * w + xx) * 4, (yy * w + xx) * 4),
                };
                for c in 0..3 {
                    let ai = f32::from(f0[k0 + c]) * (1. - t) + f32::from(f1[k1 + c]) * t;
                    let live = f32::from(pixels[o + c]);
                    pixels[o + c] = (live + a * (ai - live)).round() as u8;
                }
            }
        }
    }

    /// A noisy patch of w x h with an AI part over most of it, fully faded in.
    fn ai_patch(w: usize, h: usize, frames: usize, moving: bool) -> (Patch, Cue) {
        let mut seed = 7u32;
        let mut noise = |len: usize| -> Vec<u8> {
            (0..len).map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            }).collect()
        };
        let page = noise(w * h * 4);
        let area = Area { x: 0, y: 0, w: w as u32, h: h as u32 };
        let spec = format!("P calm 0 0 {w} {h} 1 1 ff ff {} {} 100 0", w / 2, h / 2);
        let scene = Scene::parse(&spec, area.w, area.h).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        let mut surface = Surface::new();
        surface.info = BitmapInfo::rgb32(area.w, area.h);
        surface.bgra = page;
        surface.update_patches(std::slice::from_ref(&cue), &[]).unwrap();
        let rect = (w / 16, h / 16, w - w / 8, h - h / 8);
        let frames: Vec<Vec<u8>> = (0..frames).map(|_| noise(rect.2 * rect.3 * 4)).collect();
        let flows = if moving { crate::interp::flows(&frames, rect.2, rect.3) } else { Vec::new() };
        assert_eq!(flows.is_empty(), !moving);
        let part = crate::ai_loop::Part {
            cue: 0, area, rect, frame_ms: 80, frames: frames.into(), shown: std::time::Instant::now(),
            eyes: Vec::new(), flows: flows.into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false,
        };
        assert!(surface.replace_ai_parts(vec![part], Some(1), true));
        (surface.motion.regions.remove(0), cue)
    }

    #[test]
    fn the_parallel_ai_blend_draws_the_same_picture() {
        for v in [0., 0.25, 0.499_999_97, 0.5, 1.5, 2.499_999_8, 2.5, 126.499_99, 126.5, 254.5, 255.] {
            assert_eq!(nearest(v), v.round() as usize, "{v}");
        }
        assert_eq!((nearest(-0.4), nearest(-7.6)), (0, 0));
        for (w, h) in [(96, 80), (211, 333)] {
            for moving in [false, true] {
                let (mut patch, _) = ai_patch(w, h, 3, moving);
                for phase in [0., 0.1, 0.34, 0.5, 0.83, 0.999] {
                    patch.pixels.copy_from_slice(&patch.clean);
                    let mut plain = patch.pixels.clone();
                    blend_plain(&mut plain, w, &patch.ai[0], phase);
                    patch.blend_ai(phase);
                    assert_ne!(patch.pixels, patch.clean);
                    assert!(patch.pixels == plain, "{w}x{h} moving={moving} phase={phase}");
                }
            }
        }
    }

    /// Median ms of one frame of a w x h picture, nothing shown: clearing, warping, the
    /// old single-threaded blend and the present one.
    fn ai_frame_times(w: usize, h: usize, moving: bool) -> [f32; 4] {
        let median = |mut v: Vec<f32>| { v.sort_by(f32::total_cmp); v[v.len() / 2] };
        let (mut patch, cue) = ai_patch(w, h, 3, moving);
        let mut times = [const { Vec::new() }; 4];
        for i in 0..31 {
            let at = i as f32 / 31.;
            let mut mark = std::time::Instant::now();
            let mut lap = |k: usize, times: &mut [Vec<f32>; 4]| {
                times[k].push(mark.elapsed().as_secs_f32() * 1000.);
                mark = std::time::Instant::now();
            };
            patch.clear_ai_rects();
            lap(0, &mut times);
            let scene = patch.scene.as_mut().unwrap();
            scene.draw(&patch.clean, &mut patch.pixels, w, h, at * cue.effect.duration().as_secs_f32(), 1.);
            lap(1, &mut times);
            let mut plain = patch.pixels.clone();
            let started = std::time::Instant::now();
            blend_plain(&mut plain, w, &patch.ai[0], at);
            times[2].push(started.elapsed().as_secs_f32() * 1000.);
            let started = std::time::Instant::now();
            patch.blend_ai(at);
            times[3].push(started.elapsed().as_secs_f32() * 1000.);
            assert!(plain == patch.pixels);
        }
        times.map(median)
    }

    /// cargo test --release frame_time_of_ai_parts -- --ignored --nocapture: how one
    /// frame of a big picture splits up, the old single-threaded blend beside it.
    #[test]
    #[ignore]
    fn frame_time_of_ai_parts() {
        for (w, h) in [(1040, 1080), (1920, 1080)] {
            for moving in [false, true] {
                let [clear, warp, plain, blend] = ai_frame_times(w, h, moving);
                println!("{w}x{h} moving={moving}: clear {clear:.1} warp {warp:.1} blend before {plain:.1} now {blend:.1} ms");
            }
        }
    }

    /// Sizes above 1920x1080 are tested only when the person at the PC allows that run.
    /// Computes only: no window is shown.
    /// Without the variable it says so and ends, also in a plain `--ignored` run:
    /// $env:CCM_ALLOW_BIG_VIEW_TEST='1'; cargo test --release big_view_motion_pace_with_permission -- --ignored --nocapture; Remove-Item Env:CCM_ALLOW_BIG_VIEW_TEST
    #[test]
    #[ignore = "needs permission: CCM_ALLOW_BIG_VIEW_TEST=1 (above 1920x1080)"]
    fn big_view_motion_pace_with_permission() {
        if std::env::var("CCM_ALLOW_BIG_VIEW_TEST").as_deref() != Ok("1") {
            // Not println!: the test runner hides that unless --nocapture is given.
            let _ = std::io::Write::write_all(&mut std::io::stderr(), concat!(
                "\nSKIPPED big_view_motion_pace_with_permission: nothing above 1920x1080 was measured.\n",
                "To allow one run: $env:CCM_ALLOW_BIG_VIEW_TEST='1'; cargo test --release ",
                "big_view_motion_pace_with_permission -- --ignored --nocapture; ",
                "Remove-Item Env:CCM_ALLOW_BIG_VIEW_TEST\n").as_bytes());
            return;
        }
        for (w, h) in [(2560, 1440), (3840, 2160)] {
            for moving in [false, true] {
                let [clear, warp, _, blend] = ai_frame_times(w, h, moving);
                let cost = clear + warp + blend;
                let period = |fps60| crate::app::motion_period(fps60, crate::app::big_view(w as u32, h as u32));
                println!("{w}x{h} moving={moving}: {cost:.1} ms a frame, one every {} ms, 60fps {} ms",
                    period(false), period(true));
            }
        }
    }

    #[test]
    fn rerun_replaces_only_after_every_part_matches_the_live_view() {
        let mut surface = striped_surface();
        let area = Area { x: 0, y: 0, w: 48, h: 32 };
        let scene = Scene::parse("P calm 0 0 48 32 1 1 ff ff 24 16 100 0", 48, 32).unwrap();
        let cue = Cue::grounded(area, area, "sway").unwrap().with_scene(Some(std::sync::Arc::new(scene)));
        surface.update_patches(&[cue], &[]).unwrap();
        let part = |x, v| crate::ai_loop::Part {
            cue: 0, area, rect: (x, 0, 8, 8), frame_ms: 80,
            frames: vec![vec![v; 8 * 8 * 4]].into(), shown: std::time::Instant::now(),
            eyes: Vec::new(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false,
        };
        assert!(surface.add_ai_part(part(0, 90), true));
        assert!(surface.add_ai_part(part(8, 91), true));
        assert!(surface.motion.regions[0].ai[0].shown.elapsed() >= Duration::from_millis(300));
        assert!(!surface.replace_ai_parts(vec![part(0, 110)], Some(2), false));
        let mut invalid = part(8, 111);
        invalid.area.x = 1;
        assert!(!surface.replace_ai_parts(vec![part(0, 110), invalid], Some(2), false));
        assert_eq!(surface.motion.regions[0].ai.iter().map(|p| p.frames[0][0]).collect::<Vec<_>>(), vec![90, 91]);
        assert!(surface.replace_ai_parts(vec![part(0, 110), part(8, 111)], Some(2), false));
        assert_eq!(surface.motion.regions[0].ai.iter().map(|p| p.frames[0][0]).collect::<Vec<_>>(), vec![90, 91, 110, 111]);
    }

    #[test]
    fn drafts_respect_face_mode_when_it_takes_more_parts() {
        use crate::ai_loop::{Drafting, face_rect};
        let (w,h)=(192,128);
        let bgra=[74,137,184,255].repeat(w*h);
        let area=Area { x:0,y:0,w:w as u32,h:h as u32 };
        use crate::settings::AiMake;
        let run=|faces, boxes: &str| {
            let make=AiMake::from_parts(false,faces,false);
            let spec=format!("P calm 0 0 192 128 1 1 ff ff 96 64 100 0{boxes}");
            let motion=Scene::parse(&spec, area.w,area.h).unwrap();
            let cue=Cue::grounded(area,area,"calm").unwrap().with_scene(Some(std::sync::Arc::new(motion)));
            let rx=ai_drafts_from(&bgra,area.w,area.h,&[cue],&[true],make,0,std::path::PathBuf::new(),None,Vec::new());
            let Drafting::Count(n,note,_)=rx.recv().unwrap() else { panic!("missing count") };
            let rects=rx.iter().map(|m| match m {
                Drafting::Part(d) => { assert_eq!(d.whole,!faces);d.rect },
                _ => panic!("unexpected message"),
            }).collect::<Vec<_>>();
            assert_eq!(n,rects.len());
            (rects,note)
        };
        let boxes=" | F 24 24 24 24 | F 136 24 24 24";
        assert_eq!(run(false,boxes).0,vec![(0,0,w,h)]);
        assert_eq!(run(true,boxes).0,vec![
            face_rect((24,24,24,24),w,h).unwrap(),
            face_rect((136,24,24,24),w,h).unwrap(),
        ]);
        let (empty,note)=run(true,"");
        assert!(empty.is_empty());
        assert!(note.contains("検出できなかった"));
    }

    #[test]
    fn a_part_has_a_face_only_when_a_face_box_lies_in_it() {
        use crate::ai_loop::Drafting;
        let (w, h) = (384, 128);
        let bgra = [74, 137, 184, 255].repeat(w * h);
        // Two areas side by side, each one whole part; only the first has a face box.
        let cue = |x: u32, boxes: &str| {
            let area = Area { x, y: 0, w: 192, h: 128 };
            let spec = format!("P calm 0 0 192 128 1 1 ff ff 96 64 100 0{boxes}");
            let motion = Scene::parse(&spec, area.w, area.h).unwrap();
            Cue::grounded(area, area, "calm").unwrap().with_scene(Some(std::sync::Arc::new(motion)))
        };
        let cues = [cue(0, " | F 24 24 24 24"), cue(192, "")];
        let run = |faces| {
            let rx = ai_drafts_from(&bgra, w as u32, h as u32, &cues, &[true, true], crate::settings::AiMake::from_parts(false, faces, false), 0, std::path::PathBuf::new(), None, Vec::new());
            assert!(matches!(rx.recv().unwrap(), Drafting::Count(..)));
            rx.iter().map(|m| match m { Drafting::Part(d) => (d.cue, d.face), _ => panic!("unexpected message") }).collect::<Vec<_>>()
        };
        assert_eq!(run(false), [(0, true), (1, false)]);
        // Faces only: every part is a face.
        assert_eq!(run(true), [(0, true)]);
    }

    #[test]
    fn a_move_near_the_edge_never_repeats_the_edge_row() {
        // Rows 0..=200 moving up by 12 (the sample is below): the higher quality
        // eases the move instead of taking the last row again and again.
        let (max, d) = (200f32, -12f32);
        let source: Vec<f32> = (0..=200).map(|at| at as f32 - ease_inside(d, at as f32, max)).collect();
        assert!(source.windows(2).all(|w| w[1] > w[0] + 0.5 && w[1] - w[0] < 1.01), "no row twice");
        assert_eq!((source[0], source[100], source[200]), (12., 112., 200.));
        // Toward the first row too, and nothing changes away from the edges.
        assert_eq!(ease_inside(12., 0., max), 0.);
        assert_eq!(ease_inside(12., 100., max), 12.);
    }

    #[test]
    fn comfyui_makes_no_tiny_parts_and_tells_guessed_heads_from_faces() {
        use crate::ai_loop::Drafting;
        use crate::settings::AiMake;
        // A sure face, a weak one, a head guessed from its body, and a tiny panel.
        let (w, h) = (900u32, 900u32);
        let bgra = [74, 137, 184, 255].repeat((w * h) as usize);
        let area = |i: u32| if i < 3 { Area { x: 0, y: i * 280, w: 400, h: 264 } } else { Area { x: 500, y: 0, w: 72, h: 72 } };
        let cues: Vec<Cue> = ["s82", "s47", "s0 tears", "s82"].iter().enumerate().map(|(i, sure)| {
            let a = area(i as u32);
            let scene = Scene::parse(&format!("P calm 0 0 {} {} 1 1 ff ff 30 30 100 0 | F 20 20 40 40 {sure}", a.w, a.h), a.w, a.h).unwrap();
            assert_eq!(scene.drops, [(sure.contains("tears"), false)]);
            Cue::grounded(a, a, "calm").unwrap().with_scene(Some(std::sync::Arc::new(scene)))
        }).collect();
        let run = |make: AiMake| {
            let rx = ai_drafts_from(&bgra, w, h, &cues, &[false; 4], make, 0, std::path::PathBuf::new(), None, Vec::new());
            rx.iter().filter_map(|m| match m { Drafting::Part(d) => Some((d.cue, d.face)), _ => None }).collect::<Vec<_>>()
        };
        assert_eq!(run(AiMake::ComfyBody), [(0, true), (1, false), (2, false)]);
        assert_eq!(run(AiMake::ComfyHq), [(0, true), (1, false), (2, false)]);
        // This PC's stay as they were.
        assert_eq!(run(AiMake::LocalBody).iter().map(|p| p.0).collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn every_part_found_is_drafted() {
        use crate::ai_loop::Drafting;
        // Two pages of three panels each, one face in every panel.
        let (w, h) = (400u32, 480u32);
        let bgra = [74, 137, 184, 255].repeat((w * h) as usize);
        let cues: Vec<Cue> = (0..6).map(|i| {
            let area = Area { x: i % 2 * 200, y: i / 2 * 160, w: 192, h: 128 };
            let scene = Scene::parse("P calm 0 0 192 128 1 1 ff ff 96 64 100 0 | F 60 40 24 24", 192, 128).unwrap();
            Cue::grounded(area, area, "calm").unwrap().with_scene(Some(std::sync::Arc::new(scene)))
        }).collect();
        let rx = ai_drafts_from(&bgra, w, h, &cues, &[false; 6], crate::settings::AiMake::LocalFaces, 0, std::path::PathBuf::new(), None, Vec::new());
        assert!(matches!(rx.recv().unwrap(), Drafting::Count(6, ..)));
        let made: Vec<_> = rx.iter().map(|m| match m { Drafting::Part(d) => d.cue, _ => panic!("unexpected message") }).collect();
        assert_eq!(made, [0, 1, 2, 3, 4, 5]);
        // Or the four largest only.
        let _few = crate::panel_motion::Tuning { ai_few: true, ..crate::panel_motion::Tuning::current() }.apply();
        let rx = ai_drafts_from(&bgra, w, h, &cues, &[false; 6], crate::settings::AiMake::LocalFaces, 0, std::path::PathBuf::new(), None, Vec::new());
        assert!(matches!(rx.recv().unwrap(), Drafting::Count(4, ..)));
        assert_eq!(rx.iter().count(), 4);
    }

    #[test]
    fn a_face_found_by_two_overlapping_areas_is_made_once() {
        // The picture of NOTES 2026-12-19: one face in the overlap of two areas.
        let faces = [
            (0, [1100., 300., 420., 420.], (0, 195, 1156, 1156)),
            (1, [1104., 296., 416., 424.], (0, 176, 1220, 1220)),
            // Another face elsewhere in the first area stays.
            (0, [2000., 200., 200., 200.], (1700, 0, 550, 550)),
        ];
        assert_eq!(one_square_per_face(&faces), vec![false, true, true]);
        // Equal squares: the later area, painted on top.
        let tie = [(0, [0., 0., 100., 100.], (0, 0, 275, 275)), (1, [5., 5., 100., 100.], (0, 0, 275, 275))];
        assert_eq!(one_square_per_face(&tie), vec![false, true]);
        // Two faces in one area are merged later, not dropped here.
        let one_area = [(0, [0., 0., 100., 100.], (0, 0, 275, 275)), (0, [10., 10., 100., 100.], (0, 0, 275, 275))];
        assert_eq!(one_square_per_face(&one_area), vec![true, true]);
    }

    #[test]
    fn ai_parts_at_double_speed_play_twice_a_period() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // A loop of its own length: by itself, and in a page's file in whole numbers.
        let on = AiTime { phase: 0.7, since: Some(6.3), repeats: true, times: 1. };
        assert!(near(on.of(Some(5.04), None), 0.25) && near(on.of(None, None), 0.7));
        assert!(near(on.of(Some(5.04), Some((1.26, 5.04))), 0.25) && near(on.of(Some(2.016), Some((0.42, 5.04))), 0.25));
        assert!(near(AiTime::from(0.7).of(Some(5.04), None), 0.7));
        // With pauses between the movements: once, as fast, then held at the end.
        let once = |since| AiTime { phase: 0.97, since: Some(since), repeats: false, times: 1. }.of(Some(5.04), None);
        assert!(near(once(1.26), 0.25) && near(once(4.9), 4.9 / 5.04) && near(once(5.04), 0.999) && near(once(60.), 0.999));
        assert!(near(AiTime { phase: 0.97, since: Some(60.), repeats: false, times: 1. }.of(None, None), 0.97));
        assert!(near(loop_phase(1., 4., true, 1.), 0.25));
        assert!(near(loop_phase(1., 4., true, 2.), 0.5));
        assert!(near(loop_phase(3., 4., true, 2.), 0.5));
        // Played once: twice through, then held at the end.
        assert!(near(loop_phase(3., 4., false, 2.), 0.5));
        assert!(near(loop_phase(3.9, 4., false, 2.), 0.97));
        assert!(near(loop_phase(9., 4., false, 1.), 0.97));
    }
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
    fn facial_reactions_have_distinct_beats_and_scaled_travel() {
        let pose = |kind, time| puppet_motion(kind, time, 1.);
        for (kind, peak) in [(Kind::Twitch, 0.24), (Kind::Shy, 0.58), (Kind::Laugh, 0.17), (Kind::Surprised, 0.16)] {
            assert_eq!(pose(kind, 0.), (0., 0., 0.));
            assert_eq!(pose(kind, 1.), (0., 0., 0.));
            let (_, _, y) = pose(kind, peak);
            assert!(y < -2.);
            for limit in [1.6, 2.5, 4.] {
                let (_, _, scaled) = puppet_motion(kind, peak, limit);
                assert!((scaled - y * limit).abs() < 0.01);
            }
        }
        assert!(pose(Kind::Twitch, 0.24).1 > 3. && pose(Kind::Twitch, 0.56).1 < -2.);
        assert_eq!(pose(Kind::Twitch, 0.42).1, 0.);
        assert!(pose(Kind::Shy, 0.3).2 > pose(Kind::Shy, 0.58).2);
        for (lift, rest) in [(0.17, 0.30), (0.43, 0.57), (0.70, 0.86)] {
            assert!(pose(Kind::Laugh, lift).2 < -3.);
            assert_eq!(pose(Kind::Laugh, rest).2, 0.);
        }
    }

    #[test]
    fn facial_rigs_move_only_after_their_delay_and_restore_the_original_pixels() {
        let (w, h) = (40, 32);
        let clean: Vec<u8> = (0..w*h).flat_map(|i| [(i % w * 5) as u8, (i / w * 7) as u8, 80, 255]).collect();
        for (name, peak) in [("twitch", 0.24), ("shy", 0.58), ("laugh", 0.17)] {
            let spec = format!("P {name} 6 4 24 24 1 1 ff ff 12 16 100 250");
            let scene = Scene::parse(&spec, w as u32, h as u32).unwrap();
            let mut render = SceneRender::new(&scene, &clean, w, h).unwrap();
            let mut pixels = clean.clone();
            let delay = scene.puppets[0].delay.as_secs_f32();
            let length = scene.puppets[0].kind.length().as_secs_f32();
            render.draw(&clean, &mut pixels, w, h, delay, 1.);
            assert_eq!(pixels, clean);
            render.draw(&clean, &mut pixels, w, h, delay + peak * length, 1.);
            assert_ne!(pixels, clean);
            for (i, (a, b)) in pixels.chunks_exact(4).zip(clean.chunks_exact(4)).enumerate() {
                if !(6..30).contains(&(i % w)) || !(4..28).contains(&(i / w)) {
                    assert_eq!(a, b);
                }
            }
            render.draw(&clean, &mut pixels, w, h, delay + length, 1.);
            assert_eq!(pixels, clean);
        }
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
    fn face_moves_along_a_thick_fixed_object_and_rests_at_both_ends() {
        let (w, h) = (96usize, 80usize);
        // A 14 px wide diagonal bar alongside a roughly 40 px face. Only the
        // bar uses red, so duplicates from inverse sampling also fail the test.
        let mut clean = vec![0u8; 4 * w * h];
        for y in 0..h {
            for x in 0..w {
                let (rx, ry) = (x as f32 - 30., y as f32 - 40.);
                let along = (rx * 0.8 + ry * 0.6).clamp(0., 60.);
                let on_bar = (rx - 0.8 * along).hypot(ry - 0.6 * along) <= 7.;
                let i = 4 * (y * w + x);
                clean[i..i + 4].copy_from_slice(&[(2 * x) as u8, (3 * y) as u8, if on_bar { 255 } else { 0 }, 255]);
            }
        }
        let head = "ff".repeat(12) + "00000000";
        let body = "ff".repeat(16);
        let rig = format!("P straw 0 0 {w} {h} 4 4 {head} {body} 30 50 200 0 30 40 78 76 7");
        for extra in ["", " | P twitch 20 28 60 42 1 1 ff ff 20 16 300 600 | S hop 46 48 12 10 1 1 8 700"] {
            let scene = Scene::parse(&format!("{rig}{extra}"), w as u32, h as u32).unwrap();
            let mut render = SceneRender::new(&scene, &clean, w, h).unwrap();
            let mut pixels = clean.clone();
            for time in [0., 0.9, 1.1, 2.] {
                render.draw(&clean, &mut pixels, w, h, time, 1.);
                if time == 0. || time == 2. {
                    assert_eq!(pixels, clean);
                } else {
                    for (a, b) in pixels.chunks_exact(4).zip(clean.chunks_exact(4)) {
                        assert_eq!(a[2], b[2], "shaft ink moved or was copied");
                        if b[2] != 0 { assert_eq!(a, b); }
                    }
                    // At its maximum travel the head moves 8 px along (0.8,0.6).
                    if time == 1.1 {
                        let i = 4 * (16 * w + 40);
                        assert_eq!(&pixels[i..i + 2], &[67, 34]);
                        let j = 4 * (76 * w + 10);
                        assert_eq!(&pixels[j..j + 4], &clean[j..j + 4], "body-only region moved");
                    }
                }
            }
        }
    }

    #[test]
    fn ice_bar_compresses_toward_the_grip_while_the_face_translates() {
        let (w, h) = (224usize, 96usize);
        for (kind, direction) in [("ice_bar", -1i32), ("ice_bar", 1), ("slide_bar", -1), ("slide_bar", 1)] {
            let mirror = |x: i32| if direction == 1 { x } else { w as i32 - 1 - x };
            let mask: String = (0..28 * 12)
                .map(|i| if mirror(8 * (i % 28) + 4) < 72 { "ff" } else { "00" }).collect();
            let mouth = mirror(64);
            let tip = mirror(194);
            let mut clean = vec![0u8; w * h * 4];
            for (i, pixel) in clean.chunks_exact_mut(4).enumerate() {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                let on_bar = (64..=194).contains(&mirror(x)) && (52..=68).contains(&y);
                pixel.copy_from_slice(&[x as u8, y as u8, if on_bar { 255 } else { 0 }, 255]);
            }
            let spec = format!("P {kind} 0 0 {w} {h} 28 12 {mask} {mask} 60 55 200 0 {mouth} 60 {tip} 60 8");
            let scene = Scene::parse(&spec, w as u32, h as u32).unwrap();
            let mut renderer = SceneRender::new(&scene, &clean, w, h).unwrap();
            let mut pixels = clean.clone();
            renderer.draw(&clean, &mut pixels, w, h, 1.1, 1.);
            // Visible bar length caps the 48 px advance at 36.4 px.
            // The 96 px point is outside the original head mask.
            for (x, y) in [(48, 20), (96, 36), (61, 45)] {
                let x = mirror(x);
                let i = 4 * (y * w + x as usize);
                assert_eq!(pixels[i] as i32, x - 36 * direction);
                assert_eq!(pixels[i + 1], y as u8);
            }
            let at = |x: i32| 4 * (60 * w + mirror(x) as usize);
            // The old mouth is clear, and one continuous, shortened bar now
            // occupies [100.4,194]. Its grip and width are unchanged.
            for x in 0..w as i32 {
                let red = pixels[at(x) + 2];
                if (102..=194).contains(&x) { assert_eq!(red, 255); }
                if x < 99 || x > 194 { assert_eq!(red, 0); }
            }
            let middle = at(147);
            assert_eq!(pixels[middle] as i32, mirror(129));
            let grip = at(194);
            assert_eq!(&pixels[grip..grip + 4], &clean[grip..grip + 4]);
            renderer.draw(&clean, &mut pixels, w, h, 2., 1.);
            assert_eq!(pixels, clean);
        }
    }

    #[test]
    fn separate_axis_keeps_expression_and_moves_its_base_in_the_same_frame() {
        let (w, h) = (240usize, 96usize);
        let clean = vec![0; w * h * 4];
        let mut pixels = clean.clone();
        let expression = "P happy 0 16 64 64 2 2 ffffffff ffffffff 32 32 100 0";
        let object = "P ice_bar 80 16 160 64 4 2 ffffffffffffffff 0000000000000000 36 32 100 250 36 32 136 32 8";
        let scene = Scene::parse(&format!("{expression} | {object}"), w as u32, h as u32).unwrap();
        let mut render = SceneRender::new(&scene, &clean, w, h).unwrap();
        let face = 48 * w + 32;
        let base = 48 * w + 104;
        let rod = 48 * w + 166;
        render.draw(&clean, &mut pixels, w, h, 0.15, 1.);
        // Already rising: the bounces ease in with sin² since 9395108 (|sin| rose
        // past 2 px by now; sin² is at about 1.4 px).
        assert!(render.dy[face] < -1., "face dy {}", render.dy[face]);
        assert_eq!(render.dx[rod], 0.);
        render.draw(&clean, &mut pixels, w, h, 0.25 + 0.55 * (2. / 4.5), 1.);
        assert!(render.dy[face] < -6.9);
        assert_eq!(render.dx[face], 0.);
        for i in [base, rod] {
            assert!((render.dx[i] - 24.).abs() < 0.001, "sample {i}: {}", render.dx[i]);
            assert_eq!(render.dy[i], 0.);
        }
        render.draw(&clean, &mut pixels, w, h, 2.25, 1.);
        assert!(render.dx.iter().chain(&render.dy).all(|&v| v == 0.));
    }

    #[test]
    fn rigid_axis_runs_four_fast_cycles_then_rests_without_changing_other_slots() {
        let (w, h) = (160usize, 64usize);
        let clean = vec![0; w * h * 4];
        let mut pixels = clean.clone();
        for (kind, body, cycles, period) in [
            ("ice_bar", "0000", 4, (2. / 3.) / 1.5),
            ("ice_bar", "0001", 1, 2.),
            ("slide_bar", "0000", 1, 2.),
        ] {
            let spec = format!("P {kind} 0 0 {w} {h} 2 1 ffff {body} 24 32 100 500 24 32 124 32 8");
            let scene = Scene::parse(&spec, w as u32, h as u32).unwrap();
            assert_eq!(scene.duration(), std::time::Duration::from_millis(2500));
            let mut renderer = SceneRender::new(&scene, &clean, w, h).unwrap();
            let mut sample = |t| {
                renderer.draw(&clean, &mut pixels, w, h, t, 1.);
                renderer.dx[32 * w + 24]
            };
            for t in [0.12, 0.5, 2.5, 2.87] {
                assert!(sample(t).abs() < 0.001);
            }
            for i in 0..cycles {
                let start = 0.5 + i as f32 * period;
                assert!(sample(start).abs() < 0.001);
                assert!((sample(start + 0.55 * period) - 24.).abs() < 0.001);
                assert!(sample(start + period).abs() < 0.001);
            }
            if cycles == 4 {
                for t in [2.30, 2.40, 2.49, 2.499] {
                    assert!(sample(t).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn overlapping_moving_parts_are_warped_once() {
        let mut boxes = merge_boxes([(0, 0, 10, 10), (5, 5, 10, 10), (40, 0, 5, 5), (0, 0, 0, 3)]);
        boxes.sort();
        assert_eq!(boxes, vec![(0, 0, 15, 15), (40, 0, 5, 5)]);
    }

    #[test]
    fn bar_tip_slides_only_with_an_empty_body_mask() {
        let (w, h) = (160, 64);
        let clean = vec![0; w * h * 4];
        let head = "ff".repeat(16);
        // Even a small nonzero weight in the last mask cell anchors the tip.
        for (last_weight, expected_dx) in [("00", 12.), ("01", 0.)] {
            let body = "00".repeat(15) + last_weight;
            let rig = format!("P ice_bar 0 0 {w} {h} 4 4 {head} {body} 24 32 100 0 24 32 124 32 8");
            let scene = Scene::parse(&rig, w as u32, h as u32).unwrap();
            let mut render = SceneRender::new(&scene, &clean, w, h).unwrap();
            let p = &render.puppets[0];
            p.draw_ice_bar(p.stick.unwrap(), &mut render.dx, &mut render.dy, w, 12.);
            assert_eq!(render.dx[32 * w + 124], expected_dx);
        }
    }

    #[test]
    fn slide_bar_plays_the_expression_on_top_and_returns_to_rest() {
        let (w, h) = (224usize, 96usize);
        let mask: String = (0..28 * 12).map(|i| if 8 * (i % 28) + 4 < 72 { "ff" } else { "00" }).collect();
        let mut clean = vec![0u8; w * h * 4];
        for (i, pixel) in clean.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % w, i / w);
            let on_bar = (64..=194).contains(&x) && (52..=68).contains(&y);
            pixel.copy_from_slice(&[x as u8, y as u8, if on_bar { 255 } else { 0 }, 255]);
        }
        let spec = |kind: &str| format!("P {kind} 0 0 {w} {h} 28 12 {mask} {mask} 60 55 200 0 64 60 194 60 8");
        // Only an expression may ride on a held bar.
        for bad in ["calm+flushed", "slide_bar+pop", "straw+flushed"] {
            assert!(Scene::parse(&spec(bad), w as u32, h as u32).is_none(), "{bad}");
        }
        let frame = |kind: &str, seconds: f32| {
            let scene = Scene::parse(&spec(kind), w as u32, h as u32).unwrap();
            let mut renderer = SceneRender::new(&scene, &clean, w, h).unwrap();
            let mut pixels = clean.clone();
            renderer.draw(&clean, &mut pixels, w, h, seconds, 1.);
            (scene.duration(), pixels)
        };
        let (plain, early) = frame("slide_bar", 0.3);
        let (flushed, breathing) = frame("slide_bar+flushed", 0.3);
        assert_eq!(plain, std::time::Duration::from_millis(2000));
        assert_eq!(flushed, std::time::Duration::from_millis(2400));
        assert_ne!(early, breathing, "the expression adds to the slide");
        assert_eq!(frame("slide_bar+flushed", 2.45).1, clean);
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
    fn lettering_preserves_motion_outside_its_ink() {
        let clean = striped_surface().bgra;
        let rig = format!("P calm 0 0 48 32 4 4 {} {} 24 16 200 0", "00".repeat(16), "ff".repeat(16));
        let draw = |suffix: &str| {
            let scene = Scene::parse(&(rig.clone() + suffix), 48, 32).unwrap();
            let mut render = SceneRender::new(&scene, &clean, 48, 32).unwrap();
            let mut pixels = clean.clone();
            render.draw(&clean, &mut pixels, 48, 32, 0.3, 1.);
            pixels
        };
        let subject = draw("");
        let both = draw(" | S hop 4 4 40 24 8 4 00030300 0");
        // This strip lies inside the sticker rectangle, far from its rightmost ink.
        let strip = 4 * (16 * 48 + 10)..4 * (16 * 48 + 20);
        assert_ne!(subject[strip.clone()], clean[strip.clone()]);
        assert_eq!(both[strip.clone()], subject[strip]);
    }

    #[test]
    fn native_inset_motion_survives_parent_repaints_and_rest() {
        let mut surface = striped_surface();
        let bitmap = unsafe { CaptureBitmap::new(0, 48, 32) }.expect("memory DIB");
        let parent = Area { x: 0, y: 0, w: 48, h: 32 };
        let inset = Area { x: 12, y: 8, w: 24, h: 16 };
        for (area, color) in [(parent, 77u8), (inset, 211u8)] {
            let mut patch = Patch::from_surface(&surface, area).unwrap();
            patch.animated = true;
            patch.pixels.fill(color);
            surface.motion.regions.push(patch);
        }
        let sample = |surface: &Surface, dirty: Rect| {
            surface.paint(bitmap.dc, &dirty);
            unsafe { GdiFlush(); *bitmap.bits.add(4 * (16 * 48 + 24)) }
        };
        let full = surface.motion.regions[0].rect();
        let small = surface.motion.regions[1].rect();
        assert_eq!(sample(&surface, small), 211);
        assert_eq!(sample(&surface, full), 211);
        surface.motion.regions[1].restore();
        assert_eq!(sample(&surface, small), 77);
        surface.motion.regions[0].restore();
        assert_eq!(sample(&surface, full), surface.bgra[4 * (16 * 48 + 24)]);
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
