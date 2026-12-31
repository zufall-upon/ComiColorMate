//! ComfyUI as the place the AI parts are made. The app runs itself again as a
//! child (`--comfy-bridge ADDRESS`) that speaks the AI loop tool's own lines
//! (BATCH, one "GIF PNG OUT CKPT" line per part; PROGRESS, PART, JOB back) and
//! writes the same CCMAL001 frames, so the reader, the cache and the book export
//! do not differ between the two places.
//!
//! The workflow is ComfyUI's API format. Its nodes are found by their titles:
//! "CCM key 0", "CCM key 1", ... (as many as there are, evenly spaced from the
//! start of the loop to its end; the first and last are the original),
//! "CCM size", "CCM seed", "CCM prompt" (words for a part with a face),
//! "CCM prompt no face" (optional) and "CCM output" (the frames of the whole
//! loop, the closing frame included; any number). A user's own workflow keeps its
//! own words, seed and size, unless the app was given some (`Words`, `--seed`).
//! There are two built-in ones
//! of AniSora V3.2 (HIGH and LOW, Q4) with the LightX2V LoRAs, needing the custom
//! nodes ComfyUI-GGUF and CCMKeys there. Both make 29 frames from 5 keys, for every
//! part: the model moves about as far from one frame to the next however many
//! there are, so 57 or 65 of them over the same loop played it twice as fast, and
//! 9 keys held a body to the straight lines between them. The two:
//! - the usual one: 1 + 1 steps at 352x288;
//!   `ComiColorMate-data/comfyui/workflow.json` replaces it
//!   (docs/comfyui/workflow_low_only.json: without the HIGH model);
//! - the higher quality's (`--hq`): 2 + 2 steps at 432x352;
//!   `workflow_hq.json` there replaces it (workflow_hq_low_only.json).
//!
//! A third one leaves the motion to the AI (`--act`): the original as first and last
//! picture at 432x352 (2 + 2 steps at 624x432 filled a 24 GB card until ComfyUI fell
//! over), and words made for each part from what the anime tagger sees in it
//! (scene_words). The frames and steps go by that too (`Play`): 33 and 1 + 1 where nobody
//! does anything, 81 and 2 + 2 for something acted out, the file's own 49 and 1 + 1 where
//! the app leads the motion.

use crate::scene_words::Play;
use std::io::{BufRead, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[path = "../ai-loop/src/gif.rs"]
mod draft_gif;

pub const FLAG: &str = "--comfy-bridge";
/// The field after a job line's four for a part that shows no face.
pub const NO_FACE: &str = "noface";
/// Before how many faces a part shows, where it is more than one ("faces=2"), for `ACT`.
pub const FACES: &str = "faces=";
/// Per-rig direction, scale (%) and optional side, e.g. "motions=slide_bar:left~303,hip_bob~400".
pub const MOTIONS: &str = "motions=";
/// How the user wants this very part to move ("play=act", `Play::name`), for `ACT`.
const PLAY: &str = "play=";
pub fn play_field(play: Play) -> Option<String> {
    play.name().map(|name| format!("{PLAY}{name}"))
}
/// ... and with the text the user typed for this very part (JSON), sent as it is (`ACT`).
const TEXT: &str = "text=";
pub fn text_field(text: &str) -> String {
    format!("{TEXT}{}", Json::Text(text.to_owned()))
}
/// The bridge's option for face crops, made smaller.
pub const FACE: &str = "--face";
/// The bridge's option for a file with the user's own words (`Words`).
pub const WORDS: &str = "--words";
/// The bridge's option for the higher quality.
pub const HQ: &str = "--hq";
/// The bridge's option for leaving the motion to the AI, and the app's data folder with it
/// (the tagger is found from there).
pub const ACT: &str = "--act";
/// The bridge's option for a ComfyUI on this PC's GPU: after each batch the
/// models leave the card (kept in RAM) for the app's own.
pub const FREE: &str = "--free";
/// Starts the line naming what the server lacks: "MISSING node NAME" or
/// "MISSING model NAME".
pub const MISSING: &str = "MISSING ";
/// The last parts' times (`Pace`), and the line the bridge reports them with.
pub const PACE: &str = "--pace";
pub const TOOK: &str = "TOOK ";
/// The part waited for is still behind others in ComfyUI's queue: no time of its own is spent.
pub const QUEUED: &str = "QUEUED";
/// "DOING fraction": about how much of the batch is made, by the time the last part took
/// (ComfyUI tells its steps over a WebSocket only, and a relay before it may not pass that).
pub const DOING: &str = "DOING ";
/// The app's name at ComfyUI (`comfy_progress::client`), and what the bridge says of every
/// part it has sent under it: "SENT part prompt stages".
pub const CLIENT: &str = "--client";
pub const SENT: &str = "SENT ";
/// In the stop file: a part nearly done is finished before leaving, the others are not made.
pub const NEARLY: &[u8] = b"nearly";
pub const DEFAULT_ADDRESS: &str = "127.0.0.1:8188";
const WORKFLOW: &str = include_str!("../docs/comfyui/workflow.json");
const WORKFLOW_HQ: &str = include_str!("../docs/comfyui/workflow_hq.json");
const WORKFLOW_ACT: &str = include_str!("../docs/comfyui/workflow_act.json");
/// The pixels the usual workflow asks (352x288), at which `size_for`'s sizes are.
const BASE_PIXELS: usize = 352 * 288;
const PROMPT: &str = include_str!("../ai-loop/prompts/anisora-general-motion.txt");
/// For a part with no face. The general text's blink and lips alone grew eyes and
/// mouths on bellies and hands, so nothing here speaks of a face's parts.
const PROMPT_NO_FACE: &str = "Continue the moment shown in this anime panel. Follow the direction and timing of the supplied motion, but redraw the in-between motion naturally. Preserve the composition, character design, line art and muted colors. This is a close view of a body and clothes with no face in it: skin and cloth keep their drawn shapes and markings. Something already moving should carry through naturally; quiet areas should stay still. Fixed camera, no cuts, no new objects or text. aesthetic score: 5.5. motion score: 3.0. There is no text in the video.";
/// One part, waiting in ComfyUI's queue included (under the app's own limit).
const PART_LIMIT: Duration = Duration::from_secs(390);
/// Behind others in ComfyUI's queue at most this long: several screens are sent ahead.
const QUEUE_LIMIT: Duration = Duration::from_secs(1800);
/// Between two looks at the queue while a part is waited for.
const QUEUE_LOOK: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 5000 });
/// The same until ComfyUI has begun the part: its time is counted from there.
const BEGUN_LOOK: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 2000 });
/// Between two looks for the result, once the part is begun. Every look is a connection,
/// whose port stays taken for two minutes: four bridges asking ten times a second used up
/// a PC's 3000 (2026-12-31), and every program on it failed to connect.
const RESULT_LOOK: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 400 });
/// How often a connection is tried again when the PC has no port left for it.
const PORT_TRIES: u32 = 8;
/// Between two `DOING` lines.
const TELL: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
/// The higher quality's: about 16 s a part warm, but the first also loads the
/// models and reads both texts.
const HQ_PART_LIMIT: Duration = Duration::from_secs(900);
/// With `FREE`: how long a job taken back may go on before the bridge answers (it
/// ends at the end of its sampling step or model load), and the models may take
/// to leave the card (10 GB measured: over 3 s).
const STILL_RUNNING: Duration = Duration::from_secs(30);
const STILL_LOADED: Duration = Duration::from_secs(15);
/// How long the app waits for that answer: the two above and their requests.
pub const LEAVE_LIMIT: Duration = Duration::from_secs(60);
const BODY_LIMIT: u64 = 64 << 20;
const STOPPED: &str = "中止しました";

/// "host:port" from what the user typed: "http://" and a last "/" are
/// accepted, the port is 8188 when left out. Only plain HTTP, no path.
pub fn parse_address(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("http://").unwrap_or(text);
    let text = text.strip_suffix('/').unwrap_or(text);
    let bad = |c: char| c.is_whitespace() || c.is_control() || "/\\?#@\"'".contains(c);
    if text.is_empty() || text.len() > 200 || text.contains(bad) {
        return None;
    }
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        inside.parse::<std::net::Ipv6Addr>().ok()?;
        let port = if after.is_empty() { None } else { Some(after.strip_prefix(':')?) };
        (format!("[{inside}]"), port)
    } else {
        match text.split_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port)),
            None => (text.to_owned(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse::<u16>().ok().filter(|p| *p > 0)?,
        None => 8188,
    };
    (!host.is_empty()).then(|| format!("{host}:{port}"))
}

/// What is kept of the address field: "" for an empty one (this PC's ComfyUI),
/// else "host:port"; None when it cannot be an address.
pub fn kept_address(text: &str) -> Option<String> {
    if text.trim().is_empty() { Some(String::new()) } else { parse_address(text) }
}

/// Where to connect with what was kept.
pub fn connect_address(kept: &str) -> String {
    if kept.is_empty() { DEFAULT_ADDRESS } else { kept }.to_owned()
}

/// Asks the server who it is: "ComfyUI <version> / <GPU>".
pub fn check(address: &str) -> Result<String, String> {
    let stats = get_json(address, "/system_stats", Duration::from_secs(5))?;
    let version = stats.get("system").and_then(|s| s.get("comfyui_version")).and_then(Json::text)
        .ok_or("not a ComfyUI server")?;
    let gpu = stats.get("devices").and_then(Json::list).and_then(|d| d.first())
        .and_then(|d| d.get("name")).and_then(Json::text);
    Ok(match gpu {
        Some(gpu) => format!("ComfyUI {version} / {gpu}"),
        None => format!("ComfyUI {version}"),
    })
}

struct Options {
    address: String,
    stop_file: Option<PathBuf>,
    workflow: Option<PathBuf>,
    expression: u8,
    /// None: the workflow's own.
    seed: Option<u64>,
    words: Words,
    /// The parts are face crops.
    face: bool,
    /// The higher quality: its workflow, sizes and time limit.
    hq: bool,
    /// `FREE`: unload the models after each batch.
    free: bool,
    /// `ACT`: the app's data folder.
    act: Option<PathBuf>,
    /// `PACE`: how long the last part took in ComfyUI, with words it had read before and
    /// with new ones. Kept up to date with every part.
    pace: std::sync::Mutex<Pace>,
    client: Option<String>,
}

/// Seconds of a part whose words ComfyUI knew, and of one with new words; of one as long
/// as `Play::Led`, the others go by `Play::work`.
pub type Pace = [Option<f64>; 2];

pub fn pace_text(pace: &Pace) -> String {
    pace.map(|s| s.map_or("-".to_owned(), |s| format!("{s:.1}"))).join(",")
}

pub fn parse_pace(text: &str) -> Option<Pace> {
    let (known, new) = text.split_once(',')?;
    Some([known.parse().ok(), new.parse().ok()])
}

impl Options {
    /// The arguments after `--comfy-bridge`.
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut args = args.iter();
        let address = args.next().and_then(|a| parse_address(a)).ok_or("bad ComfyUI address")?;
        let mut o = Self { address, stop_file: None, workflow: None, expression: 0, seed: None, words: Words::default(), face: false, hq: false, free: false, act: None, pace: Default::default(), client: None };
        while let Some(arg) = args.next() {
            if arg == FREE {
                o.free = true;
                continue;
            }
            if arg == FACE {
                o.face = true;
                continue;
            }
            if arg == HQ {
                o.hq = true;
                continue;
            }
            let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
            match arg.as_str() {
                "--stop-file" => o.stop_file = Some(value.into()),
                ACT => o.act = Some(value.into()),
                CLIENT => o.client = Some(value.clone()),
                PACE => o.pace = parse_pace(value).ok_or("bad --pace")?.into(),
                "--workflow" => o.workflow = Some(value.into()),
                "--expression" => o.expression = value.parse().map_err(|_| "bad --expression")?,
                "--seed" => o.seed = Some(value.parse().map_err(|_| "bad --seed")?),
                WORDS => o.words = std::fs::read_to_string(value).ok().and_then(|text| Words::decode(&text)).ok_or("bad --words")?.0,
                _ => return Err(format!("unknown option {arg}")),
            }
        }
        Ok(o)
    }
}

/// The child process: jobs on stdin until it closes. Returns the exit code.
pub fn serve(args: &[String]) -> i32 {
    let closed = Arc::new(AtomicBool::new(false));
    let (tx, lines) = mpsc::channel();
    let end = closed.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
        end.store(true, Ordering::Relaxed);
    });
    let options = Options::parse(args);
    run(&options, lines.into_iter(), &closed, &mut std::io::stdout());
    0
}

fn say(out: &mut impl Write, line: &str) {
    let _ = writeln!(out, "{}", line.replace(['\r', '\n'], " "));
    let _ = out.flush();
}

enum Fail {
    /// Asked to stop, or the app is gone.
    Stop,
    /// The server cannot be reached or used: the other parts would fail too.
    Server(String),
    /// The server lacks a node or a model ("node" or "model", and its name).
    Missing(&'static str, String),
    /// The server does not take the workflow (what it says about it).
    Refused(String),
    Part(String),
    /// The workflow stopped with an error while making the part.
    Broken(String),
}

fn run(options: &Result<Options, String>, mut lines: impl Iterator<Item = String>, closed: &AtomicBool, out: &mut impl Write) {
    while let Some(line) = lines.next() {
        let Some(count) = line.trim_end().strip_prefix("BATCH\t").and_then(|n| n.parse::<usize>().ok()) else {
            say(out, "JOB error bad job line");
            continue;
        };
        let jobs: Vec<String> = lines.by_ref().take(count).collect();
        let result = match options {
            Err(e) => Err(e.clone()),
            Ok(_) if jobs.len() != count => Err("batch cut short".to_owned()),
            Ok(o) => batch(o, &jobs, closed, out),
        };
        if let Ok(o) = options {
            if o.free {
                // Before the answer: the app takes the GPU back after it.
                unload(&o.address);
            }
        }
        match result {
            Ok(()) => say(out, "JOB ok"),
            Err(e) => say(out, &format!("JOB error {e}")),
        }
    }
}

fn batch(o: &Options, jobs: &[String], closed: &AtomicBool, out: &mut impl Write) -> Result<(), String> {
    let own;
    let text = match &o.workflow {
        Some(path) => {
            own = std::fs::read_to_string(path).map_err(|e| format!("ワークフローを読めません: {e}"))?;
            own.as_str()
        }
        None if o.act.is_some() => WORKFLOW_ACT,
        None if o.hq => WORKFLOW_HQ,
        None => WORKFLOW,
    };
    if let Err(flaw) = inspect(text) {
        say(out, &format!("{MISSING}workflow {}", flaw.code()));
        return Err(format!("ワークフローを使えません: {}", flaw.code()));
    }
    let workflow = parse_workflow(text).ok_or("ワークフローが JSON ではありません")?;
    let asked = || o.stop_file.as_ref().filter(|f| f.exists()).map(|f| std::fs::read(f).unwrap_or_default());
    let stopped = || closed.load(Ordering::Relaxed) || asked().is_some_and(|text| text != NEARLY);
    let leaving = || asked().is_some();
    // Every part is queued before the first result is waited for: ComfyUI makes
    // the next one while the last one's frames come over the network.
    let mut sent: Vec<Result<Sent, String>> = Vec::with_capacity(jobs.len());
    let mut seer = Seer::default();
    for (i, job) in jobs.iter().enumerate() {
        if stopped() || leaving() {
            cancel(o, &sent);
            return Err(STOPPED.to_owned());
        }
        let fields: Vec<&str> = job.trim_end().split('\t').collect();
        let result = match fields[..] {
            [gif, png, base, ref more @ ..] => {
                let face = !more.contains(&NO_FACE);
                let faces = more.iter().find_map(|f| f.strip_prefix(FACES)?.parse().ok()).unwrap_or(usize::from(face));
                let seen = o.act.as_ref().map(|data| {
                    let motions: Vec<_> = more.iter().find_map(|f| f.strip_prefix(MOTIONS))
                        .into_iter().flat_map(|names| names.split(',')).collect();
                    let typed = more.iter().find_map(|f| Json::parse(f.strip_prefix(TEXT)?)?.text().map(str::to_owned));
                    let play = more.iter().find_map(|f| Play::from_name(f.strip_prefix(PLAY)?));
                    match typed {
                        Some(text) => seer.typed(data, text, Path::new(png), play.unwrap_or(Play::Led)),
                        None => seer.words(data, &o.words, Path::new(png), Path::new(base), faces, &motions, play),
                    }
                });
                submit(o, &workflow, i, Path::new(gif), Path::new(png), Path::new(base), face, seen.as_ref())
            }
            _ => Err(Fail::Part("bad job line".to_owned())),
        };
        match result {
            Ok(part) => {
                if o.client.is_some() {
                    say(out, &format!("{SENT}{i} {} {}", part.id, part.stages));
                }
                sent.push(Ok(part));
            }
            Err(Fail::Part(e) | Fail::Broken(e)) => sent.push(Err(e)),
            Err(Fail::Refused(e)) => {
                cancel(o, &sent);
                say(out, &format!("{MISSING}refused {e}"));
                return Err(format!("ComfyUI がワークフローを受け付けません: {e}"));
            }
            Err(Fail::Server(e)) => {
                cancel(o, &sent);
                return Err(format!("ComfyUI を使えません: {e}"));
            }
            Err(Fail::Missing(kind, name)) => {
                cancel(o, &sent);
                say(out, &format!("{MISSING}{kind} {name}"));
                let what = if kind == "node" { "ノード" } else { "モデル" };
                return Err(format!("ComfyUI を使えません: {what}「{name}」が ComfyUI にありません"));
            }
            Err(Fail::Stop) => {
                cancel(o, &sent);
                return Err(STOPPED.to_owned());
            }
        }
    }
    // The tagger's and the lettering's memory: screens sent ahead wait side by side.
    drop(seer);
    // When ComfyUI was done with the part before.
    let mut before: Option<Instant> = None;
    for (i, part) in sent.iter().enumerate() {
        let result = match part {
            _ if stopped() || i > 0 && leaving() => Err(Fail::Stop),
            Ok(part) => {
                // Not before it left the queue: other screens' parts may be ahead of it.
                let begun = std::cell::Cell::new(before.map_or(part.at, |b| b.max(part.at)));
                // Asked to leave (`NEARLY`): the parts behind this one go at once, this one
                // stays when it is nearly done.
                let until = std::cell::Cell::new(None::<f64>);
                let give_up = || {
                    if stopped() {
                        return true;
                    }
                    if !leaving() {
                        return false;
                    }
                    let spent = begun.get().elapsed().as_secs_f64();
                    let limit = until.get().unwrap_or_else(|| {
                        cancel(o, &sent[i + 1..]);
                        let pace = o.pace.lock().unwrap_or_else(|e| e.into_inner())[usize::from(!part.known)];
                        let limit = if pending(o, &part.id) { 0. } else { stay(spent, pace.map(|s| s * part.play.work())) };
                        until.set(Some(limit));
                        limit
                    });
                    spent > limit
                };
                let mut told = Instant::now();
                let waiting = wait(o, &part.id, &give_up, &mut |behind| {
                    if behind {
                        begun.set(Instant::now());
                        say(out, QUEUED);
                    } else if told.elapsed() >= TELL {
                        told = Instant::now();
                        let pace = o.pace.lock().unwrap_or_else(|e| e.into_inner()).map(|s| s.map(|s| s * part.play.work()));
                        if let Some(f) = about_done(begun.get().elapsed().as_secs_f64(), pace, part.known) {
                            say(out, &format!("{DOING}{:.3}", (i as f64 + f) / jobs.len() as f64));
                        }
                    }
                });
                waiting.and_then(|history| {
                    before = Some(Instant::now());
                    if let Some(s) = took(&history) {
                        o.pace.lock().unwrap_or_else(|e| e.into_inner())[usize::from(!part.known)] = Some(s / part.play.work());
                        let pace = pace_text(&o.pace.lock().unwrap_or_else(|e| e.into_inner()));
                        say(out, &format!("{TOOK}{pace}"));
                    }
                    collect(o, part, &history, &stopped)
                })
            }
            Err(e) => Err(Fail::Part(e.clone())),
        };
        match result {
            Ok(()) => say(out, &format!("PART {i} ok")),
            Err(Fail::Part(e)) => say(out, &format!("PART {i} error {e}")),
            Err(Fail::Broken(e)) => {
                say(out, &format!("{MISSING}failed {e}"));
                say(out, &format!("PART {i} error ComfyUI のエラー: {e}"));
            }
            Err(Fail::Server(e)) => {
                cancel(o, &sent[i..]);
                return Err(format!("ComfyUI を使えません: {e}"));
            }
            // Only queueing finds these.
            Err(Fail::Missing(_, name) | Fail::Refused(name)) => {
                cancel(o, &sent[i..]);
                return Err(format!("ComfyUI を使えません: {name}"));
            }
            Err(Fail::Stop) => {
                cancel(o, &sent[i..]);
                return Err(STOPPED.to_owned());
            }
        }
        say(out, &format!("PROGRESS {} {}", i + 1, jobs.len()));
    }
    Ok(())
}

/// The words for each part from its own picture (`ACT`); the user's, where set, go first.
#[derive(Default)]
struct Seer {
    tagger: Option<Option<ccm_motion_ort::WdTagger>>,
    lettering: Option<Option<ccm_motion_ort::Koharu>>,
}

/// The words for a part, how it is to move, and where its balloons and lettering are.
type Seen = (Words, Play, Option<crate::balloons::Found>);

impl Seer {
    /// What was seen and said goes beside the part's result too, for the app's log.
    #[allow(clippy::too_many_arguments)]
    fn words(&mut self, data: &Path, own: &Words, png: &Path, base: &Path, faces: usize, motions: &[&str], asked: Option<Play>) -> Seen {
        let picture = Self::picture(png);
        // Without the finder, or where it fails, the part is made all the same.
        let kept = picture.as_ref().ok().and_then(|p| self.balloons(data, p).ok().flatten());
        let lettering = kept.as_ref().map(crate::balloons::Found::lettering);
        let ((play, text), seen) = picture.and_then(|p| self.look(data, p, faces, motions, lettering, asked))
            .unwrap_or_else(|e| (crate::scene_words::plan(|_| 0., faces, motions, lettering, asked), e));
        let found = if motions.is_empty() { String::new() } else { format!(", {MOTIONS}{}", motions.join(",")) };
        let _ = std::fs::write(base.with_extension("words"), format!("{seen}, {FACES}{faces}{found}{} -> {}",
            if kept.is_some() { ", balloons kept" } else { "" }, play.mark(&text)));
        let pick = |set: &str| if set.trim().is_empty() { text.clone() } else { format!("{} {text}", set.trim()) };
        (Words { face: pick(&own.face), no_face: pick(&own.no_face) }, play, kept)
    }

    /// The user's own text for this part: only its balloons are looked for.
    fn typed(&mut self, data: &Path, text: String, png: &Path, play: Play) -> Seen {
        let kept = Self::picture(png).ok().and_then(|p| self.balloons(data, &p).ok().flatten());
        (Words { face: text.clone(), no_face: text }, play, kept)
    }

    fn picture(png: &Path) -> Result<ccm_motion_core::img::Rgb, String> {
        let image = image::open(png).map_err(|e| e.to_string())?.to_rgb8();
        Ok(ccm_motion_core::img::Rgb { w: image.width() as usize, h: image.height() as usize, px: image.into_raw() })
    }

    fn balloons(&mut self, data: &Path, picture: &ccm_motion_core::img::Rgb) -> Result<Option<crate::balloons::Found>, String> {
        use ccm_motion_core::sfx::LetterDetector;
        if self.lettering.is_none() {
            self.lettering = Some(crate::lite::lettering(data).transpose()?);
        }
        let Some(finder) = self.lettering.as_mut().and_then(Option::as_mut) else { return Ok(None) };
        Ok(crate::balloons::find(picture, &finder.detect(picture)?))
    }

    fn look(&mut self, data: &Path, picture: ccm_motion_core::img::Rgb, faces: usize, motions: &[&str], lettering: Option<bool>, asked: Option<Play>) -> Result<((Play, String), String), String> {
        use ccm_motion_core::expression::Tagger;
        use crate::scene_words::{plan, TAGS};
        let started = Instant::now();
        if self.tagger.is_none() {
            self.tagger = Some(crate::lite::tagger(data).transpose()?);
        }
        let tagger = self.tagger.as_mut().and_then(Option::as_mut).ok_or("no tagger")?;
        let scores = tagger.scores(&[picture], TAGS)?.pop().ok_or("no tags")?;
        let score = |tag: &str| scores.get(tag) as f32;
        let mut seen: Vec<_> = TAGS.iter().filter(|t| score(t) >= 0.2).map(|t| format!("{t} {:.2}", score(t))).collect();
        seen.push(format!("{:.2}s", started.elapsed().as_secs_f32()));
        Ok((plan(score, faces, motions, lettering, asked), seen.join(", ")))
    }
}

/// The texts sent lately stay in every request, linked to nothing: ComfyUI keeps the
/// encodings of the last request's nodes, and reading a text anew takes it about 11 s,
/// as long as making the part. The same scene comes again and again in a book.
/// (The usual way pads every text to 512 tokens before reading it, 19 s. The workflow
/// reads the text alone and puts 384 empty ones, read once, behind it: the same motion.)
const RECENT: usize = 12;
/// The file keeps more than the request carries, so the words lately sent
/// can be looked back over when a generation goes wrong.
const RECENT_FILE: usize = 50;

fn recent_path(data: &Path) -> PathBuf {
    data.join("comfyui").join("recent-words.json")
}

/// Whether the text was among them.
fn keep_recent(workflow: &mut Json, path: &Path, text: &str) -> bool {
    let mut texts: Vec<String> = std::fs::read_to_string(path).ok().and_then(|t| Json::parse(&t))
        .and_then(|j| Some(j.list()?.iter().filter_map(Json::text).map(str::to_owned).collect())).unwrap_or_default();
    let count = texts.len();
    texts.retain(|t| t != text);
    let known = texts.len() < count;
    // Retire the old generated slide sentence from the unconnected cache nodes too.
    texts.retain(|t| !t.contains("along the existing bar and travels fully back. The bar stays fixed."));
    texts.truncate(RECENT_FILE - 1);
    if let Some((_, plain)) = titled(workflow, "CCM prompt").cloned() {
        if let (Some((name, _)), Json::Map(nodes)) = (words_input(&plain), workflow) {
            for (i, text) in texts.iter().take(RECENT - 1).enumerate() {
                let mut node = plain.clone();
                if let Some(inputs) = node.get_mut("inputs") {
                    inputs.set(name, Json::Text(text.clone()));
                }
                nodes.push((format!("ccm-recent-{i}"), node));
            }
        }
    }
    texts.insert(0, text.to_owned());
    let _ = path.parent().map(std::fs::create_dir_all);
    // Written beside it and put in its place: two bridges can run at once, and one ended
    // while writing left the file empty.
    let new = path.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&new, Json::List(texts.into_iter().map(Json::Text).collect()).to_string()).and_then(|()| std::fs::rename(&new, path)).is_err() {
        let _ = std::fs::remove_file(&new);
    }
    known
}

/// Until when (seconds since it was begun) a part is waited for once the app asked to
/// leave: only a part that needs no more than `REST` is, and not much longer than that.
fn stay(spent: f64, pace: Option<f64>) -> f64 {
    const REST: f64 = 5.;
    const LATE: f64 = 3.;
    pace.filter(|pace| spent + REST >= *pace).map_or(0., |pace| pace + LATE)
}

/// About how much of a part is made after `spent` seconds, by the last part of its kind,
/// else of the other; never quite all of it, for it may take longer. None before the first.
fn about_done(spent: f64, pace: Pace, known: bool) -> Option<f64> {
    let kind = usize::from(!known);
    pace[kind].or(pace[1 - kind]).filter(|pace| *pace > 0.).map(|pace| (spent / pace).min(0.95))
}

/// How long ComfyUI worked on a prompt, from its history entry.
fn took(history: &Json) -> Option<f64> {
    let messages = history.get("status")?.get("messages")?.list()?;
    let at = |name: &str| messages.iter().filter_map(Json::list).find(|m| m.first().and_then(Json::text) == Some(name))
        .and_then(|m| match m.get(1)?.get("timestamp")? {
            Json::Number(ms) => ms.parse::<f64>().ok(),
            _ => None,
        });
    Some((at("execution_success")? - at("execution_start")?) / 1000.).filter(|s| *s > 0.)
}

/// A part waiting in ComfyUI's queue.
struct Sent {
    id: String,
    /// When it was queued.
    at: Instant,
    /// Its words were sent before (`keep_recent`).
    known: bool,
    /// How it is to move (`ACT`).
    play: Play,
    output: String,
    base: PathBuf,
    loop_s: f64,
    /// The balloons and lettering to put back in every frame (`ACT`).
    kept: Option<crate::balloons::Kept>,
    /// How far it is when which node starts, for the app.
    stages: String,
}

/// The size asked of ComfyUI for a w x h part: the shape this PC's tool would
/// use (1.4, 1 or 1/1.4) at the pixel count the built-in workflow's speed was
/// measured at (about 352x288); face crops smaller.
fn size_for(w: usize, h: usize, face: bool) -> (usize, usize) {
    let shape = crate::ai_loop::shape_for(w, h);
    let (long, short, side) = if face { (304, 224, 256) } else { (384, 272, 320) };
    match shape.0.cmp(&shape.1) {
        std::cmp::Ordering::Greater => (long, short),
        std::cmp::Ordering::Less => (short, long),
        std::cmp::Ordering::Equal => (side, side),
    }
}

/// `size` scaled to `pixels` per BASE_PIXELS, in steps of 16.
fn scaled(size: (usize, usize), pixels: usize) -> (usize, usize) {
    let scale = (pixels as f64 / BASE_PIXELS as f64).sqrt();
    let side = |n: usize| ((n as f64 * scale / 16.).round() as usize).max(1) * 16;
    (side(size.0), side(size.1))
}

/// gif_record::encode_indexed's draft as the GIF reader gives the same GIF:
/// the frames in the palette's colors, each frame's delay as the reader turns
/// 1/100 s into seconds.
fn read_indexed(bytes: &[u8]) -> Result<draft_gif::Anim, String> {
    let num = |i: usize| bytes.get(8 + 4 * i..12 + 4 * i).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let (Some(w), Some(h), Some(n), Some(cs)) = (num(0), num(1), num(2), num(3)) else { return Err("下絵が壊れています".into()) };
    let palette = bytes.get(24..24 + 768).ok_or("下絵が壊れています")?;
    let body = bytes.get(24 + 768..).filter(|b| w > 0 && h > 0 && n > 0 && b.len() == w * h * n).ok_or("下絵が壊れています")?;
    let frames = body.chunks_exact(w * h).map(|f| f.iter().flat_map(|&i| {
        let i = 3 * usize::from(i);
        [palette[i], palette[i + 1], palette[i + 2]]
    }).collect()).collect();
    // As the GIF reader: (delay * 10 ms, at least 10) in seconds.
    let delay = (cs as f64 * 10.0).max(10.0) / 1000.0;
    Ok(draft_gif::Anim { width: w, height: h, frames, delays: vec![delay; n] })
}

/// The `count` pictures the video is made from (evenly spaced over the loop, the
/// original first and last), their size, and the loop's length in seconds.
/// `pixels`: the size the workflow asks, when it is to be followed.
fn key_pictures(gif: &Path, png: &Path, face: bool, count: usize, pixels: Option<usize>) -> Result<(Vec<Vec<u8>>, (usize, usize), f64), String> {
    use image::imageops::FilterType;
    let bytes = std::fs::read(gif).map_err(|e| e.to_string())?;
    let anim = if bytes.starts_with(crate::gif_record::INDEXED_MAGIC) { read_indexed(&bytes)? } else { draft_gif::read(&bytes)? };
    let clean = image::open(png).map_err(|e| e.to_string())?.to_rgb8();
    let size = size_for(clean.width() as usize, clean.height() as usize, face);
    let size = pixels.map_or(size, |pixels| scaled(size, pixels));
    let (w, h) = (size.0 as u32, size.1 as u32);
    let loop_s: f64 = anim.delays.iter().sum();
    if anim.frames.is_empty() {
        return Err("下絵にコマがありません".to_owned());
    }
    // The draft frame shown at time t (as the AI loop tool samples the GIF).
    let at = |t: f64| {
        let mut end = 0.;
        anim.delays.iter().take_while(|&&d| { end += d; end <= t + 1e-9 }).count().min(anim.frames.len() - 1)
    };
    let png_of = |img: &image::RgbImage| {
        let img = image::imageops::resize(img, w, h, FilterType::CatmullRom);
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageOutputFormat::Png).map_err(|e| e.to_string())?;
        Ok::<_, String>(bytes.into_inner())
    };
    let last = count.saturating_sub(1);
    // Each picture on its own thread: the resize and the PNG of one do not wait for the others.
    let one = |k: usize| {
        let frame = &anim.frames[at(loop_s * k as f64 / last as f64)];
        let frame = image::RgbImage::from_raw(anim.width as u32, anim.height as u32, frame.clone()).ok_or("下絵の大きさが合いません")?;
        png_of(&frame)
    };
    // `comfy_fast = off` in ccm-test.txt: one after another, as in v0.7.1.
    let middle: Vec<Result<Vec<u8>, String>> = if !crate::test_switches::get().comfy_fast {
        std::iter::once(png_of(&clean)).chain((1..last).map(one)).collect()
    } else {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = (1..last).map(|k| {
                let one = &one;
                scope.spawn(move || one(k))
            }).collect();
            let original = png_of(&clean);
            std::iter::once(original).chain(jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("下絵を作れません".to_owned())))).collect()
        })
    };
    let mut keys = middle.into_iter().collect::<Result<Vec<_>, _>>()?;
    keys.push(keys[0].clone());
    Ok((keys, size, loop_s))
}

/// The words for ComfyUI's own text encoder as the user set them in the app, sent as
/// they are. An empty one is not set: the standard words, or a user's own workflow's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Words {
    pub face: String,
    pub no_face: String,
}

impl Words {
    pub const STANDARD: [&'static str; 2] = [PROMPT, PROMPT_NO_FACE];
    /// Characters of each.
    pub const LIMIT: usize = 4096;

    pub fn is_empty(&self) -> bool {
        self.face.trim().is_empty() && self.no_face.trim().is_empty()
    }

    /// The file's text; `pc` is the text encoded for this PC kept with them.
    pub fn encode(&self, pc: Option<u64>) -> String {
        let mut map = vec![("face".to_owned(), Json::Text(self.face.clone())), ("no_face".to_owned(), Json::Text(self.no_face.clone()))];
        if let Some(pc) = pc {
            map.push(("pc".to_owned(), Json::Text(format!("{pc:016x}"))));
        }
        Json::Map(map).to_string()
    }

    pub fn decode(text: &str) -> Option<(Self, Option<u64>)> {
        let json = Json::parse(text)?;
        let field = |name: &str| json.get(name)?.text().filter(|t| t.chars().count() <= Self::LIMIT).map(str::to_owned);
        let pc = match json.get("pc") {
            Some(pc) => Some(u64::from_str_radix(pc.text()?, 16).ok()?),
            None => None,
        };
        Some((Self { face: field("face")?, no_face: field("no_face")? }, pc))
    }
}

/// Why a file cannot be used as a workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flaw {
    NotJson,
    /// ComfyUI's own file, not its export for the API.
    NotApi,
    /// No node with this title.
    Title(String),
    /// The titled node has no input of this name.
    Input(String, &'static str),
}

impl Flaw {
    /// For the bridge's line and the log.
    fn code(&self) -> String {
        match self {
            Self::NotJson => "json".to_owned(),
            Self::NotApi => "api".to_owned(),
            Self::Title(title) => format!("title/{title}"),
            Self::Input(title, input) => format!("input/{title}/{input}"),
        }
    }

    /// In the screen's language.
    pub fn text(&self) -> String {
        Self::explain(&self.code())
    }

    /// The same from the bridge's line.
    pub fn explain(code: &str) -> String {
        use crate::i18n::{tr, trf};
        let mut parts = code.splitn(3, '/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("title"), Some(title), None) => trf("ワークフローに、タイトルが「{}」のノードがありません。", &[&title]),
            (Some("input"), Some(title), Some(input)) => trf("ワークフローの「{}」のノードに、入力「{}」がありません。", &[&title, &input]),
            (Some("api"), ..) => tr("ComfyUIの「エクスポート（API）」で保存したファイルを選んでください。普通に保存したファイルは使えません。").to_owned(),
            _ => tr("ワークフローのファイルとして読めません（JSONではありません）。").to_owned(),
        }
    }
}

/// What of the app's a workflow can take (those it can do without).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Takes {
    /// "CCM prompt": the words and the strength of blinks and mouths.
    pub words: bool,
    /// "CCM prompt no face".
    pub no_face: bool,
    pub seed: bool,
}

fn parse_workflow(text: &str) -> Option<Json> {
    Json::parse(text.trim_start_matches('\u{feff}'))
}

/// Whether the text can be used as a workflow, and what it takes.
pub fn inspect(text: &str) -> Result<Takes, Flaw> {
    let workflow = parse_workflow(text).ok_or(Flaw::NotJson)?;
    let Json::Map(nodes) = &workflow else { return Err(Flaw::NotApi) };
    if nodes.is_empty() || nodes.iter().any(|(_, node)| node.get("class_type").and_then(Json::text).is_none()) {
        return Err(Flaw::NotApi);
    }
    let count = key_count(&workflow)?;
    for title in (0..count).map(|k| format!("CCM key {k}")) {
        if titled(&workflow, &title).and_then(|(_, node)| node.get("inputs")?.get("image")).is_none() {
            return Err(Flaw::Input(title, "image"));
        }
    }
    let (_, output) = titled(&workflow, "CCM output").ok_or_else(|| Flaw::Title("CCM output".to_owned()))?;
    if output.get("inputs").and_then(|i| i.get("images")).is_none() {
        return Err(Flaw::Input("CCM output".to_owned(), "images"));
    }
    let takes_words = |title: &str| titled(&workflow, title).is_some_and(|(_, node)| words_input(node).is_some());
    Ok(Takes {
        words: takes_words("CCM prompt"),
        no_face: takes_words("CCM prompt no face"),
        seed: titled(&workflow, "CCM seed").and_then(|(_, node)| node.get("inputs"))
            .is_some_and(|inputs| SEED_INPUTS.iter().any(|name| inputs.get(name).is_some())),
    })
}

/// The built-in workflow, its words and seed as they are sent.
pub fn standard_workflow(hq: bool) -> &'static str {
    if hq { WORKFLOW_HQ } else { WORKFLOW }
}

/// Whether the file says the same as a built-in workflow (saved again unchanged).
pub fn is_standard(text: &str, hq: bool) -> bool {
    text.trim_start_matches('\u{feff}').trim() == standard_workflow(hq).trim()
        || parse_workflow(text).is_some_and(|w| Some(w) == parse_workflow(standard_workflow(hq)))
}

const SEED_INPUTS: [&str; 3] = ["seed", "noise_seed", "value"];
const WORDS_INPUTS: [&str; 3] = ["text", "prompt", "value"];

fn titled<'a>(workflow: &'a Json, title: &str) -> Option<&'a (String, Json)> {
    let Json::Map(nodes) = workflow else { return None };
    nodes.iter().find(|(_, node)| node.get("_meta").and_then(|m| m.get("title")).and_then(Json::text) == Some(title))
}

/// A node's words and the input they are in; None when they come from another node.
fn words_input(node: &Json) -> Option<(&'static str, &str)> {
    let inputs = node.get("inputs")?;
    WORDS_INPUTS.into_iter().find_map(|name| Some((name, inputs.get(name)?.text()?)))
}

/// The nodes added beside "CCM prompt": the words for a sure blink, and for a mouth that
/// talks too. How wide it opens is the drafts' (ai_loop::mouth_strength), for each percent;
/// a blend of the words' encodings (ConditioningAverage) lost the blink in between.
const BLINKS: &str = "ccm-blinks";
const LIVELY: &str = "ccm-lively";
/// The strength (percent) from which the character is said to talk.
const TALKS_AT: u8 = 50;
/// Said before the other words: after them it changed next to nothing (measured).
const BLINK_WORDS: &str = "The eyes close completely in a slow blink and open wide again.";
const MOUTH_WORDS: &str = "The character is talking: the mouth opens wide and closes again and again, with clear lip movement.";

/// Puts the words into "CCM prompt" and, where the workflow has it, "CCM prompt
/// no face"; those for a livelier face go into copies of the first.
/// All of them every time: ComfyUI keeps the encodings of the last request's nodes
/// only, and each takes about 19 s (books differ in `expression`). The part is wired
/// to the one it needs; with no node for a part without a face, its words go into
/// the first. `own`: the user's workflow, whose words stay unless the app has some.
fn fill_prompts(workflow: &mut Json, own: bool, words: &Words, expression: u8, face: bool) {
    let Some((first, plain)) = titled(workflow, "CCM prompt").cloned() else { return };
    let second = titled(workflow, "CCM prompt no face").cloned();
    let kept = |node: &Json| words_input(node).map(|(_, text)| text.to_owned()).filter(|text| own && !text.trim().is_empty());
    let with_face = Some(&words.face).filter(|w| !w.trim().is_empty()).cloned()
        .or_else(|| kept(&plain)).unwrap_or_else(|| PROMPT.trim().to_owned());
    let without = Some(&words.no_face).filter(|w| !w.trim().is_empty()).cloned()
        // One node for all parts: its words are meant for all of them, unless they are the standard's.
        .or_else(|| kept(second.as_ref().map_or(&plain, |(_, node)| node)).filter(|text| second.is_some() || text.trim() != PROMPT.trim()))
        .unwrap_or_else(|| PROMPT_NO_FACE.to_owned());
    let say = |node: &mut Json, words: &str| {
        let Some((name, _)) = words_input(node) else { return };
        if let Some(inputs) = node.get_mut("inputs") {
            inputs.set(name, Json::Text(words.to_owned()));
        }
    };
    let used = match &second {
        Some((second, _)) if !face => second.as_str(),
        None if !face => first.as_str(),
        _ if expression == 0 => first.as_str(),
        _ if expression < TALKS_AT => BLINKS,
        _ => LIVELY,
    };
    let Json::Map(nodes) = workflow else { return };
    for (id, node) in nodes.iter_mut() {
        if *id == first {
            say(node, if face || second.is_some() { &with_face } else { &without });
        } else if second.as_ref().is_some_and(|(second, _)| id == second) {
            say(node, &without);
        } else if let Some(Json::Map(inputs)) = node.get_mut("inputs") {
            // A link to the first prompt's node: [id, output].
            for (_, value) in inputs.iter_mut() {
                if let Json::List(link) = value {
                    if link.len() == 2 && link[0].text() == Some(first.as_str()) {
                        link[0] = Json::Text(used.to_owned());
                    }
                }
            }
        }
    }
    let (mut blinks, mut lively) = (plain.clone(), plain);
    say(&mut blinks, &format!("{BLINK_WORDS} {with_face}"));
    say(&mut lively, &format!("{BLINK_WORDS} {MOUTH_WORDS} {BLINK_WORDS} {with_face}"));
    nodes.push((BLINKS.to_owned(), blinks));
    nodes.push((LIVELY.to_owned(), lively));
}
/// Puts this part's pictures and values into the workflow's titled nodes;
/// returns the output node's id.
fn fill(workflow: &mut Json, images: &[String], size: (usize, usize), seed: Option<u64>) -> Result<String, String> {
    let Json::Map(nodes) = workflow else { return Err("ワークフローの形が違います".to_owned()) };
    let mut keys = vec![false; images.len()];
    let mut output = None;
    for (id, node) in nodes.iter_mut() {
        let title = node.get("_meta").and_then(|m| m.get("title")).and_then(Json::text).unwrap_or_default().to_owned();
        if title == "CCM output" {
            output = Some(id.clone());
            continue;
        }
        let Some(inputs) = node.get_mut("inputs") else { continue };
        if let Some(k) = title.strip_prefix("CCM key ").and_then(|k| k.parse::<usize>().ok()).filter(|k| *k < keys.len()) {
            inputs.set("image", Json::Text(images[k].clone()));
            keys[k] = true;
        }
        match title.as_str() {
            "CCM size" => {
                inputs.set("width", Json::Number(size.0.to_string()));
                inputs.set("height", Json::Number(size.1.to_string()));
            }
            "CCM seed" => {
                for name in SEED_INPUTS {
                    if let Some(seed) = seed.filter(|_| inputs.get(name).is_some()) {
                        inputs.set(name, Json::Number(seed.to_string()));
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(k) = keys.iter().position(|found| !found) {
        return Err(format!("ワークフローに「CCM key {k}」がありません"));
    }
    output.ok_or_else(|| "ワークフローに「CCM output」がありません".to_owned())
}

/// How the part is to move, into the built-in workflow (`ACT`): the video's length, with
/// the picture as its first and last frame, and the steps, half of them for each model.
fn fill_play(workflow: &mut Json, play: Play) {
    let Json::Map(nodes) = workflow else { return };
    let (frames, steps) = play.recipe();
    let number = |n: usize| Json::Number(n.to_string());
    for (_, node) in nodes.iter_mut() {
        let kind = node.get("class_type").and_then(Json::text).unwrap_or_default().to_owned();
        let Some(inputs) = node.get_mut("inputs") else { continue };
        match kind.as_str() {
            "CCMKeys" => {
                inputs.set("length", number(frames));
                inputs.set("positions", Json::Text(format!("0,{}", frames - 1)));
            }
            "KSamplerAdvanced" => {
                let first = inputs.get("add_noise").and_then(Json::text) == Some("enable");
                inputs.set("steps", number(steps));
                inputs.set("start_at_step", number(if first { 0 } else { steps / 2 }));
                inputs.set("end_at_step", number(if first { steps / 2 } else { steps }));
            }
            _ => {}
        }
    }
}

/// The workflow's "CCM key N" nodes, counted from 0.
fn key_count(workflow: &Json) -> Result<usize, Flaw> {
    let Json::Map(nodes) = workflow else { return Err(Flaw::NotApi) };
    let numbers: Vec<usize> = nodes.iter()
        .filter_map(|(_, node)| node.get("_meta")?.get("title")?.text()?.strip_prefix("CCM key ")?.parse().ok())
        .collect();
    let count = numbers.iter().max().map_or(0, |last| last + 1).max(2);
    match (0..count).find(|k| !numbers.contains(k)) {
        Some(k) => Err(Flaw::Title(format!("CCM key {k}"))),
        None => Ok(count),
    }
}

/// The pixels of the workflow's "CCM size", if it states them.
fn asked_pixels(workflow: &Json) -> Option<usize> {
    let (_, node) = titled(workflow, "CCM size")?;
    let side = |name: &str| match node.get("inputs")?.get(name)? {
        Json::Number(n) => n.parse::<usize>().ok().filter(|n| (16..=4096).contains(n)),
        _ => None,
    };
    Some(side("width")? * side("height")?)
}

/// What a refused workflow says the server lacks: ("node" or "model", name).
fn lacking(reply: &str) -> Option<(&'static str, String)> {
    let reply = Json::parse(reply)?;
    let error = reply.get("error")?;
    if error.get("type").and_then(Json::text) == Some("missing_node_type") {
        return Some(("node", error.get("extra_info")?.get("class_type")?.text()?.to_owned()));
    }
    // Older servers say it in words only.
    if let Some(name) = error.get("message").and_then(Json::text)
        .and_then(|m| m.strip_prefix("Cannot execute because node ")?.strip_suffix(" does not exist.")) {
        return Some(("node", name.to_owned()));
    }
    let Some(Json::Map(nodes)) = reply.get("node_errors") else { return None };
    nodes.iter().filter_map(|(_, node)| node.get("errors")?.list()).flatten().find_map(|e| {
        if e.get("type")?.text()? != "value_not_in_list" {
            return None;
        }
        let info = e.get("extra_info")?;
        let input = info.get("input_name")?.text()?;
        // The loaders' file names: "unet_name", "vae_name", "lora_name", ...
        let model = ["unet_name", "vae_name", "clip_name", "lora_name", "model_name"].contains(&input);
        model.then(|| info.get("received_value")?.text().map(|name| ("model", name.to_owned()))).flatten()
    })
}

/// What a refused workflow says is wrong, in one line: "KSampler: message (details)".
fn refusal(reply: &str) -> Option<String> {
    let reply = Json::parse(reply)?;
    let said = |e: &Json| {
        let part = |name: &str| e.get(name).and_then(Json::text).filter(|t| !t.is_empty());
        Some(match (part("message")?, part("details")) {
            (message, Some(details)) => format!("{message} ({details})"),
            (message, None) => message.to_owned(),
        })
    };
    let node = match reply.get("node_errors") {
        Some(Json::Map(nodes)) => nodes.iter().find_map(|(id, node)| {
            let why = said(node.get("errors")?.list()?.first()?)?;
            Some(format!("{} [{id}]: {why}", node.get("class_type").and_then(Json::text).unwrap_or("?")))
        }),
        _ => None,
    };
    node.or_else(|| said(reply.get("error")?)).map(|text| text.chars().take(300).collect())
}

/// Uploads the part's pictures and queues its workflow.
#[allow(clippy::too_many_arguments)]
fn submit(o: &Options, workflow: &Json, index: usize, gif: &Path, png: &Path, base: &Path, face: bool, seen: Option<&Seen>) -> Result<Sent, Fail> {
    let count = key_count(workflow).map_err(|flaw| Fail::Refused(flaw.code()))?;
    let pixels = asked_pixels(workflow);
    let (mut keys, size, loop_s) = key_pictures(gif, png, o.face, count, pixels).map_err(Fail::Part)?;
    let kept = seen.and_then(|(.., found)| found.as_ref()).and_then(|found| {
        let sent = image::load_from_memory(&keys[0]).ok()?.to_rgb8();
        Some(crate::balloons::Kept::new(found, sent.into_raw(), size))
    });
    if let Some(kept) = &kept {
        // Left to the AI, every picture sent is the original.
        let mut png = std::io::Cursor::new(Vec::new());
        let cleared = image::RgbImage::from_raw(size.0 as u32, size.1 as u32, kept.cleared());
        if cleared.is_some_and(|p| p.write_to(&mut png, image::ImageOutputFormat::Png).is_ok()) {
            keys.fill(png.into_inner());
        }
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    // All of a part's pictures at once, each on its own connection.
    let names: Vec<Result<String, String>> = if !crate::test_switches::get().comfy_fast {
        keys.iter().enumerate().map(|(k, picture)| upload(&o.address, &format!("ccm-{stamp}-{index}-{k}.png"), picture)).collect()
    } else {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = keys.iter().enumerate().map(|(k, picture)| {
                let address = &o.address;
                scope.spawn(move || upload(address, &format!("ccm-{stamp}-{index}-{k}.png"), picture))
            }).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("upload failed".to_owned()))).collect()
        })
    };
    let names = names.into_iter().collect::<Result<Vec<_>, _>>().map_err(Fail::Server)?;
    let mut workflow = workflow.clone();
    let output = fill(&mut workflow, &names, size, o.seed).map_err(Fail::Server)?;
    let mut known = true;
    match seen {
        // Its own words blink and talk where it suits the picture.
        Some((words, play, _)) => {
            fill_prompts(&mut workflow, false, words, 0, face);
            fill_play(&mut workflow, *play);
            if let Some(data) = &o.act {
                let text = if face { &words.face } else { &words.no_face };
                known = keep_recent(&mut workflow, &recent_path(data), text);
                // Beside the part's result: what the app shows as sent for it.
                let _ = std::fs::write(base.with_extension("sent"), play.mark(text));
            }
        }
        None => fill_prompts(&mut workflow, o.workflow.is_some(), &o.words, o.expression, face),
    }
    let stages = crate::comfy_progress::plan_text(&crate::comfy_progress::plan(&workflow));
    let mut body = vec![("prompt".to_owned(), workflow)];
    // Whoever sends without a name is not told which node is at work.
    if let Some(client) = &o.client {
        body.push(("client_id".to_owned(), Json::Text(client.clone())));
    }
    let body = Json::Map(body).to_string();
    let (status, reply) = http(&o.address, "POST", "/prompt", Some("application/json"), body.as_bytes(), Duration::from_secs(30)).map_err(Fail::Server)?;
    let reply = String::from_utf8_lossy(&reply).into_owned();
    let id = Json::parse(&reply).and_then(|r| r.get("prompt_id").and_then(Json::text).map(str::to_owned));
    let Some(id) = id.filter(|_| status == 200) else {
        if let Some((kind, name)) = lacking(&reply) {
            return Err(Fail::Missing(kind, name));
        }
        return Err(Fail::Refused(refusal(&reply).unwrap_or_else(|| format!("HTTP {status}: {}", reply.chars().take(300).collect::<String>()))));
    };
    let play = seen.map_or(Play::Led, |(_, play, _)| *play);
    Ok(Sent { id, at: Instant::now(), known, play, output, base: base.to_path_buf(), loop_s, kept, stages })
}

/// Fetches a finished part's frames and writes them as the tool does.
fn collect(o: &Options, part: &Sent, history: &Json, stopped: &dyn Fn() -> bool) -> Result<(), Fail> {
    let images = history.get("outputs").and_then(|all| all.get(&part.output)).and_then(|n| n.get("images")).and_then(Json::list)
        .ok_or_else(|| Fail::Part("結果に画像がありません".to_owned()))?;
    // The closing frame is the first again.
    if images.len() < 3 {
        return Err(Fail::Part(format!("結果のコマが少なすぎます（{}枚）", images.len())));
    }
    let paths: Vec<String> = images[..images.len() - 1].iter().map(|image| {
        let field = |name: &str| image.get(name).and_then(Json::text).unwrap_or_default();
        format!("/view?filename={}&subfolder={}&type={}", escape(field("filename")), escape(field("subfolder")), escape(field("type")))
    }).collect();
    let mut frames = Vec::with_capacity(paths.len());
    let mut shape = None;
    for bytes in get_all(&o.address, &paths) {
        let bytes = bytes.map_err(Fail::Server)?;
        let picture = image::load_from_memory(&bytes).map_err(|e| Fail::Part(format!("結果の画像を読めません: {e}")))?.to_rgb8();
        if *shape.get_or_insert(picture.dimensions()) != picture.dimensions() {
            return Err(Fail::Part("結果のコマの大きさがそろっていません".to_owned()));
        }
        frames.push(picture.into_raw());
    }
    if stopped() {
        return Err(Fail::Stop);
    }
    let (w, h) = shape.unwrap_or_default();
    if let Some(kept) = &part.kept {
        kept.put_back(&mut frames, (w as usize, h as usize));
    }
    let frame_ms = part.play.frame_ms().unwrap_or_else(|| (part.loop_s * 1000. / frames.len() as f64).round().max(10.) as u32);
    let raw = crate::ai_loop::encode_raw(w as usize, h as usize, frame_ms, &frames);
    std::fs::write(part.base.with_extension("rgb"), raw).map_err(|e| Fail::Part(e.to_string()))
}

/// The frames of one part, several at a time: each on its own connection, one
/// after another they took longer to come than a part's share of the GPU time
/// allows (measured through an SSH tunnel: 2.7 s for 28).
fn get_all(address: &str, paths: &[String]) -> Vec<Result<Vec<u8>, String>> {
    const AT_ONCE: usize = 6;
    std::thread::scope(|scope| {
        let some: Vec<_> = paths.chunks(paths.len().div_ceil(AT_ONCE).max(1))
            .map(|chunk| scope.spawn(move || chunk.iter().map(|p| get(address, p, Duration::from_secs(30))).collect::<Vec<_>>()))
            .collect();
        some.into_iter().flat_map(|thread| thread.join().unwrap_or_else(|_| vec![Err("download failed".to_owned())])).collect()
    })
}

/// Waits for the prompt's history entry; takes it out of the queue when asked to stop.
/// `state` is called now and then once it is known: true while others are before it in
/// the queue, false while it is being made.
fn wait(o: &Options, id: &str, stopped: &dyn Fn() -> bool, state: &mut dyn FnMut(bool)) -> Result<Json, Fail> {
    let sent = Instant::now();
    let mut started = Instant::now();
    let (mut pending, mut running) = (false, false);
    let (mut asked, mut looked) = (None::<Instant>, None::<Instant>);
    let mut missing = 0;
    loop {
        if stopped() {
            return Err(Fail::Stop);
        }
        let limit = if o.hq { HQ_PART_LIMIT } else { PART_LIMIT };
        if started.elapsed() > limit {
            return Err(Fail::Server(format!("{}秒たっても終わらないので中止", limit.as_secs())));
        }
        // Behind others there is no result to ask for.
        let history = if !pending && asked.is_none_or(|t| t.elapsed() >= RESULT_LOOK) {
            asked = Some(Instant::now());
            Some(get_json(&o.address, &format!("/history/{id}"), Duration::from_secs(30)).map_err(Fail::Server)?)
        } else {
            None
        };
        if let Some(entry) = history.as_ref().and_then(|h| h.get(id)) {
            let status = entry.get("status");
            if status.and_then(|s| s.get("status_str")).and_then(Json::text) == Some("error") {
                let why = status.and_then(|s| s.get("messages")).and_then(Json::list).and_then(|all| {
                    all.iter().filter_map(Json::list).find(|m| m.first().and_then(Json::text) == Some("execution_error"))
                        .and_then(|m| m.get(1)).and_then(|m| m.get("exception_message")).and_then(Json::text)
                }).unwrap_or("実行が中断されました");
                return Err(Fail::Broken(why.chars().take(300).collect::<String>()));
            }
            return Ok(entry.clone());
        }
        // Neither queued nor done: the server restarted or the job was removed.
        if looked.is_none_or(|t| t.elapsed() > if running { QUEUE_LOOK } else { BEGUN_LOOK }) {
            looked = Some(Instant::now());
            let queue = get_json(&o.address, "/queue", Duration::from_secs(30)).map_err(Fail::Server)?;
            pending = queued(&queue, "queue_pending", id);
            if pending && sent.elapsed() < QUEUE_LIMIT {
                started = Instant::now();
                state(true);
            }
            running = queued(&queue, "queue_running", id);
            missing = if pending || running { 0 } else { missing + 1 };
            if missing >= 3 {
                return Err(Fail::Part("ComfyUI から依頼が消えました".to_owned()));
            }
        }
        if running {
            state(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whether the prompt has not been begun yet.
fn pending(o: &Options, id: &str) -> bool {
    get_json(&o.address, "/queue", Duration::from_secs(2)).is_ok_and(|queue| queued(&queue, "queue_pending", id))
}

/// Whether the queue list holds this prompt ([number, id, ...] rows).
fn queued(queue: &Json, list: &str, id: &str) -> bool {
    queue.get(list).and_then(Json::list).is_some_and(|rows| rows.iter()
        .any(|row| row.list().and_then(|r| r.get(1)).and_then(Json::text) == Some(id)))
}

/// Removes only these parts' prompts: others may use the same ComfyUI. On this
/// PC's GPU (`FREE`) also waits until the one being made has ended: an interrupt
/// is heeded only at the end of a step, and the app's models come next.
fn cancel(o: &Options, parts: &[Result<Sent, String>]) {
    let address = &o.address;
    let ids: Vec<&str> = parts.iter().filter_map(|p| p.as_ref().ok()).map(|p| p.id.as_str()).collect();
    if ids.is_empty() {
        return;
    }
    let limit = Duration::from_secs(2);
    let json = Some("application/json");
    let delete = Json::Map(vec![("delete".to_owned(), Json::List(ids.iter().map(|id| Json::Text((*id).to_owned())).collect()))]).to_string();
    let _ = http(address, "POST", "/queue", json, delete.as_bytes(), limit);
    let Ok(queue) = get_json(address, "/queue", limit) else { return };
    for id in ids.iter().filter(|id| queued(&queue, "queue_running", id)) {
        let body = format!("{{\"prompt_id\":{}}}", Json::Text((*id).to_owned()));
        let _ = http(address, "POST", "/interrupt", json, body.as_bytes(), limit);
    }
    let (started, mut silent) = (Instant::now(), 0);
    while o.free && started.elapsed() < STILL_RUNNING {
        match get_json(address, "/queue", limit) {
            Ok(queue) if ids.iter().any(|id| queued(&queue, "queue_running", id)) => silent = 0,
            // Busy on the GPU it may miss a request; gone, it holds nothing.
            Err(_) if silent < 2 => silent += 1,
            _ => return,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Takes ComfyUI's models off the card (they stay in RAM) and waits a little for
/// it: /free only leaves a note for ComfyUI's worker. A server that does not
/// say how much it holds is not waited for.
fn unload(address: &str) {
    let limit = Duration::from_secs(2);
    if http(address, "POST", "/free", Some("application/json"), br#"{"unload_models":true}"#, limit).is_err() {
        return;
    }
    let started = Instant::now();
    while started.elapsed() < STILL_LOADED {
        let held = get_json(address, "/system_stats", limit).ok().and_then(|stats| match stats.get("devices")?.list()?.first()?.get("torch_vram_total")? {
            Json::Number(n) => n.parse::<f64>().ok(),
            _ => None,
        });
        if held.is_none_or(|bytes| bytes < f64::from(1u32 << 30)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Uploads into ComfyUI's temporary folder (emptied when it restarts); returns
/// the name a LoadImage node takes.
fn upload(address: &str, name: &str, png: &[u8]) -> Result<String, String> {
    const EDGE: &str = "----ComiColorMateUpload";
    let mut body = Vec::with_capacity(png.len() + 600);
    for (field, value) in [("type", "temp"), ("subfolder", "ccm"), ("overwrite", "true")] {
        let _ = write!(body, "--{EDGE}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n");
    }
    let _ = write!(body, "--{EDGE}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{name}\"\r\nContent-Type: image/png\r\n\r\n");
    body.extend_from_slice(png);
    let _ = write!(body, "\r\n--{EDGE}--\r\n");
    let kind = format!("multipart/form-data; boundary={EDGE}");
    let (status, reply) = http(address, "POST", "/upload/image", Some(&kind), &body, Duration::from_secs(30))?;
    let reply = Json::parse(&String::from_utf8_lossy(&reply));
    let field = |f: &str| reply.as_ref().and_then(|r| r.get(f)).and_then(Json::text).map(str::to_owned);
    let Some(saved) = field("name").filter(|_| status == 200) else {
        return Err(format!("ComfyUI に画像を送れません（{status}）"));
    };
    Ok(match field("subfolder").filter(|s| !s.is_empty()) {
        Some(folder) => format!("{folder}/{saved} [temp]"),
        None => format!("{saved} [temp]"),
    })
}

fn escape(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

fn get(address: &str, path: &str, limit: Duration) -> Result<Vec<u8>, String> {
    let (status, body) = http(address, "GET", path, None, &[], limit)?;
    if status != 200 {
        return Err(format!("ComfyUI: HTTP {status}"));
    }
    Ok(body)
}

fn get_json(address: &str, path: &str, limit: Duration) -> Result<Json, String> {
    Json::parse(&String::from_utf8_lossy(&get(address, path, limit)?)).ok_or_else(|| "ComfyUI: unreadable reply".to_owned())
}

/// A connection to ComfyUI, tried again for some seconds while the PC has no port left.
pub(crate) fn connect(address: &str, limit: Duration) -> std::io::Result<TcpStream> {
    let mut stream = None;
    let mut last = std::io::Error::from(std::io::ErrorKind::NotFound);
    for attempt in 0..PORT_TRIES {
        for socket in address.to_socket_addrs()? {
            match TcpStream::connect_timeout(&socket, limit) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = e,
            }
        }
        if stream.is_some() || last.kind() != std::io::ErrorKind::AddrInUse || attempt + 1 == PORT_TRIES {
            break;
        }
        // Ports come free all the time.
        std::thread::sleep(Duration::from_secs(1));
    }
    stream.ok_or(last)
}

/// One plain HTTP/1.1 request on its own connection. No proxy: the pictures go
/// to the address the user gave and nowhere else.
fn http(address: &str, method: &str, path: &str, kind: Option<&str>, body: &[u8], limit: Duration) -> Result<(u16, Vec<u8>), String> {
    let fail = |e: std::io::Error| format!("{address}: {e}");
    let mut stream = connect(address, limit.min(Duration::from_secs(5))).map_err(fail)?;
    stream.set_read_timeout(Some(limit)).and_then(|()| stream.set_write_timeout(Some(limit))).map_err(fail)?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    if let Some(kind) = kind {
        head += &format!("Content-Type: {kind}\r\n");
    }
    head += "\r\n";
    // In one write: a body sent after its head can sit out a delayed ACK.
    let mut request = head.into_bytes();
    request.extend_from_slice(body);
    stream.set_nodelay(true).and_then(|()| stream.write_all(&request)).map_err(fail)?;
    read_reply(std::io::BufReader::new(stream).take(BODY_LIMIT)).map_err(fail)
}

fn read_reply(mut r: impl BufRead) -> std::io::Result<(u16, Vec<u8>)> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad HTTP reply");
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let (mut length, mut chunked) = (None, false);
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Err(bad());
        }
        let Some((name, value)) = line.trim_end().split_once(':') else {
            if line.trim_end().is_empty() {
                break;
            }
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse::<u64>().ok();
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.to_ascii_lowercase().contains("chunked");
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            r.read_line(&mut line)?;
            let size = u64::from_str_radix(line.trim().split(';').next().unwrap_or_default(), 16).map_err(|_| bad())?;
            if size == 0 {
                break;
            }
            if (&mut r).take(size).read_to_end(&mut body)? as u64 != size {
                return Err(bad());
            }
            line.clear();
            r.read_line(&mut line)?;
        }
    } else if let Some(length) = length {
        if r.take(length).read_to_end(&mut body)? as u64 != length {
            return Err(bad());
        }
    } else {
        r.read_to_end(&mut body)?;
    }
    Ok((status, body))
}

/// The JSON of ComfyUI's API: key order and numbers are kept as written.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn parse(text: &str) -> Option<Json> {
        let mut rest = text;
        let value = Self::value(&mut rest, 0)?;
        rest.trim().is_empty().then_some(value)
    }
    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Map(map) => map.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        match self {
            Self::Map(map) => map.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn set(&mut self, key: &str, value: Json) {
        if let Some(old) = self.get_mut(key) {
            *old = value;
        } else if let Self::Map(map) = self {
            map.push((key.to_owned(), value));
        }
    }
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t),
            _ => None,
        }
    }
    pub(crate) fn list(&self) -> Option<&[Json]> {
        match self {
            Self::List(l) => Some(l),
            _ => None,
        }
    }
    fn eat(rest: &mut &str, c: char) -> bool {
        let next = rest.trim_start().strip_prefix(c);
        if let Some(next) = next {
            *rest = next;
        }
        next.is_some()
    }
    fn value(rest: &mut &str, depth: u8) -> Option<Json> {
        if depth > 32 {
            return None;
        }
        if Self::eat(rest, '"') {
            return Self::string(rest).map(Json::Text);
        }
        if Self::eat(rest, '[') {
            let mut list = Vec::new();
            while !Self::eat(rest, ']') {
                list.push(Self::value(rest, depth + 1)?);
                Self::eat(rest, ',');
            }
            return Some(Json::List(list));
        }
        if Self::eat(rest, '{') {
            let mut map = Vec::new();
            while !Self::eat(rest, '}') {
                if !Self::eat(rest, '"') {
                    return None;
                }
                let key = Self::string(rest)?;
                if !Self::eat(rest, ':') {
                    return None;
                }
                map.push((key, Self::value(rest, depth + 1)?));
                Self::eat(rest, ',');
            }
            return Some(Json::Map(map));
        }
        *rest = rest.trim_start();
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c))).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        *rest = after;
        match word {
            "true" => Some(Json::Bool(true)),
            "false" => Some(Json::Bool(false)),
            // NaN and Infinity are what Python writes for them.
            "null" => Some(Json::Null),
            _ => word.parse::<f64>().ok().map(|_| Json::Number(word.to_owned())),
        }
    }
    /// The rest of a string whose opening quote was taken.
    fn string(rest: &mut &str) -> Option<String> {
        let mut out = String::new();
        let mut chars = rest.chars();
        let hex4 = |chars: &mut std::str::Chars| (0..4).try_fold(0u32, |n, _| Some(n * 16 + chars.next()?.to_digit(16)?));
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => out.push(match chars.next()? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' => {
                        let mut code = hex4(&mut chars)?;
                        if (0xD800..0xDC00).contains(&code) {
                            (chars.next()? == '\\' && chars.next()? == 'u').then_some(())?;
                            let low = hex4(&mut chars)?.checked_sub(0xDC00).filter(|l| *l < 0x400)?;
                            code = 0x10000 + ((code - 0xD800) << 10) + low;
                        }
                        char::from_u32(code).unwrap_or('\u{fffd}')
                    }
                    c => c,
                }),
                c => out.push(c),
            }
        }
        *rest = chars.as_str();
        Some(out)
    }
}

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use std::fmt::Write;
        let text = |f: &mut std::fmt::Formatter<'_>, t: &str| {
            f.write_char('"')?;
            for c in t.chars() {
                match c {
                    '"' => write!(f, "\\\"")?,
                    '\\' => write!(f, "\\\\")?,
                    c if c < ' ' => write!(f, "\\u{:04x}", c as u32)?,
                    c => f.write_char(c)?,
                }
            }
            f.write_char('"')
        };
        match self {
            Self::Null => write!(f, "null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Number(n) => write!(f, "{n}"),
            Self::Text(t) => text(f, t),
            Self::List(list) => {
                f.write_char('[')?;
                for (i, v) in list.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    v.fmt(f)?;
                }
                f.write_char(']')
            }
            Self::Map(map) => {
                f.write_char('{')?;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    text(f, k)?;
                    f.write_char(':')?;
                    v.fmt(f)?;
                }
                f.write_char('}')
            }
        }
    }
}

#[cfg(test)]
#[path = "comfy_tests.rs"]
mod tests;
