//! Page-relative regions grounded from the visual model's answers.
use crate::layout::Area;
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
    /// A whole panel: characters and lettering animated together.
    Scene,
}

impl Kind {
    pub fn length(self) -> Duration {
        Duration::from_millis(match self {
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
            Kind::Surprised | Kind::Angry => 1200,
            Kind::Scene => 0,
        })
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
            "scene" => Self::Scene,
            _ => return None,
        })
    }
}

/// Coarse coverage of lettering over an effect area: row-major cells of
/// equal size spanning the whole area, 0 or 255.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    cols: u32,
    rows: u32,
    cells: Vec<u8>,
}

impl Shape {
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
}

impl Scene {
    /// `spec` holds '|'-separated parts:
    /// `P kind x y w h cols rows head-hex body-hex pivot-x pivot-y scale delay-ms`
    /// `S kind x y w h cols rows bits-hex delay-ms`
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
                ["P", kind, x, y, w, h, cols, rows, head, body, px, py, scale, delay] => {
                    let kind = Kind::parse(kind)?;
                    if !matches!(
                        kind,
                        Kind::Calm | Kind::Happy | Kind::Surprised | Kind::Angry | Kind::Sad | Kind::Nervous | Kind::Flushed
                    ) {
                        return None;
                    }
                    scene.puppets.push(Puppet {
                        kind,
                        rect: rect(x, y, w, h)?,
                        head: Shape::parse_bytes(cols, rows, head)?,
                        body: Shape::parse_bytes(cols, rows, body)?,
                        pivot: (px.parse().ok()?, py.parse().ok()?),
                        scale: scale.parse::<u32>().ok()?.min(400),
                        delay: Duration::from_millis(delay.parse::<u64>().ok()?.min(60_000)),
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
                _ => return None,
            }
        }
        (!scene.puppets.is_empty() || !scene.decals.is_empty()).then_some(scene)
    }

    pub fn duration(&self) -> Duration {
        let puppets = self.puppets.iter().map(|p| p.delay + p.kind.length());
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub effect: Effect,
    pub panel: Area,
    /// Position in the detector's right-to-left reading order.
    pub panel_index: usize,
    pub delay: Duration,
    /// With the continuous pace each cue loops on its own with this period.
    pub repeat: Option<Duration>,
}

impl Cue {
    /// Both rectangles use the original paper's physical pixels.
    pub fn grounded(panel: Area, area: Area, kind: &str) -> Option<Self> {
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
        })
    }
    pub fn with_shape(mut self, shape: Option<Arc<Shape>>) -> Self {
        self.effect.shape = shape;
        self
    }
    pub fn with_scene(mut self, scene: Option<Arc<Scene>>) -> Self {
        self.effect.scene = scene;
        self
    }
    pub fn end(&self) -> Duration {
        self.delay + self.effect.duration()
    }
    /// The loop period with the continuous pace: the motion and a rest that
    /// differs per panel, so the panels drift apart instead of pausing together.
    pub fn loop_period(&self) -> Duration {
        self.effect.duration() + Duration::from_millis(350 + (self.panel_index as u64 * 173) % 650)
    }
}

/// Whether two effects share more than a sliver: neighboring panel boxes
/// often overlap by a few pixels, which must not cancel a whole panel.
pub fn mostly_overlaps(a: Area, b: Area) -> bool {
    let w = (a.x + a.w).min(b.x + b.w).saturating_sub(a.x.max(b.x));
    let h = (a.y + a.h).min(b.y + b.h).saturating_sub(a.y.max(b.y));
    let smaller = (u64::from(a.w) * u64::from(a.h)).min(u64::from(b.w) * u64::from(b.h));
    u64::from(w) * u64::from(h) * 100 > smaller * 15
}

pub fn overlaps(a: Area, b: Area) -> bool {
    a.x < b.x.saturating_add(b.w)
        && b.x < a.x.saturating_add(a.w)
        && a.y < b.y.saturating_add(b.h)
        && b.y < a.y.saturating_add(a.h)
}

/// Repeat frequency choices: label, start offset between panels and rest
/// between cycles, in milliseconds.
pub const PACES: [(&str, u64, u64); 5] = [
    ("控えめ", 350, 4000),
    ("ふつう", 350, 1500),
    ("多め", 180, 400),
    ("たくさん", 60, 0),
    // Every panel loops on its own (Cue::loop_period), started in reading order.
    ("常に", 250, 0),
];
pub const CONTINUOUS_PACE: u8 = 4;
pub const DEFAULT_PACE: u8 = 2;

/// Motion size choices: label and the largest character scale in percent.
/// Motion grows with the face (100% for a 70-pixel face); close-ups reach
/// the limit, so it sets how far a panel-filling face moves.
pub const SIZES: [(&str, u32); 3] = [("控えめ", 160), ("ふつう", 250), ("大きめ", 400)];
pub const DEFAULT_SIZE: u8 = 1;
static SIZE_LIMIT: AtomicU32 = AtomicU32::new(250);

pub fn set_size(index: u8) {
    SIZE_LIMIT.store(SIZES[usize::from(index).min(SIZES.len() - 1)].1, Ordering::Relaxed);
}

/// The largest character scale, read on every frame so a change applies at once.
pub fn size_limit() -> f32 {
    SIZE_LIMIT.load(Ordering::Relaxed) as f32 / 100.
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
