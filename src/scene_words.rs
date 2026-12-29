//! Words for the video model from the anime tags and the app's motion in a part: fixed rules,
//! no language model. For the choice that leaves the motion to the AI (AiMake::ComfyAct):
//! no draft leads it there, so the words say what goes on in the picture. With one text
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

/// Keep exact measurements in the log but reuse text encodings within a band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Strength { Normal, Strong, Full }

fn measured(cue: &str) -> (&str, Strength) {
    let Some((name, pct)) = cue.split_once('~') else { return (cue, Strength::Normal) };
    let level = match pct.parse::<u32>() {
        Ok(400..) => Strength::Full,
        Ok(300..) => Strength::Strong,
        Ok(_) => Strength::Normal,
        Err(_) => return (cue, Strength::Normal),
    };
    (name, level)
}

fn along(name: &str, prefix: &str) -> Option<&'static str> {
    let name = name.strip_prefix(prefix)?;
    DIRECTIONS.iter().find_map(|&(code, words)| (name == code).then_some(words))
}

fn slide_way(motions: &[&str]) -> Option<(&'static str, Strength)> {
    let find = |prefix| motions.iter().find_map(|m| {
        let (name, scale) = measured(m);
        along(name, prefix).map(|way| (way, scale))
    });
    find("slide_bar:").or_else(|| find("ice_bar:head:"))
        .or_else(|| motions.iter().find_map(|m| {
            let (name, scale) = measured(m);
            (name == "slide_bar").then_some(("in a straight line", scale))
        }))
}

/// The same order as the original single subject prompt. Prefer a measured
/// axis within one side, without letting it erase motion on the other.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HipKind {
    Sway,
    Bob,
    Along(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Hip(HipKind, Strength);

impl Hip {
    pub fn from_name(name: &str) -> Option<Self> {
        let (name, scale) = measured(name);
        let kind = match name {
            "ice_bar" => HipKind::Sway,
            "hip_bob" => HipKind::Bob,
            _ => HipKind::Along(along(name, "ice_bar:body:")?),
        };
        Some(Self(kind, scale))
    }

    pub fn priority(self) -> u8 {
        match self.0 { HipKind::Sway => 1, HipKind::Bob => 2, HipKind::Along(_) => 3 }
    }

    fn action(self) -> String {
        let pace = match self.1 {
            Strength::Normal => "steady",
            Strength::Strong => "strong, broad",
            Strength::Full => "powerful, rapid",
        };
        match self {
            Self(HipKind::Bob, Strength::Full) => "hips pump straight up and down in long, forceful strokes with quick reversals.".into(),
            Self(HipKind::Along(way @ ("straight up" | "straight down")), Strength::Full) =>
                format!("hips bounce vigorously up and down in large, fast movements, driving {way}."),
            Self(HipKind::Bob, _) => format!("hips pump straight up and down in {pace} strokes."),
            Self(HipKind::Sway, _) => format!("hips drive from side to side in {pace} strokes."),
            Self(HipKind::Along(way), _) => format!("hips drive {way} in {pace} strokes."),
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
    "speech_bubble", "comic", "text_focus", "monochrome", "greyscale",
];

/// From where a tag counts, as for the app's own motion.
const SURE: f32 = 0.35;
/// Tears alone are a detail of the drawing, not evidence of sobbing.
const CRYING: f32 = 0.70;
/// For what moves by itself in the air: saying it where there is little of it harms nothing.
const LIKELY: f32 = 0.3;

/// The text for a part. `score`: the tagger's, 0 to 1. `faces`: how many the part shows;
/// nothing speaks of a face's parts without one (they grew on bellies and hands), nor of
/// everybody's where several people show only one.
/// `lettering`: the video model sees some (its balloons were taken out); None: only the
/// tags can say.
/// What the rules do not know stays calm: a blink, the breath, hair and clothes.
pub fn words(score: impl Fn(&str) -> f32, faces: usize, motions: &[&str], lettering: Option<bool>) -> String {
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
    let guided = slide || body.is_some() || pair.is_some();

    // Lead with the main motion. Give each side its own axis where needed.
    if let Some([left, right]) = pair {
        if left == right {
            say.push(format!("On both the left and the right, the {}", left.action()));
        } else {
            say.push(format!("On the left, the {}", left.action()));
            say.push(format!("On the right, the {}", right.action()));
        }
    } else if let Some(hip) = body {
        say.push(format!("The {}", hip.action()));
    }
    if let Some((way, scale)) = head {
        // Describe only the trajectory. Naming an object can make the model draw one.
        let subject = if face { "The head" } else { "The visible part" };
        let extent = match scale {
            Strength::Normal => "smooth",
            Strength::Strong => "broad",
            Strength::Full => "vigorous",
        };
        say.push(format!("{subject} slides {way} in a {extent} back-and-forth motion."));
        // At the longest stroke the model can separate the moving parts and
        // uncover details that were never visible in the drawing.
        if scale == Strength::Full {
            say.push("Maintain contact and keep hidden details covered.".into());
        }
    }
    if guided {
        say.push(if slide && (pair.is_some() || body.is_some()) {
            "Both motions start immediately and repeat twice in rhythm."
        } else {
            "The motion starts immediately and repeats twice in rhythm."
        }.into());
        say.push(if face {
            "Preserve character identity."
        } else {
            "Keep the original contours and clothing intact."
        }.into());
    }
    if close {
        say.push("Keep the original expression with only subtle changes around the eyes.".into());
    }
    let crying = face && !asleep && score("crying") >= CRYING;
    let tear = face && !asleep && has(&["tears"]);
    if face && !asleep && !slide && !close && !crying {
        let done = face_action(&has, face_she, face_low, face_her, face_s);
        acts |= done.is_some();
        say.extend(done);
        if !acts && tear && has(&["smile"]) {
            say.push(format!("{face_she} keep{face_s} the same gentle smile."));
        }
    }
    if crying && !slide && !close {
        say.push(format!("{face_she} cr{} quietly. A tear rolls slowly down {face_her} cheek and {face_her} lips quiver slightly.",
            if face_s.is_empty() { "y" } else { "ies" }));
    } else if tear || crying {
        say.push("The eyes glisten. A single tear slowly traces the cheek.".into());
    }
    if !guided && !asleep {
        let done = body_action(&has, face, she, her, s);
        acts |= done.is_some();
        say.extend(done);
    }
    say.push(match (face, asleep) {
        (true, true) if guided => "The eyes stay closed.".into(),
        (true, true) => format!("{face_who} sleep{face_s}: the eyes stay closed, the chest rises and falls slowly, hair and clothes follow the breath."),
        (true, false) if guided || crying => format!("{face_who} blink{face_s} slowly."),
        (true, false) => format!("{face_who} blink{face_s} slowly, {face_her} shoulders rise and fall with the breath, hair and clothes follow the movement."),
        (false, _) if guided => "Keep the framing and all cropped edges as drawn.".to_owned(),
        (false, _) => "This is a close view with no face in it: skin and cloth keep their drawn shapes and markings, the body rises and falls with the breath, hair and clothes follow the movement.".to_owned(),
    });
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
    say.extend(air.iter().filter(|(tags, _)| likely(tags) && ((face && !slide && !close) || tags != &["breath"])).map(|(_, text)| (*text).to_owned()));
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
    // "There is no text" where there was some made a face of a balloon; without the
    // second sentence subtitles came up.
    say.push(if lettering.unwrap_or_else(|| has(&["speech_bubble", "comic", "text_focus"])) {
        "Speech balloons and letters already drawn stay exactly as they are. No subtitles, no captions, no other text appears."
    } else {
        "There is no text in the video, no subtitles and no captions."
    }.to_owned());
    say.join(" ")
}

/// What the face is busy with: the first that fits.
fn face_action(has: &dyn Fn(&[&str]) -> bool, she: &str, low: &str, her: &str, s: &str) -> Option<String> {
    let food = ["mochi", "rice", "onigiri", "cake", "bread", "burger", "ice_cream", "fruit", "cookie"].into_iter()
        .find(|food| has(&[food])).map_or("food".to_owned(), |food| food.replace('_', " "));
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
        assert!(both.starts_with("The hips pump straight up and down") && both.contains("The head slides diagonally down and right"), "{both}");
        assert!(both.contains("twice") && both.contains("Preserve character identity."), "{both}");
        assert!(!["hold on", "speak", "pose stays", "shake", "cries"].iter().any(|s| both.contains(s)), "{both}");
        let no_face = said(&["open_mouth", "tears", "crying"], 0, &cues);
        assert!(no_face.contains("diagonally down and right") && no_face.contains("hips pump straight up and down"), "{no_face}");
        assert!(!["head", "eye", "blink", "mouth", "lips"].iter().any(|word| no_face.contains(word)), "{no_face}");
        let crying = said(&["crying", "hug"], 1, &cues);
        assert!(crying.contains("The head slides") && crying.contains("hips pump") && !crying.contains("shake"), "{crying}");
        let axial = said(&["running"], 0, &["ice_bar:body:up", "hip_bob"]);
        assert!(axial.contains("hips drive straight up") && !axial.contains("running") && !axial.contains("hips pump"), "{axial}");
        assert!(said(&["eating"], 1, &["ice_bar:head:left"]).starts_with("The head slides to the left in a smooth back-and-forth motion."));
        assert!(said(&[], 0, &["ice_bar"]).contains("drive from side to side"));
        let shut = said(&["sleeping"], 1, &cues);
        assert!(shut.contains("hips pump") && shut.contains("eyes stay closed") && !shut.contains("blink"), "{shut}");
        assert_eq!(said(&[], 1, &["happy", "flushed"]), said(&[], 1, &[]));
    }

    #[test]
    fn the_slide_and_each_hip_use_their_own_strength() {
        let say = |cues: &[&str]| words(|_| 0., 1, cues, None);
        let separate = say(&["slide_bar:right~303", "hip_bob~400@left", "hip_bob~300@right"]);
        assert!(separate.contains("On the left, the hips pump straight up and down in long, forceful strokes"), "{separate}");
        assert!(separate.contains("On the right, the hips pump straight up and down in strong, broad strokes"), "{separate}");
        assert!(separate.contains("to the right in a broad"), "{separate}");
        assert_eq!(say(&["hip_bob~300"]), say(&["hip_bob~399"]));
        assert_eq!(say(&["slide_bar:up"]), say(&["slide_bar:up~100"]));
        assert_eq!(say(&["ice_bar:head:left~400"]), say(&["slide_bar:left~400"]));
        assert!(say(&["slide_bar:left~400"]).contains("Maintain contact"));
        assert!(!separate.contains("Maintain contact"));
        assert_eq!(say(&["hip_bob~300@left", "hip_bob~305@right"]).matches("On both").count(), 1);
        assert!(!say(&["close_up"]).contains("immediately"));
    }

    #[test]
    fn slides_describe_only_the_path_with_or_without_a_detected_face() {
        for (code, way) in DIRECTIONS {
            for cue in [format!("slide_bar:{code}"), format!("ice_bar:head:{code}")] {
                for (faces, subject) in [(0, "The visible part"), (1, "The head")] {
                    let text = words(|_| 0., faces, &[&cue], None);
                    assert!(text.starts_with(&format!("{subject} slides {way} in a smooth back-and-forth motion.")), "{text}");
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
            assert!(text.starts_with("The hips pump") && text.contains("forceful strokes") && text.contains("quick reversals"), "{text}");
            assert!(text.contains("slides to the left in a broad back-and-forth motion."), "{text}");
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
        // Whatever is seen, but for the animals: theirs is a face of their own.
        for tag in TAGS.iter().filter(|t| !["cat", "holding_animal"].contains(t)) {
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
