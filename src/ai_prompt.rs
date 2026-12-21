//! Private, optional offline text encoding. No raw text is consumed by the renderer.
use std::{hash::{Hash, Hasher}, io::{Read, Write}, path::{Path, PathBuf},
    process::{Command, Stdio}, sync::mpsc, time::{SystemTime, UNIX_EPOCH}};
use std::os::windows::process::CommandExt;

const TEXT_LIMIT: usize = 16 * 1024;
const CONTEXT_LEN: u64 = 5_242_880;

#[derive(Clone)]
pub struct Context {
    pub id: u64,
    pub path: PathBuf,
}

fn lab(data: &Path) -> PathBuf { data.join("prompt-lab") }

pub fn context(data: &Path, id: u64) -> Option<Context> {
    let path = lab(data).join(format!("{id:016x}.f16"));
    path.metadata().is_ok_and(|m| m.is_file() && m.len() == CONTEXT_LEN)
        .then_some(Context { id, path })
}

fn edit_path(dir: &Path) -> PathBuf { dir.join("default-prompt.txt") }

pub fn edit(data: &Path) -> Result<(), ()> {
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
pub fn start(data: &Path) -> Result<mpsc::Receiver<Result<u64, ()>>, &'static str> {
    let dir = lab(data);
    let python = dir.join(".venv").join("Scripts").join("python.exe");
    let encoder = dir.join("encoder");
    let projection = dir.join("projection.safetensors");
    let script = std::env::current_exe().ok().and_then(|p| p.parent()
        .map(|p| p.join("tools").join("anisora-prompt-encode.py")));
    let script = script.filter(|p| p.is_file()).ok_or("自由文の準備が必要です。調整ガイドを参照してください。")?;
    if !python.is_file() || !encoder.is_dir() || !projection.is_file() {
        return Err("自由文の準備が必要です。調整ガイドを参照してください。");
    }
    let bad = "プロンプトをUTF-8で保存してください（空欄不可）。";
    let mut content = Vec::new();
    std::fs::File::open(edit_path(&dir)).map_err(|_| bad)?.take((TEXT_LIMIT + 1) as u64)
        .read_to_end(&mut content).map_err(|_| bad)?;
    let text = std::str::from_utf8(&content).map_err(|_| bad)?.trim_start_matches('\u{feff}').trim();
    if content.len() > TEXT_LIMIT || text.is_empty() || text.chars().count() > 4096 {
        return Err(bad);
    }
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
