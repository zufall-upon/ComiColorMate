//! What the settings window's "動き" tab holds: one profile for everything,
//! and optionally one per book (the book's own key, as for color and motion
//! on/off). Saved as `key=value;...` text in the settings table.
use crate::lite;

/// head_slide / shaft_bob / hip_bob_aggressive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Only where the detector is sure of the person (light mode).
    Auto,
    On,
    Off,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Auto, Mode::On, Mode::Off];
    pub fn label(self) -> &'static str {
        match self {
            Mode::Auto => "mode|自動",
            Mode::On => "mode|オン",
            Mode::Off => "mode|オフ",
        }
    }
    fn code(self) -> char {
        match self {
            Mode::Auto => 'a',
            Mode::On => '1',
            Mode::Off => '0',
        }
    }
    fn parse(v: &str) -> Option<Self> {
        Some(match v {
            "a" => Mode::Auto,
            "1" => Mode::On,
            "0" => Mode::Off,
            _ => return None,
        })
    }
    /// Auto runs the mode too, only for people the detector is sure of
    /// (both engines apply the same score limit).
    pub fn enabled(self, _lite: bool) -> bool {
        match self {
            Mode::On | Mode::Auto => true,
            Mode::Off => false,
        }
    }
}

/// What the AI makes and where: one choice, offered under the same names and in
/// the same order everywhere (after "off", "still" or the like).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiMake {
    LocalFaces,
    LocalBody,
    ComfyFaces,
    ComfyBody,
    ComfyHq,
    /// No draft leads the motion: the words from the picture do (scene_words).
    ComfyAct,
}

impl AiMake {
    pub const ALL: [Self; 6] = [Self::LocalFaces, Self::LocalBody, Self::ComfyFaces, Self::ComfyBody, Self::ComfyHq, Self::ComfyAct];

    /// Translation key (crate::i18n).
    pub fn label(self) -> &'static str {
        match self {
            Self::LocalFaces => "このPC・顔のみ",
            Self::LocalBody => "このPC・体と顔",
            Self::ComfyFaces => "ComfyUI・顔のみ",
            Self::ComfyBody => "ComfyUI・体と顔",
            Self::ComfyHq => "ComfyUI・体と顔（高画質）",
            Self::ComfyAct => "ComfyUI・AIにおまかせ（大きく動く）",
        }
    }

    /// Its place in `ALL`, and so in every list.
    pub fn index(self) -> usize {
        self as usize
    }

    /// Only the faces; the bodies keep the app's motion.
    pub fn faces(self) -> bool {
        matches!(self, Self::LocalFaces | Self::ComfyFaces)
    }

    /// Made in ComfyUI, not on this PC.
    pub fn comfy(self) -> bool {
        matches!(self, Self::ComfyFaces | Self::ComfyBody | Self::ComfyHq | Self::ComfyAct)
    }

    pub fn hq(self) -> bool {
        self == Self::ComfyHq
    }

    /// The motion is left to the AI.
    pub fn act(self) -> bool {
        self == Self::ComfyAct
    }

    /// The choice that does what these three did while they were set apart: the
    /// higher quality was ComfyUI's only, and for body and faces.
    pub fn from_parts(comfy: bool, faces: bool, hq: bool) -> Self {
        match (comfy, faces) {
            (false, true) => Self::LocalFaces,
            (false, false) => Self::LocalBody,
            (true, true) => Self::ComfyFaces,
            (true, false) if hq => Self::ComfyHq,
            (true, false) => Self::ComfyBody,
        }
    }

    /// As kept in the settings: from 4 on, after the numbers used while the place
    /// was a setting of its own.
    pub fn code(self) -> usize {
        4 + self.index()
    }

    pub fn from_code(code: usize) -> Option<Self> {
        Self::ALL.get(code.checked_sub(4)?).copied()
    }
}

/// The place set while it was a setting of its own ("ai_place", true: ComfyUI).
/// It is no longer written, so choices kept without a place go on meaning the same.
static OLD_PLACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_old_place(comfy: bool) {
    OLD_PLACE.store(comfy, std::sync::atomic::Ordering::Relaxed);
}

pub fn old_place() -> bool {
    OLD_PLACE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Repeat choices: "once" then the five repeat paces.
/// Translation keys (crate::i18n).
pub const FREQUENCIES: [&str; 6] = ["1回だけ", "freq|控えめ", "freq|ふつう", "freq|多め", "freq|たくさん", "freq|常に"];
/// Speed slider steps in percent.
pub const SPEEDS: [u32; 7] = [50, 70, 85, 100, 125, 150, 200];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionProfile {
    /// Pick the engine: the GPU pack when it can run on a GPU of its own, otherwise light.
    pub auto_engine: bool,
    /// With auto_engine off: bundled CPU analysis (true) or the GPU pack.
    pub lite: bool,
    /// 0 = once; 1..=5 = repeat at PACES[n - 1].
    pub frequency: u8,
    pub size: u8,
    pub speed: u32,
    pub expressions: bool,
    pub sfx: bool,
    pub modes: [Mode; 3],
    pub mode_sizes: [u8; 3],
    pub face_score: u8,
    pub face_in_body: u8,
    pub body_score: u8,
    pub head_up: u8,
    /// "Auto" moves people from this detector score (percent).
    pub auto_score: u8,
    /// Experimental: finish the moving parts with the AI loop pack.
    pub ai_loop: bool,
    /// With `ai_loop`: the drafts only (blink and mouth at once, no AI).
    pub ai_draft_only: bool,
    /// With `ai_loop`: what the AI makes and where (kept while it is off).
    pub ai_make: AiMake,
    /// With `ai_loop`: pace both models at 50 % GPU duty.
    pub ai_gentle: bool,
    /// With `ai_loop`: the AI parts play twice in each loop period (twice as fast,
    /// for action scenes); playback only, the saved parts stay the same.
    pub ai_fast: bool,
    /// Wan 17-frame sampling with motion interpolation (independent of playback speed).
    pub ai_fast17: bool,
    /// With `ai_loop`: only the largest parts of a screen are made (ai_loop::FEW).
    pub ai_few: bool,
    /// Play the motion with the screen (60 fps or more; about 60 fps, or 40 in a big
    /// view, where the CPU draws it); off plays it at about 30 fps.
    pub fps60: bool,
}

impl Default for MotionProfile {
    fn default() -> Self {
        let o = lite::Options::default();
        let pct = |v: f32| (v * 100.).round() as u8;
        Self {
            auto_engine: true,
            lite: true,
            frequency: 0,
            size: crate::panel_motion::DEFAULT_SIZE,
            speed: 100,
            expressions: true,
            sfx: true,
            modes: [Mode::Auto; 3],
            mode_sizes: [1; 3],
            face_score: pct(o.face_score),
            face_in_body: pct(o.face_in_body),
            body_score: pct(o.body_score),
            head_up: pct(o.head_up),
            auto_score: pct(o.auto_score),
            ai_loop: false,
            ai_make: AiMake::LocalBody,
            ai_gentle: false,
            ai_fast: false,
            ai_fast17: true,
            ai_few: false,
            ai_draft_only: false,
            fps60: true,
        }
    }
}

impl MotionProfile {
    /// Whether the light analysis runs, given whether the GPU pack can run.
    pub fn engine_lite(&self, gpu_possible: bool) -> bool {
        if self.auto_engine { !gpu_possible } else { self.lite }
    }
    pub fn repeat(&self) -> bool {
        self.frequency > 0
    }
    pub fn pace(&self) -> u8 {
        self.frequency.saturating_sub(1).min(4)
    }
    pub fn detection_is_default(&self) -> bool {
        let d = Self::default();
        (self.face_score, self.face_in_body, self.body_score, self.head_up, self.auto_score)
            == (d.face_score, d.face_in_body, d.body_score, d.head_up, d.auto_score)
    }
    pub fn reset_detection(&mut self) {
        let d = Self::default();
        self.face_score = d.face_score;
        self.face_in_body = d.face_in_body;
        self.body_score = d.body_score;
        self.head_up = d.head_up;
        self.auto_score = d.auto_score;
    }
    pub fn lite_options(&self) -> lite::Options {
        let f = |v: u8| f32::from(v) / 100.;
        lite::Options {
            face_score: f(self.face_score),
            face_in_body: f(self.face_in_body),
            body_score: f(self.body_score),
            head_up: f(self.head_up),
            auto_score: f(self.auto_score),
            expressions: self.expressions,
            sfx: self.sfx,
            head_auto: self.modes[0] == Mode::Auto,
            shaft_auto: self.modes[1] == Mode::Auto,
            hip_auto: self.modes[2] == Mode::Auto,
        }
    }
    /// head, shaft and hip switched on for the analysis.
    pub fn bob_options(&self) -> (bool, bool, bool) {
        let on = |m: Mode| m.enabled(self.lite);
        (on(self.modes[0]), on(self.modes[1]), on(self.modes[2]))
    }

    pub fn encode(&self) -> String {
        let m = |i: usize| self.modes[i].code();
        format!(
            "v2;e={};f={};s={};sp={};x={};sfx={};h={}{};sh={}{};hp={}{};fs={};fb={};bs={};hu={};as={};ai={};fp={};ad={};af={};ag={};a2={};w17={};n4={};hq={};pl={}",
            if self.auto_engine { "auto" } else if self.lite { "lite" } else { "gpu" },
            self.frequency,
            self.size,
            self.speed,
            u8::from(self.expressions),
            u8::from(self.sfx),
            m(0),
            self.mode_sizes[0],
            m(1),
            self.mode_sizes[1],
            m(2),
            self.mode_sizes[2],
            self.face_score,
            self.face_in_body,
            self.body_score,
            self.head_up,
            self.auto_score,
            u8::from(self.ai_loop),
            if self.fps60 { 60 } else { 30 },
            u8::from(self.ai_draft_only),
            u8::from(self.ai_make.faces()),
            u8::from(self.ai_gentle),
            u8::from(self.ai_fast),
            u8::from(self.ai_fast17),
            u8::from(self.ai_few),
            // 2: left to the AI (a version before it reads the usual quality).
            if self.ai_make.act() { 2 } else { u8::from(self.ai_make.hq()) },
            if self.ai_make.comfy() { "comfy" } else { "pc" }
        )
    }

    /// Unknown or missing fields keep their defaults.
    pub fn decode(text: &str) -> Option<Self> {
        Self::decode_with(text, old_place())
    }

    /// `old_place`: where a profile kept without a place had its parts made.
    fn decode_with(text: &str, old_place: bool) -> Option<Self> {
        let mut parts = text.split(';');
        // v1 (before the detection defaults were lowered): its old defaults
        // (face 35, in body 35, body 50) become the new ones.
        let old = match parts.next()? {
            "v1" => true,
            "v2" => false,
            _ => return None,
        };
        let mut p = Self::default();
        let (mut comfy, mut faces, mut hq, mut act) = (old_place, false, false, false);
        for part in parts {
            let Some((k, v)) = part.split_once('=') else { continue };
            let num = |max: u32| v.parse::<u32>().ok().filter(|n| *n <= max);
            let mode = |slot: usize, p: &mut Self| {
                let mut chars = v.chars();
                if let (Some(m), Some(s)) = (chars.next().and_then(|c| Mode::parse(&c.to_string())), chars.next()) {
                    p.modes[slot] = m;
                    p.mode_sizes[slot] = s.to_digit(10).map_or(1, |d| d.min(2) as u8);
                }
            };
            match k {
                "e" => {
                    p.auto_engine = v == "auto";
                    p.lite = v != "gpu";
                }
                "f" => p.frequency = num(5).map_or(p.frequency, |n| n as u8),
                "s" => p.size = num(2).map_or(p.size, |n| n as u8),
                "sp" => p.speed = num(400).filter(|n| *n >= 25).unwrap_or(p.speed),
                "x" => p.expressions = v != "0",
                "sfx" => p.sfx = v != "0",
                "h" => mode(0, &mut p),
                "sh" => mode(1, &mut p),
                "hp" => mode(2, &mut p),
                "fs" => p.face_score = num(95).map_or(p.face_score, |n| n as u8),
                "fb" => p.face_in_body = num(95).map_or(p.face_in_body, |n| n as u8),
                "bs" => p.body_score = num(95).map_or(p.body_score, |n| n as u8),
                "hu" => p.head_up = num(100).map_or(p.head_up, |n| n as u8),
                "as" => p.auto_score = num(95).filter(|n| *n >= 5).map_or(p.auto_score, |n| n as u8),
                "ai" => p.ai_loop = v == "1",
                "fp" => p.fps60 = v != "30",
                "ad" => p.ai_draft_only = v == "1",
                "af" => faces = v == "1",
                "hq" => (hq, act) = (v == "1", v == "2"),
                "pl" => comfy = v == "comfy",
                "ag" => p.ai_gentle = v == "1",
                "w17" => p.ai_fast17 = v == "1",
                "n4" => p.ai_few = v == "1",
                "a2" => p.ai_fast = v == "1",
                _ => {}
            }
        }
        p.ai_make = if act && comfy && !faces { AiMake::ComfyAct } else { AiMake::from_parts(comfy, faces, hq) };
        if old {
            let d = Self::default();
            for (v, was, now) in [(&mut p.face_score, 35, d.face_score), (&mut p.face_in_body, 35, d.face_in_body), (&mut p.body_score, 50, d.body_score)] {
                if *v == was {
                    *v = now;
                }
            }
        }
        Some(p)
    }
}

pub const GLOBAL_KEY: &str = "motion-profile/default";

/// The book's own profile lives beside its color/motion switch.
pub fn book_key(reading_key: &str) -> Option<String> {
    reading_key.strip_prefix("reading-modes/").map(|rest| format!("motion-profile/{rest}"))
}

/// A named set of choices a book can use: the motion (with the AI mode), the AI
/// overlay and blink/mouth, the custom prompt, and the coloring model and strength.
/// Books refer to it by id (book_preset_key), so changing it changes them all.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub profile: MotionProfile,
    pub blend: u8,
    pub expression: u8,
    pub prompt: Option<u64>,
    /// Coloring model (engine::Model::setting_id) and strength; None keeps the current one.
    pub model: Option<String>,
    pub strength: Option<u8>,
}

/// Presets: preset_v1/<id>.
pub const PRESET_PREFIX: &str = "preset_v1/";
/// A book's preset: book_preset_v1/<the book's reading key without "reading-modes/">.
pub const BOOK_PRESET_PREFIX: &str = "book_preset_v1/";

pub fn preset_key(id: u32) -> String {
    format!("{PRESET_PREFIX}{id}")
}

pub fn book_preset_key(reading_key: &str) -> Option<String> {
    reading_key.strip_prefix("reading-modes/").map(|rest| format!("{BOOK_PRESET_PREFIX}{rest}"))
}

impl Preset {
    pub fn encode(&self) -> String {
        let hex = |v: Option<u64>| v.map_or_else(|| "-".to_owned(), |id| format!("{id:016x}"));
        format!(
            "preset1\nname={}\nprofile={}\ntuning={},{}\nprompt={}\nmodel={}\nstrength={}\n",
            self.name.replace(['\r', '\n'], " "),
            self.profile.encode(),
            self.blend,
            self.expression,
            hex(self.prompt),
            self.model.as_deref().unwrap_or("-"),
            self.strength.map_or_else(|| "-".to_owned(), |s| s.to_string()),
        )
    }

    pub fn decode(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != "preset1" {
            return None;
        }
        let mut field = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix('=').map(str::to_owned);
        let name = field("name")?;
        let profile = MotionProfile::decode(&field("profile")?)?;
        let tuning = field("tuning")?;
        let (blend, expression) = tuning.split_once(',')?;
        let (blend, expression) = (blend.parse::<u8>().ok().filter(|v| *v <= 100)?, expression.parse::<u8>().ok().filter(|v| *v <= 100)?);
        let prompt = match field("prompt")?.as_str() {
            "-" => None,
            hex if hex.len() == 16 => Some(u64::from_str_radix(hex, 16).ok()?),
            _ => return None,
        };
        let model = Some(field("model")?).filter(|m| m != "-");
        let strength = match field("strength")?.as_str() {
            "-" => None,
            s => Some(s.parse::<u8>().ok().filter(|v| *v <= 100)?),
        };
        Some(Self { name, profile, blend, expression, prompt, model, strength })
    }
}

/// "book/C:\\…\\Title.zip" → "Title.zip"; "web/Site - Title" → "Site - Title".
pub fn book_label(profile_key: &str) -> String {
    let rest = profile_key.strip_prefix("motion-profile/").unwrap_or(profile_key);
    let rest = rest.split_once('/').map_or(rest, |(_, r)| r);
    rest.rsplit(['\\', '/']).next().unwrap_or(rest).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_round_trip_and_keep_defaults_for_missing_fields() {
        let mut p = MotionProfile::default();
        p.auto_engine = false;
        p.lite = false;
        p.frequency = 3;
        p.speed = 150;
        p.modes = [Mode::Auto, Mode::On, Mode::Off];
        p.mode_sizes = [0, 2, 1];
        p.head_up = 45;
        p.ai_make = AiMake::ComfyHq;
        assert_eq!(MotionProfile::decode(&p.encode()), Some(p));
        assert_eq!(MotionProfile::decode("v2;sp=70"), Some(MotionProfile { speed: 70, ..MotionProfile::default() }));
        assert_eq!(MotionProfile::decode("v3;sp=70"), None);
        let old = MotionProfile::decode("v1;fs=35;fb=35;bs=50;hu=30").unwrap();
        assert!(old.detection_is_default());
        assert_eq!(MotionProfile::decode("v1;bs=60").unwrap().body_score, 60);
        let auto = MotionProfile::decode("v1;e=auto").unwrap();
        assert!(auto.auto_engine && auto.engine_lite(false) && !auto.engine_lite(true));
        let lite = MotionProfile::decode("v1;e=lite").unwrap();
        assert!(!lite.auto_engine && lite.engine_lite(true));
    }

    #[test]
    fn a_profile_kept_before_the_one_choice_means_what_it_did() {
        for (text, here, comfy) in [
            ("v2;ai=1;af=0;hq=0", AiMake::LocalBody, AiMake::ComfyBody),
            ("v2;ai=1;af=1;hq=0", AiMake::LocalFaces, AiMake::ComfyFaces),
            // Kept while this PC made the parts: it made the usual ones.
            ("v2;ai=1;af=0;hq=1", AiMake::LocalBody, AiMake::ComfyHq),
            ("v2;ai=1;af=1;hq=1", AiMake::LocalFaces, AiMake::ComfyFaces),
            ("v2", AiMake::LocalBody, AiMake::ComfyBody),
        ] {
            assert_eq!(MotionProfile::decode_with(text, false).unwrap().ai_make, here, "{text}");
            assert_eq!(MotionProfile::decode_with(text, true).unwrap().ai_make, comfy, "{text}");
        }
        // Once saved with its place, the old setting has no say.
        for make in AiMake::ALL {
            let text = MotionProfile { ai_make: make, ..MotionProfile::default() }.encode();
            for old_place in [false, true] {
                assert_eq!(MotionProfile::decode_with(&text, old_place).unwrap().ai_make, make);
            }
            assert_eq!(AiMake::from_code(make.code()), Some(make));
            assert_eq!(AiMake::from_parts(make.comfy(), make.faces(), make.hq()), if make.act() { AiMake::ComfyBody } else { make });
        }
        assert!((0..4).chain(10..12).all(|code| AiMake::from_code(code).is_none()));
    }

    #[test]
    fn presets_round_trip_and_reject_bad_fields() {
        let p = Preset { name: "アクション\n用".into(), profile: MotionProfile { speed: 150, ..MotionProfile::default() },
            blend: 80, expression: 30, prompt: Some(42), model: Some("light".into()), strength: Some(60) };
        let back = Preset::decode(&p.encode()).unwrap();
        assert_eq!(back.name, "アクション 用");
        assert_eq!(Preset { name: p.name.clone(), ..back }, p);
        let none = Preset { prompt: None, model: None, strength: None, ..p.clone() };
        assert_eq!(Preset { name: none.name.clone(), ..Preset::decode(&none.encode()).unwrap() }, none);
        assert!(Preset::decode(&p.encode().replace("tuning=80", "tuning=180")).is_none());
        assert!(Preset::decode("preset2\n").is_none());
        assert_eq!(book_preset_key("reading-modes/book/C:\\a.zip").as_deref(), Some("book_preset_v1/book/C:\\a.zip"));
    }

    #[test]
    fn auto_runs_in_both_engines() {
        let mut p = MotionProfile::default();
        p.modes = [Mode::Auto, Mode::On, Mode::Off];
        assert_eq!(p.bob_options(), (true, true, false));
        p.lite = false;
        assert_eq!(p.bob_options(), (true, true, false));
        let o = p.lite_options();
        assert!(o.head_auto && !o.shaft_auto && !o.hip_auto);
    }

    #[test]
    fn book_keys_and_labels() {
        assert_eq!(book_key("reading-modes/book/C:\\M\\a.zip").as_deref(), Some("motion-profile/book/C:\\M\\a.zip"));
        assert_eq!(book_label("motion-profile/book/C:\\M\\a.zip"), "a.zip");
        assert_eq!(book_label("motion-profile/web/Site - Title"), "Site - Title");
    }
}
