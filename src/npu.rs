//! The expression model on an NPU, where the user has put its parts: the folder `npu`
//! next to the app with `npu.txt` (docs/npu.md). The app ships none of them.
//!
//! The model runs in a process of its own (the app itself, `FLAG`): preparing it for the
//! NPU can take minutes, and a fault in a maker's runtime ends that process only. Until it
//! is ready, and whenever it fails, the CPU does the work as without an NPU. The first
//! faces are read by both: an NPU that sees something else is not used.
use ccm_motion_core::expression::{self, Scores, Tagger};
use ccm_motion_core::img::Rgb;
use ccm_motion_ort::{ort, Device, Placement, WdTagger};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

pub const FLAG: &str = "--npu-tagger";
const SETTINGS: &str = "npu.txt";
const SIZE: usize = WdTagger::SIZE;
const PIXELS: usize = SIZE * SIZE * 3;
/// The first run prepares the model for the NPU.
const PREPARE_LIMIT: Duration = Duration::from_secs(900);
const FACE_LIMIT: Duration = Duration::from_secs(20);
/// Faces read by the CPU as well before the NPU is trusted, and how far the probabilities
/// may be from the CPU's on average (a good one is at 0.01, a broken one far above).
const CHECKS: usize = 4;
const APART: f64 = 0.03;

/// `npu.txt`: lines of `key = value`; `@` at the start of a value is the folder.
#[derive(Debug, PartialEq)]
struct Settings {
    name: String,
    library: PathBuf,
    model: PathBuf,
    provider: String,
    options: Vec<(String, String)>,
    /// Folders the runtime looks for its own parts in.
    paths: Vec<PathBuf>,
    /// The model takes colour planes first (else pixels, as the CPU's).
    planes: bool,
}

impl Settings {
    fn parse(text: &str, dir: &Path) -> Result<Self, String> {
        let (mut name, mut library, mut model, mut provider) = (None, None, None, None);
        let (mut options, mut paths, mut planes) = (Vec::new(), Vec::new(), false);
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (key, value) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())).ok_or_else(|| format!("{SETTINGS}: {line}"))?;
            match key {
                "name" => name = Some(value.to_owned()),
                "library" => library = Some(dir.join(value)),
                "model" => model = Some(dir.join(value)),
                "provider" => provider = Some(value.to_owned()),
                "path" => paths.push(dir.join(value)),
                "layout" => planes = match value {
                    "NCHW" => true,
                    "NHWC" => false,
                    _ => return Err(format!("{SETTINGS}: {line}")),
                },
                _ => {
                    let option = key.strip_prefix("option.").ok_or_else(|| format!("{SETTINGS}: {line}"))?;
                    let value = value.strip_prefix('@').map_or_else(|| value.to_owned(), |rest| dir.join(rest.trim_start_matches(['/', '\\'])).display().to_string());
                    options.push((option.to_owned(), value));
                }
            }
        }
        let need = |v: Option<PathBuf>, key: &str| v.ok_or_else(|| format!("{SETTINGS}: {key} = ?")).and_then(|p| if p.is_file() { Ok(p) } else { Err(format!("{} がありません", p.display())) });
        let provider = provider.ok_or_else(|| format!("{SETTINGS}: provider = ?"))?;
        Ok(Self { name: name.unwrap_or_else(|| provider.clone()), library: need(library, "library")?, model: need(model, "model")?, provider, options, paths, planes })
    }

    fn read(dir: &Path) -> Result<Self, String> {
        let file = dir.join(SETTINGS);
        Self::parse(&std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?, dir)
    }
}

/// One at a time prepares the model, whose result is kept in the folder: a second app, or
/// the one before still at it after its app has gone. A folder that cannot be written to
/// has no such file, and nothing kept either.
fn my_turn(dir: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARING_VIOLATION: i32 = 32;
    let started = Instant::now();
    loop {
        match std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(dir.join("preparing.lock")) {
            Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) && started.elapsed() < PREPARE_LIMIT => std::thread::sleep(Duration::from_millis(500)),
            other => return other.ok(),
        }
    }
}

/// The process beside the app: "READY", then for each face its pixels in (BGR, 448 x 448)
/// and every tag's probability out. It ends with its input.
pub fn serve(args: &[String]) -> i32 {
    let mut out = std::io::stdout().lock();
    let done = (|| -> Result<(), String> {
        let dir = PathBuf::from(args.first().ok_or("no folder")?);
        let classes: usize = args.get(1).and_then(|n| n.parse().ok()).ok_or("no tag count")?;
        let s = Settings::read(&dir)?;
        let mut path: Vec<PathBuf> = s.paths.iter().cloned().chain(s.library.parent().map(Path::to_owned)).collect();
        path.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths));
        std::env::set_var("PATH", std::env::join_paths(path).map_err(|e| e.to_string())?);
        let turn = my_turn(&dir);
        let api = ort::Api::load(&s.library.to_string_lossy())?;
        let (env, memory) = (api.env()?, api.memory()?);
        let session = api.session_by(&env, &s.model, 4, &ort::Provider { name: s.provider.clone(), options: s.options.clone() })?;
        let n = SIZE as i64;
        let shape = if s.planes { [1, 3, n, n] } else { [1, n, n, 3] };
        let run = |bytes: &[u8]| -> Result<Vec<f32>, String> {
            let mut input: Vec<f32> = if s.planes {
                (0..3).flat_map(|c| bytes.iter().skip(c).step_by(3).map(|v| f32::from(*v))).collect()
            } else {
                bytes.iter().map(|v| f32::from(*v)).collect()
            };
            let mut all = vec![0f32; classes];
            api.run_typed(&session, &memory, &mut [(c"input", &shape, ort::Data::F32(&mut input))], &mut [(c"output", &[1, classes as i64], ort::Data::F32(&mut all))])?;
            Ok(all)
        };
        // The first run is the slowest; one that fails is known before it is needed.
        run(&vec![255; PIXELS])?;
        drop(turn);
        writeln!(out, "READY").and_then(|()| out.flush()).map_err(|e| e.to_string())?;
        let mut input = std::io::stdin().lock();
        let mut bytes = vec![0u8; PIXELS];
        while input.read_exact(&mut bytes).is_ok() {
            let reply: Vec<u8> = run(&bytes)?.iter().flat_map(|v| v.to_le_bytes()).collect();
            out.write_all(&reply).and_then(|()| out.flush()).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    match done {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(out, "ERROR {}", e.replace(['\r', '\n'], " "));
            1
        }
    }
}

enum Said {
    Ready,
    Face(Vec<f32>),
    Failed(String),
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    said: mpsc::Receiver<Said>,
    started: Instant,
    name: String,
    ready: bool,
    checked: usize,
    apart: f64,
}

impl Helper {
    fn start(dir: &Path, classes: usize) -> Result<Self, String> {
        let settings = Settings::read(dir)?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        #[cfg(test)] // The test program does not know `FLAG`.
        let exe = std::env::var_os("CCM_TEST_EXE").map_or(exe, PathBuf::from);
        Self::spawn(Command::new(exe).arg(FLAG).arg(dir).arg(classes.to_string()), classes, settings.name)
    }

    fn spawn(command: &mut Command, classes: usize, name: String) -> Result<Self, String> {
        use std::os::windows::process::CommandExt;
        let mut child = command.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        let stdin = child.stdin.take().ok_or("no input")?;
        let mut stdout = std::io::BufReader::new(child.stdout.take().ok_or("no output")?);
        let (tx, said) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = Vec::new();
            // A runtime may print lines of its own before.
            let first = loop {
                line.clear();
                match stdout.read_until(b'\n', &mut line) {
                    Ok(n) if n > 0 => {
                        let text = String::from_utf8_lossy(&line);
                        if text.trim_end() == "READY" {
                            break Said::Ready;
                        }
                        if let Some(why) = text.strip_prefix("ERROR ") {
                            break Said::Failed(why.trim_end().chars().take(300).collect());
                        }
                    }
                    _ => break Said::Failed("準備の途中で終了しました".to_owned()),
                }
            };
            let going = matches!(first, Said::Ready);
            if tx.send(first).is_err() || !going {
                return;
            }
            let mut bytes = vec![0u8; classes * 4];
            loop {
                let said = match stdout.read_exact(&mut bytes) {
                    Ok(()) => Said::Face(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()),
                    Err(_) => Said::Failed("途中で終了しました".to_owned()),
                };
                let last = matches!(said, Said::Failed(_));
                if tx.send(said).is_err() || last {
                    return;
                }
            }
        });
        Ok(Self { child, stdin, said, started: Instant::now(), name, ready: false, checked: 0, apart: 0. })
    }

    /// Every tag's probability for one face's pixels.
    fn read(&mut self, bytes: &[u8]) -> Result<Vec<f32>, String> {
        self.stdin.write_all(bytes).and_then(|()| self.stdin.flush()).map_err(|e| e.to_string())?;
        match self.said.recv_timeout(FACE_LIMIT) {
            Ok(Said::Face(all)) => Ok(all),
            Ok(Said::Failed(why)) => Err(why),
            _ => Err(format!("{}秒たっても終わりません", FACE_LIMIT.as_secs())),
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum State {
    /// Not looked at yet.
    New,
    On(Box<Helper>),
    /// No folder, or it failed: the CPU until the app is started again.
    Off,
}

/// One for the whole app: the motion worker opens its models anew now and then.
static STATE: Mutex<State> = Mutex::new(State::New);

/// The expression model: on the NPU where one is set up, else as `usual`.
pub struct Faces {
    usual: WdTagger,
    note: Option<String>,
    on: bool,
}

impl Faces {
    pub fn new(usual: WdTagger, data: &Path) -> Self {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut note = None;
        if matches!(*state, State::New) {
            *state = State::Off;
            if let Some(dir) = data.parent().map(|p| p.join("npu")).filter(|d| d.join(SETTINGS).is_file()) {
                match Helper::start(&dir, usual.classes()) {
                    Ok(helper) => {
                        note = Some(format!("NPUを準備しています（{}）。それまではCPUで解析します", helper.name));
                        *state = State::On(Box::new(helper));
                    }
                    Err(e) => note = Some(format!("NPUを使えません: {e}")),
                }
            }
        }
        let on = matches!(&*state, State::On(h) if h.ready);
        Self { usual, note, on }
    }

    /// What became of the NPU since the last call, for the log.
    pub fn take_note(&mut self) -> Option<String> {
        self.note.take()
    }

    /// The NPU's name while it reads the faces.
    pub fn npu(&self) -> Option<String> {
        match &*STATE.lock().unwrap_or_else(|e| e.into_inner()) {
            State::On(h) if self.on => Some(h.name.clone()),
            _ => None,
        }
    }
}

impl Placement for Faces {
    fn device(&self) -> Device {
        self.usual.device()
    }
    fn take_fallback(&mut self) -> Option<String> {
        self.usual.take_fallback()
    }
}

/// How far two readings of a face are from each other, on average.
fn apart(a: &Scores, b: &Scores, names: &[&str]) -> f64 {
    names.iter().map(|n| (a.get(n) - b.get(n)).abs()).sum::<f64>() / names.len().max(1) as f64
}

impl Tagger for Faces {
    fn scores(&mut self, crops: &[Rgb], names: &[&str]) -> Result<Vec<Scores>, String> {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let State::On(helper) = &mut *state else {
            self.on = false;
            drop(state);
            return self.usual.scores(crops, names);
        };
        let mut failed = None;
        if !helper.ready {
            match helper.said.try_recv() {
                Ok(Said::Ready) => {
                    helper.ready = true;
                    self.note = Some(format!("NPUで解析します（{}・準備{}秒）", helper.name, helper.started.elapsed().as_secs()));
                }
                Ok(Said::Failed(why)) => failed = Some(why),
                Err(mpsc::TryRecvError::Empty) if helper.started.elapsed() < PREPARE_LIMIT => {}
                _ => failed = Some("準備が終わりません".to_owned()),
            }
        }
        self.on = helper.ready && failed.is_none();
        let mut out = Vec::with_capacity(crops.len());
        while self.on && out.len() < crops.len() {
            let crop = &crops[out.len()];
            let mut input = Vec::with_capacity(PIXELS);
            expression::tagger_input(crop, SIZE, &mut input);
            let bytes: Vec<u8> = input.iter().map(|v| v.round().clamp(0., 255.) as u8).collect();
            let seen = match helper.read(&bytes) {
                Ok(all) => self.usual.pick(&all, names),
                Err(why) => {
                    failed = Some(why);
                    break;
                }
            };
            if helper.checked < CHECKS {
                let sure = self.usual.scores(std::slice::from_ref(crop), names)?;
                helper.checked += 1;
                helper.apart += apart(&seen, &sure[0], names);
                out.extend(sure);
                if helper.checked == CHECKS && helper.apart / CHECKS as f64 > APART {
                    failed = Some(format!("CPUの結果と違いすぎます（平均{:.3}）", helper.apart / CHECKS as f64));
                    break;
                }
            } else {
                out.push(seen);
            }
        }
        if let Some(why) = failed {
            self.on = false;
            self.note = Some(format!("NPUをやめてCPUで解析します（{}）: {why}", helper.name));
            *state = State::Off;
        }
        drop(state);
        if out.len() < crops.len() {
            let rest = self.usual.scores(&crops[out.len()..], names)?;
            out.extend(rest);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_name_every_part_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("ccm-npu-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("runtime")).unwrap();
        for f in ["runtime/onnxruntime.dll", "tagger.onnx"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let text = "\u{feff}# a note\r\nname = Test NPU\r\nlibrary = runtime/onnxruntime.dll\r\nprovider=VitisAI\r\nmodel = tagger.onnx\r\nlayout = NCHW\r\npath = runtime\r\noption.target = X1\r\noption.cache_dir = @/cache\r\n";
        let s = Settings::parse(text, &dir).unwrap();
        assert_eq!((s.name.as_str(), s.provider.as_str(), s.planes), ("Test NPU", "VitisAI", true));
        assert_eq!(s.options, [("target".to_owned(), "X1".to_owned()), ("cache_dir".to_owned(), dir.join("cache").display().to_string())]);
        assert_eq!((s.library, s.model, s.paths), (dir.join("runtime/onnxruntime.dll"), dir.join("tagger.onnx"), vec![dir.join("runtime")]));
        assert!(Settings::parse(&text.replace("tagger.onnx", "gone.onnx"), &dir).unwrap_err().contains("gone.onnx"));
        assert!(Settings::parse(&text.replace("provider=VitisAI", ""), &dir).unwrap_err().contains("provider"));
        assert!(Settings::parse("layout = other", &dir).is_err() && Settings::parse("nonsense", &dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_helper_that_ends_or_says_an_error_is_told_apart_from_a_ready_one() {
        let start = |script: &str| Helper::spawn(Command::new("cmd.exe").args(["/d", "/c", script]), 2, "t".into()).unwrap();
        let first = |h: &Helper| h.said.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(first(&start("echo hello& echo READY")), Said::Ready));
        assert!(matches!(first(&start("echo ERROR no NPU here")), Said::Failed(why) if why == "no NPU here"));
        assert!(matches!(first(&start("exit 3")), Said::Failed(_)));
        // Ready, then gone: the face is left to the CPU.
        let mut gone = start("echo READY");
        assert!(matches!(first(&gone), Said::Ready));
        assert!(gone.read(&[0; 16]).is_err());
    }

    /// With a real one: CCM_TEST_DATA is a data folder with `npu` beside it, CCM_TEST_EXE
    /// the built app, CCM_TEST_FACES a folder of pictures of faces.
    #[test]
    #[ignore]
    fn faces_go_from_the_cpu_to_the_npu() {
        let data = PathBuf::from(std::env::var_os("CCM_TEST_DATA").unwrap());
        let crops: Vec<Rgb> = std::fs::read_dir(std::env::var_os("CCM_TEST_FACES").unwrap()).unwrap().take(12).map(|f| {
            let p = image::open(f.unwrap().path()).unwrap().to_rgb8();
            Rgb { w: p.width() as usize, h: p.height() as usize, px: p.into_raw() }
        }).collect();
        let names = expression::tag_names();
        let mut cpu = crate::lite::tagger(&data).unwrap().unwrap();
        let sure = cpu.scores(&crops, &names).unwrap();
        let mut faces = Faces::new(cpu, &data);
        println!("{:?}", faces.take_note());
        let t = Instant::now();
        while faces.npu().is_none() {
            assert!(t.elapsed() < PREPARE_LIMIT);
            let seen = faces.scores(&crops[..1], &names).unwrap();
            // (Its dynamic INT8 reads a face a little otherwise in a batch.)
            assert!(apart(&seen[0], &sure[0], &names) < 0.01, "the CPU's until then");
            if let Some(note) = faces.take_note() {
                println!("{note}");
                assert!(!note.contains("CPU"), "given up");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        for _ in 0..2 {
            let t = Instant::now();
            let seen = faces.scores(&crops, &names).unwrap();
            let far = seen.iter().zip(&sure).map(|(a, b)| apart(a, b, &names)).sum::<f64>() / crops.len() as f64;
            println!("{} faces in {:?}, {far:.4} apart, on {:?}, {:?}", crops.len(), t.elapsed(), faces.npu(), faces.take_note());
            assert!(far < APART && faces.npu().is_some());
        }
        // Another session of the motion worker goes on with the same process.
        assert!(Faces::new(crate::lite::tagger(&data).unwrap().unwrap(), &data).npu().is_some());
    }

    #[test]
    fn one_at_a_time_prepares_the_model() {
        let dir = std::env::temp_dir().join(format!("ccm-npu-turn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = my_turn(&dir);
        assert!(first.is_some());
        let (at, t) = (dir.clone(), Instant::now());
        let second = std::thread::spawn(move || my_turn(&at).map(|_| t.elapsed()));
        std::thread::sleep(Duration::from_millis(700));
        drop(first);
        assert!(second.join().unwrap().unwrap() >= Duration::from_millis(700));
        assert!(my_turn(&dir.join("not there")).is_none(), "no folder, no waiting");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_npu_that_sees_something_else_is_far_apart() {
        let face = |smile: f32, blush: f32| Scores([("smile".to_owned(), smile), ("blush".to_owned(), blush)].into());
        let names = ["smile", "blush"];
        assert!(apart(&face(0.9, 0.1), &face(0.88, 0.11), &names) < APART);
        assert!(apart(&face(1., 1.), &face(0.2, 0.1), &names) > APART);
    }
}
