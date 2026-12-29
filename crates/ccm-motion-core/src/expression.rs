//! Expressions from wd-tagger scores: port of puppets.expression and the
//! worker's face_action (tools/qwen_motion), so a face moves the same way as
//! with the GPU pack. The model itself runs outside this crate (Tagger trait).
use crate::img::{Filter, Rgb};
use crate::props::{self, Prop};
use crate::rig::Box4;
use std::collections::HashMap;

/// Danbooru tags grouped by the motion they start (puppets.EXPRESSION_TAGS).
pub const EXPRESSION_TAGS: &[(&str, &[&str])] = &[
    ("angry", &["angry", "anger_vein", "annoyed"]),
    ("surprised", &["surprised", ":o", "scared"]),
    ("nervous", &["sweatdrop", "sweat", "nervous", "nervous_sweating", "flying_sweatdrops"]),
    ("happy", &["smile", ":d", "grin"]),
    ("laugh", &["laughing"]),
    ("twitch", &["twitching", "trembling", "shaking"]),
    ("shy", &["shy", "embarrassed", "flustered"]),
    ("sad", &["crying", "tears", "sad", "shaded_face"]),
    ("flushed", &["blush", "full-face_blush", "heavy_breathing", "ahegao", "heart-shaped_pupils", "drooling", "saliva", "tongue_out"]),
];
const EXTRA_TAGS: &[&str] = &["looking_to_the_side", "looking_down", "averting_eyes", "covering_face", "wince", "grimace", "chopsticks"];
/// Tags that say the head itself is the driver, in contact at the mouth.
/// The tagger knows the act even where the prop tags only see food.
pub const HEAD_TAGS: &[&str] = &["fellatio", "irrumatio", "deepthroat", "cunnilingus", "oral"];
const EXPRESSION_ORDER: &[(&str, f64)] = &[
    ("angry", 0.35),
    ("twitch", 0.32),
    ("laugh", 0.30),
    ("surprised", 0.3),
    ("shy", 0.30),
    ("flushed", 0.5),
    ("nervous", 0.4),
    ("happy", 0.33),
    ("sad", 0.35),
];
/// worker.MOUTH_PROP_TAGS
pub const MOUTH_PROP_TAGS: &[&str] = &[
    "drinking_straw_in_mouth", "pocky_in_mouth", "stalk_in_mouth", "popsicle_in_mouth", "drinking_straw", "pocky", "mouth_hold", "popsicle",
    "holding_popsicle", "chocolate_bar", "drinking", "food", "food_in_mouth", "biting", "eating",
];
/// worker.MOUTH_OBJECT_TAGS, without chopsticks, cigarettes, fingers and hands at
/// the mouth: faces swayed along those for no reason.
pub const MOUTH_OBJECT_TAGS: &[&str] = &[
    "mouth_hold", "food_in_mouth", "biting", "licking", "lollipop", "candy", "candy_cane", "stick",
    "hair_tie_in_mouth", "clothes_in_mouth", "holding_lollipop", "holding_candy",
];
const HELD_SCORE: f64 = 0.45;
const HINT_SCORE: f64 = 0.12;
const CLEAR_EXPRESSION: f64 = 0.60;
const COLOUR_SHARE: f64 = 0.05;
const FIGURE_SHARE: f64 = 0.35;

/// Every tag the motion reads, once each (the tagger's output is reduced to these).
pub fn tag_names() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    let all = EXPRESSION_TAGS.iter().flat_map(|(_, t)| t.iter().copied()).chain(EXTRA_TAGS.iter().copied()).chain(HEAD_TAGS.iter().copied()).chain(MOUTH_PROP_TAGS.iter().copied()).chain(MOUTH_OBJECT_TAGS.iter().copied());
    for t in all {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// Tag probabilities for one face; missing tags read 0.
#[derive(Clone, Debug, Default)]
pub struct Scores(pub HashMap<String, f32>);

impl Scores {
    pub fn get(&self, tag: &str) -> f64 {
        self.0.get(tag).copied().unwrap_or(0.) as f64
    }
    fn max_of(&self, tags: &[&str]) -> f64 {
        tags.iter().map(|t| self.get(t)).fold(0., f64::max)
    }
}

/// The expression model: probabilities for `names`, one map per face crop.
pub trait Tagger {
    fn scores(&mut self, crops: &[Rgb], names: &[&str]) -> Result<Vec<Scores>, String>;
}

/// Tears or sweat the tagger sees on a face, whichever expression wins (a
/// flushed or wincing face often has both): "tears", "sweat", "tears+sweat"
/// or "" - the extra word of the face's "F" part.
pub fn drops(s: &Scores) -> &'static str {
    let tears = s.max_of(&["tears", "crying"]) >= 0.35;
    let sweat = s.max_of(&["sweat", "nervous_sweating"]) >= 0.4;
    match (tears, sweat) {
        (true, true) => "tears+sweat",
        (true, false) => "tears",
        (false, true) => "sweat",
        (false, false) => "",
    }
}

/// puppets.expression: the motion for one face; calm when unsure.
pub fn expression(s: &Scores) -> &'static str {
    let mut evidence: HashMap<&str, f64> = EXPRESSION_TAGS.iter().map(|(k, t)| (*k, s.max_of(t))).collect();
    if s.get("wince") >= 0.30 && s.get("tears").max(s.get("grimace")) >= 0.4 {
        evidence.insert("twitch", 1.);
    }
    if s.get("blush") >= 0.5 && s.max_of(&["looking_to_the_side", "looking_down", "averting_eyes", "covering_face"]) >= 0.4 {
        evidence.insert("shy", 1.);
    }
    for (kind, threshold) in EXPRESSION_ORDER {
        if evidence[kind] >= *threshold {
            return kind;
        }
    }
    "calm"
}

fn clear_expression(s: &Scores) -> bool {
    let kind = expression(s);
    if matches!(kind, "calm" | "flushed" | "nervous") {
        return false;
    }
    let tags = EXPRESSION_TAGS.iter().find(|(k, _)| *k == kind).map(|(_, t)| *t).unwrap_or(&[]);
    s.max_of(tags) >= CLEAR_EXPRESSION
}

/// puppets.face_crop: the face with room for sweat and symbols, panel pixels.
pub fn face_crop_box(face: Box4, width: usize, height: usize) -> (i64, i64, i64, i64) {
    let (fw, fh) = ((face[2] - face[0]) as f64, (face[3] - face[1]) as f64);
    let x0 = ((face[0] as f64 - 0.8 * fw) as i64).max(0);
    let y0 = ((face[1] as f64 - 0.6 * fh) as i64).max(0);
    let x1 = ((face[2] as f64 + 0.8 * fw) as i64).min(width as i64);
    let y1 = ((face[3] as f64 + 0.8 * fh) as i64).min(height as i64);
    (x0, y0, x1, y1)
}

/// wd-tagger's input: white square padding, 448 px bicubic, BGR 0..255, NHWC.
pub fn tagger_input(crop: &Rgb, size: usize, out: &mut Vec<f32>) {
    let sq = crop.pad_square_white().resize(size, size, Filter::Bicubic, None);
    for p in sq.px.chunks_exact(3) {
        out.extend_from_slice(&[p[2] as f32, p[1] as f32, p[0] as f32]);
    }
}

/// worker.colourful: colour artwork rather than a monochrome or tinted scan.
pub fn colourful(page: &Rgb) -> bool {
    let s = 256. / page.w.max(page.h) as f64;
    let small = if s < 1. { page.resize(((page.w as f64 * s).round() as usize).max(1), ((page.h as f64 * s).round() as usize).max(1), Filter::Box, None) } else { page.clone() };
    let mut a = Vec::new();
    let mut yb = Vec::new();
    let mut keep = Vec::new();
    for p in small.px.chunks_exact(3) {
        let (r, g, b) = (p[0] as f64, p[1] as f64, p[2] as f64);
        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
        keep.push(lum > 40. && lum < 245.);
        a.push((r - g) / (lum + 20.));
        yb.push((b - (r + g) / 2.) / (lum + 20.));
    }
    let mut ka: Vec<f64> = a.iter().zip(&keep).filter(|(_, k)| **k).map(|(v, _)| *v).collect();
    let mut kb: Vec<f64> = yb.iter().zip(&keep).filter(|(_, k)| **k).map(|(v, _)| *v).collect();
    if ka.is_empty() {
        return false;
    }
    let (ma, mb) = (crate::img::median(&mut ka), crate::img::median(&mut kb));
    let n = keep.iter().filter(|k| **k).count() as f64;
    let coloured = a.iter().zip(&yb).zip(&keep).filter(|((a, b), k)| **k && (*a - ma).hypot(*b - mb) > 0.15).count() as f64;
    coloured / n >= COLOUR_SHARE
}

/// What a seen face does, and the prop it moves along (panel pixels).
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub kind: String,
    pub prop: Option<Prop>,
    /// How a slide_bar was found (for the report).
    pub source: Option<String>,
}

impl Action {
    pub fn calm() -> Self {
        Self { kind: "calm".into(), prop: None, source: None }
    }
    pub fn of(kind: &str, prop: Option<Prop>) -> Self {
        Self { kind: kind.into(), prop, source: None }
    }
}

/// worker.face_action + with_expression. `score_ice_detail` tags a crop of
/// the bar for "popsicle"; `silhouette` is the panel's, panel-sized.
pub fn face_action(
    image: &Rgb,
    face: Box4,
    s: &Scores,
    score_ice_detail: &mut dyn FnMut(&Rgb) -> f64,
    colour: bool,
    silhouette: Option<&[f32]>,
    aggressive: bool,
    always: bool,
) -> Action {
    let a = face_action_inner(image, face, s, score_ice_detail, colour, silhouette, aggressive, always);
    if a.kind == "slide_bar" {
        let e = expression(s);
        if e != "calm" {
            return Action { kind: format!("slide_bar+{e}"), ..a };
        }
    }
    a
}

fn face_action_inner(
    image: &Rgb,
    face: Box4,
    s: &Scores,
    score_ice_detail: &mut dyn FnMut(&Rgb) -> f64,
    colour: bool,
    silhouette: Option<&[f32]>,
    aggressive: bool,
    always: bool,
) -> Action {
    let face = [face[0] as f64, face[1] as f64, face[2] as f64, face[3] as f64];
    let contact = s.max_of(&["mouth_hold", "biting", "food_in_mouth", "eating"]);
    let ice_hint = s.get("popsicle").max(s.get("holding_popsicle"));
    let head_act = s.max_of(HEAD_TAGS) >= 0.30;
    let ice_bar = head_act || s.get("popsicle_in_mouth") >= 0.25 || (ice_hint >= 0.4 && contact >= 0.25);
    let eating_bar = s.get("food_in_mouth") >= 0.55 && s.get("eating") >= 0.30;
    let chocolate = s.get("chocolate_bar") >= 0.4 && contact >= 0.25;
    let thin = s.max_of(&["drinking_straw_in_mouth", "pocky_in_mouth", "stalk_in_mouth"]) >= 0.25
        || (s.get("drinking_straw") >= 0.4 && s.get("mouth_hold").max(s.get("drinking")) >= 0.25)
        || (s.get("pocky") >= 0.4 && contact >= 0.25);
    let wide = ice_bar || chocolate || (eating_bar && !thin);
    let mut stick = None;
    if wide || thin {
        let prop = props::mouth_stick(image, face, wide, ice_bar, true);
        stick = prop;
        if let Some(p) = prop {
            if head_act {
                return Action::of("ice_bar", Some(p));
            }
            let fw = face[2] - face[0];
            if 2. * p[4] + 0.5 >= 0.20 * fw {
                if ice_bar || (eating_bar && ice_hint >= 0.18 && !(thin || chocolate)) {
                    return Action::of("ice_bar", Some(p));
                }
                if eating_bar && !(thin || chocolate) {
                    let crop = props::ice_detail_crop(image, p, fw);
                    if score_ice_detail(&crop) >= 0.20 {
                        return Action::of("ice_bar", Some(p));
                    }
                }
            }
            if ice_bar || thin || chocolate {
                return Action::of("sip", Some(p));
            }
        }
    }
    if !(thin || chocolate || s.get("chopsticks") >= 0.35) {
        let held = s.max_of(MOUTH_OBJECT_TAGS).max(if head_act { HELD_SCORE } else { 0. });
        let hint = held >= HINT_SCORE;
        if !hint && !always && clear_expression(s) {
            return Action::of(expression(s), None);
        }
        let drawn = |found: Option<Prop>| -> Option<Prop> {
            match (found, silhouette) {
                (Some(p), Some(sil)) if !aggressive || !hint => {
                    if props::figure_share(sil, image.w, image.h, p) >= FIGURE_SHARE {
                        Some(p)
                    } else {
                        None
                    }
                }
                (f, _) => f,
            }
        };
        let blocks = !aggressive || !hint; // no sign of anything held: be sure of the shape
        let mut source = "clipped_bar".to_string();
        let mut prop = props::clipped_bar(image, face);
        if prop.is_none() && hint {
            let (p, how) = props::mouth_mass_detail(image, face, 160., props::ALL_READINGS, false, blocks, false);
            prop = drawn(p);
            source = format!("mouth_mass/{}", how.unwrap_or("None"));
        } else if prop.is_none() {
            let (candidate, how) = props::mouth_mass_detail(image, face, 160., &["tone", "mosaic"], false, blocks, true);
            prop = drawn(candidate);
            let mut how = how;
            if candidate.is_some() && how == Some("tone") && prop.is_none() {
                let (p, h2) = props::mouth_mass_detail(image, face, 160., &["mosaic"], false, blocks, false);
                prop = drawn(p);
                how = h2;
            }
            source = format!("mouth_mass/{}", how.unwrap_or("None"));
        }
        if prop.is_none() && hint {
            source = "mouth_object".into();
            prop = drawn(props::mouth_object(image, face, 96.));
        }
        if prop.is_none() && held >= HELD_SCORE {
            source = "stick".into();
            prop = stick;
            if prop.is_none() {
                source = "stick without lips".into();
                prop = props::mouth_stick(image, face, true, false, false);
            }
            if prop.is_none() {
                source = "edge direction".into();
                prop = props::mouth_direction(image, face, 96., 0.20);
            }
        }
        if let Some(p) = prop {
            return Action { kind: if head_act { "ice_bar".into() } else { "slide_bar".into() }, prop: Some(p), source: Some(format!("{source}, mouth tag {held:.2}{}", if colour { ", colour page" } else { "" })) };
        }
    }
    Action::of(expression(s), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scores(v: &[(&str, f32)]) -> Scores {
        Scores(v.iter().map(|(k, s)| (k.to_string(), *s)).collect())
    }

    #[test]
    fn expression_order() {
        assert_eq!(drops(&scores(&[("blush", 0.7), ("heavy_breathing", 0.6), ("tears", 0.5)])), "tears");
        assert_eq!(drops(&scores(&[("crying", 0.4), ("sweat", 0.45)])), "tears+sweat");
        assert_eq!(drops(&scores(&[("sweatdrop", 0.9), ("tears", 0.2)])), "");
        assert_eq!(expression(&scores(&[])), "calm");
        assert_eq!(expression(&scores(&[("smile", 0.5), ("sweat", 0.45)])), "nervous");
        assert_eq!(expression(&scores(&[("smile", 0.5)])), "happy");
        assert_eq!(expression(&scores(&[("blush", 0.6), ("looking_down", 0.5)])), "shy");
        assert_eq!(expression(&scores(&[("wince", 0.4), ("tears", 0.5)])), "twitch");
        assert!(tag_names().len() > 60);
        assert!(HEAD_TAGS.iter().all(|t| tag_names().contains(t)));
    }
}
