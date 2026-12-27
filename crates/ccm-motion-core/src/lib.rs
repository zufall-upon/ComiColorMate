//! Light panel motion shared by ComiColorMate for Windows and Android.
//!
//! Stage 1 (this crate alone, no download): panels from ruled borders and
//! gutters (ComiColorMate's own detector), faces from an LBP cascade, a
//! silhouette from paper flood fill, and breathing rigs in the same reply
//! format as the GPU worker, so the existing renderer plays them.
//! Stage 2 adds a small INT8 person detector through `PeopleDetector`; the
//! platform crate runs the ONNX session and this crate does the rest.
pub mod axis;
pub mod expression;
pub mod frame;
pub mod img;
pub mod props;
pub mod lbp;
pub mod panels;
pub mod rig;
pub mod rtdetr;
pub mod scene;
pub mod sfx;
pub mod silhouette;

use frame::{Area, Frame, Luma};
use rig::Box4;
use std::time::Instant;

/// Boxes are (score, [x0, y0, x1, y1]) in page pixels.
#[derive(Default, Debug, Clone)]
pub struct Detections {
    pub faces: Vec<(f32, Box4)>,
    pub bodies: Vec<(f32, Box4)>,
    pub frames: Vec<(f32, Box4)>,
    pub text: Vec<(f32, Box4)>,
}

/// Anything that finds faces (and optionally bodies, panels and lettering) on
/// a whole page. Stage 1 is `LbpFaces`; stage 2 wraps an ONNX session.
pub trait PeopleDetector {
    fn name(&self) -> &str;
    fn detect(&mut self, page: &Luma) -> Result<Detections, String>;
    /// Also finds panels, bodies and lettering (stage 2): panels then follow
    /// the GPU worker (detector frames plus scenes for faces outside them).
    fn finds_layout(&self) -> bool {
        false
    }
}

pub struct LbpFaces {
    pub cascade: lbp::Cascade,
    pub params: lbp::Params,
    /// Worker threads for the scale levels (4 = ComiColorMate's CPU limit).
    pub threads: usize,
    /// Smallest face, as a fraction of the page's short side.
    pub min_face: f32,
}

impl LbpFaces {
    pub fn new() -> Self {
        Self { cascade: lbp::Cascade::animeface(), params: lbp::Params::default(), threads: 4, min_face: 1. / 40. }
    }
}

impl Default for LbpFaces {
    fn default() -> Self {
        Self::new()
    }
}

impl PeopleDetector for LbpFaces {
    fn name(&self) -> &str {
        "lbpcascade_animeface"
    }
    fn detect(&mut self, page: &Luma) -> Result<Detections, String> {
        // Faces smaller than 1/40 of the short side do not move visibly.
        let mut params = self.params;
        params.min_size = params.min_size.max((page.w.min(page.h) as f32 * self.min_face) as usize);
        let faces = self
            .cascade
            .detect_threads(page, params, self.threads)
            .into_iter()
            .map(|f| {
                // Neighbours stand in for a score: 3 windows → .5, 10+ → .9.
                let score = (0.35 + 0.05 * f.neighbors as f32).min(0.9);
                (score, [f.x, f.y, f.x + f.w, f.y + f.h])
            })
            .collect();
        Ok(Detections { faces, ..Default::default() })
    }
}

/// qwen.rs reading_panels: drop boxes that contain other detected panels.
pub fn reading_panels(frame: &Frame) -> Vec<Area> {
    let boxes = panels::detect(frame);
    let size = |a: &Area| u64::from(a.w) * u64::from(a.h);
    let mut out: Vec<_> = boxes
        .iter()
        .filter(|parent| {
            !boxes.iter().any(|child| {
                let w = (parent.x + parent.w).min(child.x + child.w).saturating_sub(parent.x.max(child.x));
                let h = (parent.y + parent.h).min(child.y + child.h).saturating_sub(parent.y.max(child.y));
                size(child) < size(parent) && u64::from(w) * u64::from(h) * 100 >= size(child) * 96
            })
        })
        .copied()
        .collect();
    if out.is_empty() {
        out.push(Area::full(frame));
    }
    out
}

/// Two panels that are one picture split by the detector (the app's qwen.rs, NOTES 2026-12-19):
/// they overlap by more than 15 % of the smaller, less than 80 % of the smaller is in the other
/// (an inset panel is all in) and together they cover 60 % of the page. Then their union.
pub fn overlapping_halves(panels: &[Area], page_w: u32, page_h: u32) -> Option<Area> {
    let [a, b] = panels else { return None };
    let w = (a.x + a.w).min(b.x + b.w).saturating_sub(a.x.max(b.x));
    let h = (a.y + a.h).min(b.y + b.h).saturating_sub(a.y.max(b.y));
    let shared = u64::from(w) * u64::from(h) * 100;
    let smaller = (u64::from(a.w) * u64::from(a.h)).min(u64::from(b.w) * u64::from(b.h));
    if shared <= smaller * 15 || shared >= smaller * 80 {
        return None;
    }
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = ((a.x + a.w).max(b.x + b.w).min(page_w), (a.y + a.h).max(b.y + b.h).min(page_h));
    let one = Area { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) };
    (u64::from(one.w) * u64::from(one.h) * 100 >= u64::from(page_w) * u64::from(page_h) * 60).then_some(one)
}

#[derive(Debug, Default, Clone)]
pub struct Timings {
    pub luma_ms: f64,
    pub panels_ms: f64,
    pub detect_ms: f64,
    pub rigs_ms: f64,
    /// Expression tagger (all panels).
    pub tag_ms: f64,
    /// Lettering detector (whole page).
    pub letters_ms: f64,
    /// Character cut-out model (all panels).
    pub silhouette_ms: f64,
}

impl Timings {
    fn add(&mut self, o: &Timings) {
        self.luma_ms += o.luma_ms;
        self.panels_ms += o.panels_ms;
        self.detect_ms += o.detect_ms;
        self.rigs_ms += o.rigs_ms;
        self.tag_ms += o.tag_ms;
        self.letters_ms += o.letters_ms;
        self.silhouette_ms += o.silhouette_ms;
    }
}

/// One motion in a panel, for reports and overlays (panel pixels).
#[derive(Clone, Debug)]
pub struct Motion {
    /// The renderer's motion name (calm, happy, slide_bar+shy, ice_bar...).
    pub kind: &'static str,
    /// What moves: face, body (head estimated from a body), lower (a whole
    /// figure's lower part), joined / independent (a seen character's own
    /// connected part), secondary, separate, standalone.
    pub target: &'static str,
    pub area: Area,
    pub prop: Option<props::Prop>,
    /// How a slide_bar was found.
    pub source: Option<String>,
}

pub struct PanelScene {
    pub panel: Area,
    /// Characters found in the panel (panel pixels), for debugging overlays.
    pub characters: Vec<rig::Character>,
    /// Same text the GPU worker sends for FACES/FINAL, or None for "NONE".
    pub line: Option<String>,
    /// The characters came from a second pass on the panel's own crop.
    pub retried: bool,
    /// A region recovered for a face outside every detector frame.
    pub face_only: bool,
    /// The rigs in `line`, in order.
    pub motions: Vec<Motion>,
    /// Onomatopoeia cues in `line` (panel pixels).
    pub decals: Vec<sfx::Decal>,
    /// Why a detected person got no lower-body motion, for the log.
    pub notes: Vec<String>,
}

pub struct PageScene {
    pub panels: Vec<PanelScene>,
    pub detections: Detections,
    pub letters: sfx::Letters,
    /// Colour artwork (worker.colourful): colour cues count.
    pub colour: bool,
    pub timings: Timings,
}

impl PageScene {
    /// The worker's reply to PAGE: "PAGE x y w h; x y w h".
    pub fn page_reply(&self) -> String {
        if self.panels.is_empty() {
            return "PAGE".into();
        }
        let list: Vec<String> = self.panels.iter().map(|p| format!("{} {} {} {}", p.panel.x, p.panel.y, p.panel.w, p.panel.h)).collect();
        format!("PAGE {}", list.join("; "))
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.
}

/// Thresholds and rig options. `Default` reproduces the GPU pack's choices.
#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    /// Faces at or above this score become characters.
    pub face_score: f32,
    /// Weaker faces still count inside a confident body (see rig::characters_tuned).
    pub face_in_body: f32,
    /// Bodies without a face at or above this score become characters.
    pub body_score: f32,
    /// Panels and lettering from the detector at or above this score are used.
    pub other_score: f32,
    /// Head region grown upwards, in face heights (rig::rig_tuned).
    pub head_up: f32,
    /// Stage 2: detect again on a large panel's own crop when the page pass
    /// found nobody there (the GPU worker does the same).
    pub closeup_retry: bool,
    /// ...but only when the page pass saw at least a weak face or body
    /// (this score) there, which saves a second pass on scenery panels.
    pub retry_hint: f32,
    /// GPU worker PAGE_SHAFT (shaft_bob_aggressive): connected parts found
    /// from outlines, separate objects, full-page graphics.
    pub shaft: bool,
    /// GPU worker --hip-bob-aggressive: a seen character's connected part.
    pub hip: bool,
    /// GPU worker --head-bob-aggressive: looser mouth-prop checks.
    pub head_aggressive: bool,
    /// "Auto" for each of the three modes above: the mode applies only where
    /// the detector is sure of the person it moves (score >= AUTO_SCORE),
    /// and never to a graphic or strip with nobody detected.
    pub head_auto: bool,
    pub shaft_auto: bool,
    pub hip_auto: bool,
    /// The detector score from which an "auto" mode moves a person.
    pub auto_score: f32,
    /// How many unlinked characters per panel get an axis from their outline
    /// (the GPU worker: the two largest).
    pub join_limit: usize,
    /// head_slide on: look for a mouth prop even when the face shows a clear
    /// expression (the GPU worker skips the search there on grey pages).
    pub mouth_always: bool,
}

/// How sure the detector must be of a person before an "auto" mode moves it.
pub const AUTO_SCORE: f32 = 0.6;

fn score_of(list: &[(f32, Box4)], b: Box4) -> f32 {
    list.iter().filter(|(_, x)| *x == b).map(|(s, _)| *s).fold(0., f32::max)
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            face_score: 0.35,
            face_in_body: 0.35,
            body_score: 0.5,
            other_score: 0.35,
            head_up: 0.,
            closeup_retry: true,
            retry_hint: 0.2,
            shaft: false,
            hip: false,
            head_aggressive: false,
            head_auto: false,
            shaft_auto: false,
            hip_auto: false,
            auto_score: AUTO_SCORE,
            join_limit: 2,
            mouth_always: false,
        }
    }
}

/// Optional models beyond the people detector (stage 2).
#[derive(Default)]
pub struct Models<'a> {
    pub tagger: Option<&'a mut dyn expression::Tagger>,
    pub letters: Option<&'a mut dyn sfx::LetterDetector>,
    /// The character cut-out; without it the shape comes from the paper.
    pub segmenter: Option<&'a mut dyn silhouette::Segmenter>,
}

pub fn analyze(frame: &Frame, detector: &mut dyn PeopleDetector) -> Result<PageScene, String> {
    analyze_with(frame, detector, &Tuning::default())
}

pub fn analyze_with(frame: &Frame, detector: &mut dyn PeopleDetector, tuning: &Tuning) -> Result<PageScene, String> {
    analyze_motion(frame, detector, &mut Models::default(), tuning)
}

/// A screen of several page files, each analysed on its own as if it were shown alone:
/// `pages` are their places on the frame (none: the frame is one page). What the page
/// beside it shows then changes nothing. The panels come right page first, on the frame.
pub fn analyze_pages(frame: &Frame, pages: &[Area], detector: &mut dyn PeopleDetector, models: &mut Models, tuning: &Tuning) -> Result<PageScene, String> {
    if pages.len() < 2 {
        return analyze_motion(frame, detector, models, tuning);
    }
    let mut order = pages.to_vec();
    order.sort_by_key(|a| std::cmp::Reverse(a.x));
    let mut all: Option<PageScene> = None;
    for at in order {
        let mut one = analyze_motion(&frame.crop(at), detector, models, tuning)?;
        for p in one.panels.iter_mut() {
            p.panel.x += at.x;
            p.panel.y += at.y;
        }
        let d = &mut one.detections;
        for (_, b) in d.faces.iter_mut().chain(&mut d.bodies).chain(&mut d.frames).chain(&mut d.text) {
            for (v, by) in b.iter_mut().zip([at.x, at.y, at.x, at.y]) {
                *v += by as f32;
            }
        }
        let l = &mut one.letters;
        for l in l.text.iter_mut().chain(&mut l.sound).chain(&mut l.bubble) {
            l.x += i64::from(at.x);
            l.y += i64::from(at.y);
        }
        match all.as_mut() {
            None => all = Some(one),
            Some(all) => {
                all.panels.append(&mut one.panels);
                all.detections.faces.append(&mut one.detections.faces);
                all.detections.bodies.append(&mut one.detections.bodies);
                all.detections.frames.append(&mut one.detections.frames);
                all.detections.text.append(&mut one.detections.text);
                all.letters.text.append(&mut one.letters.text);
                all.letters.sound.append(&mut one.letters.sound);
                all.letters.bubble.append(&mut one.letters.bubble);
                all.colour |= one.colour;
                all.timings.add(&one.timings);
            }
        }
    }
    Ok(all.expect("two pages or more"))
}
/// One page, end to end: panels, characters, expressions and props,
/// lower-body and connected motion, lettering protection and onomatopoeia.
pub fn analyze_motion(frame: &Frame, detector: &mut dyn PeopleDetector, models: &mut Models, tuning: &Tuning) -> Result<PageScene, String> {
    let mut timings = Timings::default();
    let t = Instant::now();
    let luma = Luma::from_frame(frame);
    let page = img::Rgb::new(frame.width as usize, frame.height as usize, frame.rgb.clone());
    let colour = expression::colourful(&page);
    timings.luma_ms = ms(t);
    let layout = detector.finds_layout();
    let t = Instant::now();
    let raw = if layout { scene::detect_page(detector, frame, &luma)? } else { detector.detect(&luma)? };
    timings.detect_ms = ms(t);
    let found = usable(&raw, tuning);
    let letters = match models.letters.as_deref_mut() {
        Some(l) => {
            let t = Instant::now();
            let found = l.detect(&page)?;
            timings.letters_ms = ms(t);
            found
        }
        None => sfx::Letters::default(),
    };
    let (pw, ph) = (frame.width as f32, frame.height as f32);
    let t = Instant::now();
    // Stage 2 picks panels like the GPU worker. Without any detector frame or
    // loose figure, and in stage 1, the ruled borders and gutters decide.
    let mut face_only: Vec<Area> = Vec::new();
    let mut panels: Vec<Area> = Vec::new();
    if layout {
        let frames: Vec<Box4> = found.frames.iter().map(|(_, b)| [b[0].round(), b[1].round(), b[2].round(), b[3].round()]).collect();
        let loose_faces: Vec<(f32, Box4)> = found.faces.iter().copied().filter(|(s, _)| *s >= tuning.face_score.min(0.35)).collect();
        let (ordered, recovered) = scene::scene_panels(&frames, &loose_faces, &found.bodies, pw, ph);
        let to_area = |b: &Box4| {
            let (x0, y0) = (b[0].max(0.) as u32, b[1].max(0.) as u32);
            let (x1, y1) = ((b[2].min(pw)) as u32, (b[3].min(ph)) as u32);
            Area { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) }
        };
        panels = ordered.iter().map(to_area).filter(|a| a.w >= 24 && a.h >= 24).collect();
        face_only = recovered.iter().map(to_area).collect();
    }
    // Only panels the detector itself gave get a second pass on their crop.
    let from_layout = !panels.is_empty();
    if panels.is_empty() {
        panels = reading_panels(frame);
    }
    // The app asks for the panels reported here; one picture's halves must be one of them.
    if let Some(one) = overlapping_halves(&panels, frame.width, frame.height) {
        panels = vec![one];
    }
    timings.panels_ms = ms(t);
    let t = Instant::now();
    let mut scenes = Vec::with_capacity(panels.len());
    // Shaft mode: a page with no person at all is searched whole once.
    if tuning.shaft && !tuning.shaft_auto && layout && found.faces.is_empty() && found.bodies.is_empty() {
        let standalone = axis::graphic_assemblies(&page);
        if !standalone.is_empty() {
            let full = Area::full(frame);
            let (w, h) = (frame.width as usize, frame.height as usize);
            let sil = vec![1f32; w * h];
            let s = axis::Silhouette { v: &sil, w, h };
            let mut rigs = Vec::new();
            let mut motions = Vec::new();
            for (prop, support) in &standalone {
                if let Some(r) = axis::lower_body_rig([0., 0., w as f64, h as f64], w, h, &s, &[], Some(*prop), support.as_ref(), true) {
                    motions.push(Motion { kind: "ice_bar", target: "standalone", area: r.area, prop: r.prop, source: None });
                    rigs.push(r);
                }
            }
            let line = rig::scene_line(&rigs);
            scenes.push(PanelScene { panel: full, characters: Vec::new(), line, retried: false, face_only: false, motions, decals: Vec::new(), notes: Vec::new() });
            timings.rigs_ms = ms(t);
            return Ok(PageScene { panels: scenes, detections: raw, letters, colour, timings });
        }
    }
    let text_guards: Vec<sfx::Letter> = found
        .text
        .iter()
        .map(|(s, b)| {
            let (x0, y0) = (b[0].round() as i64, b[1].round() as i64);
            sfx::Letter::boxed(*s, x0, y0, (b[2] - b[0]).round() as i64, (b[3] - b[1]).round() as i64)
        })
        .collect();
    let sounds = sfx::outside_bubbles(&letters.sound, &letters.bubble);
    for panel in panels {
        let inside = |b: &Box4| {
            let (cx, cy) = ((b[0] + b[2]) / 2., (b[1] + b[3]) / 2.);
            cx >= panel.x as f32 && cy >= panel.y as f32 && cx < (panel.x + panel.w) as f32 && cy < (panel.y + panel.h) as f32
        };
        let local = |v: &[(f32, Box4)]| -> Vec<(f32, Box4)> {
            let (px, py) = (panel.x as f32, panel.y as f32);
            v.iter().filter(|(_, b)| inside(b)).map(|(s, b)| (*s, [b[0] - px, b[1] - py, b[2] - px, b[3] - py])).collect()
        };
        let is_face_only = face_only.contains(&panel);
        // A recovered region belongs to its faces: no estimated head from an
        // unrelated partial body there.
        let body_score = if is_face_only { f32::INFINITY } else { tuning.body_score };
        let (mut faces, mut bodies) = (local(&found.faces), local(&found.bodies));
        let mut chars = rig::characters_tuned(&faces, &bodies, panel.h as f32, tuning.face_score, tuning.face_in_body, body_score, 10);
        let crop = luma.crop(panel);
        let mut retried = false;
        let hinted = || raw.faces.iter().chain(raw.bodies.iter()).any(|(s, b)| *s >= tuning.retry_hint && inside(b));
        if chars.is_empty() && from_layout && tuning.closeup_retry && hinted() && (panel.w as f32 * panel.h as f32) >= 0.05 * pw * ph {
            // A close-up filling a large panel scores higher on its own than at page scale.
            let t2 = Instant::now();
            let near = usable(&detector.detect(&crop)?, tuning);
            timings.detect_ms += ms(t2);
            chars = rig::characters_tuned(&near.faces, &near.bodies, panel.h as f32, tuning.face_score, tuning.face_in_body, body_score, 10);
            retried = !chars.is_empty();
            faces = near.faces;
            bodies = near.bodies;
        }
        let (w, h) = (panel.w as usize, panel.h as usize);
        for c in chars.iter_mut() {
            c.lower = !c.seen && axis::large_body(c.body, w as f64, h as f64);
        }
        let image = page.crop(panel.x as i64, panel.y as i64, (panel.x + panel.w) as i64, (panel.y + panel.h) as i64);
        let (px, py) = (panel.x as i64, panel.y as i64);
        let my_sounds: Vec<&sfx::Letter> = sounds
            .iter()
            .copied()
            .filter(|l| {
                let (cx, cy) = (l.x as f64 + l.w as f64 / 2., l.y as f64 + l.h as f64 / 2.);
                px as f64 <= cx && cx < (px + w as i64) as f64 && py as f64 <= cy && cy < (py + h as i64) as f64
            })
            .collect();
        if chars.is_empty() {
            let decals = sfx::sfx_cues(&my_sounds, (px, py, w as i64, h as i64), 10);
            let line = rig::scene_line_with(&[], &decals);
            scenes.push(PanelScene { panel, characters: chars, line, retried, face_only: is_face_only, motions: Vec::new(), decals, notes: Vec::new() });
            continue;
        }
        let t2 = Instant::now();
        let cut = match models.segmenter.as_deref_mut() {
            Some(seg) => {
                let mut v = seg.segment(&image)?;
                if v.len() == w * h {
                    // puppets.blur(segment, 3)
                    silhouette::blur(&mut v, w, h, 3);
                    Some(v)
                } else {
                    None
                }
            }
            None => None,
        };
        timings.silhouette_ms += ms(t2);
        let segmented = cut.is_some();
        let mut sil = cut.unwrap_or_else(|| silhouette::silhouette(&crop));
        // A figure filling the panel touches its edges, so the paper flood fill
        // runs into a white face or hair and leaves only the lines to move.
        // There the whole body box is the figure (anime-seg sees it whole).
        for c in chars.iter().filter(|_| !segmented) {
            let b = c.body;
            let (x0, y0) = (b[0].max(0.) as usize, b[1].max(0.) as usize);
            let (x1, y1) = ((b[2].min(w as f32)).max(0.) as usize, (b[3].min(h as f32)).max(0.) as usize);
            if x1 <= x0 || y1 <= y0 || (((x1 - x0) * (y1 - y0)) as f32) < 0.45 * (w * h) as f32 {
                continue;
            }
            for y in y0..y1 {
                for x in x0..x1 {
                    sil[y * w + x] = 1.;
                }
            }
        }
        let silh = axis::Silhouette { v: &sil, w, h };
        // worker.tagged: expressions of every visible face in one batch.
        let t2 = Instant::now();
        let seen: Vec<usize> = (0..chars.len()).filter(|&i| chars[i].seen).collect();
        let mut face_scores: Vec<expression::Scores> = Vec::new();
        if let (Some(tagger), false) = (models.tagger.as_deref_mut(), seen.is_empty()) {
            let crops: Vec<img::Rgb> = seen
                .iter()
                .map(|&i| {
                    let (x0, y0, x1, y1) = expression::face_crop_box(chars[i].face, w, h);
                    image.crop(x0, y0, x1, y1)
                })
                .collect();
            face_scores = tagger.scores(&crops, &expression::tag_names())?;
        }
        let mut actions: Vec<expression::Action> = Vec::new();
        let mut supports: Vec<Option<axis::Support>> = vec![None; chars.len()];
        let mut retry_available = !colour;
        let mut next_score = face_scores.into_iter();
        // hip_bob (on, or auto with a confident body): every person whose
        // body the detector found moves at the hips. Leaning towards moving
        // too much (2026-12-13: a detected body that never moved was a miss).
        let hip_for = |score: f32| {
            tuning.hip && !is_face_only && score >= tuning.body_score && (!tuning.hip_auto || score >= tuning.auto_score)
        };
        let mut notes: Vec<String> = Vec::new();
        // People moved only because of hip_bob, with no axis of their own.
        let mut hip_only = vec![false; chars.len()];
        // Tears / sweat the tagger saw on each seen face (expression::drops).
        let mut drops = vec![""; chars.len()];
        // Without an axis the hips bob up and down on an upright body, and
        // sway sideways only on a lying one (at least 1.8x wider than tall).
        // 線が無い腰は縦揺れ。横に寝ている体（幅が高さの1.8倍以上）だけ横揺れ。
        let hip_kind = |b: Box4| if (b[2] - b[0]) as f32 >= 1.8 * (b[3] - b[1]) as f32 { "ice_bar" } else { "hip_bob" };
        for (i, c) in chars.iter_mut().enumerate() {
            if !c.seen {
                let retry = retry_available && !c.lower;
                let body = c.body.map(|v| v as f64);
                let sure = score_of(&bodies, c.body) >= tuning.auto_score;
                let contours = tuning.shaft && (!tuning.shaft_auto || sure);
                let assembly = axis::body_axis(&image, body, Some(&silh), contours, colour && c.lower, retry);
                if retry {
                    retry_available = false;
                }
                if let Some((prop, support)) = assembly {
                    supports[i] = support;
                    c.lower = true;
                    actions.push(expression::Action::of("ice_bar", Some(prop)));
                } else if c.lower {
                    actions.push(expression::Action::of("ice_bar", None));
                } else if hip_for(score_of(&bodies, c.body)) {
                    // hip_bob: a detected body sways at the hips even without
                    // an outline to follow.
                    c.lower = true;
                    hip_only[i] = true;
                    actions.push(expression::Action::of("ice_bar", None));
                } else {
                    actions.push(expression::Action::calm());
                }
            } else if let (Some(tagger), Some(scores)) = (models.tagger.as_deref_mut(), next_score.next()) {
                drops[i] = expression::drops(&scores);
                let mut ice = |crop: &img::Rgb| -> f64 {
                    tagger.scores(std::slice::from_ref(crop), &["popsicle", "popsicle_in_mouth"]).ok().and_then(|v| v.into_iter().next()).map(|s| s.get("popsicle").max(s.get("popsicle_in_mouth"))).unwrap_or(0.)
                };
                let aggressive = tuning.head_aggressive && (!tuning.head_auto || score_of(&faces, c.face) >= tuning.auto_score);
                actions.push(expression::face_action(&image, c.face, &scores, &mut ice, colour, Some(&sil), aggressive, aggressive && tuning.mouth_always));
            } else {
                actions.push(expression::Action::calm());
            }
        }
        timings.tag_ms += ms(t2);
        // Connected motion of seen characters (hip / shaft modes).
        let mut joins: Vec<Option<axis::JoinMotion>> = (0..chars.len()).map(|_| None).collect();
        if (tuning.hip || tuning.shaft) && !is_face_only {
            let tuples: Vec<(Box4, Box4, bool)> = chars.iter().map(|c| (c.face, c.body, c.seen)).collect();
            let occupied: Vec<props::Prop> = actions.iter().filter_map(|a| a.prop).collect();
            // Joins come from either mode; with every enabled one on auto, keep
            // only those of a confidently detected body.
            let strict = (tuning.hip_auto || !tuning.hip) && (tuning.shaft_auto || !tuning.shaft);
            let found = axis::assign_joins(&image, &tuples, &faces, &bodies, &silh, tuning.hip, tuning.shaft, colour, &occupied,
                                           (tuning.face_score.min(0.35), tuning.body_score.min(0.5), tuning.join_limit));
            for (i, m) in found {
                if strict && score_of(&bodies, chars[i].body) < tuning.auto_score {
                    continue;
                }
                joins[i] = Some(m);
            }
        }
        // Flags per character: standalone / secondary.
        let mut secondary = vec![false; chars.len()];
        // On auto the extras run only in a panel with someone the detector is sure of.
        let extras = tuning.shaft && (!tuning.shaft_auto || bodies.iter().any(|(s, _)| *s >= tuning.auto_score));
        if extras && colour && !is_face_only {
            let cs: Vec<(Box4, bool)> = chars.iter().map(|c| (c.body, c.lower)).collect();
            if let Some(candidate) = axis::secondary_region(&bodies, &cs, w as f64, h as f64) {
                if let Some(prop) = axis::colour_strip_axis(&image, candidate.map(|v| v as f64), Some(&silh)) {
                    chars.push(rig::Character { face: rig::head_from_body(candidate), body: candidate, seen: false, lower: true });
                    actions.push(expression::Action::of("ice_bar", Some(prop)));
                    supports.push(None);
                    joins.push(None);
                    secondary.push(true);
                }
            }
        }
        let separate = if extras {
            let cs: Vec<(Box4, Box4, bool, bool)> = chars.iter().map(|c| (c.face, c.body, c.seen, c.lower)).collect();
            let retry_bodies: &[(f32, Box4)] = if colour && !is_face_only { &bodies } else { &[] };
            axis::separate_panel_axis(&image, &cs, &silh, retry_bodies)
        } else {
            None
        };
        // worker.panel_scene
        let mut guard: Vec<&sfx::Letter> = text_guards.iter().chain(&letters.text).chain(&letters.bubble).collect();
        guard.extend(letters.sound.iter());
        let protect = sfx::protection(&guard, (px, py), (w, h));
        let mut rigs: Vec<rig::Rig> = Vec::new();
        let mut motions: Vec<Motion> = Vec::new();
        let mut priority: Vec<usize> = Vec::new();
        for (i, c) in chars.iter().enumerate() {
            let action = &actions[i];
            if c.lower {
                let is_body = !secondary[i];
                let prefer_body = tuning.hip && is_body;
                let mut prop = action.prop;
                let mut prefer_axis = tuning.shaft && prop.is_some();
                let mask: &[f32] = if prefer_body || prefer_axis { &[] } else { &protect };
                let body = c.body.map(|v| v as f64);
                let mut fitted = axis::lower_body_rig(body, w, h, &silh, mask, prop, supports[i].as_ref(), true);
                if fitted.is_none() && prop.is_some() && is_body {
                    let mask: &[f32] = if prefer_body { &[] } else { &protect };
                    fitted = axis::lower_body_rig(body, w, h, &silh, mask, None, None, true);
                    prop = None;
                    prefer_axis = false;
                }
                if let Some(mut r) = fitted {
                    r.prop = prop;
                    if prop.is_none() && hip_only.get(i).copied().unwrap_or(false) {
                        r.kind = hip_kind(c.body);
                    }
                    if prefer_body || prefer_axis {
                        priority.push(rigs.len());
                    }
                    motions.push(Motion { kind: r.kind, target: if secondary[i] { "secondary" } else { "lower" }, area: r.area, prop, source: None });
                    rigs.push(r);
                }
                continue;
            }
            let mut kind = rig::kind_static(&action.kind);
            let mut prop = action.prop;
            if let Some(mut r) = rig::rig_tuned(c, w, h, &sil, &protect, kind, tuning.head_up) {
                if let Some(p) = prop {
                    let a = r.area;
                    if !(a.x as f64 <= p[0] && p[0] < (a.x + a.w) as f64 && a.y as f64 <= p[1] && p[1] < (a.y + a.h) as f64) {
                        kind = "calm";
                        prop = None;
                    }
                }
                r.kind = kind;
                r.prop = prop;
                r.drops = drops[i];
                r.face_score = if c.seen { score_of(&faces, c.face) } else { 0. };
                motions.push(Motion { kind, target: if c.seen { "face" } else { "body" }, area: r.area, prop, source: action.source.clone() });
                rigs.push(r);
            }
            if let Some(m) = joins[i].take() {
                let mut r = m.rig;
                r.prop = Some(m.axis);
                priority.push(rigs.len());
                motions.push(Motion { kind: "ice_bar", target: if m.joined { "joined" } else { "independent" }, area: r.area, prop: r.prop, source: None });
                rigs.push(r);
            } else if tuning.hip && !is_face_only && c.seen {
                let score = score_of(&bodies, c.body);
                let at = |b: Box4| format!("({:.0},{:.0})", px as f32 + b[0], py as f32 + b[1]);
                if score <= 0. {
                    notes.push(format!("腰なし 顔{}: 体の枠が見つからない", at(c.face)));
                } else if score < tuning.body_score {
                    notes.push(format!("腰なし 体{} {score:.2}: 体のしきい値{:.2}未満", at(c.body), tuning.body_score));
                } else if !hip_for(score) {
                    notes.push(format!("腰なし 体{} {score:.2}: 自動の基準{:.2}未満", at(c.body), tuning.auto_score));
                } else if let Some(mut r) = axis::lower_body_rig(c.body.map(|v| v as f64), w, h, &silh, &[], None, None, true) {
                    r.kind = hip_kind(c.body);
                    priority.push(rigs.len());
                    motions.push(Motion { kind: r.kind, target: "hip", area: r.area, prop: None, source: None });
                    rigs.push(r);
                } else {
                    notes.push(format!("腰なし 体{} {score:.2}: 体が小さく形が取れない", at(c.body)));
                }
            }
        }
        if let Some(sep) = separate {
            if axis::axis_area_clear(&sep, &rigs, &[], w) {
                priority.push(rigs.len());
                motions.push(Motion { kind: "ice_bar", target: "separate", area: sep.area, prop: sep.prop, source: None });
                rigs.push(sep);
            }
        }
        let mut decals = sfx::sfx_cues(&my_sounds, (px, py, w as i64, h as i64), 10);
        if !priority.is_empty() {
            decals.retain(|d| !priority.iter().any(|&k| axis::overlaps_motion((d.x as f64, d.y as f64, d.w as f64, d.h as f64), &rigs[k], rigs[k].prop)));
        }
        let line = rig::scene_line_with(&rigs, &decals);
        scenes.push(PanelScene { panel, characters: chars, line, retried, face_only: is_face_only, motions, decals, notes });
    }
    timings.rigs_ms = ms(t) - timings.tag_ms;
    Ok(PageScene { panels: scenes, detections: raw, letters, colour, timings })
}

/// What the thresholds let through: faces down to the weakest face threshold,
/// everything else at `other_score` (the GPU worker keeps .35 for both).
fn usable(d: &Detections, tuning: &Tuning) -> Detections {
    let fmin = tuning.face_score.min(tuning.face_in_body);
    let keep = |v: &[(f32, Box4)], min: f32| v.iter().copied().filter(|(s, _)| *s >= min).collect::<Vec<_>>();
    Detections { faces: keep(&d.faces, fmin), bodies: keep(&d.bodies, tuning.other_score), frames: keep(&d.frames, tuning.other_score), text: keep(&d.text, tuning.other_score) }
}

#[cfg(test)]
mod halves_tests {
    use super::*;

    /// One body per frame, 10 % in from its left edge; remembers the widths it saw.
    struct OneBody(Vec<usize>);
    impl PeopleDetector for OneBody {
        fn name(&self) -> &str { "one" }
        fn finds_layout(&self) -> bool { true }
        fn detect(&mut self, page: &Luma) -> Result<Detections, String> {
            self.0.push(page.w);
            let (w, h) = (page.w as f32, page.h as f32);
            Ok(Detections {
                bodies: vec![(0.9, [w * 0.1, h * 0.1, w * 0.6, h * 0.9])],
                frames: vec![(0.9, [0., 0., w, h])],
                ..Default::default()
            })
        }
    }

    #[test]
    fn each_page_of_a_spread_is_read_as_if_alone() {
        let frame = Frame { width: 500, height: 300, rgb: (0..500 * 300 * 3).map(|i| (i * 7 % 251) as u8).collect() };
        let a = |x, w| Area { x, y: 0, w, h: 300 };
        let tuning = Tuning { hip: true, ..Default::default() };
        let mut seen = OneBody(Vec::new());
        let both = analyze_pages(&frame, &[a(0, 200), a(200, 300)], &mut seen, &mut Models::default(), &tuning).unwrap();
        assert_eq!(seen.0, [300, 200], "the right page first, neither with the other");
        assert_eq!(both.panels.iter().map(|p| p.panel).collect::<Vec<_>>(), [a(200, 300), a(0, 200)]);
        assert_eq!(both.detections.bodies.iter().map(|b| b.1[0]).collect::<Vec<_>>(), [230., 20.]);
        for (at, there) in [(a(200, 300), &both.panels[0]), (a(0, 200), &both.panels[1])] {
            let alone = analyze_motion(&frame.crop(at), &mut OneBody(Vec::new()), &mut Models::default(), &tuning).unwrap();
            assert!(there.line.is_some());
            assert_eq!(alone.panels[0].line, there.line);
        }
        seen.0.clear();
        analyze_pages(&frame, &[], &mut seen, &mut Models::default(), &tuning).unwrap();
        assert_ne!(seen.0, [300, 200], "one file is one picture");
    }
    #[test]
    fn overlapping_halves_match_the_app() {
        let a = |x, y, w, h| Area { x, y, w, h };
        assert_eq!(overlapping_halves(&[a(1072, 1, 1309, 1682), a(1, 1, 1309, 1681)], 2382, 1684), Some(a(1, 1, 2380, 1682)));
        // NOTES 2026-12-22: a spread whose halves were merged by the app alone lost all motion.
        assert_eq!(overlapping_halves(&[a(1340, 0, 1351, 1677), a(1, 0, 2019, 1680)], 2692, 1683), Some(a(1, 0, 2690, 1680)));
        assert_eq!(overlapping_halves(&[a(1588, 1, 937, 1676), a(0, 1, 1507, 1676)], 2525, 1677), None);
        assert_eq!(overlapping_halves(&[a(0, 0, 1000, 1000), a(600, 600, 300, 300)], 1000, 1000), None);
    }
}
