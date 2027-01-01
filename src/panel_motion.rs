//! Page-relative regions grounded from the visual model's answers.
use crate::layout::Area;
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Swim,
    Sway,
    Bob,
    Ripple,
    Glint,
    Nod,
    Lift,
    Breathe,
    Pop,
    Hop,
    Shake,
    // Characters in a panel scene, chosen from the drawn expression.
    Calm,
    Happy,
    Surprised,
    Angry,
    Sad,
    /// Sweating: a small, quick fidget.
    Nervous,
    /// Blushing and breathing hard: quick, shallow breaths.
    Flushed,
    Twitch,
    Shy,
    Laugh,
    Straw,
    IceBar,
    /// A bar cut off by the panel edge: slid along its axis instead of compressed.
    SlideBar,
    /// hip_bob with no axis found: the hips bounce up and down.
    HipBob,
    /// A whole panel: characters and lettering animated together.
    Scene,
}

impl Kind {
    pub fn length(self) -> Duration {
        let ms: u64 = match self {
            Kind::Swim | Kind::Ripple | Kind::Sway => 1150,
            Kind::Bob | Kind::Nod | Kind::Lift => 850,
            Kind::Glint => 580,
            Kind::Breathe => 2600,
            Kind::Pop | Kind::Shake => 650,
            Kind::Hop => 700,
            Kind::Calm | Kind::Sad => 2800,
            Kind::Nervous => 1500,
            Kind::Flushed => 2400,
            Kind::Happy => 2000,
            Kind::Twitch => 950,
            Kind::Shy => 2300,
            Kind::Laugh => 1750,
            Kind::Straw | Kind::IceBar | Kind::SlideBar | Kind::HipBob => 2000,
            Kind::Surprised | Kind::Angry => 1200,
            Kind::Scene => 0,
        };
        // "Motion speed" scales every clip, and with it the schedule built on them.
        Duration::from_millis(ms * 100 / u64::from(Tuning::current().speed.clamp(25, 400)))
    }
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "swim" => Self::Swim,
            "sway" => Self::Sway,
            "bob" => Self::Bob,
            "ripple" => Self::Ripple,
            "glint" => Self::Glint,
            "nod" => Self::Nod,
            "lift" => Self::Lift,
            "breathe" => Self::Breathe,
            "pop" => Self::Pop,
            "hop" => Self::Hop,
            "shake" => Self::Shake,
            "calm" => Self::Calm,
            "happy" => Self::Happy,
            "surprised" => Self::Surprised,
            "angry" => Self::Angry,
            "sad" => Self::Sad,
            "nervous" => Self::Nervous,
            "flushed" => Self::Flushed,
            "twitch" => Self::Twitch,
            "shy" => Self::Shy,
            "laugh" => Self::Laugh,
            "straw" | "sip" => Self::Straw,
            "ice_bar" => Self::IceBar,
            "slide_bar" => Self::SlideBar,
            "hip_bob" => Self::HipBob,
            "scene" => Self::Scene,
            _ => return None,
        })
    }
}

/// Coarse coverage of lettering over an effect area: row-major cells of
/// equal size spanning the whole area, 0 or 255.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    cols: u32,
    rows: u32,
    cells: Vec<u8>,
}

impl Shape {
    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(|&cell| cell == 0)
    }

    /// `hex` packs one bit per cell, most significant bit first.
    pub fn parse(cols: &str, rows: &str, hex: &str) -> Option<Self> {
        let cols: u32 = cols.parse().ok()?;
        let rows: u32 = rows.parse().ok()?;
        if cols == 0 || rows == 0 || cols > 2048 || rows > 2048 {
            return None;
        }
        let count = (cols * rows) as usize;
        if hex.len() != count.div_ceil(4) {
            return None;
        }
        let mut cells = Vec::with_capacity(count + 3);
        for ch in hex.chars() {
            let nibble = ch.to_digit(16)?;
            for bit in (0..4).rev() {
                cells.push(if nibble >> bit & 1 == 1 { 255 } else { 0 });
            }
        }
        cells.truncate(count);
        Some(Self { cols, rows, cells })
    }

    /// One byte per cell, two hex digits each.
    pub fn parse_bytes(cols: &str, rows: &str, hex: &str) -> Option<Self> {
        let cols: u32 = cols.parse().ok()?;
        let rows: u32 = rows.parse().ok()?;
        if cols == 0 || rows == 0 || cols > 2048 || rows > 2048 {
            return None;
        }
        let count = (cols * rows) as usize;
        if hex.len() != count * 2 || !hex.is_ascii() {
            return None;
        }
        let cells = (0..count)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
            .collect::<Option<Vec<_>>>()?;
        Some(Self { cols, rows, cells })
    }

    /// Bilinear coverage in [0, 1] at a relative position in the area.
    pub fn coverage(&self, u: f32, v: f32) -> f32 {
        if !(0. ..=1.).contains(&u) || !(0. ..=1.).contains(&v) {
            return 0.;
        }
        let (cols, rows) = (self.cols as i64, self.rows as i64);
        let x = u * self.cols as f32 - 0.5;
        let y = v * self.rows as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |cx: i64, cy: i64| {
            if cx < 0 || cy < 0 || cx >= cols || cy >= rows {
                0.
            } else {
                self.cells[(cy * cols + cx) as usize] as f32 / 255.
            }
        };
        let (x0, y0) = (x0 as i64, y0 as i64);
        let top = at(x0, y0) * (1. - fx) + at(x0 + 1, y0) * fx;
        let bottom = at(x0, y0 + 1) * (1. - fx) + at(x0 + 1, y0 + 1) * fx;
        top * (1. - fy) + bottom * fy
    }
}

/// A character rig: soft weights for the head (rotated about `pivot`) and
/// the body (translated), both relative to `rect`.
#[derive(Debug, PartialEq, Eq)]
pub struct Puppet {
    pub kind: Kind,
    pub rect: Area,
    pub head: Shape,
    pub body: Shape,
    pub pivot: (i32, i32),
    /// Motion amplitude in percent of the reference size.
    pub scale: u32,
    pub delay: Duration,
    pub stick: Option<HeldStick>,
    /// An expression played over a held-bar motion, at a smaller size.
    pub also: Option<Kind>,
}

/// A stationary shaft in puppet-local pixels. The tip can extend past the rig.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldStick {
    pub mouth: (i32, i32),
    pub tip: (i32, i32),
    pub radius: u32,
}

/// Lettering lifted off the page inside `rect`.
#[derive(Debug, PartialEq, Eq)]
pub struct Decal {
    pub kind: Kind,
    pub rect: Area,
    pub alpha: Shape,
    pub delay: Duration,
}

/// Everything that moves in one panel; rectangles are relative to the cue area.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Scene {
    pub puppets: Vec<Puppet>,
    pub decals: Vec<Decal>,
    /// Face boxes of the characters (the AI loop's blink looks for eyes there).
    pub faces: Vec<Area>,
    /// Per face: (tears, sweat) the tagger saw on it, whatever its expression.
    pub drops: Vec<(bool, bool)>,
    /// Per face: how sure the detector is of it, 0-100; 0 is a guess from the body.
    pub scores: Vec<u8>,
    /// How long a pixel of the picture it was read in is here, in thousandths (0: the
    /// same). How far things move is given in those pixels.
    pub unit: u32,
}

impl Scene {
    /// `spec` holds '|'-separated parts:
    /// `P kind x y w h cols rows head-hex body-hex pivot-x pivot-y scale delay-ms`
    /// A mouth-held prop rig appends `mouth-x mouth-y tip-x tip-y radius` to the puppet.
    /// `S kind x y w h cols rows bits-hex delay-ms`
    /// `F x y w h [sN] [tears|sweat|tears+sweat]`: a face box and how sure it is (0-100;
    /// without it, sure); one that does not fit is left out.
    pub fn parse(spec: &str, width: u32, height: u32) -> Option<Self> {
        let mut scene = Self::default();
        let rect = |x: &str, y: &str, w: &str, h: &str| -> Option<Area> {
            let area = Area {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
                w: w.parse().ok()?,
                h: h.parse().ok()?,
            };
            (area.w >= 2
                && area.h >= 2
                && area.x.checked_add(area.w)? <= width
                && area.y.checked_add(area.h)? <= height)
                .then_some(area)
        };
        for part in spec.split('|').map(str::trim).filter(|p| !p.is_empty()) {
            let f: Vec<_> = part.split_ascii_whitespace().collect();
            match f.as_slice() {
                ["P", kind, x, y, w, h, cols, rows, head, body, px, py, scale, delay, extra @ ..] => {
                    // A held bar may carry the face's expression: "slide_bar+flushed".
                    let (kind, also) = match kind.split_once('+') {
                        Some((kind, also)) => (Kind::parse(kind)?, Some(Kind::parse(also)?)),
                        None => (Kind::parse(kind)?, None),
                    };
                    if also.is_some_and(|also| {
                        !matches!(kind, Kind::IceBar | Kind::SlideBar)
                            || !matches!(
                                also,
                                Kind::Calm | Kind::Happy | Kind::Surprised | Kind::Angry | Kind::Sad | Kind::Nervous
                                | Kind::Flushed | Kind::Twitch | Kind::Shy | Kind::Laugh
                            )
                    }) {
                        return None;
                    }
                    let rect = rect(x, y, w, h)?;
                    if !matches!(
                        kind,
                        Kind::Calm | Kind::Happy | Kind::Surprised | Kind::Angry | Kind::Sad
                        | Kind::Nervous | Kind::Flushed | Kind::Twitch | Kind::Shy | Kind::Laugh | Kind::Straw
                        | Kind::IceBar | Kind::SlideBar | Kind::HipBob
                    ) {
                        return None;
                    }
                    let stick = match (kind, extra) {
                        // A lower-body rig has no shaft to follow.
                        (Kind::IceBar, []) => None,
                        (Kind::Straw | Kind::IceBar | Kind::SlideBar, [mx, my, tx, ty, radius]) => {
                            let mouth = (mx.parse::<i32>().ok()?, my.parse::<i32>().ok()?);
                            let tip = (tx.parse::<i32>().ok()?, ty.parse::<i32>().ok()?);
                            let radius = radius.parse::<u32>().ok()?;
                            if mouth.0 < 0 || mouth.0 as u32 >= rect.w || mouth.1 < 0
                                || mouth.1 as u32 >= rect.h || mouth == tip || radius == 0 {
                                return None;
                            }
                            Some(HeldStick { mouth, tip, radius })
                        }
                        (Kind::IceBar, _) => None,
                        (Kind::Straw | Kind::SlideBar, _) => return None,
                        (_, []) => None,
                        _ => return None,
                    };
                    scene.puppets.push(Puppet {
                        kind,
                        rect,
                        head: Shape::parse_bytes(cols, rows, head)?,
                        body: Shape::parse_bytes(cols, rows, body)?,
                        pivot: (px.parse().ok()?, py.parse().ok()?),
                        scale: scale.parse::<u32>().ok()?.min(400),
                        delay: Duration::from_millis(delay.parse::<u64>().ok()?.min(60_000)),
                        stick,
                        also,
                    });
                }
                ["S", kind, x, y, w, h, cols, rows, bits, delay] => {
                    let kind = Kind::parse(kind)?;
                    if !matches!(kind, Kind::Pop | Kind::Hop | Kind::Shake) {
                        return None;
                    }
                    scene.decals.push(Decal {
                        kind,
                        rect: rect(x, y, w, h)?,
                        alpha: Shape::parse(cols, rows, bits)?,
                        delay: Duration::from_millis(delay.parse::<u64>().ok()?.min(60_000)),
                    });
                }
                ["F", x, y, w, h, more @ ..] => {
                    if let Some(face) = rect(x, y, w, h) {
                        scene.faces.push(face);
                        // An unknown word (a newer writer) shows nothing.
                        let told = |what: &str| more.iter().any(|word| word.split('+').any(|w| w == what));
                        scene.drops.push((told("tears"), told("sweat")));
                        scene.scores.push(more.iter().find_map(|w| w.strip_prefix('s')?.parse().ok()).unwrap_or(100));
                    }
                }
                _ => return None,
            }
        }
        (!scene.puppets.is_empty() || !scene.decals.is_empty()).then_some(scene)
    }

    pub fn unit(&self) -> f32 {
        if self.unit == 0 { 1. } else { self.unit as f32 / 1000. }
    }

    /// The scene of an area `from` large as it is in one `to` large.
    fn resized(&self, from: Area, to: Area) -> Self {
        let (kx, ky) = (f64::from(to.w) / f64::from(from.w), f64::from(to.h) / f64::from(from.h));
        let rect = |a: Area| {
            let edge = |v: u32, k: f64, end: u32| ((f64::from(v) * k).round() as u32).min(end);
            let (x, y) = (edge(a.x, kx, to.w.saturating_sub(2)), edge(a.y, ky, to.h.saturating_sub(2)));
            Area { x, y, w: (edge(a.x + a.w, kx, to.w) - x).max(2), h: (edge(a.y + a.h, ky, to.h) - y).max(2) }
        };
        let point = |p: (i32, i32)| ((f64::from(p.0) * kx).round() as i32, (f64::from(p.1) * ky).round() as i32);
        let puppets = self.puppets.iter().map(|p| {
            let rect = rect(p.rect);
            Puppet {
                kind: p.kind,
                rect,
                head: p.head.clone(),
                body: p.body.clone(),
                pivot: point(p.pivot),
                scale: p.scale,
                delay: p.delay,
                stick: p.stick.map(|s| {
                    let mouth = point(s.mouth);
                    let mouth = (mouth.0.min(rect.w as i32 - 1), mouth.1.min(rect.h as i32 - 1));
                    let mut tip = point(s.tip);
                    if tip == mouth {
                        tip.1 += 1;
                    }
                    HeldStick { mouth, tip, radius: ((f64::from(s.radius) * ky).round() as u32).max(1) }
                }),
                also: p.also,
            }
        });
        let decals = self.decals.iter().map(|d| Decal { kind: d.kind, rect: rect(d.rect), alpha: d.alpha.clone(), delay: d.delay });
        Self {
            puppets: puppets.collect(),
            decals: decals.collect(),
            faces: self.faces.iter().map(|f| rect(*f)).collect(),
            drops: self.drops.clone(),
            scores: self.scores.clone(),
            unit: ((f64::from(self.unit()) * (kx * ky).sqrt() * 1000.).round() as u32).max(1),
        }
    }

    pub fn duration(&self) -> Duration {
        let puppets = self.puppets.iter().map(|p| p.delay + p.kind.length().max(p.also.map_or(Duration::ZERO, Kind::length)));
        let decals = self.decals.iter().map(|d| d.delay + d.kind.length());
        puppets.chain(decals).max().unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effect {
    area: Area,
    pub movement: Kind,
    /// Lettering lifted off the page for onomatopoeia effects.
    pub shape: Option<Arc<Shape>>,
    pub scene: Option<Arc<Scene>>,
}

impl Effect {
    pub fn area(&self) -> Area {
        self.area
    }
    pub fn kind(&self) -> &'static str {
        match self.movement {
            Kind::Swim => "swim",
            Kind::Sway => "sway",
            Kind::Bob => "bob",
            Kind::Ripple => "ripple",
            Kind::Glint => "glint",
            Kind::Nod => "nod",
            Kind::Lift => "lift",
            Kind::Breathe => "breathe",
            Kind::Pop => "pop",
            Kind::Hop => "hop",
            Kind::Shake => "shake",
            Kind::Calm => "calm",
            Kind::Happy => "happy",
            Kind::Surprised => "surprised",
            Kind::Angry => "angry",
            Kind::Sad => "sad",
            Kind::Nervous => "nervous",
            Kind::Flushed => "flushed",
            Kind::Twitch => "twitch",
            Kind::Shy => "shy",
            Kind::Laugh => "laugh",
            Kind::Straw => "sip",
            Kind::IceBar => "ice_bar",
            Kind::SlideBar => "slide_bar",
            Kind::HipBob => "hip_bob",
            Kind::Scene => "scene",
        }
    }
    pub fn duration(&self) -> Duration {
        match &self.scene {
            Some(scene) => scene.duration(),
            None => self.movement.length(),
        }
    }
}

/// How far a cue may go over the edge of a page this wide and still be of that page.
pub fn over_edge(width: f64) -> f64 {
    width * 0.01 + 4.
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub effect: Effect,
    pub panel: Area,
    /// Position in the detector's right-to-left reading order.
    pub panel_index: usize,
    pub delay: Duration,
    /// With the continuous pace each cue loops on its own with this period.
    pub repeat: Option<Duration>,
    /// The length of an AI loop on it that plays at its own speed (ai_loop::Part::own_loop).
    pub ai: Duration,
}

impl Cue {
    /// Both rectangles use the original paper's physical pixels.
    pub fn grounded(panel: Area, area: Area, kind: &str) -> Option<Self> {
        // A held object needs both endpoints; its motion is valid only in a rig.
        if matches!(kind, "straw" | "sip" | "slide_bar") {
            return None;
        }
        if area.w < 3
            || area.h < 3
            || area.x < panel.x
            || area.y < panel.y
            || area.x.checked_add(area.w)? > panel.x.checked_add(panel.w)?
            || area.y.checked_add(area.h)? > panel.y.checked_add(panel.h)?
        {
            return None;
        }
        Some(Self {
            effect: Effect {
                area,
                movement: Kind::parse(kind)?,
                shape: None,
                scene: None,
            },
            panel,
            panel_index: 0,
            delay: Duration::ZERO,
            repeat: None,
            ai: Duration::ZERO,
        })
    }
    /// The cue moved by (dx, dy) pixels: analysed on the pages' cut of the screen,
    /// played on the whole screen (scene rectangles are relative to the area).
    pub fn moved(mut self, dx: u32, dy: u32) -> Self {
        self.panel.x += dx;
        self.panel.y += dy;
        self.effect.area.x += dx;
        self.effect.area.y += dy;
        self
    }
    pub fn with_shape(mut self, shape: Option<Arc<Shape>>) -> Self {
        self.effect.shape = shape;
        self
    }
    pub fn with_scene(mut self, scene: Option<Arc<Scene>>) -> Self {
        self.effect.scene = scene;
        self
    }
    /// The cue on the page itself: it was read in a picture that showed the page at
    /// `seen` (x, y, w, h), and the page is `page` large. None: it goes over the page's
    /// edge, or is too small there.
    pub fn onto(&self, seen: (f64, f64, f64, f64), page: (u32, u32)) -> Option<Self> {
        let area = self.effect.area;
        let over = (seen.0 - f64::from(area.x)).max(f64::from(area.x + area.w) - (seen.0 + seen.2));
        if over > over_edge(seen.2) {
            return None;
        }
        let map = |a: Area| {
            let edge = |v: u32, from: f64, long: f64, end: u32| ((f64::from(v) - from) * f64::from(end) / long).round().clamp(0., f64::from(end)) as u32;
            let (x, y) = (edge(a.x, seen.0, seen.2, page.0), edge(a.y, seen.1, seen.3, page.1));
            let (x1, y1) = (edge(a.x + a.w, seen.0, seen.2, page.0), edge(a.y + a.h, seen.1, seen.3, page.1));
            Area { x, y, w: x1 - x, h: y1 - y }
        };
        let (panel, to) = (map(self.panel), map(area));
        if to.w < 8 || to.h < 8 {
            return None;
        }
        let mut cue = self.clone();
        cue.panel = panel;
        cue.effect.area = to;
        cue.effect.scene = self.effect.scene.as_ref().map(|s| Arc::new(s.resized(area, to)));
        Some(cue)
    }
    /// How long it moves when it plays once: a longer AI loop plays whole.
    pub fn length(&self) -> Duration {
        self.effect.duration().max(self.ai)
    }
    pub fn end(&self) -> Duration {
        self.delay + self.length()
    }
    /// The loop period with the continuous pace: the motion and a rest that
    /// differs per panel, so the panels drift apart instead of pausing together.
    pub fn loop_period(&self) -> Duration {
        self.effect.duration() + SHORTEST_REST + Duration::from_millis((self.panel_index as u64 * 173) % 650)
    }
}

/// The shortest rest between two plays of a cue with the continuous pace.
pub const SHORTEST_REST: Duration = Duration::from_millis(350);

/// Whether two effects share more than a sliver: neighboring panel boxes
/// often overlap by a few pixels, which must not cancel a whole panel.
pub fn mostly_overlaps(a: Area, b: Area) -> bool {
    let w = (a.x + a.w).min(b.x + b.w).saturating_sub(a.x.max(b.x));
    let h = (a.y + a.h).min(b.y + b.h).saturating_sub(a.y.max(b.y));
    let smaller = (u64::from(a.w) * u64::from(a.h)).min(u64::from(b.w) * u64::from(b.h));
    u64::from(w) * u64::from(h) * 100 > smaller * 15
}

/// Repeat frequency choices: label, start offset between panels and rest
/// between cycles, in milliseconds.
pub const PACES: [(&str, u64, u64); 5] = [
    ("控えめ / Low", 350, 4000),
    ("ふつう / Normal", 350, 1500),
    ("多め / High", 180, 400),
    ("たくさん / Very high", 60, 0),
    // Every panel loops on its own (Cue::loop_period); all start together.
    ("常に / Always", 250, 0),
];
pub const CONTINUOUS_PACE: u8 = 4;
pub const DEFAULT_PACE: u8 = 2;

/// Motion size choices: label and the largest character scale in percent.
/// Motion grows with the face (100% for a 70-pixel face); close-ups reach
/// the limit, so it sets how far a panel-filling face moves.
pub const SIZES: [(&str, u32); 3] = [("控えめ / Small", 160), ("ふつう / Normal", 250), ("大きめ / Large", 400)];
pub const DEFAULT_SIZE: u8 = 1;
static SIZE_LIMIT: AtomicU32 = AtomicU32::new(250);

static SPEED: AtomicU32 = AtomicU32::new(100);

/// Motion speed in percent (100 = the designed timing).
pub fn set_speed(percent: u32) {
    SPEED.store(percent.clamp(25, 400), Ordering::Relaxed);
}

/// Size steps for the three extra modes: small, normal, large (percent).
pub const MODE_SIZES: [(&str, u32); 3] = [("小", 60), ("普", 100), ("大", 150)];
/// head_slide (a head travelling along a held bar), shaft_bob (a lower-body
/// thrust along its axis) and hip_bob (a lower-body sway).
static MODE_SIZE: [AtomicU32; 3] = [AtomicU32::new(100), AtomicU32::new(100), AtomicU32::new(100)];
pub const HEAD: usize = 0;
pub const SHAFT: usize = 1;
pub const HIP: usize = 2;

pub fn set_mode_size(mode: usize, index: u8) {
    MODE_SIZE[mode].store(MODE_SIZES[usize::from(index).min(2)].1, Ordering::Relaxed);
}

pub fn mode_size(mode: usize) -> f32 {
    Tuning::current().mode_sizes[mode] as f32 / 100.
}

pub fn set_size(index: u8) {
    SIZE_LIMIT.store(SIZES[usize::from(index).min(SIZES.len() - 1)].1, Ordering::Relaxed);
}

/// The largest character scale, read on every frame so a change applies at once.
pub fn size_limit() -> f32 {
    Tuning::current().size_limit as f32 / 100.
}

/// What the renderer reads while it draws: speed and size of the motion, and how
/// the AI parts are played. These belong to the whole app and follow the book
/// being read, so work off screen that takes long keeps its own (`apply`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    pub speed: u32,
    pub size_limit: u32,
    pub mode_sizes: [u32; 3],
    pub ai_fast: bool,
    pub ai_blend: u8,
    pub ai_few: bool,
}

thread_local!(static FIXED: Cell<Option<Tuning>> = const { Cell::new(None) });

impl Tuning {
    /// What this thread draws with.
    pub fn current() -> Self {
        Self::fixed().unwrap_or_else(|| {
            let (ai_fast, ai_blend, ai_few) = crate::window::ai_look();
            Self {
                speed: SPEED.load(Ordering::Relaxed),
                size_limit: SIZE_LIMIT.load(Ordering::Relaxed),
                mode_sizes: [HEAD, SHAFT, HIP].map(|mode| MODE_SIZE[mode].load(Ordering::Relaxed)),
                ai_fast,
                ai_blend,
                ai_few,
            }
        })
    }

    /// The ones this thread was given; None: it follows the app's.
    pub fn fixed() -> Option<Self> {
        FIXED.get()
    }

    /// This thread draws with these until the guard goes.
    pub fn apply(self) -> Applied {
        Applied(FIXED.replace(Some(self)), std::marker::PhantomData)
    }
}

pub struct Applied(Option<Tuning>, std::marker::PhantomData<*const ()>);

impl Drop for Applied {
    fn drop(&mut self) {
        FIXED.set(self.0);
    }
}

pub fn pace(index: u8) -> (Duration, Duration) {
    let (_, gap, rest) = PACES[usize::from(index).min(PACES.len() - 1)];
    (Duration::from_millis(gap), Duration::from_millis(rest))
}

/// The panel detector already orders right-to-left rows separately on each page.
pub fn schedule(cues: &mut [Cue], gap: Duration) {
    // Late Qwen answers arrive after the faster character pass. Preserve the
    // cue/patch pairing while scheduling each panel once in its actual order.
    let mut ordered: Vec<_> = cues.iter_mut().collect();
    ordered.sort_by_key(|c| c.panel_index);
    let mut next = Duration::ZERO;
    let mut previous = None;
    for cue in ordered {
        if let Some(index) = previous {
            next += if index == cue.panel_index { Duration::from_millis(150) } else { gap };
        }
        cue.delay = next;
        previous = Some(cue.panel_index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recognized_movements_inside_the_given_panel_become_cues() {
        let panel = Area {
            x: 20,
            y: 12,
            w: 65,
            h: 48,
        };
        assert!(Cue::grounded(panel, panel, "sway").is_some());
        assert!(Cue::grounded(panel, panel, "still").is_none());
        assert!(Cue::grounded(panel, panel, "breathe").is_some());
        assert!(Cue::grounded(panel, panel, "pop").is_some());
        assert!(Cue::grounded(panel, Area { x: 21, ..panel }, "swim").is_none());
        assert!(Cue::grounded(
            panel,
            Area {
                x: u32::MAX,
                ..panel
            },
            "swim"
        )
        .is_none());
    }

    #[test]
    fn shapes_unpack_bits_and_cover_their_cells() {
        // 3x2 cells: top row 1 0 1, bottom row 0 1 0 -> 101010 -> "a8".
        let shape = Shape::parse("3", "2", "a8").unwrap();
        assert_eq!(shape.cells, [255, 0, 255, 0, 255, 0]);
        assert!(shape.coverage(1. / 6., 0.25) > 0.99);
        assert!(shape.coverage(0.5, 0.25) < 0.01);
        assert_eq!(shape.coverage(1.5, 0.5), 0.);
        assert!(Shape::parse("3", "2", "a").is_none());
        assert!(Shape::parse("3", "2", "zz").is_none());
    }

    #[test]
    fn scenes_parse_rigs_and_decals_inside_the_area() {
        let spec = "P happy 2 3 8 8 2 2 ff00ff00 00ff00ff 4 6 100 250 | S hop 0 0 8 4 2 1 c 500";
        let scene = Scene::parse(spec, 20, 20).unwrap();
        assert_eq!(scene.puppets[0].kind, Kind::Happy);
        assert_eq!(scene.puppets[0].pivot, (4, 6));
        assert_eq!(scene.decals[0].kind, Kind::Hop);
        assert_eq!(scene.duration(), Duration::from_millis(2250));
        assert!(Scene::parse(spec, 9, 9).is_none()); // outside the area
        assert!(Scene::parse("P pop 0 0 4 4 1 1 ff ff 0 0 100 0", 9, 9).is_none());
        assert!(Scene::parse("", 9, 9).is_none());
    }

    #[test]
    fn held_objects_require_rig_local_endpoints_and_a_radius() {
        let rig = "P straw 3 4 20 20 1 1 ff ff 9 12 170 100";
        let parse = |extra| Scene::parse(&format!("{rig} {extra}"), 32, 32);
        let scene = parse("10 12 -8 18 4").unwrap();
        assert_eq!(scene.puppets[0].stick.unwrap().tip, (-8, 18));
        assert_eq!(scene.duration(), Duration::from_millis(2100));
        for bad in ["", "10 12 -8 18", "10 12 -8 18 0", "10 12 10 12 4", "20 12 -8 18 4"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        assert!(Scene::parse("P calm 3 4 20 20 1 1 ff ff 9 12 170 100 10 12 -8 18 4", 32, 32).is_none());
    }

    #[test]
    fn schedule_follows_populated_panels_in_reading_order() {
        let panel = |x| Area {
            x,
            y: 0,
            w: 80,
            h: 120,
        };
        let order = [panel(220), panel(110), panel(0)];
        let mut cues = [
            Cue::grounded(order[2], order[2], "sway").unwrap(),
            Cue::grounded(order[0], order[0], "swim").unwrap(),
            Cue::grounded(order[2], order[2], "bob").unwrap(),
        ];
        cues[0].panel_index = 2;
        cues[2].panel_index = 2;
        schedule(&mut cues, Duration::from_millis(350));
        assert_eq!(cues[1].delay, Duration::ZERO);
        assert_eq!(cues[0].delay, Duration::from_millis(350));
        assert_eq!(cues[2].delay, Duration::from_millis(500));
    }
}
