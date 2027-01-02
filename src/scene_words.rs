//! Words for the video model from the anime tags and the app's motion in a part: fixed rules,
//! no language model. For the choice that leaves the motion to the AI (AiMake::ComfyAct):
//! no draft leads it there, so the words say what goes on in the picture, and how many
//! frames and steps it takes goes by that too (`Play`). With one text
//! for every picture a character eating noodles put them back and began to talk.

use crate::panel_motion::{HeldStick, Kind, Puppet};

// These come from the app's rigs, not the tagger. Keep the vocabulary small:
// every new combination of sentences needs another text encoding in ComfyUI.
pub const MOTIONS: &[Kind] = &[Kind::SlideBar, Kind::IceBar, Kind::HipBob];

// Clockwise in image coordinates. Use the same start and tip as StickGuard.
// Eight directions keep small differences between readings out of the prompt.
const DIRECTIONS: [(&str, &str); 8] = [
    ("right", "to the right"), ("down-right", "diagonally down and right"),
    ("down", "straight down"), ("down-left", "diagonally down and left"),
    ("left", "to the left"), ("up-left", "diagonally up and left"),
    ("up", "straight up"), ("up-right", "diagonally up and right"),
];

fn direction(stick: HeldStick) -> &'static str {
    let dx = f64::from(stick.tip.0) - f64::from(stick.mouth.0);
    let dy = f64::from(stick.tip.1) - f64::from(stick.mouth.1);
    let sector = (dy.atan2(dx) / std::f64::consts::FRAC_PI_4).round() as i32;
    DIRECTIONS[sector.rem_euclid(8) as usize].0
}

/// A cue carries its own scale in percent, before any @left or @right suffix.
/// Unscaled jobs from older versions use the original name alone.
/// IceBar without a stick sways. With one, the renderer distinguishes a head
/// following a held object from a lower-body rig by the empty body mask.
pub fn motion_name(kind: Kind, p: &Puppet) -> Option<String> {
    let name = match (kind, p.stick) {
        (Kind::SlideBar, Some(stick)) => format!("slide_bar:{}", direction(stick)),
        (Kind::IceBar, Some(stick)) => {
            let part = if p.body.is_empty() { "body" } else { "head" };
            format!("ice_bar:{part}:{}", direction(stick))
        }
        (Kind::IceBar, None) => "ice_bar".into(),
        (Kind::HipBob, _) => "hip_bob".into(),
        _ => return None,
    };
    Some(if p.scale == 100 { name } else { format!("{name}~{}", p.scale) })
}

/// Scale is diagnostic only. A side suffix, if present, is parsed by hip_pair first.
fn cue_name(cue: &str) -> &str {
    match cue.split_once('~') {
        Some((name, pct)) if pct.parse::<u32>().is_ok() => name,
        _ => cue,
    }
}

fn along(name: &str, prefix: &str) -> Option<&'static str> {
    let name = name.strip_prefix(prefix)?;
    DIRECTIONS.iter().find_map(|&(code, words)| (name == code).then_some(words))
}

fn slide_way(motions: &[&str]) -> Option<&'static str> {
    let find = |prefix| motions.iter().find_map(|m| along(cue_name(m), prefix));
    find("slide_bar:").or_else(|| find("ice_bar:head:"))
        .or_else(|| motions.iter().any(|m| cue_name(m) == "slide_bar").then_some("in a straight line"))
}

/// The same order as the original single subject prompt. Prefer a measured
/// axis within one side, without letting it erase motion on the other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hip {
    Sway,
    Bob,
    Along(&'static str),
}

impl Hip {
    pub fn from_name(name: &str) -> Option<Self> {
        match cue_name(name) {
            "ice_bar" => Some(Self::Sway),
            "hip_bob" => Some(Self::Bob),
            name => along(name, "ice_bar:body:").map(Self::Along),
        }
    }

    pub fn priority(self) -> u8 {
        match self { Self::Sway => 1, Self::Bob => 2, Self::Along(_) => 3 }
    }

    fn action(self) -> String {
        match self {
            // Along the facing line, not a sway: the stroke has a clear far
            // end, a brief hold there, and a return along the same line.
            Self::Bob => "hips drive back and forth along the direction they face, in firm, full strokes, pausing briefly at the far end of each stroke.".into(),
            Self::Sway => "hips drive back and forth in firm, full strokes, pausing briefly at the far end of each stroke.".into(),
            Self::Along(way) => format!("hips drive {way} and back along the same line, in firm, full strokes, pausing briefly at the far end of each stroke."),
        }
    }
}

/// The two suffixes are added together, only to lower-body cues. Keep the
/// unsuffixed job format for every other picture.
fn hip_pair<'a>(motions: impl Iterator<Item = &'a str>) -> Option<[Hip; 2]> {
    let (mut left, mut right) = (None, None);
    for motion in motions {
        if let Some((name, side)) = motion.split_once('@') {
            if let Some(hip) = Hip::from_name(name) {
                match side {
                    "left" => left = Some(hip),
                    "right" => right = Some(hip),
                    _ => {}
                }
            }
        }
    }
    Some([left?, right?])
}

/// The tags the rules ask for (Danbooru's, as wd-tagger names them).
pub const TAGS: &[&str] = &[
    "1girl", "1boy", "2girls", "2boys", "multiple_girls", "multiple_boys", "3girls", "3boys",
    "eating", "food", "noodles", "ramen", "mochi", "mochi_trail", "rice", "onigiri", "cake", "bread", "burger", "ice_cream", "fruit", "cookie", "chopsticks",
    "drinking", "drinking_straw", "smoking", "cigarette", "crying", "tears", "laughing", "shouting", "singing", "open_mouth", "angry", "sleeping",
    "running", "walking", "jumping", "midair", "dancing", "swimming", "underwater", "fighting", "battle", "punching", "kicking",
    "holding_weapon", "holding_sword", "waving", "hug", "reading", "holding_book", "writing", "holding_phone", "playing_instrument", "riding_bicycle", "cooking",
    "steam", "snow", "snowing", "rain", "smoke", "fire", "petals", "falling_petals", "falling_leaves", "water", "ocean", "waves", "bubble", "wind", "floating_hair", "electricity", "sparks",
    "smile", "breath", "lantern", "paddle", "racket", "holding_animal", "cat", "dog", "bird",
    "explicit", "questionable", "fellatio", "irrumatio", "deepthroat", "cunnilingus", "oral",
    "paizuri", "handjob", "footjob", "masturbation", "thigh_sex", "fingering", "sex_toy", "vibrator", "dildo",
    "sex", "vaginal", "anal", "cowgirl_position", "missionary", "doggystyle", "sex_from_behind",
    "girl_on_top", "boy_on_top", "standing_sex",
    "nude", "topless", "tongue_out", "drooling", "blush", "sweat", "ahegao", "cum", "saliva", "after_sex",
    "penis", "pussy", "breasts", "nipples", "erection", "anus", "testicles",
    "speech_bubble", "comic", "text_focus", "monochrome", "greyscale",
    "cup", "mug", "teacup", "wine_glass", "drinking_glass", "bottle", "can", "holding_cup", "holding_bottle", "holding_can",
    "screaming", "raised_fist", "clenched_hand", "arm_up", "arms_up", "hand_up", "hands_up",
    "looking_back", "turning_head", "yawning", "spinning", "throwing", "stretching",
];

/// From where a tag counts, as for the app's own motion.
const SURE: f32 = 0.35;
/// Tears alone are a detail of the drawing, not evidence of sobbing.
const CRYING: f32 = 0.70;
/// For what moves by itself in the air: saying it where there is little of it harms nothing.
const LIKELY: f32 = 0.3;

/// How a part moves where the motion is left to the AI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    /// Five seconds of somebody doing something, one step after another.
    Act,
    /// Every other part (`tell`): three seconds, as all were made before there was acting.
    Led,
}

impl Play {
    /// The video's frames, the first and the last of them the same picture, and the
    /// steps of the two samplers together.
    pub fn recipe(self) -> (usize, usize) {
        match self {
            Self::Act => (81, 4),
            Self::Led => (49, 2),
        }
    }

    /// The time between two frames, where the part plays at its own speed: 16 a second.
    /// The others are stretched over the loop of the app's own motion.
    pub fn frame_ms(self) -> Option<u32> {
        (self != Self::Led).then_some(63)
    }

    /// Whether a finished part of `frames`, `ms` apart, plays at its own speed. Pages may
    /// still hold the short calm ones of 32 frames that were made for a while.
    pub fn own_speed(frames: usize, ms: u32) -> bool {
        Self::Act.frame_ms() == Some(ms) && (frames + 1 == Self::Act.recipe().0 || frames == 32)
    }

    /// How much there is to do for ComfyUI, against `Led`.
    pub fn work(self) -> f64 {
        let of = |p: Self| { let (frames, steps) = p.recipe(); (frames.div_ceil(4) * steps) as f64 };
        of(self) / of(Self::Led)
    }

    /// In the job line and before the text kept with a part; none for `Led`.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Act => Some("act"),
            Self::Led => None,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        (Self::Act.name() == Some(name)).then_some(Self::Act)
    }

    /// `text` with how its part moves before it, as it is kept with the part: "[act] She …".
    pub fn mark(self, text: &str) -> String {
        self.name().map_or(text.to_owned(), |name| format!("[{name}] {text}"))
    }

    /// The other way round: how the part moves, where that is said, and the text alone.
    /// "[quiet]", kept with parts for a while, says nothing any more.
    pub fn unmark(text: &str) -> (Option<Self>, &str) {
        let text = text.trim();
        if let Some(rest) = text.strip_prefix("[quiet]") {
            return (None, rest.trim());
        }
        let marked = || {
            let (name, rest) = text.strip_prefix('[')?.split_once(']')?;
            Some((Some(Self::from_name(name.trim())?), rest.trim()))
        };
        marked().unwrap_or((None, text))
    }
}

/// How a part moves and the text for it. `asked`: the user chose it for this part.
/// A motion the app measured keeps its own words; of the others, those that show
/// somebody doing something are acted out, and the rest are made as they always were.
pub fn plan(score: impl Fn(&str) -> f32, faces: usize, motions: &[&str], lettering: Option<bool>, asked: Option<Play>) -> (Play, String) {
    match asked {
        Some(Play::Act) => {
            let text = contact_performance(&score, faces, motions, lettering, false)
                .or_else(|| performance(&score, faces, lettering))
                .unwrap_or_else(|| ending(&score, faces, lettering, &any_performance(&score, faces)));
            (Play::Act, text)
        }
        Some(Play::Led) | None => {
            if asked.is_none() {
                if let Some(text) = contact_performance(&score, faces, motions, lettering, true) {
                    return (Play::Act, text);
                }
            }
            let (text, led) = tell(&score, faces, motions, lettering);
            if led == Some(Lead::Sure) {
                return (Play::Led, text);
            }
            performance(&score, faces, lettering).map_or((Play::Led, text), |text| (Play::Act, text))
        }
    }
}

/// The tag line that names a contact scene, as in `tell`.
fn tag_line(score: &dyn Fn(&str) -> f32) -> String {
    let mut line: Vec<String> = Vec::new();
    for tag in ["1girl", "1boy", "2girls", "2boys", "multiple_girls", "multiple_boys"] {
        if score(tag) >= SURE { line.push(tag.replace('_', " ")); }
    }
    for tag in ["fellatio", "irrumatio", "deepthroat", "cunnilingus", "oral",
                "paizuri", "handjob", "footjob", "masturbation", "thigh_sex", "fingering", "sex_toy", "vibrator", "dildo",
                "sex", "vaginal", "anal", "cowgirl_position", "missionary", "doggystyle", "sex_from_behind",
                "girl_on_top", "boy_on_top", "standing_sex",
                "nude", "topless", "tongue_out", "drooling", "blush", "sweat", "ahegao", "cum", "saliva", "after_sex",
                "penis", "pussy", "breasts", "nipples", "erection", "anus", "testicles",
                "explicit", "questionable"] {
        if score(tag) >= LIKELY { line.push(tag.replace('_', " ")); }
    }
    format!("{}.", line.join(", "))
}

/// A contact scene acted out over the longer recipe. Only what the tags
/// show is said: the driver where one is named or measured, and the
/// reaction the state tags already draw. Where the peak is already in
/// the picture, the face carries the rest of it; the driver only keeps
/// going beside it. None: no contact scene here.
fn contact_performance(score: &dyn Fn(&str) -> f32, faces: usize, motions: &[&str], lettering: Option<bool>, peak_only: bool) -> Option<String> {
    let has = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= SURE);
    if has(&["sleeping"]) {
        return None;
    }
    let act = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= LIKELY);
    let head_act = act(&["fellatio", "irrumatio", "deepthroat", "cunnilingus", "oral"]);
    let shaft_act = act(&["paizuri", "handjob", "footjob", "masturbation", "thigh_sex", "fingering", "sex_toy", "vibrator", "dildo"]);
    let hip_act = act(&["sex", "vaginal", "anal", "cowgirl_position", "missionary", "doggystyle", "sex_from_behind", "girl_on_top", "boy_on_top", "standing_sex"]);
    let act_any = head_act || shaft_act || hip_act;
    let state = act(&["tongue_out", "drooling", "ahegao", "cum", "saliva", "after_sex"]);
    let parts = act(&["penis", "pussy", "erection", "anus", "testicles"]);
    let rated = has(&["explicit", "questionable"]);
    let tagged = act_any || rated || state || parts;
    let slide = slide_way(motions).is_some();
    let body = hip_pair(motions.iter().copied()).is_some()
        || motions.iter().any(|m| Hip::from_name(m).is_some());
    let face = faces > 0;
    let head_tag = face && !slide && score("crying") < CRYING
        && has(&["open_mouth"]) && has(&["breath", "tongue_out", "drooling", "ahegao"]);
    // The peak is already drawn where these stand; what is left to act
    // is the reaction to it, not the peak again.
    let peak = act(&["cum", "after_sex", "ahegao"]);
    // A tongue out for ice cream is state too: a contact scene needs
    // the rating, the parts, or the peak beside the cue or the state.
    let sure = act_any || rated || parts || peak;
    if !act_any && !(sure && (slide || body || head_tag)) && !(state && face && sure) {
        return None;
    }
    // On its own, only the peak is acted out: a driver still going
    // reads stronger in the short recipe, and the longer one only
    // thins it out. Asked for, either phase is acted out.
    if peak_only && !peak && (act_any || slide || body) {
        return None;
    }
    let breasts = score("breasts") >= LIKELY;
    let driver = if hip_act || (tagged && body && !slide && !head_act) {
        if breasts {
            "The hips slam back and forth in a fast piston motion, faster and deeper, the whole body shaking with each thrust and the breasts bouncing."
        } else {
            "The hips slam back and forth in a fast piston motion, faster and deeper, the whole body shaking with each thrust."
        }
    } else if head_act {
        "The head bobs fast and deep, sucking in and out with large movement, faster and deeper. The partner stays visible and in contact with the mouth through the whole motion; nothing disappears."
    } else if shaft_act {
        "Fast stroking back and forth with large movement, faster and harder, the contact never breaking."
    } else if slide || head_tag {
        "Fast, deep movement back and forth with large travel, faster and deeper, the contact never breaking."
    } else {
        ""
    };
    // The reaction the picture already shows, at most two of its signs.
    let mut reaction: Vec<&str> = Vec::new();
    for (tag, text) in [
        ("tears", "Tears well up and roll down the cheeks."),
        ("tongue_out", "The tongue stays out, trembling."),
        ("drooling", "Drool spills from the lips."),
        ("saliva", "Saliva stretches and drips."),
        ("sweat", "Sweat beads and runs down the skin."),
        ("blush", "The cheeks flush deeper."),
        ("open_mouth", "The mouth opens and closes slowly."),
    ] {
        if face && score(tag) >= LIKELY && reaction.len() < 2 {
            reaction.push(text);
        }
    }
    let steps = if peak && face {
        // The face leads; the driver keeps going beside it, as drawn.
        let mut steps = String::new();
        if !driver.is_empty() {
            steps.push_str(driver);
            steps.push_str(" The whole body undulates and trembles with each movement, arching and twisting. The movement keeps going fast beside the reaction. ");
        }
        steps.push_str(&reaction.join(" "));
        if !steps.is_empty() { steps.push(' '); }
        steps.push_str("The expression changes strongly, the whole face reacting.");
        steps
    } else if peak {
        // No face to react with: the driver carries the peak itself.
        format!("{driver} The whole body trembles and shakes.")
    } else if driver.is_empty() {
        let mut steps = reaction.join(" ");
        if !steps.is_empty() { steps.push(' '); }
        steps.push_str("The expression changes strongly, the whole face reacting.");
        steps
    } else {
        // The measured direction and the rhythm the short recipe had,
        // scaled to the longer one: without them the same words over
        // five seconds read slow and small.
        let mut steps = driver.to_owned();
        if let Some(way) = slide_way(motions) {
            steps.push_str(&format!(" The head slides {way} and back along the same straight line, in firm, full strokes."));
        } else if let Some(hip) = motions.iter().rev().filter_map(|m| Hip::from_name(m)).max_by_key(|m| m.priority()) {
            if hip_act || body {
                let action = hip.action().replace(", pausing briefly at the far end of each stroke", "");
                steps.push_str(&format!(" The {action}"));
            }
        }
        let times = if hip_act || body { "five" } else { "four" };
        steps.push_str(" The whole body undulates and trembles with each movement, arching and twisting.");
        steps.push_str(&format!(" The motion starts immediately and repeats {times} times in a firm, even rhythm. Hair and soft parts follow a moment behind the main movement."));
        if !reaction.is_empty() {
            steps.push(' ');
            steps.push_str(&reaction.join(" "));
        }
        steps
    };
    // The short recipe's closing, not the acting one: fewer words
    // beside the driver, more of the motion.
    let text = format!("{} {} Static camera, no cuts, no new objects. Clean line art, same character design and colors. {}",
        tag_line(score), steps,
        text_rule(lettering.unwrap_or_else(|| has(&["speech_bubble", "comic", "text_focus"]))));
    Some(text)
}

/// Who a picture shows: "She", "she", "her", and the s of "lifts".
struct Who {
    she: &'static str,
    low: &'static str,
    her: &'static str,
    s: &'static str,
}

impl Who {
    fn of(score: &dyn Fn(&str) -> f32, faces: usize) -> Self {
        let has = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= SURE);
        let (girl, boy) = (has(&["1girl"]), has(&["1boy"]));
        let several = girl && boy || has(&["2girls", "2boys", "3girls", "3boys", "multiple_girls", "multiple_boys"]);
        let (she, low, her, s) = match (several, girl, boy) {
            // As in `tell`: the others show no face to act with.
            (true, ..) if faces == 1 => ("The character whose face shows", "the character", "the", "s"),
            (true, ..) => ("They", "they", "their", ""),
            (_, true, _) => ("She", "she", "her", "s"),
            (_, _, true) => ("He", "he", "his", "s"),
            _ => ("The character", "the character", "the", "s"),
        };
        Self { she, low, her, s }
    }

    /// "{She} lift{s} {her} head" for them.
    fn say(&self, text: &str) -> String {
        let es = if self.s.is_empty() { "" } else { "es" };
        text.replace("{She}", self.she).replace("{she}", self.low).replace("{her}", self.her).replace("{s}", self.s).replace("{es}", es)
    }
}

const LARGE: &str = "Large, clear body movement.";
const FAST: &str = "Large, fast, dynamic body movement.";

/// What the picture's tags say is going on, as two or three steps in their order.
/// None: nothing does. A blink, the breath and swaying hair are not named here: the
/// model did those and nothing else. Things and hands only where a tag shows them.
fn performance(score: &dyn Fn(&str) -> f32, faces: usize, lettering: Option<bool>) -> Option<String> {
    let has = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= SURE);
    if has(&["sleeping"]) {
        return None;
    }
    let who = Who::of(score, faces);
    let steps = rush(&has)
        .or_else(|| (faces > 0).then(|| with_face(score, &has)).flatten())
        .or_else(|| with_body(&has))?;
    Some(ending(score, faces, lettering, &who.say(&steps)))
}

/// Movements of the whole body that go before what the face does.
fn rush(has: &dyn Fn(&[&str]) -> bool) -> Option<String> {
    let (steps, how) = if has(&["fighting", "battle", "punching", "kicking"]) {
        ("The blow follows through with force, the whole body turns with it, then {she} pull{s} back and throw{s} {her} weight into the next one.", FAST)
    } else if has(&["running"]) {
        ("{She} run{s} at full speed, arms and legs swinging in turn, lean{s} into it and push{es} on harder.", FAST)
    } else if has(&["dancing", "spinning"]) {
        ("{She} sway{s} to one side, turn{s} the whole body with a swing of the arms, then sway{s} back to the other side.", LARGE)
    } else if has(&["paddle", "racket"]) {
        ("{She} draw{s} back, swing{s} hard with the whole body, then follow{s} through and step{s} back.", FAST)
    } else if has(&["jumping"]) {
        ("{She} rise{s} higher into the air, stretch{es} the whole body out, then come{s} down with bent knees.", FAST)
    } else if has(&["riding_bicycle"]) {
        ("{She} pedal{s} hard, lean{s} forward over the handlebars, then sit{s} up again as the wheels roll on.", LARGE)
    } else {
        return None;
    };
    Some(format!("{steps} {how}"))
}

/// What a face is busy with.
fn with_face(score: &dyn Fn(&str) -> f32, has: &dyn Fn(&[&str]) -> bool) -> Option<String> {
    let crying = score("crying") >= CRYING;
    let happy = !crying && !has(&["tears", "angry"]);
    let fist = has(&["raised_fist"]) || has(&["clenched_hand"]) && has(&["arm_up", "arms_up", "hand_up", "hands_up"]);
    // The end of a bite or a sip.
    let glad = if happy { "turn{s} {her} head toward the viewer and laugh{s} with {her} mouth open" } else { "turn{s} {her} head and look{s} up" };
    let food = food(has);
    let (steps, how) = if has(&["mochi_trail"]) {
        // The hands stay out of it: "with the hands" made an arm of the strip.
        (format!("{{She}} pull{{s}} {{her}} head back so that the strip of soft {food} at {{her}} mouth stretches long and thin, then bite{{s}} it off, chew{{s}} with full cheeks and swallow{{s}}. The strip stays {food}; the arms stay where they are."), LARGE)
    } else if has(&["eating"]) && has(&["noodles", "ramen"]) {
        (format!("{{She}} lean{{s}} forward and slurp{{s}} the noodles up into {{her}} mouth, chew{{s}} with full cheeks, then lift{{s}} {{her}} head, {glad}."), LARGE)
    } else if has(&["tongue_out"]) && has(&["ice_cream"]) {
        (format!("{{She}} lick{{s}} up the side of the ice cream with a long stroke of the tongue, close{{s}} {{her}} mouth to taste it, then {glad}."), LARGE)
    } else if has(&["eating"]) {
        (format!("{{She}} open{{s}} {{her}} mouth wide, take{{s}} a big bite of the {food} and chew{{s}} with full cheeks, then {glad}."), LARGE)
    } else if has(&["drinking"]) {
        let cup = [("mug", "mug"), ("teacup", "cup"), ("cup", "cup"), ("wine_glass", "glass"), ("drinking_glass", "glass"), ("bottle", "bottle"), ("can", "can")]
            .into_iter().find(|(tag, _)| has(&[tag])).map(|(_, name)| name);
        let held = has(&["holding_cup", "holding_bottle", "holding_can"]);
        (if has(&["drinking_straw"]) {
            format!("{{She}} lean{{s}} in and suck{{s}} at the straw, {{her}} cheeks drawn in, then let{{s}} go of it, {glad}.")
        } else if let Some(cup) = cup.or(held.then_some("cup")).filter(|_| held) {
            format!("{{She}} lift{{s}} the {cup} to {{her}} mouth, tilt{{s}} it and take{{s}} a sip, then lower{{s}} the {cup}, {glad}.")
        } else {
            format!("{{She}} tilt{{s}} {{her}} head back and take{{s}} a long sip, then lower{{s}} {{her}} head, {glad}.")
        }, LARGE)
    } else if has(&["shouting", "screaming"]) || has(&["open_mouth"]) && has(&["angry"]) {
        (if fist {
            "{She} lean{s} forward, swing{s} the raised fist down hard and shake{s} {her} head while shouting, then pull{s} back and pant{s} with {her} shoulders heaving.".to_owned()
        } else {
            "{She} lean{s} forward and shout{s} with {her} mouth wide open, shake{s} {her} head hard, then pull{s} back and pant{s} with {her} shoulders heaving.".to_owned()
        }, FAST)
    } else if crying {
        ("{She} lower{s} {her} head and sob{s} with {her} shoulders shaking, then lift{s} {her} face with tears running down {her} cheeks and shake{s} {her} head.".to_owned(), LARGE)
    } else if has(&["laughing"]) {
        ("{She} throw{s} {her} head back and laugh{s} out loud with {her} mouth wide open, then lean{s} forward with {her} shoulders bouncing and look{s} up with a big smile.".to_owned(), LARGE)
    } else if has(&["singing"]) {
        ("{She} lift{s} {her} chin and sing{s} with {her} mouth wide open, sway{s} the whole body to one side and then to the other.".to_owned(), LARGE)
    } else if has(&["yawning"]) {
        ("{She} tilt{s} {her} head back and yawn{s} with {her} mouth wide open, then let{s} {her} head sink forward and shake{s} it awake.".to_owned(), LARGE)
    } else if has(&["open_mouth"]) && has(&["smile"]) {
        ("{She} tilt{s} {her} head to one side and laugh{s} with {her} mouth open, then lean{s} toward the viewer and nod{s} with a bright smile.".to_owned(), LARGE)
    } else if has(&["looking_back", "turning_head"]) {
        ("{She} turn{s} {her} head away, then turn{s} it back over {her} shoulder toward the viewer and tilt{s} it to one side.".to_owned(), LARGE)
    } else {
        return None;
    };
    Some(format!("{steps} {how}"))
}

/// The other things a body does, with or without a face in the picture.
fn with_body(has: &dyn Fn(&[&str]) -> bool) -> Option<String> {
    let steps = if has(&["swimming"]) {
        "{She} pull{s} through the water with one arm and then the other, kick{s} with the legs and glide{s} on."
    } else if has(&["walking"]) {
        "{She} walk{s} on with long steps, the arms swinging, then turn{s} the upper body to look to the side."
    } else if has(&["hug"]) {
        "{She} pull{s} the hug tighter, rock{s} from one side to the other, then lean{s} {her} head in closer."
    } else if has(&["waving"]) {
        "{She} wave{s} {her} raised hand widely from side to side, lean{s} forward with it, then straighten{s} up again."
    } else if has(&["playing_instrument"]) {
        "{She} play{s} the instrument with quick fingers, sway{s} the whole body to one side, then to the other."
    } else if has(&["cooking"]) {
        "{She} stir{s} the food with wide turns of the arm, lean{s} in to look, then straighten{s} up again."
    } else if has(&["throwing"]) {
        "{She} draw{s} the arm far back, throw{s} with the whole body, then follow{s} through."
    } else if has(&["stretching"]) {
        "{She} stretch{es} the whole body upward, lean{s} to one side, then let{s} the shoulders drop."
    } else {
        return None;
    };
    Some(format!("{steps} {LARGE}"))
}

/// For a picture whose tags name nothing that goes on and that the user wants acted out all
/// the same: somebody talks, or only shows a face.
fn any_performance(score: &dyn Fn(&str) -> f32, faces: usize) -> String {
    let has = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= SURE);
    // Not every panel of a page the same: one of two, always the same one for a picture.
    let other = (TAGS.iter().map(|tag| score(tag)).sum::<f32>() * 1000.) as u32 % 2 == 1;
    let steps = if faces == 0 {
        "The body turns to one side, leans forward, then turns back and straightens up."
    } else if has(&["sleeping"]) {
        "{She} stir{s} in {her} sleep, turn{s} {her} head to the other side, then settle{s} down again. The eyes stay closed."
    } else if has(&["angry"]) {
        "{She} lean{s} forward with a glare, shake{s} {her} head hard, then turn{s} {her} face away and look{s} back at the viewer."
    } else if has(&["open_mouth"]) {
        if other {
            "{She} turn{s} {her} head to one side while talking, then turn{s} back, lean{s} closer to the viewer and talk{s} on with {her} mouth opening wide."
        } else {
            "{She} lean{s} forward and talk{s} with {her} mouth opening wide, nod{s} firmly, then lean{s} back and tilt{s} {her} head to one side while talking on."
        }
    } else if has(&["tears"]) {
        "{She} lower{s} {her} head and turn{s} it away, then lift{s} {her} face again and look{s} up."
    } else if has(&["smile"]) {
        "{She} tilt{s} {her} head to one side with a bright smile, lean{s} toward the viewer, then nod{s} and straighten{s} up again."
    } else if other {
        "{She} lower{s} {her} head and look{s} down, then lift{s} it, turn{s} to the other side and lean{s} toward the viewer."
    } else {
        "{She} turn{s} {her} head and look{s} away to the side, then turn{s} back, lean{s} toward the viewer and tilt{s} {her} head."
    };
    Who::of(score, faces).say(&format!("{steps} {LARGE}"))
}

/// What stays as drawn, after the steps.
fn ending(score: &dyn Fn(&str) -> f32, faces: usize, lettering: Option<bool>, steps: &str) -> String {
    let has = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= SURE);
    let mut say = vec![steps];
    if faces == 0 {
        // Faces grew on bellies and hands.
        say.push("This is a close view with no face in it: skin and cloth keep their drawn shapes and markings.");
    }
    say.push("Static camera, no cuts. Clean line art, same character design.");
    say.push(if has(&["monochrome", "greyscale"]) { "It stays a black and white ink drawing." } else { "The colors stay the same." });
    if has(&["comic"]) {
        say.push("Panel borders stay exactly as drawn.");
    }
    say.push(text_rule(lettering.unwrap_or_else(|| has(&["speech_bubble", "comic", "text_focus"]))));
    say.join(" ")
}

/// "There is no text" where there was some made a face of a balloon; without the
/// second sentence subtitles came up.
fn text_rule(lettering: bool) -> &'static str {
    if lettering {
        "Speech balloons and letters already drawn stay exactly as they are. No subtitles, no captions, no other text appears."
    } else {
        "There is no text in the video, no subtitles and no captions."
    }
}

fn food(has: &dyn Fn(&[&str]) -> bool) -> String {
    ["mochi", "rice", "onigiri", "cake", "bread", "burger", "ice_cream", "fruit", "cookie"].into_iter()
        .find(|food| has(&[food])).map_or("food".to_owned(), |food| food.replace('_', " "))
}

/// What leads the motion the app has words of its own for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lead {
    /// Measured in the picture, or said by its tags.
    Sure,
    /// Taken from the mouth alone: something the face is busy with goes before it.
    Guess,
}
/// The text for a part that is not acted out. `score`: the tagger's, 0 to 1. `faces`: how many the part shows;
/// nothing speaks of a face's parts without one (they grew on bellies and hands), nor of
/// everybody's where several people show only one.
/// `lettering`: the video model sees some (its balloons were taken out); None: only the
/// tags can say.
/// What the rules do not know stays calm: a blink, the breath, hair and clothes.
pub fn words(score: impl Fn(&str) -> f32, faces: usize, motions: &[&str], lettering: Option<bool>) -> String {
    tell(&score, faces, motions, lettering).0
}

/// `words`, and what leads the motion in them, if anything does.
fn tell(score: &dyn Fn(&str) -> f32, faces: usize, motions: &[&str], lettering: Option<bool>) -> (String, Option<Lead>) {
    let face = faces > 0;
    let has = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= SURE);
    let (girl, boy) = (has(&["1girl"]), has(&["1boy"]));
    let several = girl && boy || has(&["2girls", "2boys", "3girls", "3boys", "multiple_girls", "multiple_boys"]);
    let (who, she, her, s) = match (several, girl, boy) {
        (true, ..) => ("The anime characters", "They", "their", ""),
        (_, true, _) => ("The female anime character", "She", "her", "s"),
        (_, _, true) => ("The male anime character", "He", "his", "s"),
        _ => ("The anime character", "The character", "the", "s"),
    };
    let low = she.to_lowercase();
    let mut say: Vec<String> = Vec::new();
    let mut acts = false;
    // The words for the face; the body's stay everybody's.
    let one = several && faces == 1;
    let (face_who, face_she, face_low, face_her, face_s) = if one {
        ("The character whose face shows", "The character whose face shows", "the character", "the", "s")
    } else {
        (who, she, low.as_str(), her, s)
    };
    let asleep = has(&["sleeping"]);
    let close = face && motions.contains(&"close_up");
    let head = slide_way(motions);
    let slide = head.is_some();
    let pair = hip_pair(motions.iter().copied());
    // Rigs arrive largest first. Keep the first one on equal priority.
    let body = motions.iter().rev().filter_map(|m| Hip::from_name(m)).max_by_key(|m| m.priority());
    // No measured axis, but the tags together say the head is the driver:
    // an open mouth with breath is not speech. Without this the words only
    // ever made the face talk. Tears do not say it: an ordinary scene where
    // somebody cries while talking has them too.
    let head_tag = face && !asleep && !close && !slide
        && score("crying") < CRYING
        && has(&["open_mouth"]) && has(&["breath", "tongue_out", "drooling", "ahegao"]);
    // The tagger knows the act even where no axis was measured. Naming the
    // driver and its contact is what makes the model reproduce it; the
    // measured direction, where there is one, still leads.
    let act = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= LIKELY);
    let head_act = !asleep && act(&["fellatio", "irrumatio", "deepthroat", "cunnilingus", "oral"]);
    let shaft_act = !asleep && act(&["paizuri", "handjob", "footjob", "masturbation", "thigh_sex", "fingering", "sex_toy", "vibrator", "dildo"]);
    let hip_act = !asleep && act(&["sex", "vaginal", "anal", "cowgirl_position", "missionary", "doggystyle", "sex_from_behind", "girl_on_top", "boy_on_top", "standing_sex"]);
    let rated = has(&["explicit", "questionable"]);
    let guided = slide || body.is_some() || pair.is_some() || head_tag || head_act || shaft_act || hip_act;
    // State tags alone still name the scene; without them a close view
    // read as speech and a stray animal.
    let state = !asleep && act(&["tongue_out", "drooling", "ahegao", "cum", "saliva", "after_sex"]);
    // A close view may show no act tag at all, only the parts in contact.
    let parts = !asleep && act(&["penis", "pussy", "erection", "anus", "testicles"]);
    let act_any = head_act || shaft_act || hip_act;
    // A faceless close view may score every tag under its usual line;
    // even a weak sign of the parts in contact names the scene, where
    // the calm close-view words would leave it all but still.
    let weak_close = !face && !asleep && !act_any
        && ["sex", "vaginal", "anal", "penis", "pussy", "erection", "anus", "testicles", "explicit", "questionable"]
            .iter().any(|tag| score(tag) >= 0.15);
    let tagged = act_any || rated || state || parts || weak_close;

    // The tags name the act directly; the sentences after them only say
    // what tags cannot: direction, rhythm, and what must stay intact.
    if tagged {
        say.push(tag_line(score));
    }
    // Tags name the scene, not the strength. Say the strength plainly.
    // Name the visible result, not only the driver: a piston reads from
    // the shaking body and the bouncing that follows it.
    let piston = if score("breasts") >= LIKELY {
        "The hips slam back and forth in a fast piston motion, the whole body shaking with each thrust and the breasts bouncing, again and again."
    } else {
        "The hips slam back and forth in a fast piston motion, the whole body shaking with each thrust, again and again."
    };
    if hip_act {
        say.push(piston.into());
    }
    if head_act {
        say.push("The head bobs fast and deep, sucking in and out with large movement, again and again. The partner stays visible and in contact with the mouth through the whole motion; nothing disappears.".into());
    }
    if shaft_act {
        say.push("Fast stroking back and forth with large movement, again and again.".into());
    }
    // The receiver's whole body answers the driver; without this the
    // motion stays at the contact point and the body lies still.
    if (head_act || shaft_act) && !hip_act {
        say.push("The whole body undulates and trembles with each movement, arching and twisting.".into());
    }
    if tagged && !act_any && (body.is_some() || pair.is_some() || weak_close) && !slide && !head_tag {
        say.push(piston.into());
    }
    if tagged && !act_any && (slide || head_tag) {
        say.push("Fast, deep movement back and forth with large travel, again and again.".into());
    }
    // Lead with the main motion. Give each side its own axis where needed.
    // Beside an act tag, a direction for another driver only fights it:
    // a head scene measured as hips made the hips drive instead.
    let hip_cue = hip_act || (!act_any && !(tagged && (slide || head_tag)));
    let head_cue = !act_any || head_act || shaft_act;
    if hip_cue {
      let action = |hip: Hip| {
          let text = hip.action();
          if tagged { text.replace(", pausing briefly at the far end of each stroke", "") } else { text }
      };
      if let Some([left, right]) = pair {
        if left == right {
            say.push(format!("On both the left and the right, the {}", action(left)));
        } else {
            say.push(format!("On the left, the {}", action(left)));
            say.push(format!("On the right, the {}", action(right)));
        }
      } else if let Some(hip) = body {
        say.push(format!("The {}", action(hip)));
      }
    }
    if head_tag && !act_any {
        say.push("The head moves back and forth along a straight line, in firm, full strokes, pausing briefly at the far end of each stroke.".into());
    }
    if head_cue {
      if let Some(way) = head {
        // Describe only the trajectory. Naming an object can make the model draw one.
        let subject = if face { "The head" } else { "The visible part" };
        say.push(if tagged {
            format!("{subject} slides {way} and back along the same straight line, in firm, full strokes.")
        } else {
            format!("{subject} slides {way} and back along the same straight line, in firm, full strokes, pausing briefly at the far end of each stroke.")
        });
      }
    }
    if guided {
        // The followers lag a moment behind the driver instead of moving
        // as one rigid piece, and everything else in the scene stays put.
        // The piston reads at three strokes; twice felt slow for it alone.
        let piston = hip_act || (tagged && !act_any && (body.is_some() || pair.is_some()) && !slide && !head_tag);
        say.push(if piston {
            "The motion starts immediately and repeats three times in a firm, even rhythm. Hair and soft parts follow a moment behind the main movement."
        } else if tagged {
            "The motion starts immediately and repeats twice in a firm, even rhythm. Hair and soft parts follow a moment behind the main movement."
        } else if slide && (pair.is_some() || body.is_some()) {
            "Both motions start immediately and repeat twice in a firm, even rhythm. Hair and soft parts follow a moment behind the main movement, and the rest of the scene stays in place."
        } else {
            "The motion starts immediately and repeats twice in a firm, even rhythm. Hair and soft parts follow a moment behind the main movement, and the rest of the scene stays in place."
        }.into());
        if !tagged {
            say.push(if face {
                "The travel is clear and full, but character identity and shapes stay intact; nothing stretches or melts."
            } else {
                "The travel is clear and full, but the original contours and clothing stay intact; nothing stretches or melts."
            }.into());
        }
    }
    if close {
        say.push("Keep the original expression with only subtle changes around the eyes.".into());
    }
    let crying = face && !asleep && score("crying") >= CRYING;
    let tear = face && !asleep && has(&["tears"]);
    // A measured driver wins over the tags: an open mouth beside it is not
    // speech, and saying so made the face talk while the body stayed still.
    if face && !asleep && !guided && !tagged && !close && !crying {
        let done = face_action(&has, face_she, face_low, face_her, face_s);
        acts |= done.is_some();
        say.extend(done);
        if !acts && tear && has(&["smile"]) {
            say.push(format!("{face_she} keep{face_s} the same gentle smile."));
        }
    }
    if crying && !slide && !close && !tagged {
        say.push(format!("{face_she} cr{} quietly. A tear rolls slowly down {face_her} cheek and {face_her} lips quiver slightly.",
            if face_s.is_empty() { "y" } else { "ies" }));
    } else if (tear || crying) && !tagged {
        say.push("The eyes glisten. A single tear slowly traces the cheek.".into());
    }
    if !guided && !tagged && !asleep {
        let done = body_action(&has, face, she, her, s);
        acts |= done.is_some();
        say.extend(done);
    }
    let framing = match (face, asleep) {
        (true, true) if guided => "The eyes stay closed.".into(),
        (true, true) => format!("{face_who} sleep{face_s}: the eyes stay closed, the chest rises and falls slowly, hair and clothes follow the breath."),
        (true, false) if tagged => String::new(),
        (true, false) if guided || crying => format!("{face_who} blink{face_s} slowly."),
        (true, false) => format!("{face_who} blink{face_s} slowly, {face_her} shoulders rise and fall with the breath, hair and clothes follow the movement."),
        (false, _) if guided => "Keep the framing and all cropped edges as drawn.".to_owned(),
        (false, _) => "This is a close view with no face in it: skin and cloth keep their drawn shapes and markings, the body rises and falls with the breath, hair and clothes follow the movement.".to_owned(),
    };
    if !framing.is_empty() {
        say.push(framing);
    }
    let air: [(&[&str], &str); 16] = [
        (&["holding_animal"], "The small animal in the arms looks around, its ears twitch and it blinks."),
        (&["cat"], "The cat blinks, its ears twitch and the tip of its tail moves."),
        (&["dog"], "The dog pants and wags its tail."),
        (&["bird"], "The birds already there glide slowly where they are."),
        (&["lantern"], "The lanterns sway a little and their light flickers."),
        (&["breath"], "A faint, small wisp of breath fades at the lips."),
        (&["steam"], "White steam keeps rising and drifts."),
        (&["snow", "snowing"], "Snow falls."),
        (&["rain"], "Rain falls."),
        (&["smoke"], "Thin smoke curls and drifts."),
        (&["fire"], "The flames flicker."),
        (&["petals", "falling_petals", "falling_leaves"], "Petals and leaves drift down through the air."),
        (&["water", "ocean", "waves", "underwater"], "The water moves in soft ripples."),
        (&["bubble"], "Bubbles rise."),
        (&["wind", "floating_hair"], "The wind blows through hair and clothes."),
        (&["electricity", "sparks"], "Sparks flash."),
    ];
    let likely = |tags: &[&str]| tags.iter().any(|tag| score(tag) >= LIKELY);
    // Beside a measured driver, a stray surroundings tag (a cat, steam)
    // only pulls the generation away from the main movement.
    if !guided && !tagged {
        say.extend(air.iter().filter(|(tags, _)| likely(tags) && ((face && !slide && !close) || tags != &["breath"])).map(|(_, text)| (*text).to_owned()));
    }
    // Holding the expression should never imply holding the whole pose.
    if close && !guided && !asleep && !acts {
        say.push("The movement flows naturally.".into());
    } else if crying && !guided {
        say.push("The expression stays subtle.".into());
    } else if !guided {
        say.push(if acts { "Lively, continuous, natural motion." } else { "Small, calm, natural motion; the pose stays." }.to_owned());
    }
    say.push("Static camera, no cuts, no new objects. Clean line art, same character design and colors.".to_owned());
    if has(&["monochrome", "greyscale"]) {
        say.push("It stays a black and white ink drawing.".to_owned());
    }
    if has(&["comic"]) {
        say.push("Panel borders stay exactly as drawn.".to_owned());
    }
    say.push(text_rule(lettering.unwrap_or_else(|| has(&["speech_bubble", "comic", "text_focus"]))).to_owned());
    let lead = if slide || body.is_some() || pair.is_some() || act_any || rated || parts {
        Some(Lead::Sure)
    } else {
        // A tongue is out for ice cream too.
        (head_tag || state).then_some(Lead::Guess)
    };
    (say.join(" "), lead)
}

/// What the face is busy with: the first that fits.
fn face_action(has: &dyn Fn(&[&str]) -> bool, she: &str, low: &str, her: &str, s: &str) -> Option<String> {
    let food = food(has);
    Some(if has(&["mochi_trail"]) {
        // "Pulls it with the hands" made an arm of the strip.
        format!("{she} eat{s} the {food}: a long strip of soft {food} is stretched from {her} mouth to the rest of the {food}. {she} pull{s} it with the mouth, the strip gets longer and thinner, sags and swings like rubber, {her} lips and cheeks move as {low} chew{s}. The strip stays {food}; the arms stay where they are.")
    } else if has(&["eating"]) && has(&["noodles", "ramen"]) {
        format!("{she} eat{s} noodles and slurp{s} them: the noodles hanging from the chopsticks slide up into {her} mouth and swing, {her} lips and cheeks move as {low} chew{s}.")
    } else if has(&["eating"]) {
        format!("{she} eat{s} the {food}: {low} bite{s} it, {her} lips and cheeks move as {low} chew{s}.")
    } else if has(&["drinking"]) {
        format!("{she} drink{s}: the lips stay on the drink, {her} cheeks and throat move with each gulp.")
    } else if has(&["smoking"]) {
        format!("{she} smoke{s}: {low} breathe{s} out slowly, and thin smoke curls up from the cigarette.")
    } else if has(&["laughing"]) {
        format!("{she} laugh{s}: the mouth opens and closes, {her} shoulders shake.")
    } else if has(&["shouting"]) || has(&["open_mouth"]) && has(&["angry"]) {
        format!("{she} shout{s}: the mouth opens wide and closes again, the head moves with it.")
    } else if has(&["singing"]) {
        format!("{she} sing{s}: the lips open and close, the body sways to the song.")
    } else if has(&["open_mouth"]) && has(&["smile"]) {
        format!("{she} smile{s} brightly and speak{s}: the lips open and close, the head tilts a little, the eyes shine.")
    } else if has(&["open_mouth"]) {
        format!("{she} speak{s}: the lips open and close, the head moves a little.")
    } else {
        return None;
    })
}

/// What the body is busy with: the first that fits.
fn body_action(has: &dyn Fn(&[&str]) -> bool, face: bool, she: &str, her: &str, s: &str) -> Option<String> {
    Some(if has(&["fighting", "battle", "punching", "kicking"]) {
        "The fight goes on: the blow follows through with force, the body turns with it, hair and clothes whip around.".to_owned()
    } else if has(&["holding_weapon", "holding_sword"]) {
        format!("{she} hold{s} the weapon ready: the grip tightens, the blade moves with the body, the weight shifts.")
    } else if has(&["paddle", "racket"]) {
        format!("{she} swing{s} what {} holding in short, quick moves, the arm and the shoulders go with it.", if s.is_empty() { "they are".to_owned() } else { format!("{} is", she.to_lowercase()) })
    } else if has(&["running"]) {
        format!("{she} keep{s} running: arms and legs swing in turn, hair and clothes stream behind.")
    } else if has(&["swimming", "underwater"]) {
        format!("{she} float{s} in the water: arms and legs move slowly, hair and clothes drift.")
    } else if has(&["jumping", "midair"]) {
        format!("{she} float{s} in the air for a moment: hair, clothes and limbs drift.")
    } else if has(&["dancing"]) {
        format!("{she} dance{s}: the body sways and turns, the arms follow, the clothes swing.")
    } else if has(&["riding_bicycle"]) {
        "The wheels turn and the legs pedal, hair and clothes stream behind.".to_owned()
    } else if has(&["walking"]) {
        format!("{she} keep{s} walking: the steps rock the body, the arms swing.")
    } else if has(&["hug"]) {
        format!("{she} hold{s} on tight and sway{s} a little.")
    } else if has(&["waving"]) {
        format!("{she} wave{s} {her} hand from side to side.")
    } else if has(&["playing_instrument"]) {
        format!("{she} play{s} the instrument: the fingers move over it, the body sways.")
    } else if has(&["cooking"]) {
        format!("{she} cook{s}: the hands stir and turn the food.")
    } else if has(&["writing"]) {
        format!("{she} write{s}: the hand moves along the line.")
    } else if has(&["reading", "holding_book"]) {
        if face { format!("{she} read{s}: the eyes follow the lines, a page moves a little.") } else { "A page of the book moves a little.".to_owned() }
    } else if has(&["holding_phone"]) {
        format!("{she} hold{s} the phone: the thumb moves over it.")
    } else {
        return None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(tags: &[&str], face: bool) -> String {
        assert!(tags.iter().all(|t| TAGS.contains(t)), "{tags:?}");
        words(|t| if tags.contains(&t) { 0.9 } else { 0.1 }, if face { 2 } else { 0 }, &[], None)
    }

    #[test]
    fn the_words_say_what_goes_on_in_the_picture() {
        let soba = of(&["1girl", "eating", "noodles", "chopsticks", "steam", "snowing"], true);
        assert!(soba.starts_with("She eats noodles and slurps them"), "{soba}");
        assert!(soba.contains("steam") && soba.contains("Snow falls.") && soba.contains("blinks slowly") && soba.contains("Lively"));
        let mochi = of(&["1girl", "eating", "mochi", "mochi_trail"], true);
        assert!(mochi.contains("strip of soft mochi") && !mochi.contains("hands"), "{mochi}");
        // Held animals and birds move too, but do not make a picture a lively one.
        assert!(of(&["1girl", "holding_animal", "bird"], true).contains("ears twitch"));
        let two = of(&["1girl", "1boy", "crying"], true);
        assert!(two.starts_with("They cry quietly.") && two.contains("The anime characters blink slowly"), "{two}");
        assert!(of(&["1boy", "running"], true).starts_with("He keeps running"));
    }

    fn planned(tags: &[&str], faces: usize, motions: &[&str], asked: Option<Play>) -> (Play, String) {
        assert!(tags.iter().all(|t| TAGS.contains(t)), "{tags:?}");
        plan(|t| if tags.contains(&t) { 0.9 } else { 0.1 }, faces, motions, Some(false), asked)
    }

    #[test]
    fn a_picture_with_something_going_on_is_acted_out() {
        let (play, text) = planned(&["1girl", "drinking", "mug", "holding_cup", "monochrome"], 1, &[], None);
        assert_eq!((play, text.as_str()), (Play::Act, "She lifts the mug to her mouth, tilts it and takes a sip, then lowers the mug, turns her head toward the viewer and laughs with her mouth open. Large, clear body movement. Static camera, no cuts. Clean line art, same character design. It stays a black and white ink drawing. There is no text in the video, no subtitles and no captions."));
        let (play, text) = planned(&["1boy", "shouting", "raised_fist"], 1, &[], None);
        assert!(play == Play::Act && text.starts_with("He leans forward, swings the raised fist down hard and shakes his head while shouting, then pulls back"), "{text}");
        // Nothing of the calm words, no things or hands that are not there, whole sentences.
        let acts: &[&[&str]] = &[&["drinking"], &["drinking", "drinking_straw"], &["drinking", "tongue_out"], &["ice_cream", "tongue_out"], &["eating"], &["eating", "noodles"], &["mochi_trail", "mochi"], &["shouting"], &["screaming"],
            &["open_mouth", "angry"], &["crying"], &["laughing"], &["singing"], &["yawning"], &["open_mouth", "smile"], &["looking_back"], &["fighting"], &["running"],
            &["dancing"], &["racket"], &["jumping"], &["riding_bicycle"], &["swimming"], &["walking"], &["hug"], &["waving"], &["playing_instrument"], &["cooking"], &["throwing"], &["stretching"]];
        for people in [&["1girl"][..], &["1boy"], &["1girl", "1boy"], &[]] {
            for tags in acts {
                let all: Vec<&str> = people.iter().chain(*tags).copied().collect();
                for faces in [1, 2] {
                    let (play, text) = planned(&all, faces, &[], None);
                    assert_eq!(play, Play::Act, "{all:?}");
                    for no in ["blink", "breath", "hair", "mall, calm", "subtle", "pose stays", "{", "}", "  "] {
                        assert!(!text.contains(no), "{no}: {text}");
                    }
                    if !tags.contains(&"waving") {
                        assert!(!text.contains("hand ") && !text.contains("hands") && !text.contains("fist") && !text.contains("mug"), "{text}");
                    }
                }
            }
        }
        let two = planned(&["1girl", "1boy", "laughing"], 2, &[], None).1;
        assert!(two.starts_with("They throw their head back and laugh out loud"), "{two}");
        // No face: nothing a face does, and none is to be drawn.
        assert_eq!(planned(&["drinking", "mug"], 0, &[], None).0, Play::Led);
        assert!(planned(&["running"], 0, &[], None).1.contains("no face in it"));
    }

    #[test]
    fn a_picture_with_nothing_going_on_is_made_as_before_unless_asked() {
        let starts = [(&[][..], "The character"), (&["1girl"], "She"), (&["1girl", "smile"], "She tilts her head to one side with a bright smile"), (&["1boy", "open_mouth"], "He"),
            (&["1girl", "tears"], "She lowers her head and turns it away"), (&["1girl", "angry"], "She leans forward with a glare"), (&["1girl", "sleeping", "open_mouth", "smile"], "She stirs in her sleep"), (&["1girl", "holding_book"], "She")];
        for (tags, start) in starts {
            assert_eq!(planned(tags, 1, &[], None), (Play::Led, words(|t| if tags.contains(&t) { 0.9 } else { 0.1 }, 1, &[], Some(false))), "{tags:?}");
            let (play, text) = planned(tags, 1, &[], Some(Play::Act));
            assert!(play == Play::Act && text.starts_with(start) && text.contains(LARGE), "{tags:?}: {text}");
            for no in ["blink", "breath", "hair", "mall, calm", "subtle", "pose stays", "hand", "{", "}", "  "] {
                assert!(!text.contains(no), "{no}: {text}");
            }
            assert_eq!(text.contains(" talk"), tags == ["1boy", "open_mouth"], "{text}");
        }
        // Talking, two ways of it; the same picture always the same.
        let talk = |girl: f32| plan(|t| match t { "1girl" => girl, "open_mouth" => 0.9, _ => 0. }, 1, &[], None, Some(Play::Act)).1;
        assert!(talk(0.9) != talk(0.901) && talk(0.9) == talk(0.9) && [talk(0.9), talk(0.901)].iter().all(|t| t.contains("talk")), "{} {}", talk(0.9), talk(0.901));
        assert_eq!(planned(&["1girl"], 1, &["close_up"], None).0, Play::Led);
        for motions in [&["hip_bob"][..], &["slide_bar:left~303"]] {
            assert_eq!(planned(&["1girl", "eating"], 1, motions, None).0, Play::Led);
        }
        assert_eq!(planned(&["1girl", "open_mouth", "breath"], 1, &[], None).0, Play::Led);
        assert_eq!(planned(&["1girl", "open_mouth", "breath", "shouting"], 1, &[], None).0, Play::Act);
    }

    #[test]
    fn a_contact_scene_is_acted_out_by_its_phase() {
        // Going on: the driver leads, the signs in the picture follow.
        assert_eq!(planned(&["1girl", "1boy", "fellatio", "oral", "handjob", "blush", "explicit"], 1, &[], None).0, Play::Led);
        let (play, text) = planned(&["1girl", "1boy", "fellatio", "oral", "handjob", "blush", "explicit"], 1, &[], Some(Play::Act));
        assert!(play == Play::Act && text.starts_with("1girl, 1boy, fellatio, oral, handjob, blush, explicit. The head bobs fast and deep"), "{text}");
        assert!(text.contains("nothing disappears") && text.contains("whole body undulates") && text.contains("repeats four times") && text.contains("cheeks flush deeper"), "{text}");
        let (play, text) = planned(&["1girl", "1boy", "sex", "doggystyle", "breasts", "sweat", "explicit"], 1, &["hip_bob"], Some(Play::Act));
        assert!(play == Play::Act && text.contains("piston motion, faster and deeper") && text.contains("breasts bouncing") && text.contains("repeats five times") && text.contains("Sweat beads"), "{text}");
        // The peak already drawn: the face leads, the driver named and kept fast beside it.
        let (play, text) = planned(&["1girl", "1boy", "tongue_out", "cum", "tears", "blush", "penis", "explicit"], 1, &["slide_bar:left~303"], None);
        assert!(play == Play::Act && text.contains("Fast, deep movement") && text.contains("keeps going fast beside the reaction. Tears well up"), "{text}");
        assert!(text.contains("tongue stays out") && text.contains("expression changes strongly"), "{text}");
        // No face at the peak: the driver carries it.
        let (play, text) = planned(&["sex", "vaginal", "cum", "explicit"], 0, &["hip_bob"], None);
        assert!(play == Play::Act && text.contains("piston motion") && text.contains("trembles and shakes") && !text.contains("Tears"), "{text}");
        // State alone with a face: only the reaction.
        let (play, text) = planned(&["1girl", "tongue_out", "cum", "explicit"], 1, &[], None);
        assert!(play == Play::Act && text.contains("tongue stays out") && !text.contains("piston"), "{text}");
        // Asked for, the same words; asked against, the old ones.
        assert_eq!(planned(&["1girl", "sex", "explicit"], 1, &[], Some(Play::Act)).0, Play::Act);
        assert_eq!(planned(&["1girl", "sex", "explicit"], 1, &[], Some(Play::Led)).0, Play::Led);
        // A tongue out for ice cream is not a contact scene.
        assert!(planned(&["1girl", "tongue_out", "ice_cream"], 1, &[], None).1.contains("ice cream"));
    }

    #[test]
    fn the_users_choice_goes_before_the_tags() {
        let (play, text) = planned(&["1girl"], 1, &["hip_bob"], Some(Play::Act));
        assert!(play == Play::Act && text.contains("toward the viewer") && !text.contains("hips"), "{text}");
        assert!(planned(&["1girl", "eating", "noodles"], 1, &[], Some(Play::Act)).1.contains("slurps the noodles"));
        assert!(planned(&[], 0, &[], Some(Play::Act)).1.starts_with("The body turns to one side"));
    }

    #[test]
    fn a_text_says_how_its_part_moves() {
        assert_eq!(Play::unmark(&Play::Act.mark("She waves.")), (Some(Play::Act), "She waves."));
        assert_eq!(Play::unmark("[quiet] She blinks."), (None, "She blinks."), "kept by the version before");
        assert_eq!((Play::Led.mark("She waves."), Play::unmark(" [2] She waves. ")), ("She waves.".to_owned(), (None, "[2] She waves.")));
        assert!(Play::own_speed(80, 63) && Play::own_speed(32, 63));
        assert!(!Play::own_speed(48, 64) && !Play::own_speed(32, 96));
        assert!(Play::Act.work() > 3.);
    }

    #[test]
    fn a_picture_the_rules_do_not_know_stays_calm() {
        for tags in [&[][..], &["1girl"], &["1girl", "food"]] {
            let text = of(tags, true);
            assert!(text.contains("Small, calm") && !text.contains("Lively") && !text.contains("eats") && !text.contains("running"), "{text}");
        }
        assert!(!of(&["1girl", "sleeping"], true).contains("blink"));
    }

    #[test]
    fn measured_motion_wins_over_tags_and_repeats_without_adding_a_face() {
        let said = |tags: &[&str], faces, motions: &[&str]| words(|t| if tags.contains(&t) { 0.9 } else { 0. }, faces, motions, None);
        let cues = ["slide_bar:down-right~400", "hip_bob~400"];
        let both = said(&["open_mouth", "smile", "hug", "tears"], 1, &cues);
        assert!(both.starts_with("The hips drive back and forth along the direction they face") && both.contains("The head slides diagonally down and right"), "{both}");
        assert!(both.contains("twice") && both.contains("character identity"), "{both}");
        assert!(!["hold on", "speak", "pose stays", "shake", "cries"].iter().any(|s| both.contains(s)), "{both}");
        let no_face = said(&["open_mouth", "tears", "crying"], 0, &cues);
        assert!(no_face.contains("diagonally down and right") && no_face.contains("hips drive back and forth"), "{no_face}");
        assert!(!["head", "eye", "blink", "mouth", "lips"].iter().any(|word| no_face.contains(word)), "{no_face}");
        let crying = said(&["crying", "hug"], 1, &cues);
        assert!(crying.contains("The head slides") && crying.contains("hips drive") && !crying.contains("shake"), "{crying}");
        let axial = said(&["running"], 0, &["ice_bar:body:up", "hip_bob"]);
        assert!(axial.contains("hips drive straight up") && !axial.contains("running") && !axial.contains("hips pump"), "{axial}");
        assert!(said(&["eating"], 1, &["ice_bar:head:left"]).starts_with("The head slides to the left and back along the same straight line"));
        assert!(said(&[], 0, &["ice_bar"]).contains("hips drive back and forth in firm, full strokes"));
        let stray = said(&["cat", "steam", "snowing"], 1, &["hip_bob"]);
        assert!(!["cat", "steam", "Snow"].iter().any(|w| stray.contains(w)), "{stray}");
        let acted = said(&["fellatio"], 1, &[]);
        assert!(acted.starts_with("fellatio.") && acted.contains("twice") && !acted.contains("speak"), "{acted}");
        let shafted = said(&["handjob"], 1, &[]);
        assert!(shafted.starts_with("handjob.") && !shafted.contains("speak"), "{shafted}");
        let hipped = said(&["sex"], 1, &[]);
        assert!(hipped.starts_with("sex.") && hipped.contains("three times"), "{hipped}");
        let rated_only = said(&["explicit", "open_mouth", "smile"], 1, &[]);
        assert!(!rated_only.contains("speak"), "{rated_only}");
        assert!(acted.contains("sucking in and out") && !acted.contains("blink"), "{acted}");
        assert!(hipped.contains("fast piston motion"), "{hipped}");
        assert!(shafted.contains("Fast stroking"), "{shafted}");
        let close_view = said(&["pussy", "penis"], 0, &["hip_bob"]);
        assert!(close_view.starts_with("penis, pussy.") && close_view.contains("fast piston motion"), "{close_view}");
        let state_cue = said(&["cum", "tongue_out", "tears"], 1, &["hip_bob", "ice_bar:head:left"]);
        assert!(!state_cue.contains("hips drive") && !state_cue.contains("blink") && !state_cue.contains("glisten"), "{state_cue}");
        let mismatched = said(&["fellatio"], 1, &["hip_bob"]);
        assert!(!mismatched.contains("hips drive"), "{mismatched}");
        let state_only = said(&["cum", "tongue_out", "open_mouth", "cat"], 1, &[]);
        assert!(state_only.starts_with("tongue out, cum.") && !state_only.contains("speak") && !state_only.contains("cat blinks"), "{state_only}");
        let tearful = said(&["open_mouth", "tears"], 1, &[]);
        assert!(tearful.contains("speak") && !tearful.contains("head moves back"), "{tearful}");
        let tagged = said(&["open_mouth", "breath"], 1, &[]);
        assert!(tagged.contains("The head moves back and forth") && tagged.contains("twice") && !tagged.contains("speak"), "{tagged}");
        assert!(!said(&["open_mouth"], 1, &[]).contains("head moves back and forth"));
        let hip_only = said(&["open_mouth", "smile", "eating"], 1, &["hip_bob"]);
        assert!(hip_only.contains("hips drive") && !["speak", " eat", "lips"].iter().any(|w| hip_only.contains(w)), "{hip_only}");
        let shut = said(&["sleeping"], 1, &cues);
        assert!(shut.contains("hips drive") && shut.contains("eyes stay closed") && !shut.contains("blink"), "{shut}");
        assert_eq!(said(&[], 1, &["happy", "flushed"]), said(&[], 1, &[]));
    }

    #[test]
    fn measured_scale_never_changes_the_words_or_splits_matching_sides() {
        let say = |cues: &[&str]| words(|_| 0., 1, cues, None);
        for name in ["slide_bar", "slide_bar:right", "ice_bar:head:left", "ice_bar:body:down", "hip_bob", "ice_bar"] {
            let standard = say(&[name]);
            for pct in [100, 299, 300, 303, 399, 400] {
                assert_eq!(say(&[&format!("{name}~{pct}")]), standard, "{name} at {pct}%");
            }
        }
        let pair = say(&["slide_bar:right~303", "hip_bob~400@left", "hip_bob~300@right"]);
        assert_eq!(pair, say(&["slide_bar:right", "hip_bob@left", "hip_bob@right"]));
        assert!(pair.contains("On both the left and the right") && pair.contains("slides to the right and back"), "{pair}");
        assert_eq!(say(&["ice_bar:body:down~400@left", "hip_bob~299@right"]),
                   say(&["ice_bar:body:down@left", "hip_bob@right"]));
        assert!(!say(&["close_up"]).contains("immediately"));
    }

    #[test]
    fn slides_describe_only_the_path_with_or_without_a_detected_face() {
        for (code, way) in DIRECTIONS {
            for cue in [format!("slide_bar:{code}"), format!("ice_bar:head:{code}")] {
                for (faces, subject) in [(0, "The visible part"), (1, "The head")] {
                    let text = words(|_| 0., faces, &[&cue], None);
                    assert!(text.starts_with(&format!("{subject} slides {way} and back along the same straight line")), "{text}");
                    assert!(text.contains("starts immediately") && text.contains("twice") && !text.to_lowercase().contains("bar"), "{text}");
                }
            }
        }
        let text = words(|_| 0., 0, &["slide_bar"], None);
        assert!(text.starts_with("The visible part slides in a straight line") && !text.contains("bar"), "{text}");
    }

    #[test]
    fn a_covered_feature_stays_unmentioned_even_with_breath_and_crying_tags() {
        let score = |t: &str| if ["open_mouth", "crying", "breath", "shouting", "singing"].contains(&t) { 0.9 } else { 0. };
        for faces in [0, 1] {
            let text = words(score, faces, &["slide_bar:left~303", "close_up", "hip_bob~400"], None);
            assert!(text.starts_with("The hips drive back and forth along the direction they face"), "{text}");
            assert!(text.contains("slides to the left and back along the same straight line"), "{text}");
            assert!(text.contains("twice"), "{text}");
            assert!(!["mouth", "lips", "speak", "shout", "breath", "quiver", "nearly still"].iter().any(|s| text.contains(s)), "{text}");
            assert_eq!(text.contains("subtle changes"), faces == 1);
            assert_eq!(text.contains("single tear"), faces == 1);
        }
        let close = words(score, 1, &["close_up"], None);
        assert!(!close.contains("lips") && close.contains("subtle changes") && close.contains("blink"), "{close}");
        let open = |t: &str| if t == "open_mouth" { 1. } else { 0. };
        assert!(words(open, 1, &[], None).contains("speak"));
        let portrait = words(open, 1, &["close_up"], None);
        assert!(!portrait.contains("speak") && !portrait.contains("pose stays"), "{portrait}");
    }

    #[test]
    fn tears_leave_room_for_a_smile_or_speech_and_only_confident_crying_moves_the_lips() {
        let say = |crying, tears, tags: &[&str]| words(|t| match t {
            "crying" => crying, "tears" => tears, _ if tags.contains(&t) => 0.9, _ => 0.,
        }, 1, &[], None);
        let quiet = say(0.699, 0.99, &["smile"]);
        assert!(quiet.contains("gentle smile") && quiet.contains("single tear") && !quiet.contains("Lively"), "{quiet}");
        let talking = say(0., 0.35, &["1girl", "open_mouth", "smile"]);
        assert!(talking.starts_with("She smiles") && talking.contains("speaks") && talking.contains("single tear"), "{talking}");
        for text in [quiet, talking, say(0.69, 0., &[])] {
            assert!(!["cries", "quiver", "shake", "tremble"].iter().any(|s| text.contains(s)), "{text}");
        }
        assert_eq!(say(0.69, 0.34, &[]), say(0., 0., &[]));
        let tears = say(0.70, 0.99, &[]);
        assert!(tears.contains("cries quietly") && tears.contains("lips quiver slightly"), "{tears}");
        assert!(!["shoulders", "shake", "Lively", "single tear"].iter().any(|s| tears.contains(s)), "{tears}");
    }

    #[test]
    fn the_eight_directions_use_screen_coordinates() {
        for ((x, y), code) in [
            ((18, 10), "right"), ((18, 18), "down-right"), ((10, 18), "down"), ((2, 18), "down-left"),
            ((2, 10), "left"), ((2, 2), "up-left"), ((10, 2), "up"), ((18, 2), "up-right"),
        ] {
            assert_eq!(direction(HeldStick { mouth: (10, 10), tip: (x, y), radius: 1 }), code);
        }
    }

    #[test]
    fn found_lettering_is_never_denied() {
        let text = words(|_| 0., 1, &[], Some(true));
        assert!(text.contains("Speech balloons") && !text.contains("no text"));
        // The balloons were taken out of the picture: not a word of them.
        let text = words(|t| if t == "speech_bubble" { 0.9 } else { 0. }, 1, &[], Some(false));
        assert!(!text.contains("balloon") && text.contains("no text"));
    }

    #[test]
    fn of_several_people_only_the_face_that_shows_is_spoken_of() {
        let said = |tags: &[&str], faces| words(|t| if tags.contains(&t) { 0.9 } else { 0.1 }, faces, &[], None);
        let one = said(&["1girl", "1boy", "crying", "hug"], 1);
        assert!(one.starts_with("The character whose face shows cries quietly.") && one.contains("whose face shows blinks slowly") && one.contains("They hold on"), "{one}");
        assert!(!one.contains("The anime characters"), "{one}");
        let both = said(&["1girl", "1boy", "crying"], 2);
        assert!(both.starts_with("They cry quietly.") && both.contains("The anime characters blink slowly"), "{both}");
        // Alone, and with no face, as ever.
        assert!(said(&["1girl", "crying"], 1).starts_with("She cries quietly."));
        assert!(!said(&["2girls", "crying"], 0).contains("blink"));
    }

    #[test]
    fn nothing_speaks_of_a_face_where_there_is_none() {
        for tags in [&[][..], &["1girl", "eating", "noodles", "steam"], &["crying", "open_mouth"]] {
            let text = of(tags, false);
            assert!(!["eye", "blink", "mouth", "lips", "cheek"].iter().any(|w| text.contains(w)), "{text}");
        }
        // Whatever is seen, but for the animals (theirs is a face of their own) and
        // the acts that are of the mouth: their sentence names it.
        let own = ["cat", "holding_animal", "fellatio", "irrumatio", "deepthroat", "cunnilingus", "oral"];
        for tag in TAGS.iter().filter(|t| !own.contains(t)) {
            let text = of(&[tag], false);
            assert!(!["eye", "blink", "mouth", "lips", "cheek"].iter().any(|w| text.contains(w)), "{tag}: {text}");
        }
    }

    #[test]
    fn every_tag_the_rules_ask_for_is_asked_of_the_tagger() {
        let asked = std::cell::RefCell::new(std::collections::BTreeSet::new());
        for faces in [2, 1, 0] {
            words(|t| { asked.borrow_mut().insert(t.to_owned()); 0. }, faces, &[], None);
        }
        for tag in asked.borrow().iter() {
            assert!(TAGS.contains(&tag.as_str()), "{tag}");
        }
    }

    #[test]
    fn lettering_and_ink_are_kept() {
        let text = of(&["1girl", "comic", "monochrome"], true);
        assert!(text.contains("Panel borders stay") && text.contains("No subtitles") && text.contains("black and white") && !text.contains("no text"));
    }
}
