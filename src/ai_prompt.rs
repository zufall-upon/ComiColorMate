//! The user's own words for the AI. For this PC they are encoded offline by an optional
//! tool (`{id}.f16`; no raw text is consumed by the renderer). ComfyUI encodes them
//! itself: it gets them as they are (`{id}.words.json`, which can name an encoding for
//! this PC too, so that one id stands for both wherever a text is chosen).
use std::{hash::{Hash, Hasher}, io::{Read, Write}, path::{Path, PathBuf},
    process::{Command, Stdio}, sync::mpsc, time::{SystemTime, UNIX_EPOCH}};
use std::os::windows::process::CommandExt;
use crate::comfy::Words;

const TEXT_LIMIT: usize = 16 * 1024;
const CONTEXT_LEN: u64 = 5_242_880;

#[derive(Clone)]
pub struct Context {
    pub id: u64,
    pub path: PathBuf,
}

fn lab(data: &Path) -> PathBuf { data.join("prompt-lab") }

fn encoded(data: &Path, id: u64) -> Option<Context> {
    let path = lab(data).join(format!("{id:016x}.f16"));
    path.metadata().is_ok_and(|m| m.is_file() && m.len() == CONTEXT_LEN)
        .then_some(Context { id, path })
}

fn words_path(data: &Path, id: u64) -> PathBuf { lab(data).join(format!("{id:016x}.words.json")) }

/// What the id stands for: the words for ComfyUI, and the encoding for this PC.
pub fn both(data: &Path, id: u64) -> (Words, Option<u64>) {
    if encoded(data, id).is_some() { return (Words::default(), Some(id)); }
    std::fs::read_to_string(words_path(data, id)).ok().and_then(|text| Words::decode(&text)).unwrap_or_default()
}

/// The text chosen as `id`, for where the parts are made; None: the standard words, or a
/// workflow that takes none. Its own id names what is made with it, so it is the same
/// whatever the other place has.
pub fn context(data: &Path, id: u64, make: crate::settings::AiMake) -> Option<Context> {
    let (mut words, pc) = both(data, id);
    if !make.comfy() { return encoded(data, pc?); }
    if !crate::ai_loop::takes_words(data, make) { return None; }
    // The standard words said once more are no other text, unless a workflow of the
    // user's would use its own instead.
    if crate::ai_loop::own_state(data, make.hq()).is_none() {
        for (set, standard) in [&mut words.face, &mut words.no_face].into_iter().zip(Words::STANDARD) {
            if set.trim() == standard.trim() { set.clear(); }
        }
    }
    (!words.is_empty()).then(|| Context { id: digest(words.encode(None).as_bytes()), path: words_path(data, id) })
}

/// One id for both texts; None when there is neither.
pub fn choose(data: &Path, words: &Words, pc: Option<u64>) -> Result<Option<u64>, ()> {
    if words.is_empty() { return Ok(pc); }
    let text = words.encode(pc);
    let id = digest(text.as_bytes());
    let path = words_path(data, id);
    std::fs::create_dir_all(lab(data)).map_err(|_| ())?;
    if std::fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
        std::fs::write(&path, text).map_err(|_| ())?;
    }
    Ok(Some(id))
}

/// `id` with `change` made to it.
fn changed(data: &Path, id: Option<u64>, change: &impl Fn(&mut Words, &mut Option<u64>)) -> Result<Option<u64>, ()> {
    let (mut words, mut pc) = id.map(|id| both(data, id)).unwrap_or_default();
    change(&mut words, &mut pc);
    choose(data, &words, pc)
}

/// The text of every page and the one being edited (a page's own may differ) after a
/// change of one place's: each keeps what it has for the other.
pub fn change(data: &Path, active: Option<u64>, draft: Option<u64>, change: impl Fn(&mut Words, &mut Option<u64>)) -> Result<[Option<u64>; 2], ()> {
    Ok([changed(data, active, &change)?, changed(data, draft, &change)?])
}

/// A name that stays the same in every version (FNV-1a).
pub fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}


const WAN_MODEL_URL: &str = "https://huggingface.co/Wan-AI/Wan2.2-TI2V-5B-Diffusers";

pub const ERR_SETUP_HELPER: &str = "自由文の変換ツールが見つかりません。準備ガイドを参照してください。";
pub const ERR_SETUP_PYTHON: &str = "自由文の変換に使うPython環境がありません。準備ガイドを参照してください。";
pub const ERR_SETUP_ENCODER: &str = "Wanのテキストエンコーダーがありません。準備ガイドを参照してください。";
pub const ERR_SETUP_PROJECTION: &str = "AniSoraの投影ファイルがありません。準備ガイドを参照してください。";

/// Open only the shipped guide (or the official model page if it is missing).
/// No shell command line or user-supplied URL is involved.
pub fn open_setup() -> Result<(), ()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(hwnd: isize, operation: *const u16, file: *const u16,
            parameters: *const u16, directory: *const u16, show: i32) -> isize;
    }
    fn open(target: &OsStr) -> Result<(), ()> {
        let action = [b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];
        let target: Vec<u16> = target.encode_wide().chain(Some(0)).collect();
        let result = unsafe { ShellExecuteW(0, action.as_ptr(), target.as_ptr(), null(), null(), 1) };
        if result > 32 { Ok(()) } else { Err(()) }
    }
    let guide = std::env::current_exe().ok().and_then(|p| {
        p.parent().map(|p| p.join("docs").join("prompt-setup.html"))
    });
    if let Some(path) = guide.filter(|p| p.is_file()) {
        return open(path.as_os_str());
    }
    open(OsStr::new(WAN_MODEL_URL))
}
fn edit_path(dir: &Path) -> PathBuf { dir.join("default-prompt.txt") }

pub fn stage_import(data: &Path, text: &str) -> Result<PathBuf, ()> {
    let dir = lab(data);
    std::fs::create_dir_all(&dir).map_err(|_| ())?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| ())?.as_nanos();
    let path = dir.join(format!("shared-{}-{stamp}.txt", std::process::id()));
    std::fs::OpenOptions::new().write(true).create_new(true).open(&path)
        .and_then(|mut f| f.write_all(text.as_bytes())).map_err(|_| ())?;
    Ok(path)
}

pub fn editor_text(data: &Path, imported: Option<&Path>) -> Result<String, ()> {
    let fallback = edit_path(&lab(data));
    let mut bytes = Vec::new();
    std::fs::File::open(imported.unwrap_or(&fallback)).map_err(|_| ())?
        .take((TEXT_LIMIT + 1) as u64).read_to_end(&mut bytes).map_err(|_| ())?;
    if bytes.len() > TEXT_LIMIT { return Err(()); }
    let text = std::str::from_utf8(&bytes).map_err(|_| ())?.trim_start_matches('\u{feff}');
    if text.trim().is_empty() || text.chars().count() > 4096 || text.contains('\0') { return Err(()); }
    Ok(text.to_owned())
}

pub fn edit(data: &Path, imported: Option<&Path>) -> Result<(), ()> {
    if let Some(path) = imported {
        return Command::new("notepad.exe").arg(path).spawn().map(|_| ()).map_err(|_| ());
    }
    let dir = lab(data);
    std::fs::create_dir_all(&dir).map_err(|_| ())?;
    let path = edit_path(&dir);
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut f) => {
            f.write_all(&[0xef, 0xbb, 0xbf]).map_err(|_| ())?;
            f.write_all(include_bytes!("../ai-loop/prompts/anisora-general-motion.txt")).map_err(|_| ())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(()),
    }
    Command::new("notepad.exe").arg(path).spawn().map(|_| ()).map_err(|_| ())
}

/// Error codes are translated by the caller; no user text or paths in logs.
pub fn start(data: &Path, imported: Option<&Path>) -> Result<mpsc::Receiver<Result<u64, ()>>, &'static str> {
    let dir = lab(data);
    let python = dir.join(".venv").join("Scripts").join("python.exe");
    let encoder = dir.join("encoder");
    let projection = dir.join("projection.safetensors");
    let script = std::env::current_exe().ok().and_then(|p| p.parent()
        .map(|p| p.join("tools").join("anisora-prompt-encode.py")));
    let script = script.filter(|p| p.is_file()).ok_or(ERR_SETUP_HELPER)?;
    if !python.is_file() { return Err(ERR_SETUP_PYTHON); }
    let tokenizer = encoder.join("tokenizer");
    let text_encoder = encoder.join("text_encoder");
    let encoder_files = [
        "config.json", "model.safetensors.index.json", "model-00001-of-00003.safetensors",
        "model-00002-of-00003.safetensors", "model-00003-of-00003.safetensors",
    ];
    if !tokenizer.join("tokenizer_config.json").is_file()
        || !tokenizer.join("tokenizer.json").is_file()
        || !encoder_files.iter().all(|name| text_encoder.join(name).is_file()) {
        return Err(ERR_SETUP_ENCODER);
    }
    if !projection.is_file() { return Err(ERR_SETUP_PROJECTION); }
    let bad = "プロンプトをUTF-8で保存してください（空欄不可）。";
    let text = editor_text(data, imported).map_err(|_| bad)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| bad)?.as_nanos();
    let input = dir.join(format!("prompt-{}-{stamp}.txt", std::process::id()));
    let work = dir.join(format!("prompt-{}-{stamp}.f16", std::process::id()));
    std::fs::OpenOptions::new().write(true).create_new(true).open(&input)
        .and_then(|mut f| f.write_all(text.as_bytes())).map_err(|_| bad)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let status = Command::new(python).arg("-I").arg(&script)
                .arg("--prompt-file").arg(&input)
                .arg("--encoder-dir").arg(encoder)
                .arg("--projection").arg(projection)
                .arg("--output").arg(&work)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .creation_flags(0x0800_0000).status().map_err(|_| ())?;
            if !status.success() || work.metadata().map_err(|_| ())?.len() != CONTEXT_LEN { return Err(()); }
            let mut h = std::hash::DefaultHasher::new();
            std::fs::read(&work).map_err(|_| ())?.hash(&mut h);
            let id = h.finish();
            let dest = dir.join(format!("{id:016x}.f16"));
            if !dest.exists() { std::fs::rename(&work, &dest).map_err(|_| ())?; }
            Ok(id)
        })();
        let _ = std::fs::remove_file(input);
        let _ = std::fs::remove_file(work);
        let _ = tx.send(result);
    });
    Ok(rx)
}

/// A page with a text of its own is open: what every page has for the other place stays.
#[test]
fn changing_one_places_text_leaves_the_others() {
    let data = std::env::temp_dir().join(format!("ccm-change-{}", std::process::id()));
    std::fs::create_dir_all(lab(&data)).unwrap();
    let words = |face: &str| Words { face: face.into(), no_face: String::new() };
    let encoding = |id: u64| {
        std::fs::File::create(lab(&data).join(format!("{id:016x}.f16"))).unwrap().set_len(CONTEXT_LEN).unwrap();
        Some(id)
    };
    let (x, y) = (encoding(0x12), encoding(0x34));
    let what = |ids: [Option<u64>; 2]| ids.map(|id| id.map(|id| both(&data, id)).unwrap_or_default());
    // ComfyUI's words, while the page has nothing or another text for this PC.
    let set = |w: &mut Words, _: &mut Option<u64>| w.face = "smile".into();
    assert_eq!(what(change(&data, x, None, set).unwrap()), [(words("smile"), x), (words("smile"), None)]);
    assert_eq!(what(change(&data, x, y, set).unwrap()), [(words("smile"), x), (words("smile"), y)]);
    // This PC's back to the standard, while every page has words for ComfyUI.
    let all = choose(&data, &words("wave"), x).unwrap();
    let clear = |_: &mut Words, pc: &mut Option<u64>| *pc = None;
    assert_eq!(what(change(&data, all, y, clear).unwrap()), [(words("wave"), None), (Words::default(), None)]);
    let _ = std::fs::remove_dir_all(data);
}

#[cfg(test)]
use crate::settings::AiMake;

#[test]
fn one_id_stands_for_the_words_and_the_encoding() {
    let data = std::env::temp_dir().join(format!("ccm-words-{}", std::process::id()));
    std::fs::create_dir_all(lab(&data)).unwrap();
    let words = |face: &str| Words { face: face.into(), no_face: String::new() };
    let pc = 0x12u64;
    std::fs::File::create(lab(&data).join(format!("{pc:016x}.f16"))).unwrap().set_len(CONTEXT_LEN).unwrap();
    assert_eq!(choose(&data, &Words::default(), None), Ok(None));
    assert_eq!(choose(&data, &Words::default(), Some(pc)), Ok(Some(pc)));
    let id = choose(&data, &words("笑う \"smile\""), Some(pc)).unwrap().unwrap();
    assert_eq!(both(&data, id), (words("笑う \"smile\""), Some(pc)));
    // This PC's parts keep the name they had with the encoding alone.
    assert_eq!(context(&data, id, AiMake::LocalBody).unwrap().id, pc);
    // ComfyUI's do not change their name with it.
    let alone = choose(&data, &words("笑う \"smile\""), None).unwrap().unwrap();
    assert_ne!(alone, id);
    assert_eq!(context(&data, id, AiMake::ComfyBody).unwrap().id, context(&data, alone, AiMake::ComfyBody).unwrap().id);
    assert!(context(&data, alone, AiMake::LocalBody).is_none());
    assert!(context(&data, pc, AiMake::ComfyBody).is_none());
    let _ = std::fs::remove_dir_all(data);
}
