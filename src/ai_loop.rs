//! Experimental "AI loop" (the Motion tab's "AIループ（実験的）"): every moving
//! part of a page's motion is drawn off screen, finished by the AI loop pack's
//! ComiColorMate-AiLoop.exe and played back over the live motion. Each model
//! has its own cache variants and denoising checkpoints.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crate::layout::Area;
use crate::settings::AiMake;

#[path = "../ai-loop/src/model.rs"]
mod model;
pub use model::Model;

/// Where ComfyUI is (crate::comfy), for the parts chosen to be made there.
static COMFY: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

pub fn set_comfy(address: String) {
    *COMFY.write().unwrap_or_else(|e| e.into_inner()) = address;
}

pub fn comfy() -> String {
    COMFY.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// ComfyUI runs on this PC's GPU (the user says: an SSH tunnel is a 127.0.0.1
/// address too, so the address does not tell).
static COMFY_SHARES_GPU: AtomicBool = AtomicBool::new(false);

pub fn set_comfy_shares_gpu(on: bool) {
    COMFY_SHARES_GPU.store(on, Ordering::Relaxed);
}

impl Model {
    /// The reader uses AniSora; Wan remains available in the standalone worker for tests.
    pub fn installed(data: &Path) -> Option<Self> {
        data.join(Self::AniSora.directory()).join("manifest.txt").is_file().then_some(Self::AniSora)
    }

    /// Allow about 1 GB for the desktop. The worker also checks actual free VRAM.
    pub fn available(data: &Path, card_gb: &mut Option<f64>, make: AiMake) -> Result<Self, &'static str> {
        use crate::i18n::tr;
        // ComfyUI holds its own models on its own GPU: no pack or VRAM needed here.
        if make.comfy() {
            return Ok(Self::AniSora);
        }
        let model = Self::installed(data).ok_or_else(|| tr("「このPC」で作るには、AI生成補完パックが必要です。"))?;
        let card = *card_gb.get_or_insert_with(crate::gpu::largest_vram_gb);
        model.fits(card, || crate::fast_pack::ready(data)).map_err(tr)?;
        Ok(model)
    }

    /// Whether no card of this PC (the largest has `card_gb`) can run it, the fast files or not.
    pub fn too_large_for(self, card_gb: f64) -> bool {
        self.fits(card_gb, || true).is_err()
    }

    /// Whether a card of this size can run it; `fast`: the fast files are in place.
    fn fits(self, card_gb: f64, fast: impl FnOnce() -> bool) -> Result<(), &'static str> {
        if self.small_card(card_gb) {
            return if fast() { Ok(()) } else { Err("VRAM 12GBのGPUでは高速版が必要です。設定の「導入」タブの「高速版にする」を押してください。") };
        }
        if card_gb < self.free_gb() + 1. {
            return Err(match self {
                Self::AniSora => "このPCのGPUは専用VRAMが足りません（「このPC」で作るには12GB以上が必要です）。",
                Self::Wan13B => "このPCのGPUは専用VRAMが足りません（Wan 1.3Bには約8GB以上が必要です）。",
            });
        }
        Ok(())
    }

    pub fn supports_fast17(self, data: &Path) -> bool {
        let pack = data.join(self.directory());
        self == Self::Wan13B && ["pre17.onnx", "stack_1980.onnx", "stack_1805.onnx", "stack_980.onnx"]
            .iter().all(|file| pack.join(file).is_file())
    }

    /// The name parts are saved under: those made in ComfyUI, and at its higher
    /// quality, are kept apart from this PC's.
    pub fn variant(self, make: AiMake, fast17: bool) -> &'static str {
        let faces = match make {
            AiMake::ComfyFaces => return COMFY_FACE,
            AiMake::ComfyBody => return COMFY_BODY,
            AiMake::ComfyHq => return COMFY_HQ,
            AiMake::ComfyAct => return COMFY_ACT,
            AiMake::LocalFaces => true,
            AiMake::LocalBody => false,
        };
        if self == Self::Wan13B && fast17 {
            return if faces { "ai-loop-wan13b-face-17f-1" } else { "ai-loop-wan13b-17f-1" };
        }
        match (self, faces) {
            (Self::AniSora, false) => "ai-loop-anisora-2",
            (Self::AniSora, true) => "ai-loop-anisora-face-2",
            (Self::Wan13B, false) => "ai-loop-wan13b-1",
            (Self::Wan13B, true) => "ai-loop-wan13b-face-1",
        }
    }

    pub fn gpu_duty(self, gentle: bool) -> f32 {
        if gentle { 0.5 } else if self == Self::Wan13B { 1. } else { 0.75 }
    }

    /// Approximate seconds per part, excluding session creation.
    pub fn part_seconds(self, faces: bool, gentle: bool, fast17: bool) -> f32 {
        let seconds = match (self, faces) {
            (Self::AniSora, false) => 75.,
            (Self::AniSora, true) => 50.,
            (Self::Wan13B, false) if fast17 => 10.,
            (Self::Wan13B, true) if fast17 => 6.,
            (Self::Wan13B, false) => 14.,
            (Self::Wan13B, true) => 9.,
        };
        seconds * if gentle && self == Self::Wan13B { 1.9 } else if gentle { 1.15 } else { 1. }
    }
}

/// Draft length and frame spacing: 80 ms frames as the GIFs the tool was
/// measured with, and only as many as its 41-frame 12 fps clip reads (3.42 s).
pub const FRAMES: usize = 44;
pub const FRAME_MS: u32 = 80;
/// The tool's clip: 12 fps, its last 4 frames cross-faded into the start of
/// the loop (ai-loop/src/main.rs).
const TOOL_FPS: usize = 12;
const TOOL_XFADE: usize = 4;
/// The tool's clip frames, and its loop: the clip less the cross-faded frames.
const TOOL_CLIP: usize = 41;
const LOOP_MS: f64 = (TOOL_CLIP - TOOL_XFADE) as f64 * 1000. / TOOL_FPS as f64;
/// Moving parts given to the tool at a time. All parts of a page are made; more at once
/// was never measured, and the first ones would come out later.
const BATCH: usize = 4;
/// How many parts of a screen are made when only the largest are wanted.
pub const FEW: usize = 4;
/// Drawn blinks in the drafts: off, the eye finding mistook brows, hair and
/// shut eyes for eyes (NOTES step12); blinking is left to the AI.
pub const BLINK: bool = true;
/// Leave room for slower cards and the quieter GPU setting.
const PART_TIMEOUT: Duration = Duration::from_secs(400);
/// run_tool's error when the tool stopped because the app wanted the GPU:
/// the same part is made again from its checkpoint once the GPU is free.
const YIELDED: &str = "GPUを譲って中断";
const MAGIC: &[u8; 8] = b"CCMAL001";

/// The tool's frame shapes (width, height): square, portrait, landscape.
const SQUARE: (usize, usize) = (384, 384);
const PORTRAIT: (usize, usize) = (320, 448);
const LANDSCAPE: (usize, usize) = (448, 320);

/// The shape the tool picks for this aspect (the same thresholds as the tool).
pub fn shape_for(w: usize, h: usize) -> (usize, usize) {
    let aspect = w as f32 / h.max(1) as f32;
    if aspect < 0.85 {
        PORTRAIT
    } else if aspect > 1.18 {
        LANDSCAPE
    } else {
        SQUARE
    }
}

/// Grows a moving box (x, y, w, h) inside a patch of `pw` x `ph` by a margin
/// and to the aspect of its AI shape, so the tool's own crop keeps all of it.
/// The smaller the box's share of the patch, the wider the margin (12% of its
/// longer side for the whole patch, up to 40% for a small box), so the seam
/// to the warped page falls further out where less moves.
pub fn fit_rect(b: (usize, usize, usize, usize), pw: usize, ph: usize) -> Option<(usize, usize, usize, usize)> {
    let (bx, by, bw, bh) = b;
    if bw < 16 || bh < 16 || pw < 32 || ph < 32 {
        return None;
    }
    let share = (bw * bh * 100 / (pw * ph).max(1)).min(100);
    let pad = bw.max(bh) * (12 + 28 * (100 - share) / 100) / 100;
    let (w0, h0) = (bw + 2 * pad, bh + 2 * pad);
    let (sw, sh) = shape_for(w0, h0);
    let (mut w, mut h) = if w0 * sh >= h0 * sw { (w0, (w0 * sh).div_ceil(sw)) } else { ((h0 * sw).div_ceil(sh), h0) };
    if w > pw {
        h = h * pw / w;
        w = pw;
    }
    if h > ph {
        w = w * ph / h;
        h = ph;
    }
    if w < 32 || h < 32 {
        return None;
    }
    let (cx, cy) = (bx + bw / 2, by + bh / 2);
    Some((cx.saturating_sub(w / 2).min(pw - w), cy.saturating_sub(h / 2).min(ph - h), w, h))
}

/// A square around a face (x, y, w, h) inside a patch of `pw` x `ph` for the
/// faces-only AI: 2.75 times the face's longer side (user, 2026-12-19; was 1.6),
/// so the head the AI moves stays inside and the seam's feather (an eighth of the
/// side) falls on the hair and shoulders; None for tiny faces.
pub fn face_rect(f: (usize, usize, usize, usize), pw: usize, ph: usize) -> Option<(usize, usize, usize, usize)> {
    let (fx, fy, fw, fh) = f;
    let side = (fw.max(fh) * 11 / 4).min(pw).min(ph);
    if fw < 12 || fh < 12 || side < 48 {
        return None;
    }
    let (cx, cy) = (fx + fw / 2, fy + fh / 2);
    Some((cx.saturating_sub(side / 2).min(pw - side), cy.saturating_sub(side / 2).min(ph - side), side, side))
}

/// Face squares overlapping by a quarter of the smaller one or more become one
/// square around both: the AI does not make the shared area twice (the two
/// results would fight over it there), and the page has fewer parts.
pub fn merge_faces(mut rects: Vec<(usize, usize, usize, usize)>, pw: usize, ph: usize) -> Vec<(usize, usize, usize, usize)> {
    loop {
        let mut hit = None;
        'find: for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let (a, b) = (rects[i], rects[j]);
                let iw = (a.0 + a.2).min(b.0 + b.2).saturating_sub(a.0.max(b.0));
                let ih = (a.1 + a.3).min(b.1 + b.3).saturating_sub(a.1.max(b.1));
                if iw * ih > 0 && iw * ih * 4 >= (a.2 * a.3).min(b.2 * b.3) {
                    hit = Some((i, j));
                    break 'find;
                }
            }
        }
        let Some((i, j)) = hit else { return rects };
        let b = rects.remove(j);
        let a = rects[i];
        let (x0, y0, x1, y1) = (a.0.min(b.0), a.1.min(b.1), (a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
        let side = (x1 - x0).max(y1 - y0).min(pw).min(ph);
        let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
        rects[i] = (cx.saturating_sub(side / 2).min(pw - side), cy.saturating_sub(side / 2).min(ph - side), side, side);
    }
}

/// One moving part drawn off screen, RGB.
pub struct Draft {
    /// Index of the cue in the playlist, and its patch, to find it again.
    pub cue: usize,
    pub area: Area,
    /// Patch-local (x, y, w, h).
    pub rect: (usize, usize, usize, usize),
    pub clean: Vec<u8>,
    pub frames: Vec<Vec<u8>>,
    /// Eyes found in the patch's faces (they blink in the draft).
    pub eyes: usize,
    /// Mouths found there (they open a little in the draft).
    pub mouths: usize,
    /// Those eyes' boxes (patch-local x, y, w, h): tears start under them.
    pub eye_rects: Vec<(usize, usize, usize, usize)>,
    /// A whole CG as one part: `finish` puts its lines back more readily.
    pub whole: bool,
    /// The part shows a face (`shows_face`); ComfyUI gets other words for one without.
    pub face: bool,
    /// Where the AI may draw eyes and mouths (`stray::lively`, patch-local); found
    /// anywhere else in an AI frame they give way to the draft.
    pub lively: Vec<[f64; 4]>,
    /// How many faces the part shows (`faces_shown`), for the words of scene_words.
    pub faces: usize,
    /// Motion cues in this part for ComfyAct, in the bridge's vocabulary.
    pub motions: Vec<String>,
}

/// Where a part is on the screen: its cue, and its rect in the cue's patch.
pub type PartAt = (usize, (usize, usize, usize, usize));

/// A preview made again otherwise than the settings say.
#[derive(Default)]
pub struct Again {
    /// Another motion than the settings' own.
    pub noise: Option<u64>,
    /// The texts typed for some of its parts (ComfyAct), with how each is to move before it
    /// (`scene_words::Play::mark`), or that alone; the others get their automatic ones.
    pub texts: Vec<(PartAt, Arc<str>)>,
}

/// The text typed for a part: the one at its place, or, drafted a little differently now,
/// where most of it is.
fn typed_for(texts: &[(PartAt, Arc<str>)], cue: usize, rect: (usize, usize, usize, usize)) -> Option<&str> {
    let sides = |r: (usize, usize, usize, usize)| [r.0 as f64, r.1 as f64, r.2 as f64, r.3 as f64];
    texts.iter().filter(|((c, _), _)| *c == cue)
        .map(|((_, r), text)| (overlap(&sides(*r), &sides(rect)), text))
        .filter(|(shared, _)| *shared > 0.5)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, text)| &**text)
}

/// How sure the detector must be of a face (0-100) for ComfyUI to be told of it.
/// Whole faces score 57 to 82; an eye alone, part of a cheek or the back of a
/// head 47 and less, and every body without one has a guessed box of 0.
const SURE_FACE: u8 = 50;

/// The boxes (with their scores) that are faces: those the detector is sure of, and
/// those the finder saw a pair of eyes in. A mouth alone it finds on bellies too.
pub fn sure_faces(boxes: impl Iterator<Item = ((usize, usize, usize, usize), u8)>, eyes: &[Eye]) -> Vec<(usize, usize, usize, usize)> {
    boxes.filter(|(b, score)| *score >= SURE_FACE || eyes.iter().any(|e| in_box(*b, (e.x, e.y, e.w, e.h)))).map(|(b, _)| b).collect()
}

/// The mouths found in one of these faces.
pub fn mouths_in(faces: &[(usize, usize, usize, usize)], mouths: Vec<Mouth>) -> Vec<Mouth> {
    mouths.into_iter().filter(|m| faces.iter().any(|b| in_box(*b, (m.x, m.y, m.w, m.h)))).collect()
}

/// Whether the middle of `part` lies in the face box, grown a tenth as in `belongs`.
fn in_box(b: (usize, usize, usize, usize), part: (usize, usize, usize, usize)) -> bool {
    let within = |p: usize, n: usize, at: usize, len: usize| {
        let (middle, at, len) = (p as f32 + n as f32 / 2., at as f32, len as f32);
        middle >= at - 0.1 * len && middle <= at + 1.1 * len
    };
    within(part.0, part.2, b.0, b.2) && within(part.1, part.3, b.1, b.3)
}

/// How small a part ComfyUI is not asked for, as a share of the picture's height
/// (the side of a square as large): on a page of 19 parts the 8 under it took as
/// long as the others, and hardly showed what was made. They keep the app's motion.
const TINY: f64 = 0.09;

/// `width`, `height`: the picture's. A strip much taller than wide counts as a page.
pub fn tiny(part: (usize, usize), width: u32, height: u32) -> bool {
    let page = f64::from(height).min(f64::from(width) * 1.5);
    ((part.0 * part.1) as f64).sqrt() < TINY * page
}

/// What `shows_face` looks at: every face there is (`sure_faces`) by its box, an
/// eye or a mouth. Any one will do: with open eyes asked for, most drawn faces got
/// no blink or mouth movement (the finder misses them).
pub fn face_word_boxes<'a>(faces: impl Iterator<Item = (usize, usize, usize, usize)> + 'a, eyes: &'a [Eye], mouths: &'a [Mouth]) -> impl Iterator<Item = (usize, usize, usize, usize)> + 'a {
    faces.chain(eyes.iter().map(|e| (e.x, e.y, e.w, e.h))).chain(mouths.iter().map(|m| (m.x, m.y, m.w, m.h)))
}

/// Whether a part gets the words with a face: at least half of one of these
/// boxes lies in it. Boxes and part are (x, y, w, h) in the same coordinates.
pub fn shows_face(part: [f64; 4], boxes: &[[f64; 4]]) -> bool {
    boxes.iter().any(|b| {
        let w = (part[0] + part[2]).min(b[0] + b[2]) - part[0].max(b[0]);
        let h = (part[1] + part[3]).min(b[1] + b[3]) - part[1].max(b[1]);
        w > 0. && h > 0. && w * h >= 0.5 * b[2] * b[3]
    })
}

/// How many of the faces in these boxes the part shows: a face's own eyes and mouth
/// (in its box, or close by) are not another one.
pub fn faces_shown(part: [f64; 4], boxes: &[[f64; 4]]) -> usize {
    let mut shown: Vec<[f64; 4]> = boxes.iter().copied().filter(|b| shows_face(part, &[*b])).collect();
    shown.sort_by(|a, b| (b[2] * b[3]).total_cmp(&(a[2] * a[3])));
    let mut faces: Vec<[f64; 4]> = Vec::new();
    for b in shown {
        let (x, y) = (b[0] + b[2] / 2., b[1] + b[3] / 2.);
        if !faces.iter().any(|f| (x - f[0] - f[2] / 2.).abs() <= f[2] * 0.6 && (y - f[1] - f[3] / 2.).abs() <= f[3] * 0.6) {
            faces.push(b);
        }
    }
    faces.len()
}

/// The variant of a draft's own part. ComfyUI is sent words without a face for a
/// part with none, so those are filed apart: ones made before (with eyes or a
/// mouth grown on them) are made again. Every other part keeps its variant.
fn part_variant(variant: &str, face: bool) -> std::borrow::Cow<'_, str> {
    if !face {
        if let Some(without) = faceless(variant) {
            return without.into();
        }
    }
    variant.into()
}

/// The variant of the parts without a face beside this one, if it has one.
fn faceless(variant: &str) -> Option<String> {
    BODY_VARIANTS.iter().find_map(|(body, noface)| variant.strip_prefix(body).map(|rest| format!("{noface}{rest}")))
}

/// ComfyUI's body parts with a face, and those without one; the higher
/// quality's apart from both. The usual ones are made as those first saved under
/// 1 (29 frames; 2 to 5 had more, which played them too fast), so those are used
/// again. The higher quality's earlier ones all had more.
const COMFY_BODY: &str = "ai-loop-comfy-1";
const COMFY_NOFACE: &str = "ai-loop-comfy-noface-1";
const COMFY_HQ: &str = "ai-loop-comfy-hq-6";
const COMFY_HQ_NOFACE: &str = "ai-loop-comfy-hq-noface-6";
/// Another number when the words of scene_words change what is made (11 and 12 were
/// builds of their own).
const COMFY_ACT: &str = "ai-loop-comfy-act-27";
const COMFY_ACT_NOFACE: &str = "ai-loop-comfy-act-noface-27";
/// Parts whose motion the app measured are made as before 19; 21 acts
/// some of them out, and they cannot be told from the rest here, so
/// their clips are made again too.
const COMFY_ACT_LED: &str = "ai-loop-comfy-act-27";
const COMFY_FACE: &str = "ai-loop-comfy-face-1";
const COMFY_FACE_NOFACE: &str = "ai-loop-comfy-face-noface-1";
/// Keep earlier names for unchanged prompts and parts chosen for a page.
const BODY_VARIANTS: [(&str, &str); 38] = [
    (COMFY_BODY, COMFY_NOFACE), (COMFY_HQ, COMFY_HQ_NOFACE), (COMFY_FACE, COMFY_FACE_NOFACE), (COMFY_ACT, COMFY_ACT_NOFACE),
    (COMFY_ACT_LED, "ai-loop-comfy-act-noface-27"),
    ("ai-loop-comfy-act-26", "ai-loop-comfy-act-noface-26"),
    ("ai-loop-comfy-act-25", "ai-loop-comfy-act-noface-25"),
    ("ai-loop-comfy-act-24", "ai-loop-comfy-act-noface-24"),
    ("ai-loop-comfy-act-23", "ai-loop-comfy-act-noface-23"),
    ("ai-loop-comfy-act-22", "ai-loop-comfy-act-noface-22"),
    ("ai-loop-comfy-act-21", "ai-loop-comfy-act-noface-21"),
    ("ai-loop-comfy-act-20", "ai-loop-comfy-act-noface-20"),
    ("ai-loop-comfy-act-18", "ai-loop-comfy-act-noface-18"),
    // Where nobody did anything it was a short calm loop.
    ("ai-loop-comfy-act-19", "ai-loop-comfy-act-noface-19"),
    ("ai-loop-comfy-act-17", "ai-loop-comfy-act-noface-17"),
    ("ai-loop-comfy-act-16", "ai-loop-comfy-act-noface-16"),
    ("ai-loop-comfy-act-15", "ai-loop-comfy-act-noface-15"),
    ("ai-loop-comfy-act-14", "ai-loop-comfy-act-noface-14"),
    ("ai-loop-comfy-act-13", "ai-loop-comfy-act-noface-13"),
    ("ai-loop-comfy-act-10", "ai-loop-comfy-act-noface-10"),
    ("ai-loop-comfy-act-9", "ai-loop-comfy-act-noface-9"),
    ("ai-loop-comfy-act-8", "ai-loop-comfy-act-noface-8"),
    ("ai-loop-comfy-act-7", "ai-loop-comfy-act-noface-7"),
    ("ai-loop-comfy-act-6", "ai-loop-comfy-act-noface-6"),
    ("ai-loop-comfy-act-5", "ai-loop-comfy-act-noface-5"),
    ("ai-loop-comfy-act-4", "ai-loop-comfy-act-noface-4"),
    ("ai-loop-comfy-act-3", "ai-loop-comfy-act-noface-3"),
    ("ai-loop-comfy-act-2", "ai-loop-comfy-act-noface-2"),
    ("ai-loop-comfy-act-1", "ai-loop-comfy-act-noface-1"),
    ("ai-loop-comfy-5", "ai-loop-comfy-noface-3"), ("ai-loop-comfy-hq-5", "ai-loop-comfy-hq-noface-3"), ("ai-loop-comfy-face-5", "ai-loop-comfy-face-noface-3"),
    ("ai-loop-comfy-4", "ai-loop-comfy-noface-3"), ("ai-loop-comfy-hq-4", "ai-loop-comfy-hq-noface-3"), ("ai-loop-comfy-face-4", "ai-loop-comfy-face-noface-3"),
    ("ai-loop-comfy-3", "ai-loop-comfy-noface-3"), ("ai-loop-comfy-hq-3", "ai-loop-comfy-hq-noface-3"), ("ai-loop-comfy-face-3", "ai-loop-comfy-face-noface-3"),
];
/// The higher quality's time for one part, above the bridge's own limit
/// (comfy::HQ_PART_LIMIT).
const HQ_PART_TIMEOUT: Duration = Duration::from_secs(930);

/// Keep custom prompt suffixes. Explicit page selections stay as saved.
fn act_suffix(variant: &str) -> Option<&str> {
    let rest = variant.strip_prefix(COMFY_ACT)?;
    if rest.starts_with("-page-") || !(rest.is_empty() || rest.starts_with('-')) {
        return None;
    }
    Some(rest)
}

fn draft_variant<'a>(variant: &'a str, d: &Draft) -> std::borrow::Cow<'a, str> {
    if let Some(rest) = act_suffix(variant) {
        // Hips and slides are asked for as before (scene_words::Play::Led): keep their clips.
        if d.motions.iter().any(|m| m != "close_up") {
            return part_variant(&format!("{COMFY_ACT_LED}{rest}"), d.face).into_owned().into();
        }
    }
    part_variant(variant, d.face)
}

/// Where the parts filed on a page under a variant sit, those without a face
/// (`part_variant`) included.
fn filed_rects(c: &crate::ai_cache::Cache, page: &str, variant: &str) -> Vec<[f64; 4]> {
    let mut parts = c.page_parts(page, variant);
    if let Some(without) = faceless(variant) {
        parts.extend(c.page_parts(page, &without));
    }
    // Before the draft is built we only know its position. The actual
    // frame lookup below is always restricted to the draft's own variant.
    if let Some(rest) = act_suffix(variant) {
        let prior = format!("{COMFY_ACT_LED}{rest}");
        parts.extend(c.page_parts(page, &prior));
        if let Some(without) = faceless(&prior) {
            parts.extend(c.page_parts(page, &without));
        }
    }
    parts.into_iter().map(|(r, _)| r).collect()
}

/// An eye in a face box: an ellipse (centre, half length along the eye,
/// half height across it) turned `tilt` radians with the face, its upright
/// bounds (patch-local box), and the colours to close it (BGRA).
#[derive(Clone, Copy, Debug)]
pub struct Eye {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    tilt: f32,
    skin: [u8; 4],
    lash: [u8; 4],
    /// Darkest luma that still counts as skin, to pick the lid from.
    skin_min: u32,
    /// The face's light skin (BGRA).
    face_skin: [u8; 4],
}

impl Eye {
    /// An eye turned `tilt` about (cx, cy), its bounds clipped to the patch.
    fn turned(cx: f32, cy: f32, rx: f32, ry: f32, tilt: f32, pw: usize, ph: usize, skin: [u8; 4], lash: [u8; 4]) -> Self {
        let (s, c) = tilt.sin_cos();
        // The feather reaches 1.1 radii out.
        let (ex, ey) = (1.1 * (rx * c).hypot(ry * s) + 1., 1.1 * (rx * s).hypot(ry * c) + 1.);
        let (x0, y0) = ((cx - ex).max(0.) as usize, (cy - ey).max(0.) as usize);
        let (x1, y1) = (((cx + ex).ceil().max(0.) as usize).min(pw), ((cy + ey).ceil().max(0.) as usize).min(ph));
        Eye { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0), cx, cy, rx, ry, tilt, skin, lash, skin_min: 0, face_skin: skin }
    }
}

/// How far the eyes are shut in draft frame `k`: one blink per loop (close
/// 160 ms, shut 160 ms, open 240 ms), clear of the loop seam at the end.
/// The cue time draft frame `k` shows: the tool's loop holds exactly one
/// loop `period` of the cue, so the AI loop stays in step with the warp.
pub fn draft_time(k: usize, period: Duration) -> Duration {
    period.mul_f64(f64::from(FRAME_MS) * k as f64 / LOOP_MS)
}

pub fn blink_amount(k: usize) -> f32 {
    match k {
        18 => 0.5,
        19 | 20 => 1.,
        21 => 0.6,
        22 => 0.25,
        _ => 0.,
    }
}

/// The face-part finder (animeface-2009 port, MIT) beside the bundled
/// motion models; None without it (no blink or mouth then).
/// Loaded once and kept (every page's drafts use it).
pub fn face_parts(data: &Path) -> Option<Arc<crate::animeface::AnimeFace>> {
    static LOADED: std::sync::Mutex<Option<(PathBuf, Arc<crate::animeface::AnimeFace>)>> = std::sync::Mutex::new(None);
    let path = crate::lite::models_dir(data).join(crate::animeface::FILE);
    let mut loaded = LOADED.lock().unwrap();
    if let Some((p, m)) = loaded.as_ref().filter(|(p, _)| *p == path) {
        let _ = p;
        return Some(Arc::clone(m));
    }
    let model = Arc::new(crate::animeface::AnimeFace::load(&path).ok()?);
    *loaded = Some((path, Arc::clone(&model)));
    Some(model)
}

/// A mouth (patch-local box) that opens a little in the draft.
#[derive(Clone, Copy, Debug)]
pub struct Mouth {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// What the blink made of one face box: the box and why (not) and the numbers.
pub type BlinkNote = ((usize, usize, usize, usize), String);

/// The eyes and mouths of the scene's face boxes (patch-local x, y, w, h)
/// in a BGRA patch (`pw` wide): the finder's faces that belong to a box.
pub fn face_parts_in(model: &crate::animeface::AnimeFace, bgra: &[u8], pw: usize, ph: usize, boxes: &[(usize, usize, usize, usize)]) -> (Vec<Eye>, Vec<Mouth>, Vec<BlinkNote>) {
    let mut notes = Vec::new();
    let boxes: Vec<_> = boxes
        .iter()
        .copied()
        .filter(|&b| {
            let ok = b.2 >= 24 && b.3 >= 24 && b.0 + b.2 <= pw && b.1 + b.3 <= ph;
            if !ok {
                notes.push((b, "-> no: face box too small or off the patch".to_string()));
            }
            ok
        })
        .collect();
    if boxes.is_empty() {
        return (Vec::new(), Vec::new(), notes);
    }
    let faces = model.detect(bgra, pw, ph);
    let (mut eyes, mut mouths) = (Vec::new(), Vec::new());
    for b in boxes {
        let Some(f) = faces.iter().filter(|f| belongs(f, b)).max_by(|a, c| a.likelihood.total_cmp(&c.likelihood)) else {
            notes.push((b, format!("-> no: the finder found no face here ({} faces on the patch)", faces.len())));
            continue;
        };
        let r = |r: crate::animeface::Rect| (r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32);
        let mut note = format!("finder {:.2}; ", f.likelihood);
        eyes.extend(eyes_in(bgra, pw, ph, b, &[r(f.eyes[0]), r(f.eyes[1])], &mut note));
        notes.push((b, note));
        let m = f.mouth;
        if m.x >= 0 && m.y >= 0 && m.w >= 4 && m.h >= 3 && (m.x + m.w) as usize <= pw && (m.y + m.h) as usize <= ph {
            mouths.push(Mouth { x: m.x as usize, y: m.y as usize, w: m.w as usize, h: m.h as usize });
        }
    }
    (eyes, mouths, notes)
}

/// Keeps a record of the blink calls on a patch, to tune them on real pages:
/// per face box a PNG (as drawn | eyes shut) and a line in blink.log, in
/// %TEMP%\comicolormate-ai-loop\blink\<pid>. At most 400 pictures a run.
/// Only with CCM_BLINK_DEBUG set: the pictures are pieces of the reader's pages,
/// and writing them took most of the drafting time (307 MB in %TEMP% by 2026-12-18).
pub fn record_blinks(clean: &[u8], pw: usize, ph: usize, eyes: &[Eye], notes: &[BlinkNote], cue: usize) {
    use std::io::Write;
    use std::sync::atomic::AtomicUsize;
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    if notes.is_empty() || std::env::var_os("CCM_BLINK_DEBUG").is_none() {
        return;
    }
    let dir = std::env::temp_dir().join("comicolormate-ai-loop").join("blink").join(std::process::id().to_string());
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let shut = close_eyes(clean, pw, eyes, 1.);
    let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("blink.log")) else { return };
    for (b, note) in notes {
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        if n >= 400 {
            return;
        }
        let name = format!("{n:03}-cue{cue}.png");
        let _ = writeln!(log, "{name} box {:?}: {note}", b);
        // The box grown a fifth, both versions side by side, RGB.
        let (gx, gy) = (b.2 / 5, b.3 / 5);
        let (x0, y0) = (b.0.saturating_sub(gx), b.1.saturating_sub(gy));
        let (x1, y1) = ((b.0 + b.2 + gx).min(pw), (b.1 + b.3 + gy).min(ph));
        let (w, h) = (x1 - x0, y1 - y0);
        let mut img = Vec::with_capacity(w * 2 * h * 3);
        for y in y0..y1 {
            for src in [clean, &shut[..]] {
                for p in src[(y * pw + x0) * 4..(y * pw + x1) * 4].chunks_exact(4) {
                    img.extend_from_slice(&[p[2], p[1], p[0]]);
                }
            }
        }
        if let Some(png) = image::RgbImage::from_raw((w * 2) as u32, h as u32, img) {
            let _ = png.save(dir.join(name));
        }
    }
}

/// A found face belongs to an app face box when its eyes and mouth lie in
/// the box (grown a tenth), the eyes side by side (about level, apart),
/// eye-sized, above the mouth. The finder also takes a chest or the like
/// for a face; the app's box rules that out.
fn belongs(f: &crate::animeface::Face, b: (usize, usize, usize, usize)) -> bool {
    let (bw, bh) = (b.2 as f32, b.3 as f32);
    let (bx, by) = (b.0 as f32 - 0.1 * bw, b.1 as f32 - 0.1 * bh);
    let centre = |r: crate::animeface::Rect| (r.x as f32 + r.w as f32 / 2., r.y as f32 + r.h as f32 / 2.);
    let inside = |(x, y): (f32, f32)| x >= bx && x <= bx + 1.2 * bw && y >= by && y <= by + 1.2 * bh;
    let (a, c, m) = (centre(f.eyes[0]), centre(f.eyes[1]), centre(f.mouth));
    let d = f.face.w as f32;
    inside(a)
        && inside(c)
        && inside(m)
        && a.0 < c.0
        && (a.1 - c.1).abs() <= 0.15 * d
        && c.0 - a.0 >= 0.2 * d
        && m.1 > a.1.max(c.1)
        && f.eyes.iter().all(|e| e.w as f32 >= 0.08 * d && e.w as f32 <= 0.5 * d && e.h > 0)
}
/// Eyes (with the colours to shut them) at the finder's two eye boxes
/// (x0, y0, x1, y1, picture-left first) of a face. Each ellipse is the box's
/// size, turned with the line through both boxes (the face's tilt) and moved
/// a little towards the box's dark pixels (the boxes sit loose on a turned
/// head). Shape-following (the largest dark blob) took in fringe and brows
/// (NOTES step28). None when the eyes are already drawn shut (all their dark
/// pixels in one flat band) or when one of them shows no drawing: both or
/// none, as one eye shut alone reads as a wink.
fn eyes_in(bgra: &[u8], pw: usize, ph: usize, face: (usize, usize, usize, usize), boxes: &[(f32, f32, f32, f32); 2], note: &mut String) -> Vec<Eye> {
    let (fx, fy, fw, fh) = face;
    let luma = |x: usize, y: usize| {
        let p = &bgra[(y * pw + x) * 4..(y * pw + x) * 4 + 3];
        (u32::from(p[0]) * 29 + u32::from(p[1]) * 150 + u32::from(p[2]) * 77) >> 8
    };
    let at = |x: usize, y: usize| -> [u8; 4] { bgra[(y * pw + x) * 4..(y * pw + x) * 4 + 4].try_into().unwrap() };
    let (fx1, fy1) = ((fx + fw).min(pw), (fy + fh).min(ph));
    let mut face_px: Vec<(u32, usize, usize)> = (fy..fy1).step_by(2).flat_map(|y| (fx..fx1).step_by(2).map(move |x| (x, y))).map(|(x, y)| (luma(x, y), x, y)).collect();
    if face_px.is_empty() {
        *note += "empty face box";
        return Vec::new();
    }
    face_px.sort_unstable();
    // Skin is the light half of a face (hair and lines the dark half).
    let (light, lx_, ly_) = face_px[face_px.len() * 3 / 4];
    let dark_limit = light / 2;
    let centre = |b: (f32, f32, f32, f32)| ((b.0 + b.2) / 2., (b.1 + b.3) / 2.);
    let (ca, cb) = (centre(boxes[0]), centre(boxes[1]));
    let tilt = (cb.1 - ca.1).atan2(cb.0 - ca.0);
    // A head turned past ~20 degrees is left be: the boxes drift there.
    note.push_str(&format!("tilt(boxes) {tilt:.2}; "));
    // An eye box near half the face wide is the finder lost (a drawn-shut,
    // turned face got boxes of 295 px on a 610 px face: NOTES step31).
    let widest = (boxes[0].2 - boxes[0].0).max(boxes[1].2 - boxes[1].0);
    if widest > 0.4 * fw as f32 {
        note.push_str(&format!("-> no: eye box {:.0}% of the face wide", 100. * widest / fw as f32));
        return Vec::new();
    }
    if cb.0 <= ca.0 || tilt.abs() > 0.35 {
        *note += "-> no: eye boxes out of order or turned past 0.35";
        return Vec::new();
    }
    let (sn, cs) = tilt.sin_cos();
    let mut eyes = Vec::new();
    let mut shut = 0;
    let mut least_open = 1f32;
    let mut least_under = 1f32;
    // The dark pixels' own centres (not held to the boxes), for the tilt check.
    let mut raw = Vec::new();
    for &(x0, y0, x1, y1) in boxes {
        let (w, h) = (x1 - x0, y1 - y0);
        let (bx0, by0) = ((x0 - 0.2 * w).max(0.) as usize, (y0 - 0.2 * h).max(0.) as usize);
        let (bx1, by1) = (((x1 + 0.2 * w) as usize).min(pw), ((y1 + 0.2 * h) as usize).min(ph));
        if bx1 <= bx0 + 2 || by1 <= by0 + 2 {
            *note += "-> no: eye box off the patch";
            return Vec::new();
        }
        // The dark pixels (lashes, iris): their darkness-weighted centre and
        // spread along the eye (u) and across it (v).
        let dark: Vec<(f32, f32, f32)> = (by0..by1)
            .flat_map(|y| (bx0..bx1).map(move |x| (x, y)))
            .filter_map(|(x, y)| {
                let l = luma(x, y);
                (l < dark_limit).then(|| ((dark_limit - l) as f32 / dark_limit.max(1) as f32, x as f32 + 0.5, y as f32 + 0.5))
            })
            .collect();
        let sw: f32 = dark.iter().map(|p| p.0).sum();
        let area = ((bx1 - bx0) * (by1 - by0)) as f32;
        if sw < 0.02 * area {
            note.push_str(&format!("-> no: no drawing in eye box {:?}", (x0 as i32, y0 as i32, x1 as i32, y1 as i32)));
            return Vec::new();
        }
        let (mx, my) = (dark.iter().map(|p| p.0 * p.1).sum::<f32>() / sw, dark.iter().map(|p| p.0 * p.2).sum::<f32>() / sw);
        raw.push((mx, my));
        let (c0x, c0y) = ((x0 + x1) / 2., (y0 + y1) / 2.);
        // How far the drawing sits from the box centre (recorded, not gated:
        // a 20% gate dropped good faces in the app, NOTES step30).
        note.push_str(&format!("off {:.2},{:.2} ", (mx - c0x) / w, (my - c0y) / h));
        // The drawing well off the box's centre: the box missed the eye
        // (the office lady 0.27-0.33; good faces in the record <= 0.18).
        if (mx - c0x).abs() > 0.25 * w || (my - c0y).abs() > 0.25 * h {
            *note += "-> no: the eye drawing sits off its box";
            return Vec::new();
        }
        let (nx, ny) = (c0x + (mx - c0x).clamp(-0.25 * w, 0.25 * w), c0y + (my - c0y).clamp(-0.3 * h, 0.3 * h));
        // The drawing's extent along the eye (u) and across it (v), from the
        // dark pixels within a box-sized window there (not the brows above):
        // the 5th to 95th weighted percentile.
        let near: Vec<(f32, f32, f32)> = dark
            .iter()
            .map(|&(k, x, y)| (k, (x - nx) * cs + (y - ny) * sn, -(x - nx) * sn + (y - ny) * cs))
            .filter(|p| p.1.abs() <= 0.6 * w && p.2.abs() <= 0.45 * h)
            .collect();
        let span = |pick: fn(&(f32, f32, f32)) -> f32| -> (f32, f32) {
            let mut v: Vec<(f32, f32)> = near.iter().map(|p| (pick(p), p.0)).collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let total: f32 = v.iter().map(|p| p.1).sum();
            let (mut acc, mut lo, mut hi) = (0f32, 0f32, 0f32);
            for &(x, k) in &v {
                if acc < 0.05 * total {
                    lo = x;
                }
                acc += k;
                if acc <= 0.95 * total {
                    hi = x;
                }
            }
            (lo, hi)
        };
        if near.len() < 6 {
            *note += "-> no: too little drawing near the eye";
            return Vec::new();
        }
        let ((u0, u1), (v0, v1)) = (span(|p| p.1), span(|p| p.2));
        let (len, thick) = (u1 - u0, v1 - v0);
        // A line or dash: drawn shut already. So is one with next to nothing
        // of an open eye inside (white, shine or a coloured iris): in the
        // record open eyes had >= 2.1% of the box so, drawn-shut ones (arcs,
        // dashes, crying lines) <= 0.3% in at least one eye (NOTES step31).
        let inside: Vec<[u8; 4]> = dark_box_pixels(bgra, pw, (bx0, by0, bx1, by1));
        let open_px = inside
            .iter()
            .filter(|p| {
                let (hi, lo) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
                let l = (u32::from(p[0]) * 29 + u32::from(p[1]) * 150 + u32::from(p[2]) * 77) >> 8;
                // white or shine: lighter than the skin, colourless
                (l * 100 >= light * 97 && hi - lo <= 25)
                    // an iris: strongly coloured, not skin's warm red-orange
                    || (hi - lo >= 70 && !(p[2] >= p[1] && p[1] >= p[0]))
            })
            .count();
        let open_share = open_px as f32 / inside.len().max(1) as f32;
        note.push_str(&format!("open {:.3} ", open_share));
        if thick < 0.3 * len {
            shut += 1;
        }
        least_open = least_open.min(open_share);
        let (mu, mv) = ((u0 + u1) / 2., (v0 + v1) / 2.);
        let (ecx, ecy) = (nx + mu * cs - mv * sn, ny + mu * sn + mv * cs);
        let rx = (0.52 * len).clamp(0.3 * w, 0.6 * w) + 1.;
        let ry = (0.55 * thick).clamp(0.2 * h, 0.55 * h).max(0.3 * rx) + 1. + if thick > len { 0.08 * thick } else { 0. };
        note.push_str(&format!("len {len:.0} thick {thick:.0} box {w:.0}x{h:.0} r {rx:.0}x{ry:.0}; "));
        // Under an eye is cheek. As much dark there as a second eye's lashes: the box
        // sits on the brow and fringe, and the eye itself is drawn (shut) under it.
        let (mut under, mut seen) = (0u32, 0u32);
        for i in 0..24 {
            for j in 0..16 {
                let (u, v) = ((i as f32 / 23. - 0.5) * 1.6 * rx, (1. + 1.2 * j as f32 / 15.) * ry);
                let (x, y) = (ecx + u * cs - v * sn, ecy + u * sn + v * cs);
                if x >= 0. && y >= 0. && (x as usize) < pw && (y as usize) < ph {
                    seen += 1;
                    under += u32::from(luma(x as usize, y as usize) < dark_limit);
                }
            }
        }
        let under = under as f32 / seen.max(1) as f32;
        least_under = least_under.min(under);
        note.push_str(&format!("under {under:.2} "));
        // Skin: the lid above the eye and the cheek under it, without lines,
        // hair or white; else the face's skin.
        let mut band_px: Vec<(u32, usize, usize)> = (0..9)
            .flat_map(|i| [-1.35f32, -1.55, 1.2, 1.4].map(move |j| (i, j)))
            .filter_map(|(i, j)| {
                let (u, v) = ((i as f32 / 8. - 0.5) * rx, ry * j);
                let (x, y) = (ecx + u * cs - v * sn, ecy + u * sn + v * cs);
                (x >= 0. && y >= 0. && (x as usize) < pw && (y as usize) < ph).then(|| (luma(x as usize, y as usize), x as usize, y as usize))
            })
            .filter(|p| p.0 * 5 >= light * 4 && p.0 <= 245)
            .collect();
        band_px.sort_unstable();
        let skin = band_px.get(band_px.len() / 2).map_or(at(lx_, ly_), |&(_, x, y)| at(x, y));
        let (_, kx, ky) = (by0..by1).flat_map(|y| (bx0..bx1).map(move |x| (x, y))).map(|(x, y)| (luma(x, y), x, y)).min().unwrap();
        let (_, sx_, sy_) = face_px[face_px.len() * 2 / 3];
        eyes.push(Eye { skin_min: light * 4 / 5, face_skin: at(sx_, sy_), ..Eye::turned(ecx, ecy, rx, ry, tilt, pw, ph, skin, at(kx, ky)) });
    }
    if shut == 2 || least_open < 0.01 {
        *note += "-> no: eyes already drawn shut";
        return Vec::new();
    }
    // The sample page's shut eyes 0.35 and 0.42; of 53 recorded blinks the lower of
    // the two was 0.16 at most.
    if least_under > 0.25 {
        *note += "-> no: another drawing under both eyes";
        return Vec::new();
    }
    // The drawing's own tilt (recorded, not gated: NOTES step30).
    note.push_str(&format!("tilt(drawn) {:.2} -> blink", (raw[1].1 - raw[0].1).atan2(raw[1].0 - raw[0].0)));
    eyes
}
/// The BGRA pixels of box (x0, y0, x1, y1) of a patch `pw` wide.
fn dark_box_pixels(bgra: &[u8], pw: usize, b: (usize, usize, usize, usize)) -> Vec<[u8; 4]> {
    (b.1..b.3).flat_map(|y| (b.0..b.2).map(move |x| (y * pw + x) * 4)).map(|o| bgra[o..o + 4].try_into().unwrap()).collect()
}

/// A BGRA patch (`pw` wide) with the eyes shut by `f` (0 open, 1 shut): the
/// upper lid comes down from the top of each eye to its lower third, with a
/// lash line on its edge, inside a feathered ellipse, all turned with the
/// face. The lid is the skin around the eye carried smoothly in over it (a
/// harmonic fill from the skin-light pixels around; lines and hair left
/// out), so it keeps the picture's shading: a flat colour read as a patch on
/// painted faces, the skin above drawn down as streaks (NOTES step28).
pub fn close_eyes(clean: &[u8], pw: usize, eyes: &[Eye], f: f32) -> Vec<u8> {
    let mut out = clean.to_vec();
    for e in eyes {
        let lid = lid_fill(clean, pw, e);
        let (sn, cs) = e.tilt.sin_cos();
        let (rx, ry) = (e.rx, e.ry);
        // Across the eye, from its centre: the top at -ry, the shut lid at 0.24 ry.
        let edge = -ry + f * 1.24 * ry;
        let thick = (0.16 * ry).max(1.5);
        for y in e.y..e.y + e.h {
            for x in e.x..e.x + e.w {
                let (dx, dy) = (x as f32 + 0.5 - e.cx, y as f32 + 0.5 - e.cy);
                let (u, v) = ((dx * cs + dy * sn) / rx, -dx * sn + dy * cs);
                let d = u * u + (v / ry).powi(2);
                // Fully over the eye, feathered just outside it (an eye's own
                // outline showed through a feather inside).
                let inside = ((1.2 - d) / 0.3).clamp(0., 1.);
                if inside <= 0. {
                    continue;
                }
                // The lid's edge bows down a little in the middle.
                let line = edge + 0.16 * ry * (1. - u * u).max(0.) * f;
                let covered = if f >= 0.99 { 1. } else { ((line - v) / 1.5 + 0.5).clamp(0., 1.) };
                let lash = (1. - ((v - line).abs() - thick / 2.).max(0.) / 1.2).clamp(0., 1.) * (1. - u * u).max(0.).sqrt();
                let o = (y * pw + x) * 4;
                let skin = &lid[((y - e.y) * e.w + x - e.x) * 3..][..3];
                for c in 0..3 {
                    let base = f32::from(clean[o + c]);
                    let v = base + (skin[c] - base) * covered;
                    let v = v + (f32::from(e.lash[c]) - v) * lash;
                    out[o + c] = (base + (v - base) * inside).round().clamp(0., 255.) as u8;
                }
            }
        }
    }
    out
}

/// The skin over an eye's bounds (RGB f32, e.w x e.h): pixels outside the
/// ellipse that are skin-light stay as they are; the rest relax to the
/// average of their usable neighbours, starting from the eye's skin colour.
fn lid_fill(clean: &[u8], pw: usize, e: &Eye) -> Vec<f32> {
    let (w, h) = (e.w, e.h);
    let (sn, cs) = e.tilt.sin_cos();
    let luma = |o: usize| (u32::from(clean[o]) * 29 + u32::from(clean[o + 1]) * 150 + u32::from(clean[o + 2]) * 77) >> 8;
    // 0: fixed skin, 1: to fill, 2: left out (a line or hair outside the eye).
    let mut kind = vec![0u8; w * h];
    let mut v = vec![0f32; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = ((e.x + x) as f32 + 0.5 - e.cx, (e.y + y) as f32 + 0.5 - e.cy);
            let (u, vv) = ((dx * cs + dy * sn) / e.rx, (-dx * sn + dy * cs) / e.ry);
            let o = ((e.y + y) * pw + e.x + x) * 4;
            let i = y * w + x;
            let l = luma(o);
            kind[i] = if u * u + vv * vv < 1.25 { 1 } else if l >= e.skin_min && l <= 248 { 0 } else { 2 };
            for c in 0..3 {
                v[i * 3 + c] = if kind[i] == 0 { f32::from(clean[o + c]) } else { f32::from(e.skin[c]) };
            }
        }
    }
    let usable = |i: usize, kind: &[u8]| kind[i] != 2;
    // Skin above the eye (the lid's own) or only under it (a cheek, often blushed)?
    let above = (0..h / 2).flat_map(|y| (0..w).map(move |x| y * w + x)).filter(|&i| kind[i] == 0).count();
    for _ in 0..(w.max(h) * 2).clamp(40, 240) {
        let prev = v.clone();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if kind[i] == 0 {
                    continue;
                }
                let mut s = [0f32; 3];
                let mut n = 0.;
                for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                    if ok && usable(j, &kind) {
                        for c in 0..3 {
                            s[c] += prev[j * 3 + c];
                        }
                        n += 1.;
                    }
                }
                if n > 0. {
                    for c in 0..3 {
                        v[i * 3 + c] = s[c] / n;
                    }
                }
            }
        }
    }
    // Hair over the lid (a fringe): a third of the way to the face's skin.
    if (above as f32) < 0.1 * (w * h / 2) as f32 {
        for (i, p) in v.chunks_exact_mut(3).enumerate() {
            if kind[i] == 1 {
                for c in 0..3 {
                    p[c] = 0.65 * p[c] + 0.35 * f32::from(e.face_skin[c]);
                }
            }
        }
    }
    v
}
/// How far the mouths are open in draft frame `k`: two soft opens per loop,
/// shut at the loop seam.
pub fn mouth_amount(k: usize) -> f32 {
    let bump = |a: usize, b: usize| if k > a && k < b { (std::f32::consts::PI * (k - a) as f32 / (b - a) as f32).sin() } else { 0. };
    bump(5, 15).max(bump(27, 37))
}

/// How far the drafts' mouths open at a strength (percent): ComfyUI's keep to the
/// drafts, so its words alone change little. This PC's tool has a way of its own.
pub fn mouth_strength(make: AiMake, expression: u8) -> f32 {
    if make.comfy() { 1. + 1.4 * f32::from(expression.min(100)) / 100. } else { 1. }
}

/// A BGRA patch (`pw` wide) with the mouths opened by `f` (0 as drawn, 1
/// the usual most): from the upper lip down the picture is pulled down by `f` times a
/// quarter of the mouth's height, fading out to the sides and under the
/// mouth, so the lower lip drops and the inside of the mouth grows.
pub fn open_mouth(clean: &[u8], pw: usize, mouths: &[Mouth], f: f32) -> Vec<u8> {
    let mut out = clean.to_vec();
    let ph = clean.len() / 4 / pw.max(1);
    for m in mouths {
        let (w, h) = (m.w as f32, m.h as f32);
        let cx = m.x as f32 + w / 2.;
        let (top, bottom) = (m.y as f32 + 0.35 * h, (m.y + m.h) as f32);
        let amp = 0.25 * h * f;
        // Wider for the widest: rows must not cross.
        let (fall, reach) = ((0.8 * h).max(1.7 * amp), 0.65 * w);
        let (x0, x1) = ((cx - reach).max(0.) as usize, ((cx + reach).ceil() as usize).min(pw));
        let (y0, y1) = (top.max(0.) as usize, ((bottom + fall).ceil() as usize).min(ph));
        for y in y0..y1 {
            let yy = y as f32 + 0.5;
            let wy = if yy < top {
                0.
            } else if yy <= bottom {
                (yy - top) / (bottom - top)
            } else {
                0.5 * (1. + (std::f32::consts::PI * ((yy - bottom) / fall).min(1.)).cos())
            };
            for x in x0..x1 {
                let u = (x as f32 + 0.5 - cx) / reach;
                if u.abs() >= 1. {
                    continue;
                }
                let dy = amp * 0.5 * (1. + (std::f32::consts::PI * u).cos()) * wy;
                if dy < 0.01 {
                    continue;
                }
                // Read from dy above, between two rows.
                let sy = (yy - dy - 0.5).max(0.);
                let ya = (sy as usize).min(ph - 1);
                let (yb, t) = ((ya + 1).min(ph - 1), sy - ya as f32);
                for c in 0..4 {
                    let (a, b) = (f32::from(clean[(ya * pw + x) * 4 + c]), f32::from(clean[(yb * pw + x) * 4 + c]));
                    out[(y * pw + x) * 4 + c] = (a + (b - a) * t).round() as u8;
                }
            }
        }
    }
    out
}
/// A finished part: rect-sized BGRA frames, `frame_ms` apart, looping.
#[derive(Clone)]
pub struct Part {
    pub cue: usize,
    pub area: Area,
    pub rect: (usize, usize, usize, usize),
    pub frame_ms: u32,
    pub frames: Arc<[Vec<u8>]>,
    /// When it went on screen (it fades in once from there).
    pub shown: std::time::Instant,
    /// The eyes found in its patch (patch-local x, y, w, h), for the tears and sweat.
    pub eyes: Vec<(usize, usize, usize, usize)>,
    /// The motion between neighbouring frames (interp::flows), for in-between frames
    /// of a face crop (faces only: the AI moves the head far between its frames);
    /// empty: a plain cross-fade.
    pub flows: Arc<[crate::interp::Flow]>,
    /// When each frame plays, as n + 1 bounds of the loop from 0 to 1 (interp::retime,
    /// from RIFE's motion); empty: evenly, as before.
    pub times: Arc<[f32]>,
    /// RIFE's flows and times that came after the part went on screen: taken at the
    /// loop's next start (blend_ai), so the motion does not jump.
    pub next: Option<(Arc<[crate::interp::Flow]>, Arc<[f32]>)>,
    /// The loop's phase at the last frame drawn (to see it start again).
    pub last_phase: f32,
    /// Made in ComfyUI: the motion around it keeps inside the panel
    /// as its drafts did.
    pub pinned: bool,
    /// The text ComfyUI was sent for it, where the AI is left to choose the motion and it is known.
    pub sent: Option<Arc<str>>,
}

impl Part {
    /// The seconds of a loop that plays at its own speed (`scene_words::Play`); None: it is
    /// stretched over its cue's.
    pub fn own_loop(&self) -> Option<f32> {
        crate::scene_words::Play::own_speed(self.frames.len(), self.frame_ms)
            .then(|| self.frames.len() as f32 * self.frame_ms as f32 / 1000.)
    }
    /// The frame and the way to the next (0..1) at `phase` of the loop.
    pub fn at(&self, phase: f32) -> (usize, f32) {
        crate::interp::locate(&self.times, self.frames.len(), phase)
    }
    /// RIFE's motion for this part's frames, from Event::Motion: now if it is not
    /// on screen yet (`shown`: false), else at its loop's next start.
    pub fn take_motion(&mut self, flows: Arc<[crate::interp::Flow]>, times: Arc<[f32]>, shown: bool) {
        if shown {
            self.next = Some((flows, times));
        } else {
            self.flows = flows;
            self.times = times;
            self.next = None;
        }
    }
    pub fn resident_bytes(&self) -> usize {
        self.frames.iter().map(|frame| frame.capacity() + std::mem::size_of::<Vec<u8>>()).sum::<usize>()
            + self.flows.iter().map(crate::interp::Flow::resident_bytes).sum::<usize>()
    }
}

pub enum Event {
    /// How many parts were drafted.
    Planned(usize),
    /// How many of them snapped to parts saved on the screen's pages (the page waits for those).
    SavedOnPage(usize),
    /// A part's draft, to play until the AI's part replaces it.
    Preview(Part),
    Part(Part),
    /// A display-ready cache hit; skip the provisional animation/fade.
    CachedPart(Part),
    /// A complete temporary preview, available for explicit saving.
    Saveable(Box<PreviewSave>),
    /// Every part is done or failed.
    Finished,
    /// After Finished: RIFE's motion is all sent too (the parts can be kept for replay).
    Settled,
    /// A line for the log (Japanese, like the rest of it).
    Log(String),
    /// RIFE's motion for a part already sent (the one with these very frames):
    /// it takes them at its loop's next start, so the motion does not jump.
    Motion { frames: Arc<[Vec<u8>]>, flows: Arc<[crate::interp::Flow]>, times: Arc<[f32]> },
}

/// RIFE's fields for frames shown earlier in this run of the app, so a saved part
/// shown again has them at once: a fingerprint of the frames, the fields and
/// the motion of each step (the times follow the switches when used).
static RIFE_SEEN: std::sync::Mutex<Vec<(u64, Arc<[crate::interp::Flow]>, Vec<f32>)>> = std::sync::Mutex::new(Vec::new());
const RIFE_SEEN_MAX: usize = 12;

/// The frames' fingerprint: their size and count and every 509th byte of each.
fn frames_fingerprint(frames: &[Vec<u8>], w: usize, h: usize) -> u64 {
    let mut x: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |v: u64| {
        x ^= v;
        x = x.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for v in [w, h, frames.len()] {
        eat(v as u64);
    }
    for f in frames {
        eat(f.len() as u64);
        for b in f.iter().step_by(509) {
            eat(u64::from(*b));
        }
    }
    x
}

fn rife_seen(print: u64) -> Option<(Arc<[crate::interp::Flow]>, Vec<f32>)> {
    let seen = RIFE_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.iter().find(|(p, _, _)| *p == print).map(|(_, f, m)| (f.clone(), m.clone()))
}

fn rife_keep(print: u64, flows: Arc<[crate::interp::Flow]>, motion: Vec<f32>) {
    let mut seen = RIFE_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.retain(|(p, _, _)| *p != print);
    if seen.len() >= RIFE_SEEN_MAX {
        seen.remove(0);
    }
    seen.push((print, flows, motion));
}

/// The frames' times from RIFE's motion, unless `rife_timing = off` (even times).
fn rife_times(motion: &[f32]) -> Vec<f32> {
    if crate::test_switches::get().rife_timing { crate::interp::retime(motion) } else { Vec::new() }
}

fn rife_mode(timed: bool) -> &'static str {
    match (crate::rife::last_on_cpu(), timed) {
        (true, true) => "RIFE (CPU), times from motion",
        (false, true) => "RIFE (DirectML), times from motion",
        (true, false) => "RIFE (CPU), even times",
        (false, false) => "RIFE (DirectML), even times",
    }
}

/// RIFE after the part is on screen (it used to wait for it: 3.2 s on the CPU
/// just after AniSora): one thread works through the run's parts in order and
/// sends Event::Motion for each. While the GPU is lent it waits for it back, up to
/// 10 s over all the parts, so DirectML does the work rather than the CPU.
struct RifeLater {
    jobs: std::sync::Mutex<Option<mpsc::Sender<(Arc<[Vec<u8>]>, usize, usize, u64, usize)>>>,
    worker: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl RifeLater {
    fn start(tx: mpsc::Sender<Event>, stop: Arc<AtomicBool>) -> Self {
        let (jobs, todo) = mpsc::channel::<(Arc<[Vec<u8>]>, usize, usize, u64, usize)>();
        let worker = std::thread::spawn(move || {
            let mut patience = Duration::from_secs(10);
            for (frames, w, h, print, n) in todo {
                if stop.load(Ordering::Relaxed) {
                    continue;
                }
                let waited = std::time::Instant::now();
                while crate::rife::held() && waited.elapsed() < patience && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                patience = patience.saturating_sub(waited.elapsed());
                let say = |line: String| {
                    let _ = tx.send(Event::Log(line));
                };
                let Some(flows) = crate::rife::flows(&frames, w, h, &say, &|| stop.load(Ordering::Relaxed)) else { continue };
                let motion = crate::interp::motion(&flows);
                let flows: Arc<[crate::interp::Flow]> = flows.into();
                rife_keep(print, flows.clone(), motion.clone());
                let times = rife_times(&motion);
                let mode = rife_mode(!times.is_empty());
                set_in_between(mode);
                say(format!("AIループ: パーツ{n} 中割りを{mode}に差し替え（待ち {:.2}秒）", waited.elapsed().as_secs_f32()));
                if tx.send(Event::Motion { frames, flows, times: times.into() }).is_err() {
                    break;
                }
            }
        });
        Self { jobs: std::sync::Mutex::new(Some(jobs)), worker: std::sync::Mutex::new(Some(worker)) }
    }
    fn push(&self, frames: Arc<[Vec<u8>]>, w: usize, h: usize, print: u64, n: usize) {
        if let Some(jobs) = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = jobs.send((frames, w, h, print, n));
        }
    }
    /// Waits until the parts' motion is all sent.
    fn finish(&self) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(worker) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = worker.join();
        }
    }
}

/// What the drafting thread hands over: the part count, then one part at a
/// time (drafts are page-sized, so at most one waits).
pub enum Drafting {
    /// Parts to come, a note for the log, how many snapped to parts saved on the
    /// screen's pages.
    Count(usize, String, usize),
    Part(Draft),
}

/// A running page; dropping it stops the tool.
pub struct Job {
    pub model: Model,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    gpu_free: Arc<AtomicBool>,
    /// The tool waits for the GPU: the app's models must leave it first.
    want: Arc<AtomicBool>,
    leases: mpsc::Sender<crate::gpu::Lease>,
    pub events: mpsc::Receiver<Event>,
    /// The tool hit a GPU error the device does not come back from (gpu_fatal),
    /// or ComfyUI cannot be used.
    gpu_error: Arc<AtomicBool>,
    /// Made in ComfyUI, not on this PC.
    pub remote: bool,
    /// ComfyUI is making this run's parts now.
    making: Arc<AtomicBool>,
    /// Others' parts are before this run's there.
    queued: Arc<AtomicBool>,
    /// What the ComfyUI server lacks, or that the VRAM did not do, in words for the screen.
    problem: Arc<std::sync::Mutex<Option<String>>>,
}
impl Job {
    /// Why the parts could not be made, where more than an error is known: ComfyUI lacks a
    /// node or a model, or this PC's GPU has too little VRAM free.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// No percentage while waiting for the GPU or a worker without progress reports.
    pub fn progress(&self) -> Option<f32> {
        let n = self.progress.load(Ordering::Relaxed);
        (n > 0).then_some(n as f32 / 1000.)
    }

    /// Sent to ComfyUI, which has not begun it.
    pub fn queued(&self) -> bool {
        self.queued.load(Ordering::Relaxed)
    }

    /// A GPU error ended the run (hung, removed or reset device, too little VRAM),
    /// or ComfyUI could not be reached or used (see `remote`):
    /// the folder prebuild pauses instead of starting the tool again on the next
    /// screen (each start could reset the driver again, NOTES 2026-12-18 15:23).
    pub fn gpu_failed(&self) -> bool {
        self.gpu_error.load(Ordering::Relaxed)
    }
    /// The tool is ready to start once it has the GPU to itself.
    pub fn wants_gpu(&self) -> bool {
        self.want.load(Ordering::Relaxed)
    }
    /// The run has parts to make, on this PC (it waits for the GPU) or in ComfyUI:
    /// the page on screen goes before the parts made ahead.
    pub fn comes_first(&self) -> bool {
        self.wants_gpu() || self.making.load(Ordering::Relaxed)
    }
    /// Hands over the GPU (the app's models already off it); dropped by the
    /// tool's side when the tool is gone or the app's work wants the GPU.
    pub fn grant(&self, lease: crate::gpu::Lease) {
        let _ = self.leases.send(lease);
    }
    /// Whether the app's own GPU work (coloring, motion analysis) is idle: the
    /// tool only starts then. Running them side by side preceded a PC reset.
    pub fn set_gpu_free(&self, free: bool) {
        self.gpu_free.store(free, Ordering::Relaxed);
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The tool: next to the app (portable ZIP), in the AI loop pack, or next to a
/// development build.
pub fn exe(data: &Path, make: AiMake) -> Option<PathBuf> {
    // ComfyUI: the app itself is the tool (crate::comfy).
    if make.comfy() {
        return std::env::current_exe().ok();
    }
    local_exe(data)
}

pub fn local_exe(data: &Path) -> Option<PathBuf> {
    let beside = data.parent()?.join("ComiColorMate-AiLoop.exe");
    if beside.is_file() {
        return Some(beside);
    }
    let packed = data.join("ai-pack").join("ComiColorMate-AiLoop.exe");
    if packed.is_file() {
        return Some(packed);
    }
    let dev = data.parent()?.join("ai-loop").join("target").join("release").join("ComiColorMate-AiLoop.exe");
    dev.is_file().then_some(dev)
}

/// Stands in for a part made before: one of this colour, in the reader's cache.
#[cfg(test)]
pub fn save_part(data: &Path, d: &Draft, make: AiMake, colour: [u8; 3]) {
    let (w, h) = (d.rect.2, d.rect.3);
    let frame = colour.repeat(w * h);
    let cache = crate::ai_cache::Cache::open(data).unwrap();
    cache.put(&key(d), Model::AniSora.variant(make, false), &encode_raw(w, h, FRAME_MS, &[frame.clone(), frame]), &look(d)).unwrap();
}

/// The store key of a draft's AI part, "ai-loop/WxH-hash": the size lets a
/// capture a few pixels off find it among the saved drafts of that size
/// (`cached`); the hash is `draft_hash`.
fn key(d: &Draft) -> String {
    format!("ai-loop/{}x{}-{:016x}", d.rect.2, d.rect.3, draft_hash(d))
}

/// The key before the size was in it ("ai-loop/hash"): parts saved that way still count.
fn legacy_key(d: &Draft) -> String {
    format!("ai-loop/{:016x}", draft_hash(d))
}

/// The "book" of the drafts' looks in the store's near-match table.
pub const AI_BOOK: &str = "ai-loop";

/// What a draft looks like for near matches: the signature (scene::signature)
/// of its clean part and of two of its frames, so the motion counts too.
fn look(d: &Draft) -> Vec<u8> {
    let (w, h) = (d.rect.2 as u32, d.rect.3 as u32);
    let mut sig = crate::scene::signature(w, h, &d.clean);
    for k in [0, d.frames.len() / 2] {
        if let Some(f) = d.frames.get(k) {
            sig.extend(crate::scene::signature(w, h, f));
        }
    }
    sig
}

/// The saved AI part of a draft (and the key it was under): its own key, the
/// key before sizes were in it, or the closest saved draft of the same size
/// that looks the same (the reader resamples a page a little differently on
/// return, which changed the exact key: a page further back was made again).
fn cached(s: &crate::store::Store, d: &Draft, key: &str, variant: &str) -> Option<(String, Vec<u8>, bool)> {
    cached_with(s, d, key, variant, true)
}

/// `cached`; `used`: the part found counts as used (a book export only looks).
fn cached_with(s: &crate::store::Store, d: &Draft, key: &str, variant: &str, used: bool) -> Option<(String, Vec<u8>, bool)> {
    let saved = |k: &str| if used { s.motion(k, variant) } else { s.peek_motion(k, variant) }.ok().flatten();
    for k in [key.to_owned(), legacy_key(d)] {
        if let Some(raw) = saved(&k) {
            return Some((k, raw, false));
        }
    }
    let sig = look(d);
    let mut found: Vec<_> = s
        .similar_pages(AI_BOOK, key)
        .ok()?
        .into_iter()
        .filter_map(|(other, saved)| crate::scene::sign_distance(&sig, &saved).filter(|&d| crate::scene::near(d)).map(|d| (d.0, other)))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().find_map(|(_, other)| saved(&other).map(|raw| (other, raw, true)))
}

/// FNV-1a over a sample of the draft (every 4th pixel of every 4th row, every
/// 4th frame): the same drawing gives the same hash, without reading it all.
fn draft_hash(d: &Draft) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    let (w, rows) = (d.rect.2, d.rect.3);
    eat(&(w as u32).to_le_bytes());
    eat(&(rows as u32).to_le_bytes());
    let mut sample = |img: &[u8]| {
        for y in (0..rows).step_by(4) {
            for x in (0..w).step_by(4) {
                if let Some(p) = img.get((y * w + x) * 3..(y * w + x) * 3 + 3) {
                    eat(p);
                }
            }
        }
    };
    sample(&d.clean);
    for f in d.frames.iter().step_by(4) {
        sample(f);
    }
    h
}

/// The draft frame the tool's clip frame `f` shows: the one whose 80 ms slot
/// holds f / 12 s, the earlier one on a boundary (as the tool's float sums fall).
fn clip_frame(f: usize) -> usize {
    let (num, den) = (f * 1000, TOOL_FPS * FRAME_MS as usize);
    if f == 0 { 0 } else { (num.div_ceil(den) - 1).min(FRAMES - 1) }
}

/// The draft frames under output frame `o` of `n`, and how much of the second:
/// the tool cross-fades its last 4 clip frames into the first 4 for the seam.
fn draft_sources(o: usize, n: usize) -> (usize, usize, f32) {
    if o < TOOL_XFADE {
        (clip_frame(n + o), clip_frame(o), (o + 1) as f32 / (TOOL_XFADE + 1) as f32)
    } else {
        (clip_frame(o), clip_frame(o), 0.)
    }
}

/// Gaussian blur (sigma 1.5) of an RGB f32 image, per channel, edges clamped.
fn soften(img: &[f32], w: usize, h: usize) -> Vec<f32> {
    const K: [f32; 9] = [0.0076, 0.0361, 0.1096, 0.2135, 0.2664, 0.2135, 0.1096, 0.0361, 0.0076];
    let mut tmp = vec![0f32; img.len()];
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                tmp[(y * w + x) * 3 + c] = K.iter().enumerate().map(|(i, k)| k * img[(y * w + (x + i).saturating_sub(4).min(w - 1)) * 3 + c]).sum();
            }
        }
    }
    let mut out = vec![0f32; img.len()];
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                out[(y * w + x) * 3 + c] = K.iter().enumerate().map(|(i, k)| k * tmp[((y + i).saturating_sub(4).min(h - 1) * w + x) * 3 + c]).sum();
            }
        }
    }
    out
}

/// Whether an RGB picture is black and white (an uncolored manga page).
fn is_gray(rgb: &[u8]) -> bool {
    let (mut colored, mut total) = (0usize, 0usize);
    for p in rgb.chunks_exact(3).step_by(7) {
        total += 1;
        if p.iter().max().unwrap() - p.iter().min().unwrap() > 16 {
            colored += 1;
        }
    }
    colored * 100 <= total
}

/// Box-averaged RGB (sw x sh) down to (dw x dh).
fn shrink(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 3];
    for y in 0..dh {
        let (y0, y1) = (y * sh / dh, ((y + 1) * sh / dh).max(y * sh / dh + 1).min(sh));
        for x in 0..dw {
            let (x0, x1) = (x * sw / dw, ((x + 1) * sw / dw).max(x * sw / dw + 1).min(sw));
            let mut sum = [0u32; 3];
            for yy in y0..y1 {
                for p in src[(yy * sw + x0) * 3..(yy * sw + x1) * 3].chunks_exact(3) {
                    for c in 0..3 {
                        sum[c] += u32::from(p[c]);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            for c in 0..3 {
                out[(y * dw + x) * 3 + c] = ((sum[c] + n / 2) / n) as u8;
            }
        }
    }
    out
}

/// Stage 4: the AI frames (w x h RGB) up to the part's size as BGRA, with the
/// fine lines of the matching draft frame (drawn at the page's resolution) put
/// back wherever the AI kept to the draft. Black and white drafts stay so.
/// "Kept" is judged on both softened (the AI's own lines are soft at its size,
/// which read as a change right on every line) and allows a one-pixel shift.
/// A whole CG takes a looser test: at 2 steps the AI there changes colour and
/// light, hardly shapes, and the 5% it "redrew" were its eyes, mouth and
/// outlines, soft at 5x (face sharpness 1611 -> 1969, the AI's change kept).
/// The draft itself as a loop like the tool's (one loop period in
/// `TOOL_CLIP - TOOL_XFADE` frames, BGRA, rect-sized): it plays at once,
/// blink and mouth included, until the AI's part replaces it, or for good
/// when the AI is not used.
pub fn preview(d: &Draft, direct: bool) -> Vec<Vec<u8>> {
    let n = d.frames.len();
    if n == 0 {
        return Vec::new();
    }
    if direct {
        // AniSora: the draft itself until the AI's frames (same loop) replace it.
        return d.frames.iter().map(|f| f.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect()).collect();
    }
    let count = TOOL_CLIP - TOOL_XFADE;
    (0..count)
        .map(|o| {
            let k = ((o as f64 * LOOP_MS / (count as f64 * f64::from(FRAME_MS))).round() as usize).min(n - 1);
            d.frames[k].chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect()
        })
        .collect()
}

/// AniSora: the draft frame under AI frame `o` of `n`: both span the same
/// loop (28 AI frames over the 44 drafted ones since the 29-frame pack; the
/// same index when the counts match).
fn direct_frame(o: usize, n: usize, drafts: usize) -> usize {
    if n == 0 || drafts == 0 {
        return 0;
    }
    ((o * drafts + n / 2) / n).min(drafts - 1)
}

/// `direct`: the AI's frame o is the draft frame at its time (AniSora), else the
/// Kandinsky tool's clip timing with its cross-faded seam.
pub fn finish(ai: &[Vec<u8>], w: usize, h: usize, d: &Draft, direct: bool) -> Vec<Vec<u8>> {
    finish_with(ai, w, h, d, true, direct, true)
}

/// `finish`; `detail`: a line is put back only where the AI drew one there
/// too (its fine detail, at the AI's size, runs the same way as the
/// draft's). Without it a line the AI moved a pixel at its size (3-5 on the
/// page) came back where it was, a ghost beside the AI's own (NOTES step28).
/// `ai` (RGB) with each channel's mean and spread set to those of `target`
/// (same size); the gain is kept within 0.6-1.6 so a flat target does not blow it up.
fn match_tone(ai: &[u8], target: &[u8]) -> Vec<u8> {
    let stats = |img: &[u8], c: usize| {
        let n = (img.len() / 3).max(1) as f32;
        let mean = img.iter().skip(c).step_by(3).map(|&v| f32::from(v)).sum::<f32>() / n;
        let var = img.iter().skip(c).step_by(3).map(|&v| (f32::from(v) - mean).powi(2)).sum::<f32>() / n;
        (mean, var.sqrt())
    };
    let fit: Vec<(f32, f32, f32)> = (0..3)
        .map(|c| {
            let ((ma, sa), (mt, st)) = (stats(ai, c), stats(target, c));
            (ma, mt, if sa > 1. { (st / sa).clamp(0.6, 1.6) } else { 1. })
        })
        .collect();
    ai.iter()
        .enumerate()
        .map(|(i, &v)| {
            let (ma, mt, g) = fit[i % 3];
            ((f32::from(v) - ma) * g + mt).round().clamp(0., 255.) as u8
        })
        .collect()
}

/// `finish` for a part whose motion was left to the AI: no draft pose is behind its frames,
/// so they are neither moved onto one nor held to it. The original's fine lines come back
/// where nothing moved.
fn finish_act(ai: &[Vec<u8>], w: usize, h: usize, d: &Draft) -> Vec<Vec<u8>> {
    finish_with(ai, w, h, &still(d), true, true, false)
}

fn still(d: &Draft) -> Draft {
    Draft { cue: d.cue, area: d.area, rect: d.rect, clean: d.clean.clone(), frames: vec![d.clean.clone()], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: d.whole, face: d.face, lively: Vec::new(), faces: d.faces, motions: d.motions.clone() }
}

/// `follow`: onto the draft's poses, and held to it where the AI strayed.
fn finish_with(ai: &[Vec<u8>], w: usize, h: usize, d: &Draft, detail: bool, direct: bool, follow: bool) -> Vec<Vec<u8>> {
    let (rw, rh) = (d.rect.2, d.rect.3);
    let (same, fade) = if d.whole { (48., 24.) } else { (28., 20.) };
    let gray = is_gray(&d.clean);
    // Bilinear taps from the part's pixels into the AI grid, per column and row.
    let taps = |n: usize, m: usize| -> Vec<(usize, usize, f32)> {
        (0..n)
            .map(|i| {
                let f = ((i as f32 + 0.5) * m as f32 / n as f32 - 0.5).clamp(0., (m - 1) as f32);
                let i0 = f as usize;
                (i0, (i0 + 1).min(m - 1), f.fract())
            })
            .collect()
    };
    let (xt, yt) = (taps(rw, w), taps(rh, h));
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 8));
    let rows_per = rh.div_ceil(threads).max(1);
    let frame = |i: usize| -> &[u8] { d.frames.get(i).or(d.frames.last()).unwrap_or(&d.clean) };
    // AniSora's frames onto the draft's pose first: of a quick sway it sees too little.
    // One picture behind them all (`still`): made small once.
    let single = d.frames.len() <= 1;
    let lows: Vec<Vec<u8>> = if !direct { Vec::new() }
        else if single { vec![shrink(frame(0), rw, rh, w, h); ai.len()] }
        else { (0..ai.len()).map(|o| shrink(frame(direct_frame(o, ai.len(), d.frames.len())), rw, rh, w, h)).collect() };
    // Where faces are, in the AI's pixels.
    let free: Vec<[f64; 4]> = d.lively.iter().map(|b| {
        let (sx, sy) = (w as f64 / rw as f64, h as f64 / rh as f64);
        [(b[0] - d.rect.0 as f64) * sx, (b[1] - d.rect.1 as f64) * sy, b[2] * sx, b[3] * sy]
    }).collect();
    // (More AI frames than the draft's, as some parts kept for a page have, stay as
    // made: neighbours would be shifted onto the same draft pose and stutter.)
    let followed = (direct && follow && ai.len() <= d.frames.len()).then(|| crate::follow::follow(ai, &lows, &shrink(&d.clean, rw, rh, w, h), w, h, &free));
    let ai = followed.as_deref().unwrap_or(ai);
    let soft = |img: &[u8]| soften(&img.iter().map(|&v| f32::from(v)).collect::<Vec<_>>(), w, h);
    // AniSora: each frame's tone match and both softened pictures, made once for
    // the stray check and the line test below (they were made twice).
    // `comfy_fast = off` in ccm-test.txt: made twice, as in v0.7.1 (same frames).
    let once = crate::test_switches::get().comfy_fast;
    let (toned_all, pairs): (Vec<Vec<u8>>, Vec<(Vec<f32>, Vec<f32>)>) = if direct {
        let same = lows.first().filter(|_| single).map(|low| soft(low));
        let jobs: Vec<_> = ai.iter().zip(&lows).collect();
        std::thread::scope(|s| {
            let jobs: Vec<_> = jobs.chunks(jobs.len().div_ceil(threads).max(1)).map(|few| {
                let (soft, same) = (&soft, &same);
                s.spawn(move || few.iter().map(|(a, low)| {
                    let toned = match_tone(a, low);
                    let pair = (soft(&toned), same.clone().unwrap_or_else(|| soft(low)));
                    (toned, pair)
                }).collect::<Vec<_>>())
            }).collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap()).unzip()
        })
    } else {
        (Vec::new(), Vec::new())
    };
    let held = (direct && follow).then(|| crate::stray::hold(&pairs, w, h, &free)).flatten();
    let (toned_all, pairs) = if once { (toned_all, pairs) } else { (Vec::new(), Vec::new()) };
    ai.iter()
        .enumerate()
        .map(|(o, a)| {
            let (ia, ib, mix) = if direct {
                let k = direct_frame(o, ai.len(), d.frames.len());
                (k, k, 0.)
            } else {
                draft_sources(o, ai.len())
            };
            let (da, db) = (frame(ia), frame(ib));
            // Direct timing uses a single source frame. Avoid downsampling the
            // same page-sized buffer twice and blending it with itself.
            let mut low = lows.get(o).cloned().unwrap_or_else(|| shrink(da, rw, rh, w, h));
            if mix != 0. && ia != ib {
                for (p, q) in low.iter_mut().zip(shrink(db, rw, rh, w, h)) {
                    *p = (f32::from(*p) + mix * (f32::from(q) - f32::from(*p))).round() as u8;
                }
            }
            // The AI frame in the draft frame's tone (per channel mean and spread):
            // AniSora's frames drifted lighter and paler towards the loop's end, and
            // the jump back at the seam flickered (user GIF 21:09, luma 141 -> 181).
            let made;
            let (a, sa, sl): (&[u8], &[f32], &[f32]) = match (toned_all.get(o), pairs.get(o)) {
                (Some(toned), Some((sa, sl))) => (toned, sa, sl),
                _ => {
                    let toned = match_tone(a, &low);
                    let (sa, sl) = (soft(&toned), soft(&low));
                    made = (toned, sa, sl);
                    (&made.0, &made.1, &made.2)
                }
            };
            // How closely the AI kept to the draft: 1 = same, 0 = redrawn.
            let mut keep = vec![0f32; w * h];
            for (i, k) in keep.iter_mut().enumerate() {
                let (x, y) = (i % w, i / w);
                let mut e = f32::MAX;
                for (nx, ny) in [(x, y), (x.saturating_sub(1), y), ((x + 1).min(w - 1), y), (x, y.saturating_sub(1)), (x, (y + 1).min(h - 1))] {
                    let j = ny * w + nx;
                    e = e.min((0..3).map(|c| (sa[i * 3 + c] - sl[j * 3 + c]).abs()).fold(0., f32::max));
                }
                *k = ((same - e) / fade).clamp(0., 1.);
                if detail {
                    // The draft's detail here (its own minus softened), and how much
                    // of it the AI's detail has, in the same direction.
                    let (mut dd, mut da) = (0f32, 0f32);
                    for c in 0..3 {
                        let l = f32::from(low[i * 3 + c]) - sl[i * 3 + c];
                        dd += l * l;
                        da += l * (f32::from(a[i * 3 + c]) - sa[i * 3 + c]);
                    }
                    let n = dd.sqrt();
                    if n > 8. {
                        *k *= ((da / dd - 0.15) / 0.3).clamp(0., 1.) * ((n - 8.) / 8.).clamp(0., 1.) + (1. - ((n - 8.) / 8.).clamp(0., 1.));
                    }
                }
            }
            let mut out = vec![255u8; rw * rh * 4];
            std::thread::scope(|s| {
                for (band, chunk) in out.chunks_mut(rows_per * rw * 4).enumerate() {
                    let (xt, yt, low, keep, held) = (&xt, &yt, &low, &keep, held.as_ref());
                    let (da, db) = (da, db);
                    s.spawn(move || {
                        for (r, row) in chunk.chunks_exact_mut(rw * 4).enumerate() {
                            let y = band * rows_per + r;
                            let (y0, y1, ty) = yt[y];
                            for (x, px) in row.chunks_exact_mut(4).enumerate() {
                                let (x0, x1, tx) = xt[x];
                                let lerp = |img: &[u8], c: usize, ch: usize| {
                                    let p = |xx: usize, yy: usize| f32::from(img[(yy * w + xx) * ch + c]);
                                    let top = p(x0, y0) + tx * (p(x1, y0) - p(x0, y0));
                                    top + ty * (p(x0, y1) + tx * (p(x1, y1) - p(x0, y1)) - top)
                                };
                                let share = |of: &[f32]| {
                                    let p = |xx: usize, yy: usize| of[yy * w + xx];
                                    let top = p(x0, y0) + tx * (p(x1, y0) - p(x0, y0));
                                    top + ty * (p(x0, y1) + tx * (p(x1, y1) - p(x0, y1)) - top)
                                };
                                let k = share(keep);
                                let mut v = [0f32; 3];
                                for (c, vc) in v.iter_mut().enumerate() {
                                    let o = (y * rw + x) * 3 + c;
                                    let hi = f32::from(da[o]) + mix * (f32::from(db[o]) - f32::from(da[o]));
                                    let fine = hi - lerp(low, c, 3);
                                    *vc = lerp(a, c, 3) + k * fine;
                                }
                                let back = held.map_or(0., |held| share(held));
                                if back > 0. {
                                    for (c, vc) in v.iter_mut().enumerate() {
                                        *vc += back * (f32::from(da[(y * rw + x) * 3 + c]) - *vc);
                                    }
                                }
                                if gray {
                                    let l = 0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2];
                                    v = [l; 3];
                                }
                                for c in 0..3 {
                                    px[2 - c] = v[c].round().clamp(0., 255.) as u8;
                                }
                            }
                        }
                    });
                }
            });
            out
        })
        .collect()
}

/// The tool's raw output (CCMAL001) of these frames, as `decode` reads it.
pub fn encode_raw(w: usize, h: usize, frame_ms: u32, frames: &[Vec<u8>]) -> Vec<u8> {
    let mut b = MAGIC.to_vec();
    for v in [w as u32, h as u32, frames.len() as u32, frame_ms] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for f in frames {
        b.extend_from_slice(f);
    }
    b
}

pub(crate) fn raw_layout(bytes: &[u8]) -> Option<(usize, usize, u32, usize, &[u8])> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let num = |i: usize| rest.get(i * 4..i * 4 + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let (w, h, n, ms) = (num(0)? as usize, num(1)? as usize, num(2)? as usize, num(3)?);
    let size = w.checked_mul(h)?.checked_mul(3)?;
    let body = rest.get(16..)?;
    if w == 0 || h == 0 || n == 0 || ms == 0 || body.len() != size.checked_mul(n)? {
        return None;
    }
    Some((w, h, ms, size, body))
}

/// (width, height, frame ms, RGB frames) from the tool's raw output.
pub fn decode(bytes: &[u8]) -> Option<(usize, usize, u32, Vec<Vec<u8>>)> {
    let (w, h, ms, size, body) = raw_layout(bytes)?;
    Some((w, h, ms, body.chunks_exact(size).map(<[u8]>::to_vec).collect()))
}

/// The draft's longest side as handed to the tool: it works at 448 at most.
const TOOL_MAX: usize = 896;

/// Waits until the app's GPU work is idle and no other ComiColorMate runs the
/// tool (a lock file shared by every copy of the app); None when cancelled.
/// With AniSora also until the app has lent it the GPU (its models off it).
fn wait_turn(root: &Path, gpu_free: &AtomicBool, stop: &AtomicBool, want: &AtomicBool, leases: &mpsc::Receiver<crate::gpu::Lease>) -> Option<(std::fs::File, crate::gpu::Lease, f32)> {
    use std::os::windows::fs::OpenOptionsExt;
    let started = std::time::Instant::now();
    let _ = std::fs::create_dir_all(root);
    let r = loop {
        if stop.load(Ordering::Relaxed) {
            break None;
        }
        want.store(true, Ordering::Relaxed);
        if let Ok(lease) = leases.try_recv() {
            if gpu_free.load(Ordering::Relaxed) {
                let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(root.join("tool.lock"));
                if let Ok(file) = lock {
                    break Some((file, lease, started.elapsed().as_secs_f32()));
                }
            }
            // The app's work came first (or another copy runs the tool): give it back.
            drop(lease);
            std::thread::sleep(Duration::from_millis(150));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    want.store(false, Ordering::Relaxed);
    r
}

/// A GPU error the device does not come back from by itself (hung, removed,
/// reset) or too little VRAM: no more parts on this page.
fn gpu_fatal(e: &str) -> bool {
    ["887A0005", "887A0006", "887A0007", "VRAM不足"].iter().any(|c| e.contains(c))
}

/// The page files on screen (from NeeView) and the capture they show in: AI
/// parts are filed by page as well, so a part made from the files off screen
/// is found on screen (prebuild, NOTES 2026-12-18 P0/P2).
#[derive(Clone)]
pub struct ScreenFiles {
    pub fast17: bool,
    pub files: Vec<String>,
    pub width: u32,
    pub height: u32,
    /// The reader's view width and where this screen starts in it (prefetch::render_in);
    /// (width, 0) for a screen drawn whole.
    pub view: (u32, u32),
    pub background: [u8; 3],
    /// Step 2 check: the page's cues and which are whole pictures, to draw the
    /// drafts again from the screen drawn off screen and compare them.
    pub check: Option<(Vec<crate::panel_motion::Cue>, Vec<bool>)>,
    /// The screen's capture before coloring (what the motion analysis read): the
    /// pages drawn gray from their files are compared with it, not with the colored
    /// drafts (colored, the luma differs about 20 and nothing matched).
    pub capture: Option<Arc<crate::window::Frame>>,
}

/// Step 2 check of the prebuild: drafts drawn from the screen drawn off screen
/// against the drafts of the screen shown (count, rects, luma at the best shift).
fn check_drafts(p: &Placed, cues: &[crate::panel_motion::Cue], whole: &[bool], make: AiMake, data: &Path, shown: &[Draft]) -> String {
    let d = &p.drawn;
    let bgra: Vec<u8> = d.rgb.chunks_exact(3).flat_map(|c| [c[2], c[1], c[0], 255]).collect();
    let rx = crate::window::ai_drafts_from(&bgra, d.width, d.height, cues, whole, make, 0, data.to_path_buf(), None, Vec::new());
    let Ok(Drafting::Count(n, ..)) = rx.recv() else { return "下絵なし".into() };
    let hidden: Vec<Draft> = rx.iter().take(n).filter_map(|m| match m {
        Drafting::Part(d) => Some(d),
        Drafting::Count(..) => None,
    }).collect();
    let mut same = 0;
    let mut diffs = Vec::new();
    for (h, s) in hidden.iter().zip(shown) {
        if (h.cue, h.rect) != (s.cue, s.rect) {
            continue;
        }
        same += 1;
        let f = crate::window::Frame { width: h.rect.2 as u32, height: h.rect.3 as u32, rgb: h.clean.clone() };
        let (dx, dy, diff) = part_shift(&f, &s.clean, 0, 0, h.rect.2, h.rect.3);
        diffs.push(format!("{}x{} ずれ({dx},{dy}) 差{diff:.1}", h.rect.2, h.rect.3));
    }
    format!("裏の下絵{}個（画面{}個） 位置一致{same}個 [{}]", hidden.len(), shown.len(), diffs.join(", "))
}

/// The screen drawn from its page files and where each page sits on it:
/// (page id, x, y, screen pixels per page pixel).
struct Placed {
    drawn: crate::window::Frame,
    pages: Vec<(String, f64, f64, f64, f64)>,
    /// The first draft's best shift and mean luma difference (for the log).
    fit: (i32, i32, f32),
    /// The capture before coloring the drafts are compared with (None: the drafts themselves).
    shown: Option<Arc<crate::window::Frame>>,
}

/// A draft's place on its page: page id, rect in the page's pixels (as drawn
/// from the file), and how far the shown screen sits from the drawn one there.
#[derive(Clone)]
struct Spot {
    page: String,
    rect: [f64; 4],
    shift: (i32, i32),
}

/// Mean luma difference allowed between a shown part and the drawn screen
/// (matching: CG 1.1, manga line art 5-12 from NeeView's other resampling;
/// not matching: 17 at the search edge, 29-105; NOTES 2026-12-18).
const PLACE_LIMIT: f32 = 14.;

/// A shift found at the edge of the search is no fit: the true offset or scale differs.
fn fits(shift: (i32, i32, f32)) -> bool {
    shift.0.abs() < 3 && shift.1.abs() < 3 && shift.2 <= PLACE_LIMIT
}

fn luma3(p: &[u8]) -> i32 {
    (i32::from(p[0]) * 77 + i32::from(p[1]) * 150 + i32::from(p[2]) * 29) >> 8
}

/// The shift (dx, dy within 3 px) at which the shown part `clean` (RGB, w x h,
/// at sx, sy on the screen) matches the drawn screen best, shown(x + dx) =
/// drawn(x), and the mean luma difference there. NeeView puts one page of a
/// spread a pixel off the computed layout (P0).
fn part_shift(drawn: &crate::window::Frame, clean: &[u8], sx: usize, sy: usize, w: usize, h: usize) -> (i32, i32, f32) {
    const R: i64 = 3;
    let (dw, dh) = (drawn.width as i64, drawn.height as i64);
    if w < 16 || h < 16 || clean.len() != w * h * 3 {
        return (0, 0, f32::MAX);
    }
    let step = ((w * h) as f64 / 40_000.).sqrt().max(2.) as usize;
    let score = |dx: i64, dy: i64| -> f32 {
        let (mut sum, mut n) = (0i64, 0i64);
        for y in (R as usize..h - R as usize).step_by(step) {
            for x in (R as usize..w - R as usize).step_by(step) {
                let (gx, gy) = (sx as i64 + x as i64 - dx, sy as i64 + y as i64 - dy);
                if gx < 0 || gy < 0 || gx >= dw || gy >= dh {
                    continue;
                }
                let g = ((gy * dw + gx) * 3) as usize;
                let c = (y * w + x) * 3;
                sum += i64::from((luma3(&clean[c..c + 3]) - luma3(&drawn.rgb[g..g + 3])).abs());
                n += 1;
            }
        }
        if n == 0 { f32::MAX } else { sum as f32 / n as f32 }
    };
    let mut best = (0, 0, score(0, 0));
    for dy in -R..=R {
        for dx in -R..=R {
            let s = score(dx, dy);
            if s < best.2 {
                best = (dx as i32, dy as i32, s);
            }
        }
    }
    best
}

/// A page file's id in the AI cache index: its path and its size as loaded.
fn page_id(path: &str, width: u32, height: u32) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (path.replace('/', "\\").to_lowercase(), width, height).hash(&mut h);
    format!("page/{:016x}", h.finish())
}

/// A screen read ahead to make AI parts for off screen: its files in screen
/// order with the capture, its cues, the modes, and its pages colored ahead
/// (None: drawn gray, as a screen shown uncolored; a None page: the file as it is,
/// a color page or one the colorizer left).
pub struct Prebuild {
    pub screen: ScreenFiles,
    pub cues: Vec<crate::panel_motion::Cue>,
    /// For each cue (window::ai_drafts_from).
    pub whole: Vec<bool>,
    pub make: AiMake,
    /// The strength of blinks and mouths the page is read with, or its parts would not be found.
    pub expression: u8,
    pub colored: Option<Vec<Option<Arc<crate::prefetch::Prepared>>>>,
}

/// The screen of a prebuild drawn from its files, with its pages placed (no shift: the
/// drafts come from this very picture) and its drafts.
fn prebuild_drafts(p: Prebuild, data: PathBuf) -> Result<(mpsc::Receiver<Drafting>, Placed), String> {
    let sf = &p.screen;
    let mut loader = crate::prefetch::Loader::default();
    let frames: Vec<crate::window::Frame> = match &p.colored {
        Some(c) if c.len() == sf.files.len() => c
            .iter()
            .zip(&sf.files)
            .map(|(q, f)| match q {
                Some(q) => Ok(q.colored()),
                None => loader.load(f),
            })
            .collect::<Result<_, _>>()?,
        _ => sf.files.iter().map(|f| loader.load(f)).collect::<Result<_, _>>()?,
    };
    if frames.is_empty() || frames.len() != sf.files.len() {
        return Err("ページなし".into());
    }
    let refs: Vec<&crate::window::Frame> = frames.iter().collect();
    let drawn = if p.colored.is_some() {
        crate::prefetch::render_rgb(sf.width, sf.height, sf.background, &refs)
    } else {
        crate::prefetch::render(sf.width, sf.height, sf.background, &refs)
    };
    let rects = crate::prefetch::page_rects(sf.width, sf.height, &refs);
    let pages = frames.iter().zip(&sf.files).zip(rects).map(|((f, path), r)| (page_id(path, f.width, f.height), r.0, r.1, r.2 / f64::from(f.width), r.2)).collect();
    let bgra: Vec<u8> = drawn.rgb.chunks_exact(3).flat_map(|c| [c[2], c[1], c[0], 255]).collect();
    let rx = crate::window::ai_drafts_from(&bgra, drawn.width, drawn.height, &p.cues, &p.whole, p.make, p.expression, data, None, Vec::new());
    Ok((rx, Placed { drawn, pages, fit: (0, 0, 0.), shown: None }))
}

/// Draws the screen from its page files (both orders of a spread; the one
/// matching the first draft wins). None when they do not match the screen.
fn place(sf: &ScreenFiles, first: &Draft) -> Result<Placed, String> {
    let mut loader = crate::prefetch::Loader::default();
    let files: Vec<crate::window::Frame> = sf.files.iter().map(|p| loader.load(p)).collect::<Result<_, _>>()?;
    if files.is_empty() || files.len() > 2 {
        return Err(format!("{}ページ", files.len()));
    }
    let id = |path: &str, f: &crate::window::Frame| page_id(path, f.width, f.height);
    let mut orders = vec![vec![0usize]];
    if files.len() == 2 {
        orders = vec![vec![0, 1], vec![1, 0]];
    }
    let (sx, sy) = (first.area.x as usize + first.rect.0, first.area.y as usize + first.rect.1);
    // The pages found on the capture, wherever NeeView put them (prefetch::locate).
    if let Some(capture) = sf.capture.as_ref() {
        let refs: Vec<&crate::window::Frame> = files.iter().collect();
        let (order, rects) = crate::prefetch::locate(capture, &refs).map_err(|d| format!("ページが画面に見つからない 差{d:.1}"))?;
        let refs: Vec<&crate::window::Frame> = order.iter().map(|&i| &files[i]).collect();
        let drawn = crate::prefetch::render_at(capture.width, capture.height, sf.background, &refs, &rects);
        let fit = part_shift(&drawn, &shown_part(Some(&**capture), first), sx, sy, first.rect.2, first.rect.3);
        if !fits(fit) {
            return Err(format!("見つけたページの位置で合わない（ずれ({},{}) 差 平均{:.1}）", fit.0, fit.1, fit.2));
        }
        let pages = order.iter().zip(rects).map(|(&i, r)| (id(&sf.files[i], &files[i]), r.0, r.1, r.2 / f64::from(files[i].width), r.2)).collect();
        return Ok(Placed { drawn, pages, fit, shown: Some(Arc::clone(capture)) });
    }
    let mut best: Option<(f32, Placed)> = None;
    for order in orders {
        let refs: Vec<&crate::window::Frame> = order.iter().map(|&i| &files[i]).collect();
        let drawn = crate::prefetch::render_in(sf.view.0, sf.view.1, sf.width, sf.height, sf.background, &refs);
        let shown = shown_part(sf.capture.as_deref(), first);
        let fit = part_shift(&drawn, &shown, sx, sy, first.rect.2, first.rect.3);
        let s = fit.2;
        if best.as_ref().is_none_or(|b| s < b.0) {
            let rects = crate::prefetch::page_rects_in(sf.view.0, sf.view.1, sf.width, sf.height, &refs);
            let pages = order.iter().zip(rects).map(|(&i, r)| (id(&sf.files[i], &files[i]), r.0, r.1, r.2 / f64::from(files[i].width), r.2)).collect();
            best = Some((s, Placed { drawn, pages, fit, shown: sf.capture.clone() }));
        }
    }
    let (_, placed) = best.ok_or("no order")?;
    if !fits(placed.fit) {
        return Err(format!("ファイルから描いた画面と合わない（ずれ({},{}) 差 平均{:.1}）", placed.fit.0, placed.fit.1, placed.fit.2));
    }
    Ok(placed)
}

/// The draft's pixels as captured before coloring (RGB), or its own pixels
/// without a capture (drafts drawn from the files: the very picture compared).
fn shown_part(capture: Option<&crate::window::Frame>, d: &Draft) -> Vec<u8> {
    let (sx, sy, w, h) = (d.area.x as usize + d.rect.0, d.area.y as usize + d.rect.1, d.rect.2, d.rect.3);
    let Some(f) = capture.filter(|f| sx + w <= f.width as usize && sy + h <= f.height as usize) else {
        return d.clean.clone();
    };
    let fw = f.width as usize;
    (sy..sy + h).flat_map(|y| f.rgb[(y * fw + sx) * 3..(y * fw + sx + w) * 3].iter().copied()).collect()
}

/// The draft's page and rect in that page's pixels (as drawn from the file).
fn page_spot(p: &Placed, d: &Draft) -> Option<Spot> {
    let (sx, sy) = (d.area.x as usize + d.rect.0, d.area.y as usize + d.rect.1);
    let (dx, dy, s) = part_shift(&p.drawn, &shown_part(p.shown.as_deref(), d), sx, sy, d.rect.2, d.rect.3);
    if !fits((dx, dy, s)) {
        return None;
    }
    // Where this part is on the drawn screen.
    let (x, y) = (sx as f64 - f64::from(dx), sy as f64 - f64::from(dy));
    let cx = x + d.rect.2 as f64 / 2.;
    let (page, px, py, scale, _) = p.pages.iter().find(|q| cx >= q.1 && cx < q.1 + q.4).or_else(|| p.pages.first())?;
    Some(Spot { page: page.clone(), rect: [(x - px) / scale, (y - py) / scale, d.rect.2 as f64 / scale, d.rect.3 as f64 / scale], shift: (dx, dy) })
}

/// The pages found on the capture without `place`'s pixel check, only to find parts
/// already filed on them: a colour page drawn again from its file can differ more than
/// PLACE_LIMIT (log 2026-12-22: shift (3,-3), mean 18.2) while its saved part is right there.
fn locate_loose(sf: &ScreenFiles) -> Option<Vec<(String, f64, f64, f64, f64)>> {
    let capture = sf.capture.as_ref()?;
    let mut loader = crate::prefetch::Loader::default();
    let files: Vec<crate::window::Frame> = sf.files.iter().map(|p| loader.load(p)).collect::<Result<_, _>>().ok()?;
    if files.is_empty() || files.len() > 2 {
        return None;
    }
    let refs: Vec<&crate::window::Frame> = files.iter().collect();
    let (order, rects) = crate::prefetch::locate(capture, &refs).ok()?;
    Some(order.iter().zip(rects).map(|(&i, r)| (page_id(&sf.files[i], files[i].width, files[i].height), r.0, r.1, r.2 / f64::from(files[i].width), r.2)).collect())
}

/// The draft's place on the loosely found pages (no shift measured).
fn loose_spot(pages: &[(String, f64, f64, f64, f64)], d: &Draft) -> Option<Spot> {
    let (x, y) = ((d.area.x as usize + d.rect.0) as f64, (d.area.y as usize + d.rect.1) as f64);
    let cx = x + d.rect.2 as f64 / 2.;
    let (page, px, py, scale, _) = pages.iter().find(|q| cx >= q.1 && cx < q.1 + q.4).or_else(|| pages.first())?;
    Some(Spot { page: page.clone(), rect: [(x - px) / scale, (y - py) / scale, d.rect.2 as f64 / scale, d.rect.3 as f64 / scale], shift: (0, 0) })
}

/// A part filed under the draft's page at its place (within 2 screen pixels):
/// its key and where it sits on this screen (x, y, w, h in screen pixels).
///
/// The same face found on the screen shown and on the page drawn from its file
/// comes out a few pixels apart (another resampling: 1189 vs 1197 wide, 198 vs 190),
/// and NeeView shows the same page at other sizes (its menu shown or hidden: 1684 or
/// 1715 tall), so the part filed nearest by overlap is taken and fit to the draft.
fn on_page(c: &crate::ai_cache::Cache, pages: &[(String, f64, f64, f64, f64)], spot: &Spot, variant: &str) -> Option<(String, [f64; 4])> {
    let (_, px, py, scale, _) = pages.iter().find(|q| q.0 == spot.page)?;
    let (key, r, overlap) = c
        .page_parts(&spot.page, variant)
        .into_iter()
        .map(|(r, k)| {
            let o = overlap(&r, &spot.rect);
            (k, r, o)
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))?;
    let size = (r[2] / spot.rect[2]).max(spot.rect[2] / r[2]).max((r[3] / spot.rect[3]).max(spot.rect[3] / r[3]));
    if overlap < PAGE_OVERLAP || size > 1.15 {
        return None;
    }
    // Drawn place of the saved part, then onto the screen by this screen's shift.
    Some((key, [px + r[0] * scale + f64::from(spot.shift.0), py + r[1] * scale + f64::from(spot.shift.1), r[2] * scale, r[3] * scale]))
}

/// Index entry of a page's chosen parts (`saved_variant`): they are filed by page.
const PLACED: &str = "page/placed";

/// Overlap (intersection over union) a part filed on a page needs with the draft.
const PAGE_OVERLAP: f64 = 0.8;

/// Overlap a draft needs with a saved part's rect to take that rect (snap_rect).
const SNAP_OVERLAP: f64 = 0.5;

/// The parts filed on the pages of a screen shown, where they sit on it (x, y, w, h in
/// screen pixels): (normal parts, face parts). The drafts take these rects
/// (snap_rect): drawn off screen, the same face comes out a few pixels apart or the
/// faces-only mode falls back to the other one (NOTES 2026-12-19).
pub fn saved_rects(sf: &ScreenFiles, data: &Path, make: AiMake) -> (Vec<[f64; 4]>, Vec<[f64; 4]>) {
    let none = (Vec::new(), Vec::new());
    let Some(capture) = sf.capture.as_ref() else { return none };
    if sf.files.is_empty() || sf.files.len() > 2 {
        return none;
    }
    let mut loader = crate::prefetch::Loader::default();
    let Ok(files) = sf.files.iter().map(|p| loader.load(p)).collect::<Result<Vec<crate::window::Frame>, _>>() else { return none };
    let refs: Vec<&crate::window::Frame> = files.iter().collect();
    let Ok((order, rects)) = crate::prefetch::locate(capture, &refs) else { return none };
    let Ok(cache) = crate::ai_cache::Cache::open(data) else { return none };
    let on = |variant: &str| -> Vec<[f64; 4]> {
        let mut out = Vec::new();
        for (&i, &(x, y, w, _)) in order.iter().zip(&rects) {
            let scale = w / f64::from(files[i].width);
            for p in filed_rects(&cache, &page_id(&sf.files[i], files[i].width, files[i].height), variant) {
                out.push([x + p[0] * scale, y + p[1] * scale, p[2] * scale, p[3] * scale]);
            }
        }
        out
    };
    let Some(model) = Model::installed(data).or_else(|| make.comfy().then_some(Model::AniSora)) else { return none };
    // The same place's, of both kinds.
    let (body, faces) = match make {
        AiMake::LocalFaces | AiMake::LocalBody => (AiMake::LocalBody, AiMake::LocalFaces),
        AiMake::ComfyFaces | AiMake::ComfyBody => (AiMake::ComfyBody, AiMake::ComfyFaces),
        AiMake::ComfyHq => (AiMake::ComfyHq, AiMake::ComfyFaces),
        AiMake::ComfyAct => (AiMake::ComfyAct, AiMake::ComfyFaces),
    };
    (on(model.variant(body, sf.fast17)), on(model.variant(faces, sf.fast17)))
}

/// The saved part's rect (screen pixels) a draft's rect `r` (in its area at
/// (x, y), w x h) overlaps most, when by half or more: in the area's pixels,
/// clipped to it. A `whole` picture only takes one of nearly all of it: a part of it,
/// made before the page counted as one picture, would come back instead.
pub fn snap_rect(r: (usize, usize, usize, usize), area: (f64, f64, f64, f64), saved: &[[f64; 4]], whole: bool) -> Option<(usize, usize, usize, usize)> {
    let d = [area.0 + r.0 as f64, area.1 + r.1 as f64, r.2 as f64, r.3 as f64];
    let (o, s) = saved.iter().map(|s| (overlap(&d, s), s)).max_by(|a, b| a.0.total_cmp(&b.0))?;
    if o < if whole { PAGE_OVERLAP } else { SNAP_OVERLAP } {
        return None;
    }
    clip_rect(s, area)
}

/// Faces only, when snap_rect finds none: the saved face square on the same face as
/// the draft's (centres within a quarter of the larger side, sides within 1.5x). A
/// reading that changed draws the same face's square at another size (two panels
/// made one: 1220 then 1677, NOTES 2026-12-19); its part is used again.
pub fn snap_face(r: (usize, usize, usize, usize), area: (f64, f64, f64, f64), saved: &[[f64; 4]]) -> Option<(usize, usize, usize, usize)> {
    let d = [area.0 + r.0 as f64, area.1 + r.1 as f64, r.2 as f64, r.3 as f64];
    let centre = |s: &[f64; 4]| (s[0] + s[2] / 2., s[1] + s[3] / 2.);
    let (cd, sd) = (centre(&d), d[2].max(d[3]));
    let (dist, s) = saved
        .iter()
        .filter(|s| {
            let side = s[2].max(s[3]);
            side.max(sd) <= side.min(sd) * 1.5
        })
        .map(|s| {
            let c = centre(s);
            (((c.0 - cd.0).powi(2) + (c.1 - cd.1).powi(2)).sqrt(), s)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    if dist > s[2].max(s[3]).max(sd) / 4. {
        return None;
    }
    clip_rect(s, area)
}

/// A saved rect (screen pixels) in an area's pixels, clipped to it (16 px or more).
fn clip_rect(s: &[f64; 4], area: (f64, f64, f64, f64)) -> Option<(usize, usize, usize, usize)> {
    let (x0, y0) = ((s[0] - area.0).round().max(0.), (s[1] - area.1).round().max(0.));
    let (x1, y1) = ((s[0] + s[2] - area.0).round().min(area.2), (s[1] + s[3] - area.1).round().min(area.3));
    (x1 - x0 >= 16. && y1 - y0 >= 16.).then(|| (x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize))
}

/// Intersection over union of two rects (x, y, w, h).
fn overlap(a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let w = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
    let h = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    if w <= 0. || h <= 0. {
        return 0.;
    }
    let i = w * h;
    i / (a[2] * a[3] + b[2] * b[3] - i)
}

/// Raw AI frames of a part at `from` on the screen redrawn for the draft at `to`
/// (x, y, w, h in screen pixels; bilinear, edges held): moved, and scaled when the
/// page is shown at another size.
pub fn fit_raw(raw: &[u8], from: [f64; 4], to: [f64; 4]) -> Option<Vec<u8>> {
    if (0..4).all(|i| (from[i] - to[i]).abs() < 0.01) {
        return Some(raw.to_vec());
    }
    let (w, h, frame_ms, frames) = decode(raw)?;
    // Frame pixel of the draft -> screen -> frame pixel of the saved part.
    let (ax, bx) = ((to[2] / from[2]) as f32, ((to[0] - from[0]) / from[2] * w as f64) as f32);
    let (ay, by) = ((to[3] / from[3]) as f32, ((to[1] - from[1]) / from[3] * h as f64) as f32);
    let moved: Vec<Vec<u8>> = frames
        .iter()
        .map(|f| {
            let mut out = vec![0u8; f.len()];
            for y in 0..h {
                let sy = (y as f32 * ay + by).clamp(0., (h - 1) as f32);
                let (y0, ty) = (sy as usize, sy.fract());
                let y1 = (y0 + 1).min(h - 1);
                for x in 0..w {
                    let sx = (x as f32 * ax + bx).clamp(0., (w - 1) as f32);
                    let (x0, tx) = (sx as usize, sx.fract());
                    let x1 = (x0 + 1).min(w - 1);
                    for c in 0..3 {
                        let at = |xx: usize, yy: usize| f32::from(f[(yy * w + xx) * 3 + c]);
                        let v = (at(x0, y0) * (1. - tx) + at(x1, y0) * tx) * (1. - ty) + (at(x0, y1) * (1. - tx) + at(x1, y1) * tx) * ty;
                        out[(y * w + x) * 3 + c] = v.round() as u8;
                    }
                }
            }
            out
        })
        .collect();
    Some(encode_raw(w, h, frame_ms, &moved))
}
/// Runs the tool on each draft (cached ones first-hand from the store) on a
/// thread. Every draft goes on screen first as a preview; without `exe`
/// (draft loop only) the drafts are the parts.
/// `faces`: the drafts are face crops, made on the pack's face grid.
/// `util`: model-specific GPU duty, with 1.0 denoting unpaced Wan inference.
/// `screen`: the page files on screen, to file and find parts by page.
/// Without a reliable page match the draft's own key still identifies the part.
/// `again`: a preview made again, otherwise than the settings say.
pub fn start(data: PathBuf, model: Model, make: AiMake, exe: Option<PathBuf>, drafts: mpsc::Receiver<Drafting>, util: f32, screen: Option<ScreenFiles>, fast17: bool, fresh: bool, expression: u8, prompt: Option<crate::ai_prompt::Context>, saved: Option<u64>, again: Option<Again>) -> Job {
    launch(data, model, make, exe, util, screen, false, fast17, fresh, expression.min(100), prompt, saved, false, None, again, Box::new(move |_| Ok((drafts, None))))
}

/// Makes the AI parts of a screen not shown yet and saves them (filed by page):
/// nothing goes on screen; the log and Finished come back.
/// `prompt`: the one the page is read with, as `Prebuild::expression`.
pub fn prebuild(data: PathBuf, model: Model, exe: PathBuf, util: f32, job: Prebuild, prompt: Option<crate::ai_prompt::Context>) -> Job {
    let screen = ScreenFiles { check: None, capture: None, ..job.screen.clone() };
    launch(data, model, job.make, Some(exe), util, Some(screen), true, job.screen.fast17, false, job.expression.min(100), prompt, None, false, None, None, Box::new(move |data| prebuild_drafts(job, data).map(|(rx, p)| (rx, Some(p)))))
}

/// The next screen's saved AI parts, finished off screen from its page files, so the
/// page starts with them when it comes (CPU only: nothing is generated or filed; parts
/// not saved yet are left to the page's own AI loop).
pub fn ahead(data: PathBuf, model: Model, exe: PathBuf, job: Prebuild, prompt: Option<crate::ai_prompt::Context>) -> Job {
    let screen = ScreenFiles { check: None, capture: None, ..job.screen.clone() };
    let fast17 = job.screen.fast17;
    launch(data, model, job.make, Some(exe), 0.5, Some(screen), false, fast17, false, job.expression.min(100), prompt, None, true, None, None, Box::new(move |data| prebuild_drafts(job, data).map(|(rx, p)| (rx, Some(p)))))
}

/// A page of a book export: where its parts are looked up and filed. They share the
/// reader's cache, so what was made while reading goes into the exported page as it
/// was seen, and what an export makes shows when the page is read.
pub struct Keep {
    /// The page in the cache's index.
    page: String,
    /// The page's pixels per pixel of the page as the reader loads it.
    scale: f64,
    width: f64,
    /// Make every part anew, from this noise; None: saved parts are taken.
    redo: Option<u64>,
    /// The variant of the parts the user chose for the page: these come before all.
    chosen: Option<String>,
}

impl Keep {
    /// `page`: the page's path as the reader names it; `original`: its picture;
    /// `redo`: saved parts are not taken but made anew, and replaced; `chosen`: see there.
    pub fn new(page: &Path, original: &crate::window::Frame, redo: bool, chosen: Option<String>) -> Self {
        let (width, height) = crate::prefetch::loaded_size(original.width, original.height);
        Self {
            page: page_id(&page.to_string_lossy(), width, height),
            scale: f64::from(original.width) / f64::from(width),
            width: f64::from(original.width),
            // The same noise would make the same motion again.
            redo: redo.then(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.as_millis() as u64)),
            chosen,
        }
    }

    /// The draft's rect on the page as the reader loads it.
    fn at(&self, d: &Draft) -> [f64; 4] {
        [(d.area.x as usize + d.rect.0) as f64, (d.area.y as usize + d.rect.1) as f64, d.rect.2 as f64, d.rect.3 as f64].map(|v| v / self.scale)
    }

    /// Where the parts saved for the page sit on it, in the page's own pixels: the
    /// drafts take these places (see `saved_rects`).
    pub fn rects(&self, data: &Path, variant: &str) -> Vec<[f64; 4]> {
        let Ok(cache) = crate::ai_cache::Cache::open(data) else { return Vec::new() };
        let on = |variant: &str| -> Vec<[f64; 4]> { filed_rects(&cache, &self.page, variant).into_iter().map(|r| r.map(|v| v * self.scale)).collect() };
        self.chosen.as_deref().map(on).filter(|rects| !rects.is_empty()).unwrap_or_else(|| on(variant))
    }

    /// A saved part of the draft: the one chosen for the page, else one filed on the
    /// page at the same place, under its key (`exact`), or of a near same draft.
    fn find(&self, d: &Draft, key: &str, variant: &str, exact: Option<Vec<u8>>, cache: Option<&crate::ai_cache::Cache>, db: Option<&crate::store::Store>) -> Option<Vec<u8>> {
        // Frames made while the page showed uncolored would gray a colored page.
        let suits = |raw: &Vec<u8>| is_gray(&d.clean) || decode(raw).is_some_and(|(_, _, _, frames)| frames.first().is_some_and(|f| !is_gray(f)));
        let to = self.at(d);
        let filed = |c: &crate::ai_cache::Cache, variant: &str| {
            let spot = Spot { page: self.page.clone(), rect: to, shift: (0, 0) };
            let (from, at) = on_page(c, &[(self.page.clone(), 0., 0., 1., self.width / self.scale)], &spot, variant)?;
            fit_raw(&c.peek(&from, variant)?, at, to)
        };
        if let Some(raw) = self.chosen.as_deref().and_then(|v| filed(cache?, &part_variant(v, d.face))).filter(suits) {
            return Some(raw);
        }
        if self.redo.is_some() {
            return None;
        }
        cache.and_then(|c| filed(c, variant)).filter(suits)
            .or_else(|| exact.filter(suits))
            .or_else(|| cache.and_then(|c| c.peek(&cached_with(&c.index, d, key, variant, false)?.0, variant)).filter(suits))
            .or_else(|| db.and_then(|s| cached_with(s, d, key, variant, false)).map(|found| found.1).filter(suits))
            .filter(|raw| raw_layout(raw).is_some())
    }

    /// Files a part made for the page. One made anew also takes the place of what
    /// was saved there, or the reader would go on showing that. `text`: see `Part::sent`.
    fn save(&self, c: &crate::ai_cache::Cache, d: &Draft, key: &str, variant: &str, raw: &[u8], text: Option<&str>) -> Result<(), String> {
        let at = self.at(d);
        c.put(key, variant, raw, &look(d))?;
        c.put_words(key, variant, text)?;
        if self.redo.is_some() {
            for (rect, old) in c.page_parts(&self.page, variant) {
                if old != key && overlap(&rect, &at) >= PAGE_OVERLAP {
                    c.replace(&old, variant, &fit_raw(raw, at, rect).ok_or("AI part unreadable")?)?;
                    c.put_words(&old, variant, text)?;
                }
            }
        }
        c.add_page_part(&self.page, variant, at, key)
    }
}

/// The AI parts of a page of a book export, drawn at the page's own size: saved
/// ones (`Keep`), else made and saved for the reader too. Parts come as
/// `Event::Part` / `CachedPart`, then `Finished`; RIFE's `Motion` for them until `Settled`.
pub fn export(data: PathBuf, model: Model, make: AiMake, exe: PathBuf, util: f32, drafts: mpsc::Receiver<Drafting>, fast17: bool, expression: u8, prompt: Option<crate::ai_prompt::Context>, keep: Keep) -> Job {
    launch(data, model, make, Some(exe), util, None, false, fast17, false, expression.min(100), prompt, None, false, Some(keep), None, Box::new(move |_| Ok((drafts, None))))
}

type Drafts = Box<dyn FnOnce(PathBuf) -> Result<(mpsc::Receiver<Drafting>, Option<Placed>), String> + Send>;

/// A screen a ComfyUI with a GPU of its own is making ahead now: its page files and the
/// variant. Held by that run's thread; several are under way at once.
struct MakingAhead {
    files: Vec<String>,
    variant: String,
}
static MAKING_AHEAD: std::sync::Mutex<Vec<std::sync::Weak<MakingAhead>>> = std::sync::Mutex::new(Vec::new());

fn making_ahead(files: &[String], variant: &str) -> Arc<MakingAhead> {
    let now = Arc::new(MakingAhead { files: files.to_vec(), variant: variant.to_owned() });
    let mut all = MAKING_AHEAD.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|m| m.strong_count() > 0);
    all.push(Arc::downgrade(&now));
    now
}

/// Whether these pages are being made ahead with the same settings right now.
fn is_made_ahead(files: &[String], variant: &str) -> bool {
    MAKING_AHEAD.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(std::sync::Weak::upgrade)
        .any(|m| m.variant == variant && m.files.len() == files.len() && files.iter().all(|f| m.files.contains(f)))
}

/// `hidden`: a prebuild (no previews or parts sent). `ahead`: only saved parts,
/// finished and sent, nothing filed or generated (see `ahead`). `keep`: a book
/// export's page (see `export`).
fn launch(data: PathBuf, model: Model, make: AiMake, exe: Option<PathBuf>, util: f32, screen: Option<ScreenFiles>, hidden: bool, fast17: bool, fresh: bool, expression: u8, prompt: Option<crate::ai_prompt::Context>, saved: Option<u64>, ahead: bool, keep: Option<Keep>, again: Option<Again>, drafts: Drafts) -> Job {
    let Again { noise, texts: typed } = again.unwrap_or_default();
    let expression = strength(&data, make, expression);
    let cancel = Arc::new(AtomicBool::new(false));
    let gpu_free = Arc::new(AtomicBool::new(false));
    let (tx, events) = mpsc::channel();
    let (stop, gpu) = (cancel.clone(), gpu_free.clone());
    let want = Arc::new(AtomicBool::new(false));
    let wanting = want.clone();
    let (leases, lease_rx) = mpsc::channel::<crate::gpu::Lease>();
    let gpu_error = Arc::new(AtomicBool::new(false));
    let failed = gpu_error.clone();
    let progress = Arc::new(AtomicU32::new(0));
    let meter = progress.clone();
    // Read once: the address stays the same for the whole run. A book export
    // hands over the tool of its own choice, also for a page with another place.
    let remote = make.comfy().then(|| Remote { address: comfy(), workflow: (!make.act()).then(|| own_workflow(&data, make.hq())).flatten(), hq: make.hq() || make.act(), act: make.act().then(|| data.clone()), shares_gpu: COMFY_SHARES_GPU.load(Ordering::Relaxed), seed: comfy_seed() });
    let own = remote.as_ref().map(|r| own_tag(r.workflow.as_deref().map(|text| crate::ai_prompt::digest(text.as_bytes())), r.seed)).unwrap_or_default();
    // A book export's new motion, or a preview's; else the user's own number.
    let seed = keep.as_ref().and_then(|k| k.redo).or(noise);
    let is_remote = remote.is_some();
    let making = Arc::new(AtomicBool::new(false));
    let busy = making.clone();
    let queued = Arc::new(AtomicBool::new(false));
    let behind = queued.clone();
    let problem = Arc::new(std::sync::Mutex::new(None));
    let why = problem.clone();
    let app = std::env::current_exe().ok();
    let exe = exe.and_then(|given| match &remote {
        Some(_) => app,
        None if app.as_ref() == Some(&given) => local_exe(&data),
        None => Some(given),
    });
    std::thread::spawn(move || {
        let drafting = std::time::Instant::now();
        let (drafts, given) = match drafts(data.clone()) {
            Ok(d) => d,
            Err(e) => {
                let _ = tx.send(Event::Log(format!("AI作り置き: 下絵を作れません（{e}）")));
                let _ = tx.send(Event::Finished);
                return;
            }
        };
        let Ok(Drafting::Count(total, note, saved_on_page)) = drafts.recv() else {
            let _ = tx.send(Event::Finished);
            return;
        };
        let faces = make.faces();
        let base_variant = model.variant(make, fast17);
        let tuned = saved.map_or_else(|| tuned_variant(base_variant, make, expression, prompt.as_ref(), &own), |id| chosen_variant(&data, base_variant, make, id));
        let variant = tuned.as_str();
        let say = |s: String| {
            let _ = tx.send(Event::Log(s));
        };
        if !note.is_empty() {
            say(format!("AIループ: {note}"));
        }
        say(format!("AIループ: 動きパーツ {total} 個（下絵の準備 {:.2}秒） [{}]", drafting.elapsed().as_secs_f32(), crate::test_switches::get().line()));
        let _ = tx.send(Event::Planned(total));
        let _ = tx.send(Event::SavedOnPage(saved_on_page));
        // Parts go to the AI cache (files + index); the main database is only
        // read for parts saved there before it.
        if fresh {
            say("AIループ: この画面だけ再生成（DB・AVI・途中保存は参照しません）".to_string());
        }
        let store = (!fresh).then(|| crate::store::Store::open(&data.join("ComiColorMate.sqlite3")).ok()).flatten();
        let cache = if fresh { None } else { match crate::ai_cache::Cache::open(&data) {
            Ok(c) => Some(c),
            Err(e) => {
                say(format!("AIループ: 保存場所を開けません {e}"));
                None
            }
        }};
        // `text`: the one the part was made with (`Part::sent`), filed with it.
        let save = |key: &str, raw: &[u8], d: &Draft, spot: Option<&Spot>, text: Option<Arc<str>>| {
            if ahead {
                return;
            }
            if let Some(c) = &cache {
                let variant = &*draft_variant(variant, d);
                let filed = match &keep {
                    Some(k) => k.save(c, d, key, variant, raw, text.as_deref()),
                    None => c.put(key, variant, raw, &look(d)).and_then(|()| c.put_words(key, variant, text.as_deref())).and_then(|()| match spot {
                        Some(s) => c.add_page_part(&s.page, variant, s.rect, key),
                        None => Ok(()),
                    }),
                };
                if let Err(e) = filed {
                    say(format!("AIループ: 保存に失敗 {e}"));
                }
            }
        };
        // Shared by every copy of the app for the lock; the files per process.
        let root = std::env::temp_dir().join("comicolormate-ai-loop");
        let normal_dir = root.join(std::process::id().to_string());
        let (mut scratch, dir, stop_file) = match run_files(normal_dir, fresh, remote.is_some()) {
            Ok(files) => files,
            Err(e) => {
                say(format!("AIループ: 作業用フォルダを作れません {e}"));
                let _ = tx.send(Event::Finished);
                return;
            }
        };
        let mut staged_preview = Vec::new();
        let pack = data.join(model.directory());
        let ckpt_dir = if fresh { dir.join("ckpt") } else {
            root.join(format!("{}-ckpt", if fast17 { variant } else { model.id() }))
        };
        // Checkpoints of parts left unfinished, by draft key; old ones go.
        if let Ok(rd) = std::fs::read_dir(&ckpt_dir) {
            for e in rd.flatten() {
                if e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(3 * 86400)) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let parts = drafts.iter().map_while(|m| match m {
            Drafting::Part(d) => Some(d),
            Drafting::Count(..) => None,
        });
        // Collect the guides, but do not show a provisional animation until a
        // lookup confirms the part has to be generated.
        let mut waiting = Vec::new();
        for (n, d) in parts.enumerate() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if d.eyes > 0 || d.mouths > 0 {
                say(format!("AIループ: パーツ{n} まばたき（目{}個） 口{}個", d.eyes, d.mouths));
            }
            if !hidden && !fresh && exe.is_none() {
                let part = Part { cue: d.cue, area: d.area, rect: d.rect, frame_ms: FRAME_MS, frames: preview(&d, true).into(), shown: std::time::Instant::now(), eyes: d.eye_rects.clone(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: is_remote };
                if tx.send(Event::Part(part)).is_err() {
                    return;
                }
            }
            if exe.is_some() {
                waiting.push(d);
            }
        }
        say(format!("AIループ: 下絵 {}個 {:.2}秒", waiting.len(), drafting.elapsed().as_secs_f32()));
        let Some(exe) = exe else {
            say("AIループ: 下絵のみ（AIなし）".to_string());
            let _ = tx.send(Event::Finished);
            return;
        };
        // Saved parts go on screen at once; the others go to the tool as one
        // batch (CLIP, the encoder, the stack and the decoder load once for all).
        let later = RifeLater::start(tx.clone(), stop.clone());
        // The parts' texts (`Part::sent`), as they are found or made.
        let texts = std::sync::Mutex::new(std::collections::HashMap::<usize, Arc<str>>::new());
        let text_of = |n: usize| texts.lock().unwrap_or_else(|e| e.into_inner()).get(&n).cloned();
        let heard = |n: usize, text: String| { texts.lock().unwrap_or_else(|e| e.into_inner()).insert(n, text.into()); };
        let show = |n: usize, d: &Draft, raw: &[u8], cached: bool| -> bool {
            if hidden {
                return true;
            }
            let Some((w, h, frame_ms, frames)) = decode(raw) else {
                say(format!("AIループ: パーツ{n} の結果を読めません"));
                return true;
            };
            let t = std::time::Instant::now();
            let frames: Arc<[Vec<u8>]> = if make.act() { finish_act(&frames, w, h, d) } else { finish(&frames, w, h, d, true) }.into();
            // Every part's in-between motion from RIFE where it is installed, with the
            // frames' times from its motion (interp::retime). The part goes on screen
            // first with v0.7.1's (the block matching for faces or the faster pack,
            // else none); RIFE's follows (RifeLater), at once if these frames had it
            // earlier in this run. `rife = off` in ccm-test.txt: v0.7.1's only.
            let rife = crate::test_switches::get().rife && crate::rife::installed();
            let print = frames_fingerprint(&frames, d.rect.2, d.rect.3);
            let (flows, times, mode, later_too): (Arc<[crate::interp::Flow]>, Vec<f32>, &str, bool) = match rife.then(|| rife_seen(print)).flatten() {
                Some((flows, motion)) => {
                    let times = rife_times(&motion);
                    (flows, times.clone(), if times.is_empty() { "RIFE (shown before), even times" } else { "RIFE (shown before), times from motion" }, false)
                }
                None if faces || fast17 => (crate::interp::flows(&frames, d.rect.2, d.rect.3).into(), Vec::new(), "block matching (v0.7.1)", rife),
                None => (Vec::new().into(), Vec::new(), "none (v0.7.1)", rife),
            };
            set_in_between(mode);
            say(format!("AIループ: パーツ{n} 仕上げ {:.2}秒 {}x{}→{}x{} 中割り {mode} [{}]", t.elapsed().as_secs_f32(), w, h, d.rect.2, d.rect.3, crate::test_switches::get().line()));
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            let part = Part { cue: d.cue, area: d.area, rect: d.rect, frame_ms, frames: frames.clone(), shown: std::time::Instant::now(), eyes: d.eye_rects.clone(), flows, times: times.into(), next: None, last_phase: 0., sent: text_of(n), pinned: is_remote };
            let sent = tx.send(if cached { Event::CachedPart(part) } else { Event::Part(part) }).is_ok();
            if sent && later_too {
                later.push(frames, d.rect.2, d.rect.3, print, n);
            }
            sent
        };
        // Where the screen's pages are (NeeView's page files drawn again): parts
        // are filed by page and found by page, whatever the capture's pixels.
        // A full exact hit already proves the current draft and motion match.
        // Don't reopen/decode the source pages merely to confirm its position.
        let exact_hits: Vec<_> = waiting.iter().map(|d| {
            let key = key(d);
            let raw = cache.as_ref().and_then(|c| c.read(&key, &draft_variant(variant, d))).filter(|raw| raw_layout(raw).is_some());
            (key, raw)
        }).collect();
        // Parts chosen for the page before they were filed by page are, once.
        let variants: Vec<_> = waiting.iter().map(|d| draft_variant(variant, d)).collect();
        let filed_by_page = saved.is_none() || cache.as_ref().is_some_and(|c| variants.iter().all(|v| c.index.peek_motion(PLACED, v).ok().flatten().is_some()));
        let all_exact = !hidden && filed_by_page && !exact_hits.is_empty() && exact_hits.iter().all(|(_, raw)| raw.is_some());
        let placed = if all_exact { None } else if given.is_some() { given } else { match (&screen, waiting.first()) {
            (Some(sf), Some(first)) => match place(sf, first) {
                Ok(p) => {
                    say(format!("AIループ: ページ位置 {}ページ ずれ({},{}) 差{:.1} 画面{}x{} ページ{:?}", p.pages.len(), p.fit.0, p.fit.1, p.fit.2, sf.width, sf.height,
                        p.pages.iter().map(|q| format!("{:.1},{:.1} 幅{:.1}", q.1, q.2, q.4)).collect::<Vec<_>>()));
                    if let Some((cues, whole)) = &sf.check {
                        let t = std::time::Instant::now();
                        let report = check_drafts(&p, cues, whole, make, &data, &waiting);
                        say(format!("AIループ: ②確認 {report} {:.2}秒", t.elapsed().as_secs_f32()));
                    }
                    Some(p)
                }
                Err(e) => {
                    say(format!("AIループ: ページ位置なし（{e}）"));
                    None
                }
            },
            _ => None,
        } };
        let spots: Vec<Option<Spot>> = waiting.iter().map(|d| placed.as_ref().and_then(|p| page_spot(p, d))).collect();
        // Only looked up (nothing new is filed by it): see locate_loose.
        let loose = if placed.is_none() && !all_exact && cache.is_some() { screen.as_ref().and_then(locate_loose) } else { None };
        let mut todo: Vec<(usize, Draft, String)> = Vec::new();
        let mut hits: Vec<(usize, Draft, Vec<u8>)> = Vec::new();
        // A part's saved motion, filed under this draft's own key and place as well.
        let find_saved = |n: usize, d: &Draft, key: &str, raw: Option<Vec<u8>>| -> Option<Vec<u8>> {
            let variant = &*draft_variant(variant, d);
            let spot = spots[n].as_ref();
            // (key found, frames, near look, in the AI cache, moved and scaled from -> to)
            let exact = raw.map(|raw| (key.to_owned(), raw, false, true, None));
            // Filed under its page at its place (made off screen, or the capture changed).
            let by_page = || {
                let (c, p, s) = (cache.as_ref()?, placed.as_ref()?, spot?);
                let (from, at) = on_page(c, &p.pages, s, variant)?;
                let to = [(d.area.x as usize + d.rect.0) as f64, (d.area.y as usize + d.rect.1) as f64, d.rect.2 as f64, d.rect.3 as f64];
                let raw = fit_raw(&c.read(&from, variant)?, at, to)?;
                say(format!("AIループ: パーツ{n} 同じページの保存 ずれ({:.0},{:.0}) 大きさ{:.3}倍", at[0] - to[0], at[1] - to[1], to[2] / at[2]));
                Some((from, raw, false, true, Some((at, to))))
            };
            let in_cache = || cache.as_ref().and_then(|c| cached(&c.index, d, key, variant).and_then(|(from, _, near)| c.read(&from, variant).filter(|raw| raw_layout(raw).is_some()).map(|raw| (from, raw, near, true, None))));
            let by_loose = || {
                let (c, pages) = (cache.as_ref()?, loose.as_ref()?);
                let s = loose_spot(pages, d)?;
                let (from, at) = on_page(c, pages, &s, variant)?;
                let to = [(d.area.x as usize + d.rect.0) as f64, (d.area.y as usize + d.rect.1) as f64, d.rect.2 as f64, d.rect.3 as f64];
                let raw = fit_raw(&c.read(&from, variant)?, at, to)?;
                say(format!("AIループ: パーツ{n} 同じページの保存（位置の確認なし） ずれ({:.0},{:.0}) 大きさ{:.3}倍", at[0] - to[0], at[1] - to[1], to[2] / at[2]));
                Some((from, raw, false, true, Some((at, to))))
            };
            let found = exact.or_else(by_page).or_else(in_cache).or_else(|| store.as_ref().and_then(|s| cached(s, d, key, variant)).filter(|(_, raw, _)| raw_layout(raw).is_some()).map(|(from, raw, near)| (from, raw, near, false, None))).or_else(by_loose);
            let (from, raw, near, moved, fit) = found?;
            if let Some(text) = cache.as_ref().filter(|_| make.act()).and_then(|c| c.words(&from, variant)) {
                heard(n, text);
            }
            say(format!("AIループ: パーツ{n} 保存データから{} {from}", if near { "（ほぼ同じ下絵）" } else { "" }));
            // Under this draft's own key too (with its look), so the next return finds
            // it at once: a link to the saved part (no second AVI); parts from the main
            // database move to the AI cache.
            let linked = || {
                let c = cache.as_ref().filter(|_| moved && !ahead)?;
                let filed = c.link(key, variant, &from, fit, &look(d)).and_then(|()| match spot {
                    Some(s) => c.add_page_part(&s.page, variant, s.rect, key),
                    None => Ok(()),
                });
                filed.map_err(|e| say(format!("AIループ: パーツ{n} リンクにできません（{e}）"))).ok()
            };
            if from != key || !moved {
                if linked().is_none() {
                    save(key, &raw, d, spot, text_of(n));
                }
            } else if let (Some(c), Some(s)) = (cache.as_ref().filter(|_| !ahead), spot) {
                // Found by its own key: filed again where it is on its page now. Parts
                // filed before the pages were found on screen sat where a centred page
                // would be, and no draft overlapped them (NOTES 2026-12-19).
                let filed = c.page_parts(&s.page, variant).into_iter().any(|(r, k)| k == key && (0..4).all(|i| (r[i] - s.rect[i]).abs() < 1.));
                if !filed {
                    let _ = c.add_page_part(&s.page, variant, s.rect, key);
                }
            }
            Some(raw)
        };
        for (n, (d, (key, raw))) in waiting.into_iter().zip(exact_hits).enumerate() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let variant = &*draft_variant(variant, &d);
            if let Some(k) = &keep {
                // Nothing found is filed or linked anywhere.
                match k.find(&d, &key, variant, raw, cache.as_ref(), store.as_ref()) {
                    Some(raw) => hits.push((n, d, raw)),
                    None => {
                        say(format!("AIループ: パーツ{n} 保存なし {key} rect={:?}", d.rect));
                        todo.push((n, d, key));
                    }
                }
                continue;
            }
            match find_saved(n, &d, &key, raw) {
                Some(raw) => hits.push((n, d, raw)),
                None => {
                    let spot = spots[n].as_ref();
                    let faceless = if is_remote && !faces && !d.face { " 顔なし" } else { "" };
                    say(format!("AIループ: パーツ{n} 保存なし {key} rect={:?}{}{faceless}", d.rect, if spot.is_some() { " ページ位置あり" } else { " 下絵で保存" }));
                    todo.push((n, d, key));
                }
            }
        }
        if let (Some(c), true) = (cache.as_ref().filter(|_| !ahead && !filed_by_page), !spots.is_empty() && spots.iter().all(Option::is_some)) {
            for v in &variants {
                let _ = c.index.put_motion(PLACED, v, b"1");
            }
        }
        // Cache hits are finalized in parallel and each is sent immediately,
        // rather than waiting for the slowest part or showing its draft first.
        if !hidden && !hits.is_empty() {
            let t = std::time::Instant::now();
            let shown = std::thread::scope(|sc| {
                let jobs: Vec<_> = hits.iter().map(|(n, d, raw)| {
                    let show = &show;
                    sc.spawn(move || show(*n, d, raw, true))
                }).collect();
                jobs.into_iter().fold(true, |ok, job| job.join().unwrap_or(false) && ok)
            });
            say(format!("AI cache: {} parts prepared in {:.2}s", hits.len(), t.elapsed().as_secs_f32()));
            if !shown || stop.load(Ordering::Relaxed) {
                return;
            }
        }
        drop(hits);
        if ahead {
            let _ = tx.send(Event::Finished);
            later.finish();
            let _ = tx.send(Event::Settled);
            return;
        }
        if !hidden && !fresh && keep.is_none() {
            for (_, d, _) in &todo {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let part = Part { cue: d.cue, area: d.area, rect: d.rect, frame_ms: FRAME_MS, frames: preview(d, true).into(), shown: std::time::Instant::now(), eyes: d.eye_rects.clone(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: is_remote };
                if tx.send(Event::Preview(part)).is_err() {
                    return;
                }
            }
        }
        // The largest first: they show the most.
        todo.sort_by_key(|(_, d, _)| std::cmp::Reverse(d.rect.2 * d.rect.3));
        // The tool stays up for the batch, holding the turn; it goes when the
        // app's own GPU work wants the GPU (the rest again from the checkpoints).
        // Dropped in order: the tool, the turn, then the GPU back to the app.
        // Not kept warm for an export: its next page is colored first, which clears it.
        // A ComfyUI with a GPU of its own: no turn to take, nothing of the app's
        // to move off it and no stopping for the app's GPU work. On this PC's GPU
        // it is like the tool.
        let own_gpu = remote.as_ref().is_some_and(|r| !r.shares_gpu);
        let page_files = screen.as_ref().map(|s| s.files.as_slice()).unwrap_or_default();
        let ahead_now = (own_gpu && hidden && !todo.is_empty()).then(|| making_ahead(page_files, variant));
        // This page is being made ahead right now: its parts are taken as they are done,
        // the app does not stop them meanwhile (comes_first). What is then still missing
        // is made below.
        if own_gpu && !hidden && !fresh && keep.is_none() && is_made_ahead(page_files, variant) {
            say(format!("AIループ: 先に作っている途中のページです。残り{}個をそこから受け取ります", todo.len()));
            loop {
                let going = is_made_ahead(page_files, variant);
                let mut left = Vec::new();
                for (n, d, key) in std::mem::take(&mut todo) {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    match find_saved(n, &d, &key, None) {
                        Some(raw) => if !show(n, &d, &raw, false) {
                            return;
                        },
                        None => left.push((n, d, key)),
                    }
                }
                todo = left;
                if todo.is_empty() || !going {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        let always = AtomicBool::new(true);
        let gpu_free = if own_gpu { &always } else { &*gpu };
        let warm = (remote.is_none() && model == Model::AniSora && faces && !fast17 && prompt.is_none() && keep.is_none() && noise.is_none())
            .then(|| WarmKey { exe: exe.clone(), pack: pack.clone(), stop: stop_file.clone(),
                util: util.to_bits(), expression });
        busy.store(remote.is_some() && !todo.is_empty(), Ordering::Relaxed);
        let mut server: Option<WorkerTurn> = if todo.is_empty() { None }
            else { take_warm_worker(warm.as_ref()) };
        while !todo.is_empty() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if server.is_some() && !gpu_free.load(Ordering::Relaxed) {
                server = None;
            }
            if server.is_none() {
                meter.store(0, Ordering::Relaxed);
                let turn = if own_gpu { None } else {
                    let Some((turn, lease, waited)) = wait_turn(&root, &gpu, &stop, &wanting, &lease_rx) else {
                        return;
                    };
                    if waited > 1. {
                        say(format!("AIループ: GPUの空き待ち {waited:.1}秒"));
                    }
                    Some((turn, lease))
                };
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::remove_file(&stop_file);
                match Server::spawn(&exe, model, &pack, &stop_file, faces, fast17, util, expression, prompt.as_ref(), warm.is_some(), seed, remote.as_ref()) {
                    Ok(s) => server = Some((s, turn)),
                    Err(e) => {
                        say(format!("AIループ: ツールを起動できません {e}"));
                        break;
                    }
                }
            }
            let started = std::time::Instant::now();
            let left = todo.len();
            let count = left.min(BATCH);
            let mut handled = Vec::new();
            let mut gone = false;
            let r = run_batch(&mut server.as_mut().unwrap().0, &dir, &ckpt_dir, &todo[..count], &stop, gpu_free, &stop_file, own_gpu && hidden, &typed, &why, &|fraction| {
                behind.store(fraction.is_none(), Ordering::Relaxed);
                let Some(fraction) = fraction else { return };
                // Retries have fewer parts and can start from a checkpoint.
                let p = (total.saturating_sub(left) as f32 + count as f32 * fraction) / total.max(1) as f32;
                meter.fetch_max(((p * 1000.) as u32).max(1), Ordering::Relaxed);
            }, &mut |j, res| {
                let (n, d, key) = &todo[j];
                handled.push(j);
                // Hold the last reported worker percent while finishing
                // and saving; the view keeps it below 100 until done.
                match res {
                    Ok(raw) => {
                        say(format!("AIループ: パーツ{n} 作成 {:.1}秒（{count}個まとめて） rect={:?}", started.elapsed().as_secs_f32(), d.rect));
                        // What the picture shows is not for every log: with the test switches only.
                        if let Some(words) = crate::test_switches::measuring().then(|| std::fs::read_to_string(dir.join(format!("part{n}-ai.words"))).ok()).flatten() {
                            say(format!("AIループ: パーツ{n} おまかせの文 {words}"));
                        }
                        if let Some(text) = make.act().then(|| std::fs::read_to_string(dir.join(format!("part{n}-ai.sent"))).ok()).flatten() {
                            heard(*n, text);
                        }
                        // On screen first: saving encodes an AVI and writes it.
                        gone = !show(*n, d, &raw, false);
                        save(key, &raw, d, spots[*n].as_ref(), text_of(*n));
                        if hidden && stop.load(Ordering::Relaxed) {
                            // Nobody takes this run's messages any more.
                            crate::record(&data.join("ComiColorMate.log"), &format!("AI作り置き: 中断の前にできあがりが近かったパーツ{n}を保存しました"));
                        }
                        if fresh {
                            let path = dir.join(format!("save-part-{n}.rgb"));
                            if raw_layout(&raw).is_some() && std::fs::write(&path, &raw).is_ok() {
                                staged_preview.push((key.clone(), path, look(d), spots[*n].clone(), d.face, text_of(*n)));
                            }
                        }
                        !gone
                    }
                    Err(e) => {
                        say(format!("AIループ: パーツ{n} 失敗 {e}"));
                        true
                    }
                }
            });
            if gone {
                return;
            }
            handled.sort_unstable();
            handled.dedup();
            let answered = handled.len() == count;
            for j in handled.into_iter().rev() {
                todo.remove(j);
            }
            match r {
                // The next ones follow.
                Ok(()) if answered => {}
                Ok(()) => {
                    say(format!("AIループ: 残り{}個 ツールから結果が来ません", todo.len()));
                    break;
                }
                Err(e) => {
                    server = None;
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if e == YIELDED {
                        say(format!("AIループ: {YIELDED}（残り{}個を途中から再開します）", todo.len()));
                        continue;
                    }
                    say(format!("AIループ: 残り{}個 失敗 {e}", todo.len()));
                    if gpu_fatal(&e) {
                        if e.contains("VRAM不足") {
                            *why.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::i18n::tr("GPUの専用VRAMの空きが足りず、AIの動きを作れませんでした。VRAMを使うほかのアプリを閉じてから、もう一度お試しください。").to_owned());
                        }
                        failed.store(true, Ordering::Relaxed);
                        // Going on hung the GPU again for every part (3 TDRs, NOTES 2026-12-18 15:23).
                        say("AIループ: GPUエラーのため、このページの残りのパーツは作りません".to_string());
                    } else if remote.is_some() {
                        // Not reached, refused or timed out: every other page would come
                        // out without its parts too.
                        failed.store(true, Ordering::Relaxed);
                    }
                    break;
                }
            }
        }
        if let (Some(key), Some(turn)) = (warm, server.take()) {
            if todo.is_empty() && turn.0.weights_cached && !stop.load(Ordering::Relaxed)
                && gpu.load(Ordering::Relaxed) {
                park_warm_worker(key, turn, Duration::from_secs(6));
            }
        }
        drop(server);
        drop(ahead_now);
        busy.store(false, Ordering::Relaxed);
        behind.store(false, Ordering::Relaxed);
        if fresh && total != 0 && staged_preview.len() == total && !stop.load(Ordering::Relaxed) {
            if let Some(scratch) = scratch.take() {
                let _ = tx.send(Event::Saveable(Box::new(PreviewSave { _scratch: scratch, base: base_variant, parts: staged_preview })));
            }
        }
        // The parts are done; RIFE may still wait for the warm tool to leave the GPU
        // (6 s). A new version is shown, and the next page made, without waiting for it.
        let _ = tx.send(Event::Finished);
        later.finish();
        let _ = tx.send(Event::Settled);
    });
    Job { model, progress, cancel, gpu_free, want, leases, events, gpu_error, remote: is_remote, making, queued, problem }
}

/// The variant of the parts made with a text or an expression of the user's, and with
/// what they changed of ComfyUI's recipe (`comfy_tag`).
pub fn tuned_variant(base: &str, make: AiMake, expression: u8, prompt: Option<&crate::ai_prompt::Context>, own: &str) -> String {
    if make.comfy() {
        // A text and the expression both count there.
        let text = prompt.map(|p| format!("-text{:016x}", p.id)).unwrap_or_default();
        // ("-expr" once, when every strength was made alike.)
        let lively = if expression > 0 { format!("-live{expression}") } else { String::new() };
        return format!("{base}{text}{lively}{own}");
    }
    match prompt {
        Some(prompt) => format!("{base}-text{:016x}", prompt.id),
        None if expression > 0 => format!("{base}-expr{expression}"),
        None => base.to_owned(),
    }
}

/// The variant of the parts chosen for a page ("このページに保存").
pub fn saved_variant(base: &str, id: u64) -> String {
    format!("{base}-page-{id:016x}")
}

/// What the parts chosen for a page were made as, and the name they are under (that of
/// those with a face): parts are made and named another way since some were chosen,
/// and a page's old number does not say where they were made. None when they are gone.
pub fn chosen_parts(data: &Path, id: u64) -> Option<(AiMake, String)> {
    let names = crate::ai_cache::Cache::selected_names(data, id);
    let name = names.iter().find(|n| !n.contains("-noface-")).or(names.first())?;
    let make = if name.starts_with("ai-loop-comfy-act-") { AiMake::ComfyAct } else {
        AiMake::from_parts(name.starts_with("ai-loop-comfy-"), name.contains("-face-"), name.contains("-hq-"))
    };
    let beside = BODY_VARIANTS.iter().find_map(|(body, noface)| name.strip_prefix(noface).map(|rest| format!("{body}{rest}")));
    Some((make, beside.unwrap_or_else(|| name.clone())))
}

/// The variant of the parts chosen for a page made as `make`, now under `base`.
pub fn chosen_variant(data: &Path, base: &str, make: AiMake, id: u64) -> String {
    chosen_parts(data, id).filter(|(made, _)| *made == make).map_or_else(|| saved_variant(base, id), |(_, name)| name)
}

pub struct PreviewSave {
    _scratch: RerunScratch,
    base: &'static str,
    /// Key, raw frames, look, place on its page, shows a face (`part_variant`), its text.
    parts: Vec<(String, PathBuf, Vec<u8>, Option<Spot>, bool, Option<Arc<str>>)>,
}

impl PreviewSave {
    // Each save gets its own namespace. The caller changes the page's pointer
    // only after every part is on disk, so a failed save preserves the prior one.
    pub fn persist(&self, data: &Path, id: u64) -> Result<(), String> {
        let cache = crate::ai_cache::Cache::open(data)?;
        let chosen = saved_variant(self.base, id);
        let mut seen: std::collections::HashMap<&str, &Path> = std::collections::HashMap::new();
        for (key, path, look, spot, face, text) in &self.parts {
            let variant = part_variant(&chosen, *face);
            let raw = std::fs::read(path).map_err(|_| "preview part missing")?;
            if let Some(previous) = seen.insert(key, path) {
                if std::fs::read(previous).map_err(|_| "preview part missing")? != raw {
                    return Err("preview parts had a duplicate identity".into());
                }
            } else {
                cache.put_selected(key, &variant, &raw, look)?;
                cache.put_words(key, &variant, text.as_deref())?;
                if let Some(spot) = spot {
                    // By page too, for a book export.
                    cache.add_page_part(&spot.page, &variant, spot.rect, key)?;
                }
            }
        }
        if self.parts.iter().all(|part| part.3.is_some()) {
            for part in &self.parts {
                cache.index.put_motion(PLACED, &part_variant(&chosen, part.4), b"1")?;
            }
        }
        Ok(())
    }
}

#[test]
fn selected_preview_keeps_exact_frames_and_older_selection_on_failure() {
    let root = std::env::temp_dir().join(format!("ccm-preview-save-test-{}", std::process::id()));
    let guard = RerunScratch::create(&root).unwrap();
    let data = guard.0.join("data");
    let dir = RerunScratch::create(&root).unwrap();
    let raw = encode_raw(2, 2, 70, &[vec![82; 12], vec![97; 12]]);
    let staged = dir.0.join("test.rgb");
    std::fs::write(&staged, &raw).unwrap();
    let preview = PreviewSave { _scratch: dir, base: "ai-loop-test", parts: vec![("a".into(), staged.clone(), vec![0; 8], Some(Spot { page: "page/a".into(), rect: [1., 2., 3., 4.], shift: (0, 0) }), true, Some("she waves".into()))] };
    let cache = crate::ai_cache::Cache::open(&data).unwrap();
    if let Err(error) = preview.persist(&data, 12) {
        assert!(error.contains("ディスク"), "{error}");
    } else {
        let old = saved_variant("ai-loop-test", 12);
        assert_eq!(cache.read("a", &old), Some(raw.clone()));
        assert_eq!(cache.words("a", &old).as_deref(), Some("she waves"));
        assert_eq!(cache.page_parts("page/a", &old), [([1., 2., 3., 4.], "a".to_owned())]);
        std::fs::write(&staged, b"bad").unwrap();
        assert!(preview.persist(&data, 13).is_err());
        assert_eq!(cache.read("a", &old), Some(raw));
        assert!(cache.read("a", &saved_variant("ai-loop-test", 13)).is_none());
        cache.retire_selected(12);
        assert!(cache.read("a", &old).is_none());
    }
    drop(cache);
    drop(preview);
    let _ = std::fs::remove_dir_all(&data);
    drop(guard);
    let _ = std::fs::remove_dir(root);
}

/// A run's private scratch if it has one, its work folder and its stop file.
/// Runs on this PC take turns (the lock file), so they share one folder and, for
/// the warm worker that keeps the path it was started with, one stop file.
/// ComfyUI's runs take no turn: a page, the make-ahead and an export may be under
/// way at once, each with its own drafts and stop file.
fn run_files(shared: PathBuf, fresh: bool, remote: bool) -> std::io::Result<(Option<RerunScratch>, PathBuf, PathBuf)> {
    let scratch = if fresh || remote { Some(RerunScratch::create(&shared)?) } else { None };
    let dir = scratch.as_ref().map_or_else(|| shared.clone(), |s| s.0.clone());
    let stop_file = if remote { dir.join("stop") } else { shared.join("stop") };
    Ok((scratch, dir, stop_file))
}

#[test]
fn comfyui_runs_share_no_drafts_and_no_stop_file() {
    let shared = std::env::temp_dir().join(format!("ccm-run-files-{}", std::process::id()));
    let (page, ahead) = (run_files(shared.clone(), false, true).unwrap(), run_files(shared.clone(), false, true).unwrap());
    let rerun = run_files(shared.clone(), true, true).unwrap();
    let all = [&page, &ahead, &rerun];
    for (i, a) in all.iter().enumerate() {
        assert!(a.1.is_dir() && a.1 != shared && a.2.starts_with(&a.1));
        assert!(all[..i].iter().all(|b| a.1 != b.1 && a.2 != b.2));
    }
    // One stopped, its files gone: the others' stay.
    std::fs::write(&page.2, b"").unwrap();
    std::fs::write(ahead.1.join("part1.gif"), b"ahead").unwrap();
    assert!(!ahead.2.exists() && !rerun.2.exists());
    let gone = page.1.clone();
    drop(page);
    assert!(!gone.exists() && ahead.1.join("part1.gif").exists());
    // This PC's runs keep the shared folder and stop file.
    let (scratch, dir, stop) = run_files(shared.clone(), false, false).unwrap();
    assert!(scratch.is_none() && dir == shared && stop == shared.join("stop"));
    let (scratch, dir, stop) = run_files(shared.clone(), true, false).unwrap();
    assert!(scratch.is_some() && dir != shared && stop == shared.join("stop"));
    drop((scratch, ahead, rerun));
    let _ = std::fs::remove_dir(shared);
}

/// Private scratch, isolated from both regular checkpoint memory and AVI data.
struct RerunScratch(PathBuf);

impl RerunScratch {
    fn create(parent: &std::path::Path) -> std::io::Result<Self> {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let p = parent.join(format!("rerun-{stamp}-{}", SERIAL.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(parent)?;
        std::fs::create_dir(&p)?;
        Ok(Self(p))
    }
}

impl Drop for RerunScratch {
    fn drop(&mut self) {
        // After the worker and GPU lease drop, remove only files in this run's
        // private directory and its own checkpoint folder. No recursive sweep.
        for dir in [self.0.join("ckpt"), self.0.clone()] {
            for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                if f.file_type().is_ok_and(|t| t.is_file()) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[test]
fn rerun_scratch_is_private_and_never_removes_neighbor_cache() {
    let parent = std::env::temp_dir().join(format!("ccm-rerun-test-{}", std::process::id()));
    let guard = RerunScratch::create(&parent).unwrap();
    let path = guard.0.clone();
    let other = RerunScratch::create(&parent).unwrap();
    assert_ne!(path, other.0);
    let neighbor = other.0.join("keep.avi");
    std::fs::write(&neighbor, b"keep").unwrap();
    std::fs::create_dir(path.join("ckpt")).unwrap();
    std::fs::write(path.join("ckpt/part.ckpt"), b"temp").unwrap();
    std::fs::write(path.join("part0-ai.rgb"), b"temp").unwrap();
    drop(guard);
    assert!(!path.exists());
    assert_eq!(std::fs::read(&neighbor).unwrap(), b"keep");
    drop(other);
    let _ = std::fs::remove_dir(parent);
}

/// Reserve one unit for startup and one for saving and finishing the raw frames.
fn worker_progress(line: &str) -> Option<f32> {
    let (done, total) = line.strip_prefix("PROGRESS ")?.split_once(' ')?;
    let (done, total) = (done.parse::<u32>().ok()?, total.parse::<u32>().ok()?);
    (total > 0 && done <= total).then(|| (1. + done as f32) / (2. + total as f32))
}

/// A running tool with the turn (the lock file) and the GPU, dropped in that order.
/// (ComfyUI takes no turn and no GPU.)
type WorkerTurn = (Server, Option<(std::fs::File, crate::gpu::Lease)>);
/// Where ComfyUI is, which quality, and the user's own workflow and seed if there are some.
struct Remote {
    address: String,
    /// Its text: what was read is what is sent and what the parts are named by.
    workflow: Option<String>,
    seed: Option<u64>,
    /// The higher quality's sizes and time limits.
    hq: bool,
    /// The motion is left to the AI; the app's data folder, for the tagger.
    act: Option<PathBuf>,
    /// On this PC's GPU: parts take the app's turn for it, as this PC's tool.
    shares_gpu: bool,
}

/// Where the user's own workflow of this quality is, in the app's data folder.
pub fn workflow_path(data: &Path, hq: bool) -> PathBuf {
    data.join("comfyui").join(if hq { "workflow_hq.json" } else { "workflow.json" })
}

/// The user's own workflow, unless it says the same as the built-in one.
pub fn own_workflow(data: &Path, hq: bool) -> Option<String> {
    let bytes = std::fs::read(workflow_path(data, hq)).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned()).filter(|text| !crate::comfy::is_standard(text, hq))
}

/// The user's own seed for ComfyUI; 0 is none (the workflow's own).
static COMFY_SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn set_comfy_seed(seed: u64) {
    COMFY_SEED.store(seed, Ordering::Relaxed);
}
pub fn comfy_seed() -> Option<u64> {
    Some(COMFY_SEED.load(Ordering::Relaxed)).filter(|seed| *seed != 0)
}

/// Names the parts of a changed recipe apart from the standard's; "" for the standard.
fn own_tag(workflow: Option<u64>, seed: Option<u64>) -> String {
    if workflow.is_none() && seed.is_none() {
        return String::new();
    }
    format!("-own{:016x}", crate::ai_prompt::digest(format!("{workflow:?} {seed:?}").as_bytes()))
}

/// The user's own workflow in use: its name for the parts, and what it takes or why it
/// cannot be used.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    digest: u64,
    pub takes: Result<crate::comfy::Takes, crate::comfy::Flaw>,
}

/// None: the built-in one. Asked often: the file is read again only when it changed.
pub fn own_state(data: &Path, hq: bool) -> Option<Own> {
    type Read = (PathBuf, std::time::SystemTime, u64, Option<Own>);
    static READ: std::sync::Mutex<[Option<Read>; 2]> = std::sync::Mutex::new([None, None]);
    let path = workflow_path(data, hq);
    let m = path.metadata().ok()?;
    let (at, size) = (m.modified().ok()?, m.len());
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    let slot = &mut read[usize::from(hq)];
    if let Some((_, _, _, own)) = slot.as_ref().filter(|(p, t, s, _)| (p, *t, *s) == (&path, at, size)) {
        return own.clone();
    }
    let own = own_workflow(data, hq).map(|text| Own { digest: crate::ai_prompt::digest(text.as_bytes()), takes: crate::comfy::inspect(&text) });
    *slot = Some((path, at, size, own.clone()));
    own
}

/// `own_state` of the workflow this choice uses. What is left to the AI has the built-in one only.
pub fn own_for(data: &Path, make: AiMake) -> Option<Own> {
    if make.act() { None } else { own_state(data, make.hq()) }
}

/// Whether the app's words and strength reach where the parts are made: not into a
/// workflow of the user's without a place for them.
pub fn takes_words(data: &Path, make: AiMake) -> bool {
    !make.comfy() || own_for(data, make).is_none_or(|own| own.takes.is_ok_and(|takes| takes.words))
}

/// The strength of blinks and mouths as it takes effect there, the drafts' mouths included.
/// Left to the AI, the words from the picture say what the face does.
pub fn strength(data: &Path, make: AiMake, expression: u8) -> u8 {
    if expression > 0 && !make.act() && takes_words(data, make) { expression.min(100) } else { 0 }
}

/// What the user changed of ComfyUI's recipe, as the parts are named by it.
pub fn comfy_tag(data: &Path, make: AiMake) -> String {
    if !make.comfy() {
        return String::new();
    }
    own_tag(own_for(data, make).map(|own| own.digest), comfy_seed())
}
#[derive(PartialEq)]
struct WarmKey {
    exe: PathBuf,
    pack: PathBuf,
    stop: PathBuf,
    util: u32,
    expression: u8,
}
struct WarmWorker {
    key: WarmKey,
    turn: WorkerTurn,
    deadline: std::time::Instant,
}
static WARM_WORKER: std::sync::Mutex<Option<WarmWorker>> = std::sync::Mutex::new(None);

fn take_warm_worker(key: Option<&WarmKey>) -> Option<WorkerTurn> {
    let mut warm = WARM_WORKER.lock().ok()?.take()?;
    if std::time::Instant::now() >= warm.deadline || key != Some(&warm.key) {
        return None;
    }
    if let Some((_, lease)) = &mut warm.turn.1 {
        lease.set_parked(false);
    }
    Some(warm.turn)
}

// Called before other ComiColorMate GPU work waits for the existing lease.
// Drop the worker first, then the turn file, then the lease.
pub(crate) fn clear_warm_worker() {
    let warm = WARM_WORKER.lock().ok().and_then(|mut slot| slot.take());
    drop(warm);
}

fn park_warm_worker(key: WarmKey, mut turn: WorkerTurn, ttl: Duration) {
    if let Some((_, lease)) = &mut turn.1 {
        lease.set_parked(true);
    }
    let deadline = std::time::Instant::now() + ttl;
    let old = WARM_WORKER.lock().unwrap().replace(WarmWorker { key, turn, deadline });
    drop(old);
    // Don't keep GPU allocations indefinitely while waiting for a page turn.
    if std::thread::Builder::new().spawn(move || {
        std::thread::sleep(ttl);
        let expired = WARM_WORKER.lock().ok().and_then(|mut slot| {
            if slot.as_ref().is_some_and(|entry| entry.deadline <= deadline) { slot.take() } else { None }
        });
        drop(expired);
    }).is_err() {
        clear_warm_worker();
    }
}

/// How long ComfyUI's last parts took (`crate::comfy::Pace`), for the next bridge.
static PACE: std::sync::Mutex<crate::comfy::Pace> = std::sync::Mutex::new([None; 2]);

/// The tool running resident (--serve) for a page's parts: one job line per
/// part, "JOB ok" / "JOB error ..." back. Dropping it closes its input (it
/// ends by itself), or kills it after 3 s (`leave_limit` for a ComfyUI on this
/// PC's GPU: killing the bridge would not take ComfyUI off the GPU).
struct Server {
    weights_cached: bool,
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    lines: mpsc::Receiver<String>,
    pack: PathBuf,
    /// Where ComfyUI is.
    address: Option<String>,
    /// The bridge to ComfyUI, not the tool.
    remote: bool,
    /// How long one part may take.
    part_limit: Duration,
    /// Set for a ComfyUI on this PC's GPU: how long it may take to leave the GPU
    /// once asked to stop, before the app's own work gets it back.
    leave_limit: Option<Duration>,
}

/// The bridge's "MISSING kind name" line in the screen's language.
fn missing_text(line: &str) -> Option<String> {
    let (kind, name) = line.strip_prefix(crate::comfy::MISSING)?.trim().split_once(' ')?;
    Some(crate::i18n::trf(match kind {
        "workflow" => return Some(crate::comfy::Flaw::explain(name)),
        "refused" => "ComfyUIがワークフローを受け付けませんでした: {}",
        "failed" => "ComfyUIで作っている途中にエラーが出ました: {}",
        "node" => "ComfyUIにノード「{}」がありません。docs\\comfyui の手引きを見て追加してください。",
        "model" => "ComfyUIにモデル「{}」がありません。docs\\comfyui の手引きを見て入れてください。",
        _ => return None,
    }, &[&name]))
}

/// The tool went down with the GPU (92: its wait for the GPU timed out, else an abort in the
/// Vulkan code): from now on it rests between GPU calls (gpu-rest.txt, see ai-loop/src/pace.rs).
fn note_gpu_crash(pack: &Path, code: Option<i32>) {
    if matches!(code, Some(92 | 3) | Some(-1073740791)) {
        let _ = std::fs::write(pack.join("gpu-rest.txt"), "0 *\n");
    }
}

impl Server {
    fn spawn(exe: &Path, model: Model, pack: &Path, stop_file: &Path, faces: bool, fast17: bool, util: f32, expression: u8, prompt: Option<&crate::ai_prompt::Context>, warm: bool, seed: Option<u64>, remote: Option<&Remote>) -> Result<Self, String> {
        use std::io::BufRead;
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        let mut command = std::process::Command::new(exe);
        if let Some(remote) = remote {
            command.arg(crate::comfy::FLAG).arg(&remote.address).arg("--stop-file").arg(stop_file);
            if faces { command.arg(crate::comfy::FACE); }
            if remote.hq { command.arg(crate::comfy::HQ); }
            if let Some(data) = &remote.act { command.arg(crate::comfy::ACT).arg(data); }
            if remote.shares_gpu { command.arg(crate::comfy::FREE); }
            if let Some(workflow) = &remote.workflow {
                let path = stop_file.with_file_name("workflow.json");
                std::fs::write(&path, workflow).map_err(|e| e.to_string())?;
                command.arg("--workflow").arg(path);
            }
            if let Some(words) = prompt { command.arg(crate::comfy::WORDS).arg(&words.path); }
            if expression > 0 { command.arg("--expression").arg(expression.to_string()); }
            if let Some(seed) = seed.or(remote.seed) { command.arg("--seed").arg(seed.to_string()); }
            command.arg(crate::comfy::CLIENT).arg(crate::comfy_progress::client());
            command.arg(crate::comfy::PACE).arg(crate::comfy::pace_text(&PACE.lock().unwrap_or_else(|e| e.into_inner())));
        } else {
            if let Some(prompt) = prompt { command.arg("--ani-custom-text").arg(&prompt.path); }
            if let Some(seed) = seed { command.arg("--seed").arg(seed.to_string()); }
            if warm { command.env("CCM_FFN_REUSE", "1"); }
            else { command.env_remove("CCM_FFN_REUSE"); }
            command
                // AniSora at 75 % GPU duty (a PC reset at ~90 %, NOTES 2026-12-18);
                // it stops between GPU calls once the stop file is there.
                .args(["--serve", "--no-wait", "--raw", "--whole", "--engine", model.id(), "--util"])
                .arg(format!("{:.2}", util.clamp(0.3, model.gpu_duty(false))))
                .arg("--pack")
                .arg(pack)
                .arg("--stop-file")
                .arg(stop_file)
                .args(if faces { &["--face"][..] } else { &[] })
                .args(if fast17 { &["--fast17"][..] } else { &[] })
                .args(if expression > 0 { vec!["--ani-expression".to_string(), expression.to_string()] } else { Vec::new() });
        }
        let mut child = command
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no tool output")?;
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let part_limit = if remote.is_some_and(|r| r.hq) { HQ_PART_TIMEOUT } else { PART_TIMEOUT };
        Ok(Self { child, stdin, lines, weights_cached: false, pack: pack.to_path_buf(), address: remote.map(|r| r.address.clone()), remote: remote.is_some(), part_limit, leave_limit: remote.filter(|r| r.shares_gpu).map(|_| crate::comfy::LEAVE_LIMIT) })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let started = std::time::Instant::now();
        while started.elapsed() < self.leave_limit.unwrap_or(Duration::from_secs(3)) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One part's draft (GIF) and clean picture (PNG) for the tool. `indexed`: for the
/// ComfyUI bridge, the GIF's colors uncompressed (gif_record::encode_indexed).
static IN_BETWEEN: std::sync::Mutex<&str> = std::sync::Mutex::new("no AI part yet");
fn set_in_between(mode: &'static str) {
    *IN_BETWEEN.lock().unwrap_or_else(|e| e.into_inner()) = mode;
}
/// How the last AI part shown got its in-between motion, for the fps line.
pub fn in_between() -> &'static str {
    *IN_BETWEEN.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_draft(dir: &Path, n: usize, d: &Draft, indexed: bool) -> Result<(PathBuf, PathBuf), String> {
    // Page-sized drafts shrunk first: the tool reads all of the GIF into memory.
    let (w, h) = (d.rect.2, d.rect.3);
    let s = (TOOL_MAX as f32 / w.max(h) as f32).min(1.);
    let (tw, th) = (((w as f32 * s).round() as usize).max(32), ((h as f32 * s).round() as usize).max(32));
    let small = |img: &[u8]| if (tw, th) == (w, h) { img.to_vec() } else { shrink(img, w, h, tw, th) };
    let clip = crate::gif_record::Clip { width: tw, height: th, frames: d.frames.iter().map(|f| small(f)).collect() };
    let (gif, bytes) = if indexed {
        (dir.join(format!("part{n}.keys")), crate::gif_record::encode_indexed(&clip)?)
    } else {
        (dir.join(format!("part{n}.gif")), crate::gif_record::encode(&clip)?)
    };
    std::fs::write(&gif, bytes).map_err(|e| e.to_string())?;
    let png = dir.join(format!("part{n}.png"));
    image::RgbImage::from_raw(tw as u32, th as u32, small(&d.clean))
        .ok_or("clean image size")?
        .save(&png)
        .map_err(|e| e.to_string())?;
    Ok((gif, png))
}

/// One part's line of a batch: "GIF PNG OUT CKPT", the tool's. Only the ComfyUI
/// bridge receives the extra fields for visible faces, motion cues and a text typed for it.
fn job_line(paths: [&Path; 4], noface: bool, faces: usize, motions: &[String], text: Option<&str>) -> String {
    let [gif, png, base, ckpt] = paths.map(|p| p.display().to_string());
    let noface = if noface { format!("\t{}", crate::comfy::NO_FACE) } else { String::new() };
    let faces = if faces < 2 { String::new() } else { format!("\t{}{faces}", crate::comfy::FACES) };
    let motions = if motions.is_empty() { String::new() } else { format!("\t{}{}", crate::comfy::MOTIONS, motions.join(",")) };
    // "[act] She …": how it is to move goes apart; with nothing after it the text is automatic.
    let (play, text) = text.map(crate::scene_words::Play::unmark).unwrap_or_default();
    let play = play.and_then(crate::comfy::play_field).map(|f| format!("\t{f}")).unwrap_or_default();
    let text = if text.is_empty() { String::new() } else { format!("\t{}", crate::comfy::text_field(text)) };
    format!("{gif}\t{png}\t{base}\t{ckpt}{noface}{faces}{motions}{play}{text}\n")
}

/// Sends the parts to the tool as one batch and hands each over as the tool
/// reports it: `part(index in todo, raw frames or its error)`; false stops.
/// `nearly`: when the page changed, a part ComfyUI has nearly done is still finished.
/// `typed`: the texts typed for some of the parts (`Again`).
#[allow(clippy::too_many_arguments)]
fn run_batch(server: &mut Server, dir: &Path, ckpt_dir: &Path, todo: &[(usize, Draft, String)], stop: &AtomicBool, gpu_free: &AtomicBool, stop_file: &Path, nearly: bool, typed: &[(PartAt, Arc<str>)], problem: &std::sync::Mutex<Option<String>>, progress: &dyn Fn(Option<f32>), part: &mut dyn FnMut(usize, Result<Vec<u8>, String>) -> bool) -> Result<(), String> {
    use std::io::Write;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    server.weights_cached = false;
    // Left by a batch that ended just as it was asked to stop, it would end this
    // one at once (a warm worker is not started anew). The turn is ours here.
    let _ = std::fs::remove_file(stop_file);
    let mut batch = format!("BATCH\t{}\n", todo.len());
    let mut outs = Vec::new();
    // A few at a time: building one GIF's palettes takes 0.2 to 1.4 s, and the GPU
    // waits for the last of them.
    let mut written = Vec::with_capacity(todo.len());
    for few in todo.chunks(4) {
        std::thread::scope(|sc| {
            // `comfy_fast = off` in ccm-test.txt: GIF drafts, as in v0.7.1.
            let indexed = server.remote && crate::test_switches::get().comfy_fast;
            let jobs: Vec<_> = few.iter().map(|(n, d, _)| sc.spawn(move || write_draft(dir, *n, d, indexed))).collect();
            jobs.into_iter().try_for_each(|j| {
                written.push(j.join().unwrap_or_else(|_| Err("下絵を書き出せません".into()))?);
                Ok::<_, String>(())
            })
        })?;
    }
    for ((n, d, key), (gif, png)) in todo.iter().zip(written) {
        let base = dir.join(format!("part{n}-ai"));
        let out = base.with_extension("rgb");
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(base.with_extension("sent"));
        // The denoise state after each step, by draft: a part stopped for the GPU goes on from there.
        let ckpt = ckpt_dir.join(format!("{}.ckpt", key.rsplit('/').next().unwrap_or(key)));
        let (noface, faces, motions) = if server.remote { (!d.face, d.faces, d.motions.as_slice()) } else { (false, 1, &[][..]) };
        let text = typed_for(typed, d.cue, d.rect).filter(|_| server.remote);
        batch += &job_line([&gif, &png, &base, &ckpt], noface, faces, motions, text);
        outs.push(out);
    }
    let mut notices = crate::comfy_progress::Notices::new(server.address.as_deref(), todo.len());
    let stdin = server.stdin.as_mut().ok_or("tool input closed")?;
    stdin.write_all(batch.as_bytes()).and_then(|_| stdin.flush()).map_err(|e| format!("ツールに渡せません: {e}"))?;
    // A part takes over a minute; a stuck tool must not hold the GPU (and the prefetch) for good.
    let mut started = std::time::Instant::now();
    let limit = server.part_limit * todo.len().max(1) as u32;
    // When the page changed or the app wants the GPU: the stop file, then up to 10 s for the tool to stop
    // (longer for a ComfyUI on this PC's GPU, which nothing here can end).
    let leave = server.leave_limit.unwrap_or(Duration::from_secs(10));
    let mut asked: Option<std::time::Instant> = None;
    let why = || if stop.load(Ordering::Relaxed) { "ページが変わったので中止".to_string() } else { YIELDED.to_string() };
    loop {
        if asked.is_none() && (stop.load(Ordering::Relaxed) || !gpu_free.load(Ordering::Relaxed)) {
            // Put in place whole: the bridge takes an empty one as "at once".
            let new = stop_file.with_extension("new");
            let kind = if nearly { crate::comfy::NEARLY } else { b"" };
            if std::fs::write(&new, kind).and_then(|()| std::fs::rename(&new, stop_file)).is_err() {
                let _ = std::fs::write(stop_file, b"");
            }
            asked = Some(std::time::Instant::now());
        }
        if asked.is_some_and(|t| t.elapsed() > leave) {
            return Err(why());
        }
        if started.elapsed() > limit {
            return Err(format!("{}秒たっても終わらないので中止", limit.as_secs()));
        }
        let line = server.lines.recv_timeout(Duration::from_millis(100));
        if let Some(notices) = &mut notices {
            if let Ok(line) = &line {
                notices.line(line);
            }
            progress(notices.fraction());
        }
        match line {
            Ok(line) if line == "FFN cached" => server.weights_cached = true,
            // Others' parts come first (the bridge limits how long).
            Ok(line) if line == crate::comfy::QUEUED => started = std::time::Instant::now(),
            Ok(line) if line.starts_with(crate::comfy::TOOK) => {
                if let Some(pace) = crate::comfy::parse_pace(&line[crate::comfy::TOOK.len()..]) {
                    *PACE.lock().unwrap_or_else(|e| e.into_inner()) = pace;
                }
            }
            Ok(line) if line.starts_with("PROGRESS ") && notices.is_none() => {
                if let Some(f) = worker_progress(&line) {
                    progress(Some(f));
                }
            }
            // "PART i ok" / "PART i error ..."
            Ok(line) if line.starts_with("PART ") => {
                let mut f = line[5..].splitn(3, ' ');
                let Some(j) = f.next().and_then(|v| v.parse::<usize>().ok()).filter(|&j| j < todo.len()) else { continue };
                let res = if f.next() == Some("ok") {
                    std::fs::read(&outs[j]).map_err(|e| format!("{}: {e}", outs[j].display()))
                } else {
                    Err(f.next().unwrap_or("").to_string())
                };
                if res.is_err() { server.weights_cached = false; }
                if !part(j, res) {
                    return Err("中止".into());
                }
            }
            // What the server lacks, before its "JOB error".
            Ok(line) if line.starts_with(crate::comfy::MISSING) => {
                if let Some(text) = missing_text(&line) {
                    *problem.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
                }
            }
            Ok(line) if line.starts_with("JOB ok") => return Ok(()),
            Ok(line) if line.starts_with("JOB error") => return Err(if asked.is_some() { why() } else { line }),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            // 90: free RAM, 91: VRAM guard (see ai-loop/README.md).
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let code = server.child.wait().ok().and_then(|s| s.code());
                note_gpu_crash(&server.pack, code);
                return Err(if asked.is_some() { why() } else { format!("ツールが終了しました（終了コード {code:?}）") });
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_12_gb_card_needs_the_fast_files_and_a_larger_one_does_not() {
        for card in [12.58, 12.87] {
            assert_eq!(Model::AniSora.fits(card, || true), Ok(()));
            assert!(Model::AniSora.fits(card, || false).is_err_and(|e| e.contains("高速版にする")));
        }
        assert!(Model::AniSora.fits(11.81, || true).is_err_and(|e| e.contains("12GB以上")));
        assert!(Model::AniSora.too_large_for(8.59) && !Model::AniSora.too_large_for(12.87));
        for card in [13.0, 17.16] {
            assert_eq!(Model::AniSora.fits(card, || false), Ok(()));
        }
        assert_eq!(Model::Wan13B.fits(8.5, || false), Ok(()));
    }

    #[test]
    fn only_a_gpu_crash_makes_the_tool_rest() {
        let dir = std::env::temp_dir().join(format!("ccm-gpu-crash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for code in [None, Some(0), Some(1), Some(90), Some(91), Some(101)] {
            note_gpu_crash(&dir, code);
        }
        assert!(!dir.join("gpu-rest.txt").exists());
        note_gpu_crash(&dir, Some(0xC000_0409_u32 as i32));
        assert_eq!(std::fs::read_to_string(dir.join("gpu-rest.txt")).unwrap(), "0 *\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn warm_worker_reuses_matching_jobs_and_releases_gpu_on_expiry_or_demand() {
        use std::os::windows::process::CommandExt;
        let key = |expression| WarmKey { exe: "worker".into(), pack: "pack".into(),
            stop: "stop".into(), util: 0.75f32.to_bits(), expression };
        let start = || {
            let child = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "exit", "0"]).creation_flags(0x0800_0000).spawn().unwrap();
            let (_tx, lines) = mpsc::channel();
            let worker = Server { weights_cached: true, child, stdin: None, lines, pack: PathBuf::new(), address: None, remote: false, part_limit: PART_TIMEOUT, leave_limit: None };
            (worker, Some((std::fs::File::open(std::env::current_exe().unwrap()).unwrap(), crate::gpu::lend())))
        };
        let long = Duration::from_secs(1);
        park_warm_worker(key(0), start(), long);
        assert!(crate::gpu::lent() && !crate::gpu::lent_busy());
        let got = take_warm_worker(Some(&key(0))).unwrap();
        assert!(crate::gpu::lent());
        assert!(crate::gpu::lent_busy(), "taken over: generating again");
        drop(got);
        assert!(!crate::gpu::lent());

        park_warm_worker(key(0), start(), long);
        assert!(take_warm_worker(Some(&key(1))).is_none());
        assert!(!crate::gpu::lent());

        park_warm_worker(key(0), start(), long);
        crate::gpu::wait_returned();
        assert!(!crate::gpu::lent());
        assert!(take_warm_worker(Some(&key(0))).is_none());

        // The next batch counts as busy, whatever became of the parked one.
        let next = crate::gpu::lend();
        assert!(crate::gpu::lent_busy());
        drop(next);

        park_warm_worker(key(0), start(), Duration::from_millis(25));
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while crate::gpu::lent() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!crate::gpu::lent());
        assert!(take_warm_worker(Some(&key(0))).is_none());
    }

    #[test]
    fn a_face_is_one_whose_box_lies_half_in_the_part() {
        let part = [100., 100., 100., 100.];
        assert!(!shows_face(part, &[]));
        // Any one of a face's box, an eye or a mouth counts: a face the finder saw
        // no open eyes in blinks and speaks too.
        let face = [(120, 120, 40, 40)];
        let (eye, mouth) = (Eye::turned(130., 130., 8., 5., 0., 320, 240, [0; 4], [0; 4]), Mouth { x: 140, y: 150, w: 12, h: 6 });
        let boxes = |faces: &[(usize, usize, usize, usize)], eyes: &[Eye], mouths: &[Mouth]| face_word_boxes(faces.iter().copied(), eyes, mouths).collect::<Vec<_>>();
        assert!(boxes(&[], &[], &[]).is_empty());
        assert_eq!(boxes(&face, &[], &[]), face);
        assert_eq!(boxes(&[], &[eye], &[]), [(eye.x, eye.y, eye.w, eye.h)]);
        assert_eq!(boxes(&[], &[], &[mouth]), [(140, 150, 12, 6)]);
        assert!(shows_face(part, &[[120., 120., 40., 40.]]));
        assert!(shows_face(part, &[[0., 0., 10., 10.], [80., 120., 40., 40.]]), "half in");
        assert!(!shows_face(part, &[[79., 120., 40., 40.]]), "less than half in");
        assert!(!shows_face(part, &[[200., 100., 40., 40.]]), "beside it");
    }

    #[test]
    fn the_drafts_shut_eye_is_not_laid_over_the_ais() {
        // A part whose draft turns black over the eye while it blinks; the AI's stays grey.
        let (w, h) = (16, 16);
        let grey = vec![128u8; w * h * 3];
        let drafts: Vec<_> = (0..FRAMES).map(|k| {
            let mut f = grey.clone();
            if blink_amount(k) > 0. {
                for y in 2..6 {
                    f[(y * w + 2) * 3..(y * w + 6) * 3].fill(0);
                }
            }
            f
        }).collect();
        let d = Draft { cue: 0, area: Area { x: 0, y: 0, w: w as u32, h: h as u32 }, rect: (0, 0, w, h), clean: grey.clone(), frames: drafts, eyes: 1, mouths: 0, eye_rects: vec![(2, 2, 4, 4)], whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        // 28 as made now; 64 as in parts kept for a page.
        for n in [28, 64] {
            let out = finish(&vec![grey.clone(); n], w, h, &d, true);
            let shut = (0..n).find(|&o| blink_amount(direct_frame(o, n, FRAMES)) == 1.).unwrap();
            assert!(out[shut][(3 * w + 3) * 4] > 60, "{n}");
        }
    }

    #[test]
    fn a_guessed_head_is_a_face_only_with_eyes_in_it() {
        let eye = |x: f32, y: f32| Eye::turned(x, y, 8., 5., 0., 320, 240, [0; 4], [0; 4]);
        let mouth = |x, y| Mouth { x, y, w: 12, h: 6 };
        let (sure, weak, guess) = (((10, 10, 60, 60), 82), ((100, 10, 60, 60), 43), ((200, 10, 60, 60), 0));
        let boxes = [sure, weak, guess];
        assert_eq!(sure_faces(boxes.into_iter(), &[]), [sure.0]);
        assert_eq!(sure_faces(boxes.into_iter(), &[eye(215., 35.), eye(245., 35.)]), [sure.0, guess.0]);
        // A mouth on a belly (no eyes over it) opens no more.
        let left = mouths_in(&[sure.0], vec![mouth(34, 55), mouth(124, 55), mouth(224, 55)]);
        assert_eq!(left.iter().map(|m| m.x).collect::<Vec<_>>(), [34]);
    }

    #[test]
    fn only_parts_that_hardly_show_are_left_to_the_app() {
        // A screen of 2707 x 1714: the 8 smallest parts of a page measured, and the next.
        for (part, small) in [((96, 134), true), ((120, 167), true), ((144, 144), true), ((224, 159), false), ((192, 268), false)] {
            assert_eq!(tiny(part, 2707, 1714), small, "{part:?}");
        }
        // A strip is not judged by its height.
        assert!(!tiny((120, 120), 400, 3200));
    }

    /// At 0 the drafts are what they were; the widest mouth keeps its rows in order.
    #[test]
    fn the_strength_opens_comfyuis_drafts_mouths_wider() {
        for make in AiMake::ALL {
            assert_eq!(mouth_strength(make, 0), 1.);
            assert_eq!(mouth_strength(make, 100) > 1., make.comfy());
        }
        // Rows of rising brightness: they stay in order however wide the mouth.
        let (w, h) = (80, 120);
        let img: Vec<u8> = (0..h).flat_map(|y| [y as u8 * 2; 4].repeat(w)).collect();
        let mouths = [Mouth { x: 25, y: 40, w: 30, h: 20 }];
        let column = |f: f32| -> Vec<u8> { open_mouth(&img, w, &mouths, f).chunks_exact(4 * w).map(|row| row[40 * 4]).collect() };
        let (usual, wide) = (column(1.), column(mouth_strength(AiMake::ComfyBody, 100)));
        assert!(wide.windows(2).all(|r| r[0] <= r[1]), "{wide:?}");
        assert!(wide[60] < usual[60] && usual[60] < 120);
    }

    /// What the screen says has no effect has none, and back at the standard workflow the
    /// standard's motion is found again.
    #[test]
    fn a_workflow_without_a_place_for_words_gets_no_strength_and_the_standard_words_are_no_other_text() {
        use crate::ai_prompt::{choose, context};
        let data = std::env::temp_dir().join(format!("ccm-takes-{}", std::process::id()));
        std::fs::create_dir_all(data.join("comfyui")).unwrap();
        let [face, no_face] = crate::comfy::Words::STANDARD.map(|w| w.trim().to_owned());
        let standard = choose(&data, &crate::comfy::Words { face: face.clone(), no_face: no_face.clone() }, None).unwrap().unwrap();
        let half = choose(&data, &crate::comfy::Words { face: "smile".into(), no_face }, None).unwrap().unwrap();
        let smile = choose(&data, &crate::comfy::Words { face: "smile".into(), ..Default::default() }, None).unwrap().unwrap();
        let name = |make: AiMake, id, e| tuned_variant(COMFY_BODY, make, strength(&data, make, e), context(&data, id, make).as_ref(), "");
        let (body, hq) = (AiMake::ComfyBody, *AiMake::ALL.iter().find(|m| m.hq()).unwrap());
        assert_eq!(name(body, standard, 0), COMFY_BODY);
        assert_eq!(name(body, half, 0), name(body, smile, 0));
        assert_ne!(name(body, smile, 0), COMFY_BODY);
        // A workflow of the user's that takes words: the standard ones can be asked for.
        let own = crate::comfy::standard_workflow(false).replace("\"CCM seed\"", "\"my seed\"");
        std::fs::write(workflow_path(&data, false), &own).unwrap();
        assert_ne!(name(body, standard, 0), COMFY_BODY);
        assert_eq!(strength(&data, body, 50), 50);
        // The other quality's is still the built-in one.
        assert_eq!(name(hq, standard, 0), COMFY_BODY);
        // One that takes none.
        std::fs::write(workflow_path(&data, false), own.replace("\"CCM prompt\"", "\"my prompt\"")).unwrap();
        assert_eq!(name(body, smile, 50), COMFY_BODY);
        assert_eq!((strength(&data, body, 50), strength(&data, hq, 50), strength(&data, AiMake::LocalBody, 50)), (0, 50, 50));
        let _ = std::fs::remove_dir_all(data);
    }

    /// Another name makes what was saved anew: only what the user changed has one.
    #[test]
    fn what_the_user_changed_of_comfyuis_recipe_is_filed_apart() {
        let text = crate::ai_prompt::Context { id: 0xab, path: PathBuf::new() };
        let comfy = |expression, prompt, own: &str| tuned_variant(COMFY_BODY, AiMake::ComfyBody, expression, prompt, own);
        assert_eq!(comfy(0, None, &own_tag(None, None)), COMFY_BODY);
        assert_eq!(comfy(40, None, ""), "ai-loop-comfy-1-live40");
        let own = [own_tag(Some(1), None), own_tag(Some(2), None), own_tag(None, Some(1)), own_tag(Some(1), Some(1))];
        let names: std::collections::HashSet<String> = own.iter().map(|own| comfy(0, None, own))
            .chain([comfy(0, None, ""), comfy(41, None, ""), comfy(0, Some(&text), ""), comfy(41, Some(&text), "")]).collect();
        assert_eq!(names.len(), 8);
        // Those without a face keep all of it.
        assert_eq!(part_variant(&comfy(41, Some(&text), &own[0]), false), comfy(41, Some(&text), &own[0]).replace(COMFY_BODY, COMFY_NOFACE));
        // This PC's names are as they were.
        let local = Model::AniSora.variant(AiMake::LocalBody, false);
        assert_eq!(tuned_variant(local, AiMake::LocalBody, 30, None, ""), format!("{local}-expr30"));
        assert_eq!(tuned_variant(local, AiMake::LocalBody, 30, Some(&text), ""), format!("{local}-text00000000000000ab"));
    }

    #[test]
    fn comfyui_parts_without_a_face_are_filed_apart() {
        for (variant, without) in [
            ("ai-loop-comfy-1", "ai-loop-comfy-noface-1"),
            ("ai-loop-comfy-1-expr40", "ai-loop-comfy-noface-1-expr40"),
            ("ai-loop-comfy-1-page-0000000000000007", "ai-loop-comfy-noface-1-page-0000000000000007"),
            // The higher quality's, apart from the usual ones.
            ("ai-loop-comfy-hq-6", "ai-loop-comfy-hq-noface-6"),
            ("ai-loop-comfy-hq-6-page-0000000000000007", "ai-loop-comfy-hq-noface-6-page-0000000000000007"),
        ] {
            assert_eq!(part_variant(variant, true), variant);
            assert_eq!(part_variant(variant, false), without);
            assert_eq!(part_variant(without, false), without);
        }
        assert_eq!(Model::AniSora.variant(AiMake::ComfyBody, false), COMFY_BODY);
        // ComfyUI's face crops without open eyes too; this PC's stay as they are.
        assert_eq!(part_variant(Model::AniSora.variant(AiMake::ComfyFaces, false), false), "ai-loop-comfy-face-noface-1");
        let faces = Model::AniSora.variant(AiMake::LocalFaces, false);
        assert_eq!(part_variant(faces, false), faces);
        let local = Model::AniSora.variant(AiMake::LocalBody, false);
        assert_eq!(part_variant(local, false), local);
    }

    #[test]
    fn only_the_comfyui_bridge_is_told_of_a_part_without_a_face() {
        let paths = ["a.gif", "a.png", "a-ai", "a.ckpt"].map(Path::new);
        assert_eq!(job_line(paths, false, 1, &[], None), "a.gif\ta.png\ta-ai\ta.ckpt\n");
        assert_eq!(job_line(paths, false, 2, &[], None), "a.gif\ta.png\ta-ai\ta.ckpt\tfaces=2\n");
        assert_eq!(job_line(paths, true, 0, &[], None), "a.gif\ta.png\ta-ai\ta.ckpt\tnoface\n");
        assert_eq!(job_line(paths, false, 2, &["slide_bar:left~303".into(), "ice_bar:body:down~400".into()], None), "a.gif\ta.png\ta-ai\ta.ckpt\tfaces=2\tmotions=slide_bar:left~303,ice_bar:body:down~400\n");
        assert_eq!(job_line(paths, true, 0, &["hip_bob".into()], None), "a.gif\ta.png\ta-ai\ta.ckpt\tnoface\tmotions=hip_bob\n");
        // One line, whatever was typed.
        assert_eq!(job_line(paths, false, 1, &[], Some("[act] She waves.")), "a.gif\ta.png\ta-ai\ta.ckpt\tplay=act\ttext=\"She waves.\"\n");
        assert_eq!(job_line(paths, false, 1, &[], Some("[act] ")), "a.gif\ta.png\ta-ai\ta.ckpt\tplay=act\n");
        assert_eq!(job_line(paths, false, 1, &[], Some("She\twaves.\nSlowly.")), "a.gif\ta.png\ta-ai\ta.ckpt\ttext=\"She\\u0009waves.\\u000aSlowly.\"\n");
    }

    #[test]
    fn a_typed_text_goes_to_its_own_part() {
        let texts: Vec<(PartAt, Arc<str>)> = vec![((0, (0, 0, 100, 100)), "left".into()), ((0, (120, 0, 100, 100)), "right".into()), ((2, (0, 0, 50, 50)), "below".into())];
        assert_eq!(typed_for(&texts, 0, (120, 0, 100, 100)), Some("right"));
        assert_eq!(typed_for(&texts, 0, (2, 0, 100, 100)), Some("left"));
        assert_eq!(typed_for(&texts, 0, (60, 0, 100, 100)), None);
        assert_eq!(typed_for(&texts, 1, (0, 0, 100, 100)), None);
        assert_eq!(typed_for(&texts, 2, (0, 0, 50, 50)), Some("below"));
    }

    #[test]
    fn each_choice_keeps_the_name_its_parts_were_saved_under() {
        // Another name makes everything saved so far anew. (ComfyUI's usual ones
        // went back to 1 with the recipe those were made by.)
        assert_eq!(AiMake::ALL.map(|make| Model::AniSora.variant(make, false)), [
            "ai-loop-anisora-face-2", "ai-loop-anisora-2", "ai-loop-comfy-face-1", "ai-loop-comfy-1", "ai-loop-comfy-hq-6", "ai-loop-comfy-act-27",
        ]);
        assert_eq!(part_variant(COMFY_ACT, false), "ai-loop-comfy-act-noface-27");
        for n in 1..=9 {
            assert_eq!(faceless(&format!("ai-loop-comfy-act-{n}")), Some(format!("ai-loop-comfy-act-noface-{n}")));
        }
    }

    #[test]
    fn reader_selects_anisora_even_with_a_wan_pack_present() {
        let root = std::env::temp_dir().join(format!("ccm-ani-selection-{}", std::process::id()));
        let wan = root.join(Model::Wan13B.directory());
        let ani = root.join(Model::AniSora.directory());
        std::fs::create_dir_all(&wan).unwrap();
        std::fs::write(wan.join("manifest.txt"), b"test").unwrap();
        assert_eq!(Model::installed(&root), None);
        std::fs::create_dir_all(&ani).unwrap();
        std::fs::write(ani.join("manifest.txt"), b"test").unwrap();
        assert_eq!(Model::installed(&root), Some(Model::AniSora));
        let _ = std::fs::remove_file(wan.join("manifest.txt"));
        let _ = std::fs::remove_file(ani.join("manifest.txt"));
        for dir in [&wan, &ani, &root] { let _ = std::fs::remove_dir(dir); }
    }

    #[test]
    fn gentle_mode_paces_both_models() {
        assert_eq!(Model::Wan13B.gpu_duty(false), 1.);
        assert_eq!(Model::Wan13B.gpu_duty(true), 0.5);
        assert_eq!(Model::AniSora.gpu_duty(false), 0.75);
        assert_eq!(Model::AniSora.gpu_duty(true), 0.5);
    }

    #[test]
    fn saved_animation_is_first_without_draft_or_worker() {
        let dir = std::env::temp_dir().join(format!("ccm-ai-cache-first-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = Model::AniSora;
        let frame = vec![90; 32 * 32 * 3];
        let d = Draft { cue: 0, area: Area { x: 0, y: 0, w: 32, h: 32 }, rect: (0, 0, 32, 32),
            clean: frame.clone(), frames: vec![frame.clone(); 2], eyes: 0, mouths: 0,
            eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let cache = crate::ai_cache::Cache::open(&dir).unwrap();
        cache.put(&key(&d), model.variant(AiMake::LocalBody, false), &encode_raw(32, 32, 80, &[frame.clone(), frame]), &look(&d)).unwrap();
        drop(cache);
        let (tx, rx) = mpsc::channel();
        tx.send(Drafting::Count(1, String::new(), 0)).unwrap();
        tx.send(Drafting::Part(d)).unwrap();
        drop(tx);
        let job = start(dir.clone(), model, AiMake::LocalBody, Some(dir.join("worker-does-not-exist.exe")), rx, 0.75, None, false, false, 0, None, None, None);
        let mut cache_parts = 0;
        loop {
            match job.events.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
                Event::Planned(n) => assert_eq!(n, 1),
                Event::SavedOnPage(n) => assert_eq!(n, 0),
                Event::CachedPart(p) => {
                    assert_eq!(p.frames.len(), 2);
                    cache_parts += 1;
                }
                Event::Finished => break,
                Event::Log(_) => {}
                _ => panic!("cache hit must not present a draft or run the worker"),
            }
        }
        assert_eq!(cache_parts, 1);
        assert!(!job.wants_gpu());
    }

    #[test]
    fn a_book_export_and_the_reader_share_their_parts() {
        let data = std::env::temp_dir().join(format!("ccm-ai-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        let model = Model::AniSora;
        let variant = model.variant(AiMake::LocalBody, false);
        let solid = |colour: [u8; 3]| colour.repeat(64 * 64);
        // A page larger than the reader loads it: its rects there are halves.
        let original = crate::window::Frame { width: 400, height: 3200, rgb: vec![200; 400 * 3200 * 3] };
        let page = data.join("sample.zip").join("1.png");
        assert_eq!(crate::prefetch::loaded_size(400, 3200), (200, 1600));
        let draft = |colour: [u8; 3], y: usize| Draft { cue: 0, area: Area { x: 0, y: 0, w: 400, h: 3200 }, rect: (100, y, 64, 64),
            clean: solid(colour), frames: vec![solid(colour); 2], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let part = |colour: [u8; 3]| encode_raw(64, 64, 80, &[solid(colour), solid(colour)]);
        // The reader's: one under the draft's key, one filed on the page, and one
        // made while the page showed uncolored.
        let (same, filed, gray, missing) = (draft([200, 90, 60], 100), draft([60, 160, 200], 800), draft([90, 200, 90], 1600), draft([160, 60, 200], 2400));
        let reader = crate::ai_cache::Cache::open(&data).unwrap();
        reader.put(&key(&same), variant, &part([200, 90, 60]), &look(&same)).unwrap();
        reader.put("ai-loop/32x32-other", variant, &encode_raw(32, 32, 80, &[[60u8, 160, 200].repeat(32 * 32)]), b"look").unwrap();
        let reader_page = page_id(&page.to_string_lossy(), 200, 1600);
        reader.add_page_part(&reader_page, variant, [50., 400., 32., 32.], "ai-loop/32x32-other").unwrap();
        reader.put(&key(&gray), variant, &part([90, 90, 90]), &look(&gray)).unwrap();
        let files = |folder: &Path| {
            let mut found: Vec<_> = std::fs::read_dir(folder.join("ai-cache").join(variant)).unwrap()
                .map(|f| f.unwrap().file_name()).collect();
            found.sort();
            found
        };
        let before = files(&data);
        let run_with = |drafts: Vec<Draft>, redo: bool| {
            let (tx, rx) = mpsc::channel();
            tx.send(Drafting::Count(drafts.len(), String::new(), 0)).unwrap();
            drafts.into_iter().for_each(|d| tx.send(Drafting::Part(d)).unwrap());
            drop(tx);
            export(data.clone(), model, AiMake::LocalBody, data.join("worker-does-not-exist.exe"), 0.5, rx, false, 0, None, Keep::new(&page, &original, redo, None))
        };
        let run = |drafts| run_with(drafts, false);
        // The parts found arrive, and whether the tool then waits for the GPU.
        let found = |job: &Job| {
            let mut found = Vec::new();
            let until = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                assert!(std::time::Instant::now() < until);
                match job.events.recv_timeout(Duration::from_millis(100)) {
                    Ok(Event::CachedPart(p)) => found.push((p.rect.1, p.frames[0][..3].to_vec())),
                    Ok(Event::Finished) => return (found, false),
                    Ok(Event::Planned(_) | Event::SavedOnPage(_) | Event::Log(_)) => {}
                    Ok(_) => panic!("no draft is shown and nothing is generated"),
                    Err(mpsc::RecvTimeoutError::Timeout) if job.wants_gpu() => return (found, true),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(e) => panic!("{e}"),
                }
            }
        };
        let job = run(vec![same, filed, gray, missing]);
        let (mut parts, waits) = found(&job);
        parts.sort();
        drop(job);
        assert!(waits, "what is not saved is left to the AI tool");
        assert_eq!(parts.iter().map(|p| p.0).collect::<Vec<_>>(), [100, 800]);
        // BGRA of the part filed on the page: not the gray one, not a draft.
        assert!(parts[1].1[0] > 120 && parts[1].1[2] < 120, "{:?}", parts[1].1);
        // What is only looked up files nothing: no file, no index entry.
        assert_eq!(files(&data), before);
        assert_eq!(reader.page_parts(&reader_page, variant).len(), 1);
        assert!(reader.index.peek_motion(&key(&draft([60, 160, 200], 800)), variant).unwrap().is_none());
        // What an export made is found again by the next one, under the draft's key
        // and, when the colors came out a little otherwise, by its place on the page.
        let made = draft([160, 60, 200], 2400);
        Keep::new(&page, &original, false, None).save(&reader, &made, &key(&made), variant, &part([160, 60, 200]), None).unwrap();
        for colour in [[160, 60, 200], [20, 220, 20]] {
            let job = run(vec![draft(colour, 2400)]);
            let (parts, waits) = found(&job);
            assert_eq!((parts.len(), waits), (1, false));
        }
        // The reader finds it there too, in the pixels of the page as it loads it.
        let spot = Spot { page: reader_page.clone(), rect: [50., 1200., 32., 32.], shift: (0, 0) };
        let (from, at) = on_page(&reader, &[(reader_page.clone(), 0., 0., 1., 200.)], &spot, variant).unwrap();
        assert_eq!((from, at), (key(&made), [50., 1200., 32., 32.]));
        // Without the saved ones everything is made anew, and takes their place.
        let again = || draft([60, 160, 200], 800);
        assert_eq!(found(&run_with(vec![again()], true)), (Vec::new(), true));
        // Its text goes with it, for the reader who finds the part by the older key too.
        reader.put_words("ai-loop/32x32-other", variant, Some("the text before")).unwrap();
        for text in [Some("she waves"), None] {
            Keep::new(&page, &original, true, None).save(&reader, &again(), &key(&again()), variant, &part([10, 200, 10]), text).unwrap();
            let old = decode(&reader.peek("ai-loop/32x32-other", variant).unwrap()).unwrap().3;
            assert!(old[0][1] > 150 && old[0][0] < 60, "{:?}", &old[0][..3]);
            for key in ["ai-loop/32x32-other", &key(&again())] {
                assert_eq!(reader.words(key, variant).as_deref(), text, "{key}");
            }
        }
        assert_eq!(reader.page_parts(&reader_page, variant).len(), 3);
        // The motion chosen for the page comes first, also when all else is made anew.
        let chosen = saved_variant(variant, 7);
        reader.put_selected("ai-loop/32x32-chosen", &chosen, &encode_raw(32, 32, 80, &[[90u8, 30, 220].repeat(32 * 32)]), b"look").unwrap();
        reader.add_page_part(&reader_page, &chosen, [50., 400., 32., 32.], "ai-loop/32x32-chosen").unwrap();
        for redo in [false, true] {
            let keep = Keep::new(&page, &original, redo, Some(chosen.clone()));
            let raw = keep.find(&again(), &key(&again()), variant, None, Some(&reader), None).unwrap();
            assert_eq!(decode(&raw).unwrap().3[0][..3], [90, 30, 220]);
            assert_eq!(keep.find(&made, &key(&made), variant, None, Some(&reader), None).is_some(), !redo);
            assert_eq!(keep.rects(&data, variant), [[100., 800., 64., 64.]]);
        }
        drop(reader);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn ahead_sends_saved_parts_only_and_files_or_generates_nothing() {
        let dir = std::env::temp_dir().join(format!("ccm-ai-ahead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = Model::AniSora;
        let variant = model.variant(AiMake::LocalBody, false);
        let draft = |shade: u8, x: u32| {
            let frame = vec![shade; 32 * 32 * 3];
            Draft { cue: 0, area: Area { x, y: 0, w: 32, h: 32 }, rect: (0, 0, 32, 32),
                clean: frame.clone(), frames: vec![frame; 2], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() }
        };
        let (saved, missing) = (draft(90, 0), draft(30, 40));
        let frame = vec![90; 32 * 32 * 3];
        let cache = crate::ai_cache::Cache::open(&dir).unwrap();
        cache.put(&key(&saved), variant, &encode_raw(32, 32, 80, &[frame.clone(), frame]), &look(&saved)).unwrap();
        drop(cache);
        let missing_key = key(&missing);
        let (tx, rx) = mpsc::channel();
        tx.send(Drafting::Count(2, String::new(), 0)).unwrap();
        tx.send(Drafting::Part(saved)).unwrap();
        tx.send(Drafting::Part(missing)).unwrap();
        drop(tx);
        let job = launch(dir.clone(), model, AiMake::LocalBody, Some(dir.join("worker-does-not-exist.exe")), 0.5, None, false, false, false, 0, None, None, true, None, None,
            Box::new(move |_| Ok((rx, None))));
        let mut cache_parts = 0;
        loop {
            match job.events.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
                Event::Planned(n) => assert_eq!(n, 2),
                Event::SavedOnPage(_) | Event::Log(_) => {}
                Event::CachedPart(_) => cache_parts += 1,
                Event::Finished => break,
                _ => panic!("read-ahead must not show drafts or run the worker"),
            }
        }
        assert_eq!(cache_parts, 1);
        assert!(!job.wants_gpu());
        let cache = crate::ai_cache::Cache::open(&dir).unwrap();
        assert!(cache.read(&missing_key, variant).is_none());
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_faces_own_eyes_are_not_another_face() {
        let (one, two) = ([10., 10., 40., 40.], [100., 10., 40., 40.]);
        let eyes = [[15., 25., 10., 6.], [32., 25., 10., 6.], [24., 42., 10., 4.]];
        let all: Vec<[f64; 4]> = eyes.into_iter().chain([one, two]).collect();
        assert_eq!(faces_shown([0., 0., 200., 100.], &all), 2);
        assert_eq!(faces_shown([0., 0., 80., 100.], &all), 1);
        assert_eq!(faces_shown([0., 60., 200., 40.], &all), 0);
        // The same face found twice.
        assert_eq!(faces_shown([0., 0., 200., 100.], &[one, [14., 12., 38., 42.]]), 1);
    }

    #[test]
    fn a_page_opened_while_it_is_made_ahead_takes_its_parts_as_they_come() {
        let dir = std::env::temp_dir().join(format!("ccm-ai-handover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let make = AiMake::ComfyAct;
        let own = own_tag(None, comfy_seed());
        let variant = tuned_variant(Model::AniSora.variant(make, false), make, strength(&dir, make, 0), None, &own);
        let draft = || {
            let frame = vec![90; 32 * 32 * 3];
            Draft { cue: 0, area: Area { x: 0, y: 0, w: 32, h: 32 }, rect: (0, 0, 32, 32),
                clean: frame.clone(), frames: vec![frame; 2], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() }
        };
        let page = ["handover-page.png".to_owned()];
        // The same pages with other settings are not waited for.
        let ahead = making_ahead(&page, &variant);
        // Another screen sent after it does not hide it.
        let _next = making_ahead(&["next.png".to_owned()], &variant);
        assert!(is_made_ahead(&page, &variant) && !is_made_ahead(&page, "other") && !is_made_ahead(&[], &variant));
        let (tx, rx) = mpsc::channel();
        tx.send(Drafting::Count(1, String::new(), 0)).unwrap();
        tx.send(Drafting::Part(draft())).unwrap();
        drop(tx);
        let screen = ScreenFiles { fast17: false, files: page.to_vec(), width: 32, height: 32, view: (32, 0), background: [0; 3], check: None, capture: None };
        let job = launch(dir.clone(), Model::AniSora, make, Some(dir.join("unused.exe")), 0.5, Some(screen), false, false, false, 0, None, None, false, None, None,
            Box::new(move |_| Ok((rx, None))));
        let (mut waiting, mut shown) = (false, 0);
        loop {
            match job.events.recv_timeout(Duration::from_secs(10)).unwrap() {
                Event::Log(line) if line.contains("先に作っている途中") => {
                    // Not in the way of the run that makes it.
                    assert!(!job.comes_first());
                    waiting = true;
                    let d = draft();
                    crate::ai_cache::Cache::open(&dir).unwrap()
                        .put(&key(&d), &draft_variant(&variant, &d), &encode_raw(32, 32, 80, &[d.clean.clone(), d.clean.clone()]), &look(&d)).unwrap();
                }
                Event::Log(line) => assert!(!line.contains("失敗") && !line.contains("起動できません"), "{line}"),
                Event::Part(_) => shown += 1,
                Event::Finished => break,
                _ => {}
            }
        }
        assert!(waiting && shown == 1 && !job.gpu_failed());
        drop(ahead);
        assert!(!is_made_ahead(&page, &variant));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parts_chosen_for_a_page_show_after_the_way_they_are_made_changed() {
        let dir = std::env::temp_dir().join(format!("ccm-ai-chosen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let draft = |shade: u8, x: u32, face: bool| {
            let frame = vec![shade; 32 * 32 * 3];
            Draft { cue: 0, area: Area { x, y: 0, w: 32, h: 32 }, rect: (0, 0, 32, 32),
                clean: frame.clone(), frames: vec![frame; 2], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face, lively: Vec::new(), faces: 1, motions: Vec::new() }
        };
        let model = Model::AniSora;
        for (id, make, old, old_noface) in [
            (7, AiMake::ComfyBody, "ai-loop-comfy-3", "ai-loop-comfy-noface-3"),
            (8, AiMake::ComfyHq, "ai-loop-comfy-hq-3", "ai-loop-comfy-hq-noface-3"),
            (9, AiMake::LocalFaces, "ai-loop-anisora-face-2", "ai-loop-anisora-face-2"),
        ] {
            let drafts = [draft(90, 0, true), draft(30, 40, false)];
            let cache = crate::ai_cache::Cache::open(&dir).unwrap();
            for (d, name) in drafts.iter().zip([old, old_noface]) {
                let frame = d.clean.clone();
                cache.put_selected(&key(d), &saved_variant(name, id), &encode_raw(32, 32, 80, &[frame.clone(), frame]), &look(d)).unwrap();
            }
            drop(cache);
            assert_eq!(chosen_parts(&dir, id), Some((make, saved_variant(old, id))));
            // Another choice for the page does not take them.
            assert_eq!(chosen_variant(&dir, COMFY_FACE, AiMake::ComfyFaces, id), saved_variant(COMFY_FACE, id));
            let (tx, rx) = mpsc::channel();
            tx.send(Drafting::Count(2, String::new(), 0)).unwrap();
            for d in drafts {
                tx.send(Drafting::Part(d)).unwrap();
            }
            drop(tx);
            // Looked up only (`ahead`): nothing is made in place of a missing one.
            let job = launch(dir.clone(), model, make, Some(dir.join("no-tool.exe")), 0.5, None, false, false, false, 0, None, Some(id), true, None, None,
                Box::new(move |_| Ok((rx, None))));
            let mut found = 0;
            loop {
                match job.events.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
                    Event::CachedPart(_) => found += 1,
                    Event::Finished => break,
                    _ => {}
                }
            }
            assert_eq!(found, 2, "{old}");
        }
        // Only parts without a face: under the name beside theirs. Gone: as made now.
        std::fs::create_dir_all(dir.join("ai-cache").join(saved_variant(COMFY_NOFACE, 10))).unwrap();
        assert_eq!(chosen_parts(&dir, 10), Some((AiMake::ComfyBody, saved_variant(COMFY_BODY, 10))));
        assert_eq!(chosen_parts(&dir, 11), None);
        assert_eq!(chosen_variant(&dir, COMFY_HQ, AiMake::ComfyHq, 11), saved_variant(COMFY_HQ, 11));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_follows_calls_and_separates_frame_counts() {
        assert!(worker_progress("PROGRESS 0 26").unwrap() > 0.);
        assert_eq!(worker_progress("PROGRESS 13 26"), Some(0.5));
        assert!(worker_progress("PROGRESS 26 26").unwrap() < 1.);
        assert_eq!(worker_progress("PROGRESS 27 26"), None);
        assert_eq!(worker_progress("PROGRESS 0 0"), None);
        for make in [AiMake::LocalFaces, AiMake::LocalBody] {
            assert_ne!(Model::Wan13B.variant(make, true), Model::Wan13B.variant(make, false));
        }
    }

    #[test]
    fn a_face_square_drawn_another_size_takes_the_saved_one() {
        let area = (163., 31., 2382., 1684.);
        // The face's square saved smaller from two panels, drafted at 1677 from one
        // (centres 60 px apart): too little overlap for snap_rect, the same face.
        let saved = [[383. + 308., 31. + 248., 1180., 1180.]];
        let r = (220, 0, 1677, 1677);
        assert_eq!(snap_rect(r, area, &saved, false), None);
        assert_eq!(snap_face(r, area, &saved), Some((528, 248, 1180, 1180)));
        // Another face beside it, or a square twice the size, stays apart.
        assert_eq!(snap_face(r, area, &[[383. + 1300., 31., 1677., 1677.]]), None);
        assert_eq!(snap_face((220, 0, 600, 600), area, &[[383., 31., 1300., 1300.]]), None);
    }

    /// A drawn screen with texture, and the same screen shown `dx` px to the right.
    fn screens(dx: i64) -> (crate::window::Frame, crate::window::Frame) {
        let (w, h) = (200u32, 120u32);
        let px = |x: i64, y: i64| -> u8 { (((x * 37) ^ (y * 91)) % 251 + (x / 7 + y / 5) % 3 * 2) as u8 };
        let mut a = Vec::new();
        let mut b = Vec::new();
        for y in 0..h as i64 {
            for x in 0..w as i64 {
                a.extend_from_slice(&[px(x, y); 3]);
                b.extend_from_slice(&[px(x - dx, y); 3]);
            }
        }
        (crate::window::Frame { width: w, height: h, rgb: a }, crate::window::Frame { width: w, height: h, rgb: b })
    }

    fn draft_at(shown: &crate::window::Frame, r: (usize, usize, usize, usize)) -> Draft {
        let mut clean = Vec::new();
        for y in r.1..r.1 + r.3 {
            clean.extend_from_slice(&shown.rgb[(y * shown.width as usize + r.0) * 3..(y * shown.width as usize + r.0 + r.2) * 3]);
        }
        Draft { cue: 0, area: Area { x: 0, y: 0, w: shown.width, h: shown.height }, rect: r, clean, frames: Vec::new(), eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() }
    }

    #[test]
    fn slides_and_hips_keep_their_act_clips() {
        let (_, screen) = screens(0);
        let mut d = draft_at(&screen, (40, 30, 64, 48));
        let variant = &format!("{COMFY_ACT}-own123");
        let faceless = "ai-loop-comfy-act-noface-27-own123";
        assert_eq!(draft_variant(variant, &d), *variant);
        for cue in ["slide_bar:down-right~303", "slide_bar", "ice_bar:head:left", "hip_bob~400", "ice_bar", "ice_bar:body:right"] {
            d.motions = vec![cue.into()];
            assert_eq!(draft_variant(variant, &d), "ai-loop-comfy-act-27-own123", "{cue}");
        }
        d.motions = vec!["close_up".into()];
        assert_eq!(draft_variant(variant, &d), *variant);
        d.motions.clear();
        let chosen = saved_variant(COMFY_ACT, 42);
        assert_eq!(draft_variant(&chosen, &d), chosen);
        d.face = false;
        assert_eq!(draft_variant(variant, &d), format!("{COMFY_ACT_NOFACE}-own123"));
        d.motions = vec!["hip_bob~400@left".into(), "ice_bar~300@right".into()];
        assert_eq!(draft_variant(variant, &d), faceless);
        d.motions.push("slide_bar:up".into());
        assert_eq!(draft_variant(variant, &d), faceless);
        d.face = true;
        assert_eq!(draft_variant(variant, &d), "ai-loop-comfy-act-27-own123");
        assert_eq!(draft_variant(COMFY_HQ, &d), COMFY_HQ);
    }

    #[test]
    fn a_page_shown_a_pixel_off_is_measured_and_its_saved_part_found_and_moved() {
        let (drawn, shown) = screens(1);
        let d = draft_at(&shown, (40, 30, 64, 48));
        let (dx, dy, s) = part_shift(&drawn, &d.clean, 40, 30, 64, 48);
        assert_eq!((dx, dy), (1, 0));
        assert!(s < 1., "difference {s}");
        let placed = Placed { drawn: drawn.clone(), pages: vec![("page/x".into(), 10., 0., 0.5, 180.)], fit: (0, 0, 0.), shown: None };
        let spot = page_spot(&placed, &d).unwrap();
        assert_eq!(spot.shift, (1, 0));
        // Drawn place 39 -> (39 - 10) / 0.5 = 58 page pixels.
        assert_eq!(spot.rect, [58., 60., 128., 96.]);
        let dir = std::env::temp_dir().join(format!("ccm-ai-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = crate::ai_cache::Cache::open(&dir).unwrap();
        // A part made off screen from the drawn screen at x 40 (page x 60).
        c.add_page_part("page/x", "v", [60., 60., 128., 96.], "ai-loop/64x48-made-off-screen").unwrap();
        let (key, at) = on_page(&c, &placed.pages, &spot, "v").unwrap();
        // Page x 60 drawn at 10 + 60 * 0.5 = 40, shown 1 px right.
        assert_eq!((key.as_str(), at), ("ai-loop/64x48-made-off-screen", [41., 30., 64., 48.]));
        assert!(on_page(&c, &placed.pages, &spot, "other").is_none());
        // Made a little bigger elsewhere (another size or resampling): still that face.
        c.add_page_part("page/x", "w", [56., 58., 134., 100.], "ai-loop/near").unwrap();
        assert_eq!(on_page(&c, &placed.pages, &spot, "w").unwrap().0, "ai-loop/near");
        // Another face beside it on the same page: not taken.
        c.add_page_part("page/x", "u", [130., 60., 128., 96.], "ai-loop/beside").unwrap();
        assert!(on_page(&c, &placed.pages, &spot, "u").is_none());
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
        // Moved one pixel to the right at the same size.
        let f: Vec<u8> = (0..8 * 4 * 3).map(|i| ((i / 3) % 8 * 30) as u8).collect();
        let moved = fit_raw(&encode_raw(8, 4, 100, &[f.clone()]), [1., 0., 8., 4.], [0., 0., 8., 4.]).unwrap();
        let (_, _, _, m) = decode(&moved).unwrap();
        assert_eq!(&m[0][..12], &[0, 0, 0, 0, 0, 0, 30, 30, 30, 60, 60, 60]);
        // Saved twice as big as the draft (the page shown smaller): its left half fills the draft.
        let scaled = fit_raw(&encode_raw(8, 4, 100, &[f]), [0., 0., 16., 8.], [0., 0., 8., 4.]).unwrap();
        let (_, _, _, m) = decode(&scaled).unwrap();
        assert_eq!(&m[0][..9], &[0, 0, 0, 15, 15, 15, 30, 30, 30]);
    }

    #[test]
    fn a_draft_takes_the_rect_of_the_saved_part_it_overlaps() {
        // Shown at 190 where the part was made at 198 a few px off (log gen=12), in an
        // area at (100, 50).
        let saved = [[340., 66., 198., 198.], [700., 200., 330., 330.]];
        assert_eq!(snap_rect((244, 21, 190, 190), (100., 50., 1191., 1684.), &saved, false), Some((240, 16, 198, 198)));
        // Nothing near: kept.
        assert_eq!(snap_rect((0, 900, 190, 190), (100., 50., 1191., 1684.), &saved, false), None);
        // A whole picture: not a part of 60 % of it, but itself made a few pixels off.
        let (picture, area) = ((0, 0, 1190, 1680), (100., 50., 1190., 1680.));
        let part = [100., 50., 1190., 1008.];
        assert!(snap_rect(picture, area, &[part], false).is_some());
        assert_eq!(snap_rect(picture, area, &[part], true), None);
        assert_eq!(snap_rect(picture, area, &[part, [102., 51., 1184., 1676.]], true), Some((2, 1, 1184, 1676)));
        // Past the area's edge: clipped to it.
        assert_eq!(snap_rect((0, 0, 200, 200), (330., 60., 150., 600.), &saved, false), Some((10, 6, 140, 198)));
    }

    #[test]
    fn overlapping_face_squares_become_one_and_apart_ones_stay() {
        // The two crops of the page in the log (gen=28): 58 % of the smaller one shared.
        let m = merge_faces(vec![(173, 166, 1030, 1030), (94, 0, 528, 528)], 2545, 1681);
        assert_eq!(m, vec![(50, 0, 1196, 1196)]);
        // Touching or barely overlapping faces stay two parts.
        let apart = vec![(248, 69, 144, 144), (512, 137, 342, 342)];
        assert_eq!(merge_faces(apart.clone(), 1000, 600), apart);
        let slight = vec![(0, 0, 100, 100), (90, 0, 100, 100)];
        assert_eq!(merge_faces(slight.clone(), 400, 400), slight);
        // Clipped to the page.
        assert_eq!(merge_faces(vec![(0, 0, 300, 300), (100, 100, 300, 300)], 350, 600), vec![(0, 25, 350, 350)]);
    }

    #[test]
    fn a_draft_a_few_pixels_off_finds_the_saved_ai_part() {
        let dir = std::env::temp_dir().join(format!("ccm-ai-near-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let s = crate::store::Store::open(&dir.join("t.sqlite3")).unwrap();
        let (rw, rh) = (64, 48);
        let img: Vec<u8> = (0..rw * rh * 3).map(|i| (i * 7 % 251) as u8).collect();
        let d = Draft { cue: 0, area: Area { x: 0, y: 0, w: 64, h: 48 }, rect: (0, 0, rw, rh), clean: img.clone(), frames: vec![img.clone(); FRAMES], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let k = key(&d);
        assert!(k.starts_with("ai-loop/64x48-"));
        s.put_motion(&k, "v", b"raw").unwrap();
        s.put_sign(AI_BOOK, &k, &look(&d)).unwrap();
        // The reader's resampling: every red value two levels off.
        let mut off = img.clone();
        for p in off.iter_mut().step_by(3) {
            *p = p.saturating_add(2);
        }
        let e = Draft { clean: off.clone(), frames: vec![off; FRAMES], ..d };
        assert_ne!(key(&e), k);
        assert_eq!(cached(&s, &e, &key(&e), "v"), Some((k.clone(), b"raw".to_vec(), true)));
        // Another variant (another engine or mode) is not taken.
        assert!(cached(&s, &e, &key(&e), "w").is_none());
        // A part saved under the old key ("ai-loop/hash") still counts.
        s.put_motion(&legacy_key(&e), "w", b"old").unwrap();
        assert_eq!(cached(&s, &e, &key(&e), "w"), Some((legacy_key(&e), b"old".to_vec(), false)));
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rects_take_the_tool_aspect_and_stay_inside_the_patch() {
        for (b, pw, ph) in [((10, 10, 100, 100), 400, 400), ((0, 0, 60, 200), 300, 500), ((250, 20, 140, 60), 400, 120), ((5, 5, 390, 390), 400, 400)] {
            let (x, y, w, h) = fit_rect(b, pw, ph).unwrap();
            assert!(x + w <= pw && y + h <= ph, "{b:?}");
            let (sw, sh) = shape_for(w, h);
            let err = (w as f32 / h as f32 - sw as f32 / sh as f32).abs();
            assert!(err < 0.03, "{b:?} -> {w}x{h}");
        }
        assert!(fit_rect((0, 0, 8, 8), 400, 400).is_none());
    }

    #[test]
    fn raw_output_round_trips() {
        let mut raw = MAGIC.to_vec();
        for v in [2u32, 1, 2, 83] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&[10, 20, 30, 40, 50, 60, 1, 2, 3, 4, 5, 6]);
        let (w, h, ms, frames) = decode(&raw).unwrap();
        assert_eq!((w, h, ms, frames.len()), (2, 1, 83, 2));
        assert!(decode(&raw[..raw.len() - 1]).is_none());
    }

    #[test]
    fn a_page_change_lets_comfyui_finish_a_part_nearly_done() {
        use std::os::windows::process::CommandExt;
        for (nearly, asked) in [(true, crate::comfy::NEARLY), (false, &b""[..])] {
            let dir = std::env::temp_dir().join(format!("ccm-nearly-{nearly}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut child = std::process::Command::new("cmd.exe").args(["/d", "/c", "findstr x"]).creation_flags(0x0800_0000)
                .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
            let (tx, lines) = mpsc::channel();
            let stdin = child.stdin.take();
            let mut server = Server { weights_cached: false, child, stdin, lines, pack: PathBuf::new(), address: None, remote: true, part_limit: PART_TIMEOUT, leave_limit: None };
            let page = crate::window::Frame { width: 64, height: 64, rgb: vec![90; 64 * 64 * 3] };
            let todo = [(0, still(&draft_at(&page, (0, 0, 64, 64))), "key".to_owned())];
            let stop_file = dir.join("stop");
            // The bridge: once asked, the part comes and it leaves.
            let (told, out) = (stop_file.clone(), dir.join("part0-ai.rgb"));
            let bridge = std::thread::spawn(move || {
                while !told.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let kind = std::fs::read(&told).unwrap();
                std::fs::write(out, b"frames").unwrap();
                for line in ["PART 0 ok", "JOB error stopped"] {
                    tx.send(line.to_owned()).unwrap();
                }
                kind
            });
            let mut got = Vec::new();
            let r = run_batch(&mut server, &dir, &dir, &todo, &AtomicBool::new(true), &AtomicBool::new(true), &stop_file, nearly, &[], &Default::default(), &|_| {}, &mut |j, raw| {
                got.push((j, raw));
                true
            });
            assert_eq!(bridge.join().unwrap(), asked);
            assert_eq!((got, r.is_err()), (vec![(0, Ok(b"frames".to_vec()))], true));
            drop(server);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn one_still_picture_behind_the_ai_is_as_good_as_its_copies() {
        let (rw, rh, w, h) = (160, 120, 80, 64);
        let noise = |seed: usize, n: usize| -> Vec<u8> { (0..n).map(|i| ((i * 7 + seed * 31) ^ (i / 13 * (seed + 3))) as u8).collect() };
        let ai: Vec<Vec<u8>> = (0..9).map(|k| noise(k, w * h * 3)).collect();
        let page = crate::window::Frame { width: rw as u32, height: rh as u32, rgb: noise(5, rw * rh * 3) };
        let one = still(&draft_at(&page, (0, 0, rw, rh)));
        let copies = Draft { frames: vec![one.clean.clone(); ai.len()], ..still(&one) };
        assert!(finish_with(&ai, w, h, &one, true, true, false) == finish_with(&ai, w, h, &copies, true, true, false));
    }

    #[test]
    fn finish_keeps_the_draft_where_the_ai_followed_it() {
        // A sharp 8x8 checker drafted at full size; the AI returns its 2x2 average.
        let (rw, rh) = (8, 8);
        let clean: Vec<u8> = (0..rw * rh).flat_map(|i| if (i % rw + i / rw) % 2 == 0 { [200, 40, 40] } else { [40, 200, 40] }).collect();
        let d = Draft { cue: 0, area: Area { x: 0, y: 0, w: 8, h: 8 }, rect: (0, 0, rw, rh), clean: clean.clone(), frames: vec![clean.clone(); FRAMES], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let ai = vec![shrink(&clean, rw, rh, 2, 2); 37];
        let out = finish(&ai, 2, 2, &d, false);
        assert_eq!(out.len(), 37);
        for (i, p) in out[10].chunks_exact(4).enumerate() {
            assert!((0..3).all(|c| (i32::from(p[2 - c]) - i32::from(clean[i * 3 + c])).abs() <= 2), "pixel {i}");
        }
        // Gray drafts give gray output.
        let g: Vec<u8> = clean.chunks_exact(3).flat_map(|p| [p[1]; 3]).collect();
        let d = Draft { clean: g.clone(), frames: vec![g; FRAMES], ..d };
        let out = finish(&[vec![90, 120, 60, 90, 120, 60, 90, 120, 60, 90, 120, 60]], 2, 2, &d, false);
        assert!(out[0].chunks_exact(4).all(|p| p[0] == p[1] && p[1] == p[2]));
        // Every output frame of the tool reads drafted frames; 24 / 12 s sits on
        // a slot boundary and takes the earlier slot, as the tool does.
        assert!((0..37).all(|o| { let (a, b, _) = draft_sources(o, 37); a < FRAMES && b < FRAMES }));
        assert_eq!((clip_frame(0), clip_frame(23), clip_frame(24), clip_frame(25)), (0, 23, 24, 26));
        assert_eq!(draft_sources(0, 37), (38, 0, 0.2));
        // Faces only: a square 1.6x the face around its centre, kept inside the patch; tiny faces skipped.
        assert_eq!(face_rect((100, 100, 50, 40), 400, 400), Some((57, 52, 137, 137)));
        assert_eq!(face_rect((0, 0, 50, 50), 400, 400), Some((0, 0, 137, 137)));
        assert_eq!(face_rect((380, 380, 10, 10), 400, 400), None);
        assert_eq!(face_rect((380, 380, 16, 16), 400, 400), None);
        assert_eq!(face_rect((350, 350, 50, 50), 400, 400), Some((263, 263, 137, 137)));
        // Never wider than the patch.
        assert_eq!(face_rect((40, 40, 100, 100), 200, 300), Some((0, 0, 200, 200)));
        // AniSora: same counts map one to one; 28 AI frames spread over 44 drafts.
        assert!((0..FRAMES).all(|o| direct_frame(o, FRAMES, FRAMES) == o));
        assert_eq!((direct_frame(0, 28, FRAMES), direct_frame(14, 28, FRAMES), direct_frame(27, 28, FRAMES)), (0, 22, 42));
    }

    #[test]
    fn a_whole_cg_keeps_its_lines_where_the_ai_only_changed_the_light() {
        // The AI returns the checker's average 30 levels lighter: its tone is set back
        // to the draft's first (match_tone), so a part and a whole CG both keep it.
        let (rw, rh) = (8, 8);
        let clean: Vec<u8> = (0..rw * rh).flat_map(|i| if (i % rw + i / rw) % 2 == 0 { [200, 40, 40] } else { [40, 200, 40] }).collect();
        let part = Draft { cue: 0, area: Area { x: 0, y: 0, w: 8, h: 8 }, rect: (0, 0, rw, rh), clean: clean.clone(), frames: vec![clean.clone(); FRAMES], eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let ai: Vec<u8> = shrink(&clean, rw, rh, 2, 2).iter().map(|&v| v + 30).collect();
        let contrast = |d: &Draft| {
            let out = finish(&[ai.clone()], 2, 2, d, false);
            // red channel (BGRA index 2) of two neighbours in the middle
            (i32::from(out[0][(3 * rw + 3) * 4 + 2]) - i32::from(out[0][(3 * rw + 4) * 4 + 2])).abs()
        };
        assert!(contrast(&part) > 96, "part {}", contrast(&part));
        assert!(contrast(&Draft { whole: true, ..part }) > 96);
    }

    #[test]
    fn ai_frames_take_the_drafts_tone() {
        // A paler, lighter AI frame (spread x0.75, +40) comes back to the draft's levels.
        let target: Vec<u8> = (0..300).map(|i| [20u8, 120, 220][(i / 3) % 3]).collect();
        let pale: Vec<u8> = target.iter().map(|&v| ((f32::from(v) - 120.) * 0.75 + 160.) as u8).collect();
        let back = match_tone(&pale, &target);
        assert!(back.iter().zip(&target).all(|(&a, &b)| (i32::from(a) - i32::from(b)).abs() <= 2));
        // A flat target keeps the AI's own spread (gain within 0.6-1.6).
        let flat = vec![100u8; 300];
        let out = match_tone(&target, &flat);
        let spread = out.iter().max().unwrap() - out.iter().min().unwrap();
        assert!(spread >= 100, "spread {spread}");
    }

    /// The face-part finder on the saved test pictures (whole, as found):
    /// writes each with its eyes shut and mouth open to
    /// %TEMP%\opencode\af\shut-N.png. Run by hand.
    #[test]
    #[ignore]
    fn shuts_eyes_and_opens_mouths_on_saved_pictures() {
        let temp = std::path::PathBuf::from(std::env::var("TEMP").unwrap()).join(r"opencode\af");
        let model = crate::animeface::AnimeFace::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/motion-lite/animeface-2009.bin"))).unwrap();
        for n in 0..8 {
            let Ok(ppm) = std::fs::read(temp.join(format!("{n}-full.ppm"))) else { continue };
            let text = String::from_utf8_lossy(&ppm[..32]).to_string();
            let f: Vec<&str> = text.split_whitespace().take(4).collect();
            let (pw, ph): (usize, usize) = (f[1].parse().unwrap(), f[2].parse().unwrap());
            let bgra: Vec<u8> = ppm[ppm.len() - pw * ph * 3..].chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            // The finder's own face windows stand in for the app's boxes.
            let boxes: Vec<_> = model.detect(&bgra, pw, ph).iter().map(|f| (f.face.x.max(0) as usize, f.face.y.max(0) as usize, f.face.w as usize, f.face.h as usize)).map(|(x, y, w, h)| (x, y, w.min(pw - x), h.min(ph - y))).collect();
            let (eyes, mouths, notes) = face_parts_in(&model, &bgra, pw, ph, &boxes);
            eprintln!("{n}: {} boxes, {} eyes, {} mouths", boxes.len(), eyes.len(), mouths.len());
            for (_, note) in &notes {
                eprintln!("   {note}");
            }
            let shut = open_mouth(&close_eyes(&bgra, pw, &eyes, 1.), pw, &mouths, 1.);
            let out: Vec<u8> = shut.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
            image::RgbImage::from_raw(pw as u32, ph as u32, out).unwrap().save(temp.join(format!("shut-{n}.png"))).unwrap();
        }
    }
    /// `finish` on the saved run of a whole CG (draft GIF frames at 12.5 fps,
    /// the AI's raw output) with and without the detail test, frames to
    /// %TEMP%\opencode\ghost\{old,new}-K.png. Run by hand.
    /// GHOST_DIRECT set: AniSora's way (`direct`, draft frames d001.. as many as
    /// there are, at the AI's times), with detail, every frame to fin-K.png,
    /// and without moving them onto the draft (src/follow.rs) to nofollow-K.png;
    /// GHOST_WHOLE=0 finishes it as a part (face or body) instead of a whole CG.
    #[test]
    #[ignore]
    fn finish_on_a_saved_run() {
        let dir = std::path::PathBuf::from(std::env::var("TEMP").unwrap()).join(std::env::var("GHOST_DIR").unwrap_or(r"opencode\ghost".into()));
        let rgb = |p: std::path::PathBuf| image::open(p).unwrap().to_rgb8();
        let clean = rgb(dir.join("part0.png"));
        let (rw, rh) = (clean.width() as usize, clean.height() as usize);
        let direct = std::env::var_os("GHOST_DIRECT").is_some();
        let whole = std::env::var("GHOST_WHOLE").map_or(true, |v| v != "0");
        let frames: Vec<Vec<u8>> = (1..).map(|k| dir.join(format!("d{k:03}.png"))).take_while(|p| p.exists())
            .map(|p| rgb(p).into_raw()).collect();
        assert!(direct || frames.len() == FRAMES);
        let (w, h, _, ai) = decode(&std::fs::read(dir.join("part0-ai.rgb")).unwrap()).unwrap();
        let d = Draft { cue: 0, area: Area { x: 0, y: 0, w: rw as u32, h: rh as u32 }, rect: (0, 0, rw, rh), clean: clean.into_raw(), frames, eyes: 0, mouths: 0, eye_rects: Vec::new(), whole, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let runs: &[(&str, bool, bool)] = if direct { &[("nofollow", true, false), ("fin", true, true)] } else { &[("old", false, false), ("new", true, false)] };
        for &(name, detail, follow) in runs {
            let t = std::time::Instant::now();
            let out = finish_with(&ai, w, h, &d, detail, direct, follow);
            eprintln!("{name}: {} frames in {} ms", out.len(), t.elapsed().as_millis());
            let keep: Vec<usize> = if direct { (0..out.len()).collect() } else { vec![0, 8, 16, 24] };
            for k in keep {
                let px: Vec<u8> = out[k].chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
                image::RgbImage::from_raw(rw as u32, rh as u32, px).unwrap().save(dir.join(format!("{name}-{k}.png"))).unwrap();
            }
        }
    }

    /// The blink calls recorded in the app (blink.log + PNGs, as drawn on
    /// the left) judged again with the current code; prints each note and
    /// writes as drawn | shut to %TEMP%\opencode\blinkre\NNN.png. Run by
    /// hand with BLINK_DIR set to the record folder.
    #[test]
    #[ignore]
    fn rejudges_recorded_blinks() {
        let Ok(dir) = std::env::var("BLINK_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let out = std::path::PathBuf::from(std::env::var("TEMP").unwrap()).join(r"opencode\blinkre");
        std::fs::create_dir_all(&out).unwrap();
        let model = crate::animeface::AnimeFace::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/motion-lite/animeface-2009.bin"))).unwrap();
        for line in std::fs::read_to_string(dir.join("blink.log")).unwrap().lines() {
            let Some((name, rest)) = line.split_once(" box (") else { continue };
            let nums: Vec<usize> = rest.split(')').next().unwrap().split(", ").map(|v| v.parse().unwrap()).collect();
            let (bx, by, bw, bh) = (nums[0], nums[1], nums[2], nums[3]);
            let Ok(img) = image::open(dir.join(name)) else { continue };
            let rgb = img.to_rgb8();
            let (cw, ch) = (rgb.width() as usize / 2, rgb.height() as usize);
            // The crop set in a canvas twice its size (edge pixels carried out):
            // the finder misses faces that fill the whole picture.
            let (px, py) = (cw / 2, ch / 2);
            let (cw2, ch2) = (cw * 2, ch * 2);
            let bgra: Vec<u8> = (0..ch2)
                .flat_map(|y| (0..cw2).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let (sx, sy) = ((x as isize - px as isize).clamp(0, cw as isize - 1), (y as isize - py as isize).clamp(0, ch as isize - 1));
                    let p = rgb.get_pixel(sx as u32, sy as u32);
                    [p[2], p[1], p[0], 255]
                })
                .collect();
            let (x0, y0) = (bx.saturating_sub(bw / 5), by.saturating_sub(bh / 5));
            let b = (bx - x0 + px, by - y0 + py, bw.min(cw - (bx - x0)), bh.min(ch - (by - y0)));
            let (cw, ch) = (cw2, ch2);
            let (eyes, _, notes) = face_parts_in(&model, &bgra, cw, ch, &[b]);
            eprintln!("RE {name}: {}", notes.iter().map(|n| n.1.clone()).collect::<Vec<_>>().join(" | "));
            let shut = close_eyes(&bgra, cw, &eyes, 1.);
            let mut pair = Vec::with_capacity(cw * 2 * ch * 3);
            for y in 0..ch {
                for src in [&bgra, &shut] {
                    for p in src[y * cw * 4..(y + 1) * cw * 4].chunks_exact(4) {
                        pair.extend_from_slice(&[p[2], p[1], p[0]]);
                    }
                }
            }
            image::RgbImage::from_raw((cw * 2) as u32, ch as u32, pair).unwrap().save(out.join(name)).unwrap();
        }
    }

    #[test]
    fn preview_holds_one_loop_of_the_draft_in_bgra() {
        let frames: Vec<Vec<u8>> = (0..FRAMES as u8).map(|k| vec![k, 1, 2]).collect();
        let d = Draft { cue: 0, area: crate::layout::Area { x: 0, y: 0, w: 1, h: 1 }, rect: (0, 0, 1, 1), clean: vec![0, 1, 2], frames, eyes: 0, mouths: 0, eye_rects: Vec::new(), whole: false, face: true, lively: Vec::new(), faces: 1, motions: Vec::new() };
        let p = preview(&d, false);
        assert_eq!(p.len(), TOOL_CLIP - TOOL_XFADE);
        assert_eq!(p[0], vec![2, 1, 0, 255]);
        // The last frame is the draft frame just before one loop period.
        let last = p.last().unwrap()[2] as f64;
        assert!(last < LOOP_MS / f64::from(FRAME_MS) && last >= LOOP_MS / f64::from(FRAME_MS) - 1.5, "{last}");
    }

    #[test]
    fn draft_only_setting_round_trips() {
        let p = crate::settings::MotionProfile { ai_loop: true, ai_draft_only: true, ..Default::default() };
        let quality = crate::settings::MotionProfile { ai_fast17: false, ..p };
        assert!(!crate::settings::MotionProfile::decode(&quality.encode()).unwrap().ai_fast17);
        assert!(crate::settings::MotionProfile::decode(&p.encode().replace(";w17=1", "")).unwrap().ai_fast17);
        let back = crate::settings::MotionProfile::decode(&p.encode()).unwrap();
        assert!(back.ai_loop && back.ai_draft_only);
        // Settings saved before the choice existed: the AI loop as it was.
        let old = crate::settings::MotionProfile::decode(&p.encode().replace(";ad=1", "")).unwrap();
        assert!(old.ai_loop && !old.ai_draft_only);
    }

    /// The smiling woman of the sample page: her eyes are drawn shut under the fringe, and
    /// the finder's boxes (as it gave them on the colored page) sit on the brows above.
    #[test]
    fn brows_over_shut_eyes_are_not_taken_for_open_ones() {
        let img = image::load_from_memory(include_bytes!("../docs/flower-shop-page.png")).unwrap().to_rgb8();
        let (pw, ph) = (img.width() as usize, img.height() as usize);
        let bgra: Vec<u8> = img.pixels().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let mut note = String::new();
        let eyes = eyes_in(&bgra, pw, ph, (469, 1012, 262, 262), &[(516., 1085., 570., 1140.), (625., 1090., 704., 1149.)], &mut note);
        assert!(eyes.is_empty() && note.contains("another drawing under"), "{note}");
    }

    #[test]
    fn shuts_the_eyes_and_reads_front_faces_only() {        // A white 100x100 face with two dark 16x12 ellipses at y 50 and a dark fringe on top.
        let (w, h) = (100, 100);
        let mut img = vec![255u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let eye = |cx: f32| ((x as f32 - cx) / 8.).powi(2) + ((y as f32 - 50.) / 6.).powi(2) <= 1.;
                if eye(30.) || eye(70.) || y < 20 {
                    img[(y * w + x) * 4..(y * w + x) * 4 + 3].copy_from_slice(&[20, 20, 20]);
                }
            }
        }
        let (skin, lash) = ([255, 255, 255, 255], [20, 20, 20, 255]);
        let eyes = [Eye::turned(30., 50., 10., 8., 0., w, h, skin, lash), Eye::turned(70., 50., 10., 8., 0., w, h, skin, lash)];
        let shut = close_eyes(&img, w, &eyes, 1.);
        // The top of each eye is skin now; open (0) changes nothing.
        assert!(shut[(46 * w + 30) * 4] > 200 && shut[(46 * w + 70) * 4] > 200);
        assert_eq!(close_eyes(&img, w, &eyes, 0.)[(46 * w + 30) * 4], 20);
        assert!((0..FRAMES).filter(|&k| blink_amount(k) > 0.).all(|k| (8..37).contains(&k)));
        // A found face counts only in the app's face box, eyes side by side.
        use crate::animeface::{Face, Rect};
        let r = |x, y, w, h| Rect { x, y, w, h };
        let face = Face { likelihood: 0.9, face: r(0, 0, 100, 100), eyes: [r(20, 40, 20, 16), r(60, 40, 20, 16)], mouth: r(40, 70, 20, 10), ..Face::default() };
        assert!(belongs(&face, (0, 0, 100, 100)));
        assert!(!belongs(&face, (200, 0, 100, 100)));
        assert!(!belongs(&Face { eyes: [face.eyes[1], face.eyes[0]], ..face }, (0, 0, 100, 100)));
        assert!(!belongs(&Face { mouth: r(40, 20, 20, 10), ..face }, (0, 0, 100, 100)));
    }

    #[test]
    fn opens_the_mouth_down_and_is_still_at_the_seam() {
        // White, with a dark lower lip line at y 30 under a 20 x 12 mouth box at (40, 20).
        let (w, h) = (100, 60);
        let mut img = vec![255u8; w * h * 4];
        for x in 42..58 {
            img[(30 * w + x) * 4..(30 * w + x) * 4 + 3].copy_from_slice(&[20, 20, 20]);
        }
        let mouths = [Mouth { x: 40, y: 20, w: 20, h: 12 }];
        let open = open_mouth(&img, w, &mouths, 1.);
        // The line moved down at the middle: its old row is lighter, the next darker.
        let below = (31..35).map(|y| open[(y * w + 50) * 4]).min().unwrap();
        assert!(open[(30 * w + 50) * 4] > 100 && below < 150, "{} {below}", open[(30 * w + 50) * 4]);
        assert_eq!(open_mouth(&img, w, &mouths, 0.), img);
        assert_eq!((mouth_amount(0), mouth_amount(FRAMES - 1)), (0., 0.));
        assert!((0..FRAMES).any(|k| mouth_amount(k) > 0.9));
    }
}
