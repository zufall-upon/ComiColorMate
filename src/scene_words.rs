//! Words for the video model from what the anime tagger sees in a part: fixed rules,
//! no language model. For the choice that leaves the motion to the AI (AiMake::ComfyAct):
//! no draft leads it there, so the words say what goes on in the picture. With one text
//! for every picture a character eating noodles put them back and began to talk.

use crate::panel_motion::Kind;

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
/// For what moves by itself in the air: saying it where there is little of it harms nothing.
const LIKELY: f32 = 0.3;

/// The text for a part. `score`: the tagger's, 0 to 1. `face`: the part shows one;
/// nothing speaks of a face's parts without it (they grew on bellies and hands).
/// How a mood the app itself read in a face (panel_motion) moves the body, where the
/// picture names nothing else to do. The face's own words stay as they are.
/// Its lower-body, held-thing and blushing motions are left out. ("Bounces with joy, the
/// shoulders lift and drop" moved more, but made other sleeves and lost a small sheep.)
const MOODS: [(Kind, &str, &str); 7] = [
    (Kind::Happy, "happy", "{She} sway{s} happily: the head and the upper body rock from side to side."),
    (Kind::Laugh, "laugh", "{She} rock{s} with laughter: the upper body leans back and forward, the shoulders shake."),
    (Kind::Angry, "angry", "{She} lean{s} in hard: the shoulders jerk, the upper body thrusts forward and pulls back."),
    (Kind::Surprised, "surprised", "{She} start{s}: the whole body jerks back, the shoulders shoot up and sink again."),
    (Kind::Sad, "sad", "The shoulders heave and sink, the head drops and lifts again."),
    (Kind::Nervous, "nervous", "{She} fidget{s}: the weight shifts from side to side, the head turns away and back."),
    (Kind::Shy, "shy", "{She} shrink{s} back shyly: the shoulders draw in, the head turns aside and comes back."),
];

/// The name of a mood for the bridge to ComfyUI, which makes the words.
pub fn mood(kind: Kind) -> Option<&'static str> {
    MOODS.iter().find(|(k, ..)| *k == kind).map(|(_, name, _)| *name)
}

/// What the rules do not know stays calm: a blink, the breath, hair and clothes.
/// `moods`: what the app read in the part's faces; `lettering`: the
/// video model sees some (its balloons were taken out); None: only the tags can say.
pub fn words(score: impl Fn(&str) -> f32, face: bool, moods: &[&str], lettering: Option<bool>) -> String {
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
    if face {
        let done = face_action(&has, she, &low, her, s);
        acts |= done.is_some();
        say.extend(done);
    }
    let done = body_action(&has, face, she, her, s);
    acts |= done.is_some();
    let still = done.is_none();
    say.extend(done);
    let asleep = has(&["sleeping"]);
    let busy = has(&["eating", "drinking", "smoking", "mochi_trail"]);
    if face && !asleep && !busy && still {
        // One or two characters' worth: more only blurs what is asked.
        for (_, _, text) in moods.iter().filter_map(|m| MOODS.iter().find(|(_, name, _)| name == m)).take(2) {
            acts = true;
            say.push(text.replace("{She}", she).replace("{s}", s));
        }
    }
    say.push(match (face, asleep) {
        (true, true) => format!("{who} sleep{s}: the eyes stay closed, the chest rises and falls slowly, hair and clothes follow the breath."),
        (true, false) if acts => format!("{who} blink{s}, the breath is deep, hair and clothes follow every movement."),
        (true, false) => format!("{who} blink{s} slowly, {her} shoulders rise and fall with the breath, hair and clothes follow the movement."),
        (false, _) => "This is a close view with no face in it: skin and cloth keep their drawn shapes and markings, the body rises and falls with the breath, hair and clothes follow the movement.".to_owned(),
    });
    let air: [(&[&str], &str); 16] = [
        (&["holding_animal"], "The small animal in the arms blinks and its ears twitch."),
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
    say.extend(air.iter().filter(|(tags, _)| likely(tags) && (face || tags != &["breath"])).map(|(_, text)| (*text).to_owned()));
    say.push(match (acts, face) {
        // "Lively, continuous, natural motion" alone hardly moved the body.
        (true, true) => "Dynamic, energetic motion: the head, the shoulders and the whole upper body swing and lean and come back, hair and clothes follow. Hands, sleeves and everything held keep their shape.",
        (true, false) => "Dynamic, energetic motion: the body swings and leans clearly and comes back, clothes follow and keep their shape.",
        _ => "Small, calm, natural motion; the pose stays.",
    }.to_owned());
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
    } else if has(&["crying", "tears"]) {
        format!("{she} cr{}: tears well up and run down {her} cheeks, {her} lips tremble, {her} shoulders shake.", if s.is_empty() { "y" } else { "ies" })
    } else if has(&["sleeping"]) {
        return None;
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
        words(|t| if tags.contains(&t) { 0.9 } else { 0.1 }, face, &[], None)
    }

    #[test]
    fn the_words_say_what_goes_on_in_the_picture() {
        let soba = of(&["1girl", "eating", "noodles", "chopsticks", "steam", "snowing"], true);
        assert!(soba.starts_with("She eats noodles and slurps them"), "{soba}");
        assert!(soba.contains("steam") && soba.contains("Snow falls.") && soba.contains("blinks, ") && soba.contains("Dynamic"));
        let mochi = of(&["1girl", "eating", "mochi", "mochi_trail"], true);
        assert!(mochi.contains("strip of soft mochi") && !mochi.contains("hands"), "{mochi}");
        // Held animals and birds move too, but do not make a picture a lively one.
        assert!(of(&["1girl", "holding_animal", "bird"], true).contains("ears twitch"));
        let two = of(&["1girl", "1boy", "crying"], true);
        assert!(two.starts_with("They cry: ") && two.contains("The anime characters blink, "), "{two}");
        assert!(of(&["1boy", "running"], true).starts_with("He keeps running"));
    }

    #[test]
    fn a_picture_the_rules_do_not_know_stays_calm() {
        for tags in [&[][..], &["1girl"], &["1girl", "food"]] {
            let text = of(tags, true);
            assert!(text.contains("Small, calm") && !text.contains("Dynamic") && !text.contains("eats") && !text.contains("running"), "{text}");
        }
        assert!(!of(&["1girl", "sleeping"], true).contains("blink"));
    }

    #[test]
    fn the_mood_the_app_read_moves_the_body() {
        let said = |tags: &[&str], face: bool, moods: &[&str]| words(|t| if tags.contains(&t) { 0.9 } else { 0.1 }, face, moods, None);
        let happy = said(&["1girl", "smile", "open_mouth"], true, &["happy"]);
        assert!(happy.starts_with("She smiles brightly and speaks") && happy.contains("She sways happily") && happy.contains("Dynamic"), "{happy}");
        assert!(said(&["2girls"], true, &["angry", "sad", "happy"]).contains("They lean in hard") && !said(&["2girls"], true, &["angry", "sad", "happy"]).contains("happily"));
        // What the picture shows them doing goes first, a sleeper sleeps, and no face has no mood.
        for text in [said(&["1girl", "running"], true, &["happy"]), said(&["1girl", "sleeping"], true, &["happy"]), said(&["1girl"], false, &["happy"]), said(&["1girl", "eating", "cake"], true, &["happy"])] {
            assert!(!text.contains("happily"), "{text}");
        }
        assert!(MOODS.iter().all(|(kind, name, text)| mood(*kind) == Some(name) && !text.replace("{She}", "").replace("{s}", "").contains('{')));
        assert_eq!((mood(Kind::Calm), mood(Kind::HipBob)), (None, None));
    }

    #[test]
    fn found_lettering_is_never_denied() {
        let text = words(|_| 0., true, &[], Some(true));
        assert!(text.contains("Speech balloons") && !text.contains("no text"));
        // The balloons were taken out of the picture: not a word of them.
        let text = words(|t| if t == "speech_bubble" { 0.9 } else { 0. }, true, &[], Some(false));
        assert!(!text.contains("balloon") && text.contains("no text"));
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
        for face in [true, false] {
            words(|t| { asked.borrow_mut().insert(t.to_owned()); 0. }, face, &[], None);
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
