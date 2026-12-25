//! The app's side of updating itself: asks GitHub for a newer release,
//! downloads and unpacks it under ComiColorMate-data\update\, and hands over to
//! ComiColorMate-Updater.exe (src/updater.rs, src/update_swap.rs). Nothing here
//! shows UI; `Failure`'s text is for the log.
//!
//! What the app does:
//! - `check` (once at start and every 24 hours; `held_back` and the skipped
//!   version are not announced)
//! - `prepare` on a thread of its own, its progress read with
//!   `install_progress::Tracker`; `ready` then offers "restart to update"
//! - `start_apply` / `start_restore` / `start_recover`, and quits on Ok
//! - `write_ok` once it has started (the updater waits 60 s for it)
use crate::fast_pack::{hex, Sha256};
use crate::update_swap::{self as swap, safe_name, update_dir, version};
pub use crate::update_swap::{needs_recovery, previous_version, reverted_version as held_back};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

pub const RELEASES_PAGE: &str = "https://github.com/zufall-upon/ComiColorMate/releases/latest";
const MAX_SIZE: u64 = 8 << 30;
const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW

/// Where releases come from. Only the tests can make anything but GitHub.
pub struct Source {
    api: String,
    downloads: String,
    protocol: &'static str,
}

impl Source {
    pub fn github() -> Self {
        Self {
            api: "https://api.github.com/repos/zufall-upon/ComiColorMate/releases/latest".into(),
            downloads: "https://github.com/zufall-upon/ComiColorMate/releases/download/".into(),
            protocol: "=https",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// "1.2.3"
    pub version: String,
    /// Bytes of the ZIP.
    pub size: u64,
    url: String,
    sha256: String,
}

#[cfg(test)]
impl Release {
    pub fn sample(version: &str, size: u64) -> Self {
        Self { version: version.into(), size, url: String::new(), sha256: String::new() }
    }
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Offline, 404, rate limit, or a download cut short (it resumes next time).
    Fetch(String),
    /// The release is not one this app installs.
    Release(String),
    Space { need: u64, free: u64 },
    /// The download is not the released file; it was deleted.
    Digest,
    Archive(String),
    Cancelled,
    /// Another download or updater is at work.
    Busy,
    Io(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Fetch(e) => write!(f, "取得できません: {e}"),
            Self::Release(e) => write!(f, "リリースの内容が想定と違います: {e}"),
            Self::Space { need, free } => write!(f, "空き容量が足りません（必要 {need} / 空き {free} バイト）"),
            Self::Digest => write!(f, "SHA-256が一致しないので削除しました"),
            Self::Archive(e) => write!(f, "ZIPを展開できません: {e}"),
            Self::Cancelled => write!(f, "中止しました"),
            Self::Busy => write!(f, "別の更新処理が動いています"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> Failure + '_ {
    move |e| Failure::Io(format!("{}: {e}", path.display()))
}

/// curl.exe in the Windows folder itself, without the user's .curlrc; it sends
/// no more than its request and the app's name.
fn curl(source: &Source) -> Result<Command, Failure> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, len: u32) -> u32;
    }
    let mut buffer = [0u16; 512];
    // SAFETY: the length is the buffer's.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    let directory = buffer
        .get(..n)
        .filter(|b| !b.is_empty())
        .and_then(|b| String::from_utf16(b).ok())
        .ok_or_else(|| Failure::Fetch("Windows folder".into()))?;
    let mut command = Command::new(Path::new(&directory).join("curl.exe"));
    command
        .args(["-q", "--silent", "--show-error", "--fail", "--location", "--max-redirs", "5"])
        .args(["--proto", source.protocol, "--proto-redir", source.protocol])
        .args(["--connect-timeout", "20", "--user-agent", "ComiColorMate"])
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW);
    Ok(command)
}

/// The latest release, when it is newer than `current`.
pub fn check(source: &Source, current: &str) -> Result<Option<Release>, Failure> {
    let out = curl(source)?
        .args(["--max-time", "60", "--max-filesize", "4000000", "--header", "Accept: application/vnd.github+json"])
        .arg(&source.api)
        .output()
        .map_err(|e| Failure::Fetch(e.to_string()))?;
    if !out.status.success() {
        return Err(Failure::Fetch(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
    }
    parse_release(&String::from_utf8_lossy(&out.stdout), current, &source.downloads)
}

fn parse_release(text: &str, current: &str, downloads: &str) -> Result<Option<Release>, Failure> {
    let bad = |what: &str| Failure::Release(what.to_owned());
    let release = Json::parse(text).ok_or_else(|| bad("JSON"))?;
    let tag = release.get("tag_name").and_then(Json::text).ok_or_else(|| bad("tag_name"))?;
    let name = tag.strip_prefix('v').unwrap_or(tag);
    let newer = version(name).ok_or_else(|| bad("tag_name"))?;
    if Some(newer) <= version(current) {
        return Ok(None);
    }
    let asset = format!("ComiColorMate-v{name}-windows-x64.zip");
    let Some(Json::List(assets)) = release.get("assets") else { return Err(bad("assets")) };
    let found = assets
        .iter()
        .find(|a| a.get("name").and_then(Json::text) == Some(&asset))
        .ok_or_else(|| bad(&asset))?;
    let size = match found.get("size") {
        Some(Json::Number(n)) => n.parse::<u64>().ok().filter(|n| (1..=MAX_SIZE).contains(n)),
        _ => None,
    };
    let sha256 = found
        .get("digest")
        .and_then(Json::text)
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| bad("digest"))?;
    let url = format!("{downloads}{tag}/{asset}");
    if found.get("browser_download_url").and_then(Json::text) != Some(&url) {
        return Err(bad("browser_download_url"));
    }
    Ok(Some(Release {
        version: name.to_owned(),
        size: size.ok_or_else(|| bad("size"))?,
        url,
        sha256: sha256.to_ascii_lowercase(),
    }))
}

/// Just enough JSON to read a release.
enum Json {
    Text(String),
    Number(String),
    List(Vec<Json>),
    Map(HashMap<String, Json>),
    Other,
}

impl Json {
    fn parse(text: &str) -> Option<Json> {
        let mut rest = text;
        let value = Self::value(&mut rest, 0)?;
        rest.trim().is_empty().then_some(value)
    }
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Map(map) => map.get(key),
            _ => None,
        }
    }
    fn text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t),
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
            let mut map = HashMap::new();
            while !Self::eat(rest, '}') {
                if !Self::eat(rest, '"') {
                    return None;
                }
                let key = Self::string(rest)?;
                if !Self::eat(rest, ':') {
                    return None;
                }
                map.insert(key, Self::value(rest, depth + 1)?);
                Self::eat(rest, ',');
            }
            return Some(Json::Map(map));
        }
        *rest = rest.trim_start();
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c))).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        *rest = after;
        match word {
            "" => None,
            "true" | "false" | "null" => Some(Json::Other),
            _ => word.parse::<f64>().ok().map(|_| Json::Number(word.to_owned())),
        }
    }
    /// The rest of a string whose opening quote was taken.
    fn string(rest: &mut &str) -> Option<String> {
        let mut out = String::new();
        let mut chars = rest.chars();
        let hex4 = |chars: &mut std::str::Chars| {
            (0..4).try_fold(0u32, |n, _| Some(n * 16 + chars.next()?.to_digit(16)?))
        };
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

/// The lines `install_progress::Tracker` reads.
fn report(progress: &Path, lines: &str) {
    let _ = fs::write(progress, lines);
}

/// Bytes `dir`'s drive must still have.
fn room(dir: &Path, need: u64) -> Result<(), Failure> {
    match crate::ai_cache::free_bytes(dir) {
        Some(free) if free < need => Err(Failure::Space { need, free }),
        _ => Ok(()),
    }
}

fn hash(path: &Path, progress: &Path, cancel: &AtomicBool) -> Result<String, Failure> {
    let mut file = File::open(path).map_err(io_error(path))?;
    let total = file.metadata().map_err(io_error(path))?.len();
    let mut sha = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        let n = file.read(&mut buffer).map_err(io_error(path))?;
        if n == 0 {
            return Ok(hex(&sha.finish()));
        }
        sha.update(&buffer[..n]);
        done += n as u64;
        if done % (16 << 20) < n as u64 {
            report(progress, &format!("stage=verify\ndone={done}\ntotal={total}"));
        }
    }
}

fn length(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

/// Fetches the release's ZIP, resuming a partial one of the same file, and
/// checks its SHA-256.
fn download(source: &Source, data: &Path, release: &Release, progress: &Path, cancel: &AtomicBool) -> Result<PathBuf, Failure> {
    let up = update_dir(data);
    let asset = format!("ComiColorMate-v{}-windows-x64.zip", release.version);
    let zip = up.join(&asset);
    // Named after the digest, so another file is never continued.
    let part = up.join(format!("{asset}.{}.part", &release.sha256[..16]));
    for entry in fs::read_dir(&up).map_err(io_error(&up))?.flatten() {
        let path = entry.path();
        let ours = entry.file_name().to_string_lossy().starts_with("ComiColorMate-v");
        if ours && path != zip && path != part {
            let _ = fs::remove_file(path);
        }
    }
    if zip.is_file() {
        if length(&zip) == release.size && hash(&zip, progress, cancel)? == release.sha256 {
            return Ok(zip);
        }
        fs::remove_file(&zip).map_err(io_error(&zip))?;
    }
    if length(&part) > release.size {
        fs::remove_file(&part).map_err(io_error(&part))?;
    }
    // The rest of the download, then about as much again unpacked.
    room(&up, release.size - length(&part) + release.size + release.size / 4 + (64 << 20))?;
    report(progress, &format!("stage=download\nfile={}\nbase=0\ntotal={}", part.display(), release.size));
    let mut again = true;
    while length(&part) < release.size {
        let resumed = length(&part) > 0;
        let log = up.join("download.log");
        let mut child = curl(source)?
            .args(["--retry", "2", "--speed-limit", "1000", "--speed-time", "60", "--continue-at", "-", "--output"])
            .arg(&part)
            .arg(&release.url)
            .stdout(Stdio::null())
            .stderr(File::create(&log).map_err(io_error(&log))?)
            .spawn()
            .map_err(|e| Failure::Fetch(e.to_string()))?;
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failure::Cancelled);
            }
            if let Some(status) = child.try_wait().map_err(|e| Failure::Fetch(e.to_string()))? {
                break status;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        if status.success() {
            break;
        }
        // The server would not continue this file: once from the start.
        if resumed && again && matches!(status.code(), Some(22 | 33 | 36)) {
            again = false;
            fs::remove_file(&part).map_err(io_error(&part))?;
            continue;
        }
        return Err(Failure::Fetch(fs::read_to_string(&log).unwrap_or_default().trim().to_owned()));
    }
    if length(&part) < release.size {
        return Err(Failure::Fetch("the download is incomplete".into()));
    }
    if length(&part) != release.size || hash(&part, progress, cancel)? != release.sha256 {
        fs::remove_file(&part).map_err(io_error(&part))?;
        return Err(Failure::Digest);
    }
    fs::rename(&part, &zip).map_err(io_error(&zip))?;
    Ok(zip)
}

/// Unpacks into update\v{version}. That folder exists only once every file is in.
fn unpack(data: &Path, release: &Release, zip: &Path, progress: &Path, cancel: &AtomicBool) -> Result<(), Failure> {
    let up = update_dir(data);
    let destination = up.join(format!("v{}", release.version));
    let partial = up.join(format!("v{}.part", release.version));
    // Every earlier unpacked version goes.
    for entry in fs::read_dir(&up).map_err(io_error(&up))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.strip_prefix('v').is_some_and(|v| version(v.trim_end_matches(".part")).is_some()) {
            fs::remove_dir_all(entry.path()).map_err(io_error(&entry.path()))?;
        }
    }
    let broken = |e: &dyn std::fmt::Display| Failure::Archive(e.to_string());
    let file = File::open(zip).map_err(io_error(zip))?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file)).map_err(|e| broken(&e))?;
    // All the names are checked before anything is written.
    let (mut spelled, mut files, mut folders) = (HashMap::new(), HashSet::new(), HashSet::new());
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|e| broken(&e))?;
        let raw = entry.name();
        let name = raw.strip_suffix('/').unwrap_or(raw);
        let link = entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000);
        if !safe_name(name) || link {
            return Err(broken(&format!("refused entry: {raw:?}")));
        }
        // One spelling per file and folder, and each name either of the two.
        let ends = name.match_indices('/').map(|(at, _)| at).chain([name.len()]);
        for end in ends {
            let path = &name[..end];
            let folder = end < name.len() || raw.ends_with('/');
            let lower = path.to_lowercase();
            if spelled.entry(lower.clone()).or_insert_with(|| path.to_owned()).as_str() != path {
                return Err(broken(&format!("names differing in case: {raw:?}")));
            }
            let clash = if folder {
                folders.insert(lower.clone());
                files.contains(&lower)
            } else {
                !files.insert(lower.clone()) || folders.contains(&lower)
            };
            if clash {
                return Err(broken(&format!("a name twice: {raw:?}")));
            }
        }
        total = total.saturating_add(entry.size());
    }
    for needed in [swap::APP_EXE, swap::UPDATER_EXE] {
        let lower = needed.to_lowercase();
        if !files.contains(&lower) || spelled.get(&lower).is_none_or(|s| s != needed) {
            return Err(broken(&format!("{needed} is missing")));
        }
    }
    if total > MAX_SIZE {
        return Err(broken(&"too large"));
    }
    room(&up, total + (64 << 20))?;
    fs::create_dir_all(&partial).map_err(io_error(&partial))?;
    let mut done = 0u64;
    let mut buffer = vec![0u8; 1 << 20];
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| broken(&e))?;
        let target = partial.join(entry.name());
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(io_error(&target))?;
            continue;
        }
        fs::create_dir_all(target.parent().unwrap_or(&partial)).map_err(io_error(&target))?;
        let mut out = OpenOptions::new().write(true).create_new(true).open(&target).map_err(io_error(&target))?;
        let mut left = entry.size();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            // Reading to the end also checks the entry's CRC.
            let n = entry.read(&mut buffer).map_err(|e| broken(&e))?;
            if n == 0 {
                break;
            }
            left = left.checked_sub(n as u64).ok_or_else(|| broken(&"an entry is larger than it says"))?;
            out.write_all(&buffer[..n]).map_err(io_error(&target))?;
            done += n as u64;
            if done % (16 << 20) < n as u64 {
                report(progress, &format!("stage=extract\ndone={done}\ntotal={total}"));
            }
        }
        if left != 0 {
            return Err(broken(&"an entry is cut short"));
        }
        out.sync_all().map_err(io_error(&target))?;
    }
    fs::rename(&partial, &destination).map_err(io_error(&destination))
}

/// Downloads, checks and unpacks the release. Blocks; `cancel` stops it.
/// `progress` is the file `install_progress::Tracker` reads.
pub fn prepare(source: &Source, data: &Path, release: &Release, progress: &Path, cancel: &AtomicBool) -> Result<(), Failure> {
    let up = update_dir(data);
    fs::create_dir_all(&up).map_err(io_error(&up))?;
    let _one = swap::lock(&up.join("download.lock")).ok_or(Failure::Busy)?;
    report(progress, "stage=check");
    let zip = download(source, data, release, progress, cancel)?;
    unpack(data, release, &zip, progress, cancel)?;
    report(progress, "stage=finish");
    Ok(())
}

/// Whether `version` is unpacked and can be installed.
pub fn ready(data: &Path, version: &str) -> bool {
    swap::version(version).is_some() && update_dir(data).join(format!("v{version}")).join(swap::UPDATER_EXE).is_file()
}

/// The updater's arguments. Started for NeeView only (--only=), the app is not
/// started again: NeeView's script does that.
fn updater_args(job: &[String], current: &str, lang: &str, own: &[String]) -> Vec<String> {
    let mut args = job.to_vec();
    args.push(format!("--from={current}"));
    args.push(format!("--lang={lang}"));
    if own.iter().any(|a| a.starts_with("--only=")) {
        args.push("--no-restart".into());
    }
    args.push("--".into());
    args.extend(own.iter().filter(|a| !a.starts_with("--caller-pid=")).cloned());
    args
}

/// The updater's copy in update\, out of the files it will replace.
fn copy_updater(data: &Path, staged: Option<&str>) -> Result<PathBuf, Failure> {
    let up = update_dir(data);
    // This version's updater, which knows the arguments below; else the new one.
    let mut from = data.parent().unwrap_or(data).join(swap::UPDATER_EXE);
    if let (false, Some(staged)) = (from.is_file(), staged) {
        from = up.join(format!("v{staged}")).join(swap::UPDATER_EXE);
    }
    let copy = up.join(swap::UPDATER_EXE);
    // A swap cut off at this very file: the copy that was doing it can undo it.
    if !from.is_file() && copy.is_file() {
        return Ok(copy);
    }
    // Not written into: the old copy may be shared as a hard link.
    let _ = fs::remove_file(&copy);
    fs::copy(&from, &copy).map_err(io_error(&from))?;
    Ok(copy)
}

/// Starts the updater's copy. The caller must quit on Ok: the updater waits
/// 60 s for that.
fn start(data: &Path, job: &[String], staged: Option<&str>, lang: &str) -> Result<(), Failure> {
    let up = update_dir(data);
    fs::create_dir_all(&up).map_err(io_error(&up))?;
    if swap::lock(&up.join("updater.lock")).is_none() {
        return Err(Failure::Busy);
    }
    let copy = copy_updater(data, staged)?;
    let own: Vec<String> = std::env::args().skip(1).collect();
    Command::new(&copy)
        .args(updater_args(job, env!("CARGO_PKG_VERSION"), lang, &own))
        .current_dir(&up)
        .spawn()
        .map(drop)
        .map_err(io_error(&copy))
}

/// `lang` is "ja", "en" or "zh", for the updater's messages.
pub fn start_apply(data: &Path, version: &str, lang: &str) -> Result<(), Failure> {
    if !ready(data, version) {
        return Err(Failure::Archive(format!("{version} is not unpacked")));
    }
    start(data, &[format!("--apply={version}")], Some(version), lang)
}

/// Back to `previous_version`.
pub fn start_restore(data: &Path, lang: &str) -> Result<(), Failure> {
    start(data, &["--restore".into()], None, lang)
}

/// When `needs_recovery`.
pub fn start_recover(data: &Path, lang: &str) -> Result<(), Failure> {
    start(data, &["--recover".into()], None, lang)
}

/// Tells a waiting updater that this version runs.
pub fn write_ok(data: &Path) {
    let up = update_dir(data);
    if up.is_dir() {
        let _ = fs::write(up.join(format!("ok-v{}", env!("CARGO_PKG_VERSION"))), b"ok");
    }
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
