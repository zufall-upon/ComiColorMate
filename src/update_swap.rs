//! The file swap of an app update, shared by ComiColorMate-Updater.exe
//! (src/updater.rs) and the app (src/update.rs). Nothing here shows UI.
//!
//! In ComiColorMate-data/update/:
//!   v{NEW}/            the unpacked new version
//!   backup-v{OLD}/     the files the new version replaced
//!   backup-v{OLD}.txt  the record of that swap, written before the first move
//!   ok-v{NEW}          written by the new version once it runs
//!   reverted.txt       a version that was taken back; the automatic check leaves it alone
//!   updater.lock       held while the updater runs
//!
//! Files are only ever moved, never written into: other copies of the app may
//! share them as hard links.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

pub const APP_EXE: &str = "ComiColorMate.exe";
pub const UPDATER_EXE: &str = "ComiColorMate-Updater.exe";
pub const DATA_DIR: &str = "ComiColorMate-data";

pub fn update_dir(data: &Path) -> PathBuf {
    data.join("update")
}

/// "1.2.3" and nothing else: versions become parts of paths.
pub fn version(text: &str) -> Option<(u32, u32, u32)> {
    let number = |s: &str| {
        let plain = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'));
        plain.then(|| s.parse::<u32>().ok()).flatten()
    };
    let mut parts = text.split('.');
    let out = (number(parts.next()?)?, number(parts.next()?)?, number(parts.next()?)?);
    parts.next().is_none().then_some(out)
}

/// A '/'-separated file name that stays inside the app folder, means one file
/// only to Windows, and is not the user's data.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 240
        && name.split('/').enumerate().all(|(at, part)| {
            let lower = part.to_lowercase();
            !part.is_empty()
                // Windows drops a trailing dot or space; this also refuses "." and "..".
                && !part.ends_with(['.', ' '])
                && !part.chars().any(|c| c < ' ' || "\\:*?\"<>|".contains(c))
                && !reserved(part)
                // Also its short (8.3) name.
                && !(at == 0 && (lower == DATA_DIR.to_lowercase() || lower.starts_with("comico") && part.contains('~')))
        })
}

fn reserved(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| "0123456789¹²³".contains(c)))
}

/// Held while the returned file lives; None when another process holds it.
pub fn lock(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).write(true).truncate(false).share_mode(0).open(path).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Swapping,
    /// All files are in place; the new version has not said ok yet.
    Starting,
    Done,
    Restoring,
}

impl State {
    const NAMES: [(Self, &'static str); 4] =
        [(Self::Swapping, "swapping"), (Self::Starting, "starting"), (Self::Done, "done"), (Self::Restoring, "restoring")];
    fn unfinished(self) -> bool {
        matches!(self, Self::Swapping | Self::Restoring)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub from: String,
    pub to: String,
    pub state: State,
    /// (the file was there before, its name in the app folder)
    pub files: Vec<(bool, String)>,
}

impl Record {
    fn path(up: &Path, from: &str) -> PathBuf {
        up.join(format!("backup-v{from}.txt"))
    }
    fn backup(up: &Path, from: &str) -> PathBuf {
        up.join(format!("backup-v{from}"))
    }
    fn save(&self, up: &Path) -> io::Result<()> {
        let state = State::NAMES.iter().find(|(s, _)| *s == self.state).map_or("", |(_, n)| n);
        let mut text = format!("from={}\nto={}\nstate={state}\n", self.from, self.to);
        for (existed, name) in &self.files {
            text += &format!("{}={name}\n", if *existed { "replace" } else { "add" });
        }
        let tmp = up.join("record.tmp");
        let mut file = File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, Self::path(up, &self.from))
    }
    fn parse(text: &str) -> Option<Self> {
        let (mut from, mut to, mut state, mut files) = (None, None, None, Vec::new());
        for line in text.lines() {
            let (key, value) = line.split_once('=')?;
            match key {
                "from" => from = Some(value.to_owned()).filter(|v| version(v).is_some()),
                "to" => to = Some(value.to_owned()).filter(|v| version(v).is_some()),
                "state" => state = State::NAMES.iter().find(|(_, n)| *n == value).map(|(s, _)| *s),
                "replace" | "add" if safe_name(value) => files.push((key == "replace", value.to_owned())),
                _ => return None,
            }
        }
        Some(Self { from: from?, to: to?, state: state?, files })
    }
}

/// Every readable record.
pub fn records(up: &Path) -> Vec<Record> {
    let mut out: Vec<Record> = fs::read_dir(up)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let from = name.strip_prefix("backup-v")?.strip_suffix(".txt")?;
            Record::parse(&fs::read_to_string(e.path()).ok()?).filter(|r| r.from == from)
        })
        .collect();
    out.sort_by(|a, b| a.from.cmp(&b.from));
    out
}

/// The version "前の版に戻す" goes back to, when its backup is here.
pub fn previous_version(data: &Path, current: &str) -> Option<String> {
    let up = update_dir(data);
    records(&up)
        .into_iter()
        .find(|r| r.to == current && !r.state.unfinished() && Record::backup(&up, &r.from).is_dir())
        .map(|r| r.from)
}

/// A swap stopped half way (power cut) and no updater is at work: run the updater to undo it.
pub fn needs_recovery(data: &Path) -> bool {
    let up = update_dir(data);
    records(&up).iter().any(|r| r.state.unfinished()) && lock(&up.join("updater.lock")).is_some()
}

/// The version that was taken back, if any.
pub fn reverted_version(data: &Path) -> Option<String> {
    let text = fs::read_to_string(update_dir(data).join("reverted.txt")).ok()?;
    Some(text.trim().to_owned()).filter(|v| version(v).is_some())
}

/// A move, retried for a while: a virus scanner may hold a new file briefly.
fn shift(from: &Path, to: &Path) -> Result<(), String> {
    let fail = |e: io::Error| format!("{} -> {}: {e}", from.display(), to.display());
    fs::create_dir_all(to.parent().unwrap_or(to)).map_err(fail)?;
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries >= 20 || e.kind() == io::ErrorKind::NotFound => return Err(fail(e)),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
        tries += 1;
    }
}

/// The files under `dir`, as '/'-separated names.
fn files_in(dir: &Path, prefix: &str, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| io::Error::other("file name"))?;
        let name = format!("{prefix}{name}");
        if entry.file_type()?.is_dir() {
            files_in(&entry.path(), &format!("{name}/"), out)?;
        } else if safe_name(&name) {
            out.push(name);
        } else {
            return Err(io::Error::other(format!("refused file name: {name}")));
        }
    }
    Ok(())
}

/// Puts the unpacked version `to` in place of `from`. A failure after the record
/// was saved is undone by `rollback`.
fn swap(app: &Path, from: &str, to: &str) -> Result<(), String> {
    let up = update_dir(&app.join(DATA_DIR));
    // A record of an earlier swap from this same version is stale.
    let _ = fs::remove_file(Record::path(&up, from));
    let staged = up.join(format!("v{to}"));
    let mut names = Vec::new();
    files_in(&staged, "", &mut names).map_err(|e| format!("{}: {e}", staged.display()))?;
    if !names.iter().any(|n| n == APP_EXE) || !names.iter().any(|n| n == UPDATER_EXE) {
        return Err(format!("{}: the app or the updater is missing", staged.display()));
    }
    // The app last: until then the old one is there to start and notice the half-done swap.
    names.sort_by_key(|n| (n == APP_EXE, n.clone()));
    let mut files = Vec::new();
    for name in &names {
        let target = app.join(name);
        if target.is_dir() {
            return Err(format!("{} is a folder", target.display()));
        }
        files.push((target.exists(), name.clone()));
    }
    let backup = Record::backup(&up, from);
    if backup.exists() {
        fs::remove_dir_all(&backup).map_err(|e| format!("{}: {e}", backup.display()))?;
    }
    fs::create_dir_all(&backup).map_err(|e| format!("{}: {e}", backup.display()))?;
    let mut record = Record { from: from.into(), to: to.into(), state: State::Swapping, files };
    record.save(&up).map_err(|e| e.to_string())?;
    for (existed, name) in &record.files {
        if *existed {
            shift(&app.join(name), &backup.join(name))?;
        }
        shift(&staged.join(name), &app.join(name))?;
    }
    record.state = State::Starting;
    record.save(&up).map_err(|e| e.to_string())
}

/// Puts everything back as before the swap. Safe to run again after it stopped half way.
fn rollback(app: &Path, record: &Record) -> Result<(), String> {
    let up = update_dir(&app.join(DATA_DIR));
    let backup = Record::backup(&up, &record.from);
    let staged = up.join(format!("v{}", record.to));
    // Files are moved here, not deleted: a running one can be moved.
    let discard = up.join(format!("discard-{}", std::process::id()));
    let mut failed = None;
    for (existed, name) in record.files.iter().rev() {
        let target = app.join(name);
        let old = backup.join(name);
        let result = if *existed {
            if !old.exists() {
                continue; // never moved, or already back
            }
            let aside = if target.exists() { shift(&target, &discard.join(name)) } else { Ok(()) };
            aside.and_then(|()| shift(&old, &target))
        } else if target.exists() && !staged.join(name).exists() {
            shift(&target, &discard.join(name))
        } else {
            continue;
        };
        if let Err(e) = result {
            failed.get_or_insert(e);
        }
    }
    let _ = fs::remove_dir_all(&discard);
    if let Some(e) = failed {
        return Err(e);
    }
    // An unpacked copy that files have left for the app folder is no whole set
    // any more: it goes, the updater (what `ready` looks for) first.
    if record.files.iter().any(|(_, name)| !staged.join(name).exists()) {
        let _ = fs::remove_file(staged.join(UPDATER_EXE));
        let _ = fs::remove_dir_all(&staged);
    }
    fs::remove_file(Record::path(&up, &record.from)).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(backup);
    Ok(())
}

/// The new version is in: keep its backup only, drop the download.
fn finish(data: &Path, from: &str) -> Result<(), String> {
    let up = update_dir(data);
    let mut record = records(&up).into_iter().find(|r| r.from == from).ok_or("the record is gone")?;
    record.state = State::Done;
    record.save(&up).map_err(|e| e.to_string())?;
    let keep = [format!("backup-v{from}"), format!("backup-v{from}.txt"), format!("ok-v{}", record.to)];
    for entry in fs::read_dir(&up).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = ["backup-v", "ok-v", "discard-", "ComiColorMate-v"].iter().any(|p| name.starts_with(p))
            || name.strip_prefix('v').is_some_and(|v| version(v.trim_end_matches(".part")).is_some())
            || name == "reverted.txt";
        if old && !keep.contains(&name) {
            let path = entry.path();
            let _ = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
        }
    }
    Ok(())
}

fn hold_back(data: &Path, to: &str) {
    let _ = fs::write(update_dir(data).join("reverted.txt"), to);
}

/// What the updater was asked to do. `from` is the version installed now.
pub enum Job {
    Apply { from: String, to: String },
    Restore { from: String },
    /// Only undo a half-done swap.
    Recover,
}

pub struct Options {
    /// False in NeeView-only mode: the files are swapped and nothing is started.
    pub restart: bool,
    /// Passed on to the app when it is started again.
    pub app_args: Vec<String>,
    /// How long the app and its helpers get to end.
    pub quit_wait: Duration,
    /// How long the new version gets to write ok-v{version}.
    pub ok_wait: Duration,
}

/// The processes, so that the tests can stand in for them.
pub trait Host {
    /// Programs still running from the app folder, the updater aside.
    fn busy(&mut self, app: &Path) -> Vec<String>;
    fn launch(&mut self, app: &Path, args: &[String]) -> io::Result<Child>;
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Updated,
    Restored,
    /// Nothing to do but start the app (after undoing a half-done swap, if there was one).
    Recovered,
    /// The new version was taken back out; why.
    RolledBack(String),
    /// Nothing was changed; why.
    Aborted(String),
    /// Could not put everything back; the record stays for another try.
    Broken(String),
}

pub fn run(app: &Path, job: &Job, options: &Options, host: &mut dyn Host) -> Outcome {
    let data = app.join(DATA_DIR);
    let up = update_dir(&data);
    let _ = fs::create_dir_all(&up);
    let Some(_updater) = lock(&up.join("updater.lock")) else {
        return Outcome::Aborted("another updater is running".into());
    };
    // The app holds running.lock as long as it runs.
    let take = || {
        let until = Instant::now() + options.quit_wait;
        loop {
            match lock(&data.join("running.lock")) {
                Some(file) => return Some(file),
                None if Instant::now() >= until => return None,
                None => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    };
    let Some(running) = take() else {
        return Outcome::Aborted("ComiColorMate did not end".into());
    };
    let until = Instant::now() + options.quit_wait;
    loop {
        let busy = host.busy(app);
        if busy.is_empty() {
            break;
        }
        if Instant::now() >= until {
            drop(running);
            if options.restart {
                let _ = host.launch(app, &options.app_args);
            }
            return Outcome::Aborted(format!("still running: {}", busy.join(", ")));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut running = Some(running);
    let outcome = work(app, job, options, host, &mut running, &take);
    drop(running);
    // The new version is already started when it updated; a broken folder is left alone.
    let start_old = match &outcome {
        Outcome::Updated | Outcome::Broken(_) => false,
        _ => options.restart,
    };
    if start_old {
        if let Err(e) = host.launch(app, &options.app_args) {
            return Outcome::Broken(format!("could not start {APP_EXE}: {e}"));
        }
    }
    outcome
}

fn work(
    app: &Path,
    job: &Job,
    options: &Options,
    host: &mut dyn Host,
    running: &mut Option<File>,
    take: &dyn Fn() -> Option<File>,
) -> Outcome {
    let data = app.join(DATA_DIR);
    let up = update_dir(&data);
    for record in records(&up).into_iter().filter(|r| r.state.unfinished()) {
        if let Err(e) = rollback(app, &record) {
            return Outcome::Broken(e);
        }
        if record.state == State::Restoring {
            hold_back(&data, &record.to);
        }
    }
    let (from, to) = match job {
        Job::Recover => return Outcome::Recovered,
        Job::Restore { from } => {
            let Some(previous) = previous_version(&data, from) else {
                return Outcome::Aborted("there is no previous version to go back to".into());
            };
            let Some(mut record) = records(&up).into_iter().find(|r| r.from == previous) else {
                return Outcome::Aborted("the record of the backup is gone".into());
            };
            record.state = State::Restoring;
            if let Err(e) = record.save(&up) {
                return Outcome::Aborted(e.to_string());
            }
            if let Err(e) = rollback(app, &record) {
                return Outcome::Broken(e);
            }
            hold_back(&data, &record.to);
            let _ = fs::remove_file(up.join(format!("ok-v{}", record.to)));
            return Outcome::Restored;
        }
        Job::Apply { from, to } => (from, to),
    };
    if version(from).is_none() || version(to) <= version(from) {
        return Outcome::Aborted(format!("not a newer version: {from} -> {to}"));
    }
    // Takes the new version out again and leaves it alone from now on.
    let undo = |why: String| {
        let Some(record) = records(&up).into_iter().find(|r| r.from == *from && r.state != State::Done) else {
            return Outcome::Aborted(why);
        };
        match rollback(app, &record) {
            Ok(()) => {
                hold_back(&data, to);
                Outcome::RolledBack(why)
            }
            Err(e) => Outcome::Broken(format!("{why} / {e}")),
        }
    };
    let ok = up.join(format!("ok-v{to}"));
    let _ = fs::remove_file(&ok);
    if let Err(e) = swap(app, from, to) {
        return undo(e);
    }
    if options.restart {
        *running = None;
        let mut child = match host.launch(app, &options.app_args) {
            Ok(child) => child,
            Err(e) => {
                *running = take();
                return undo(format!("could not start the new version: {e}"));
            }
        };
        let until = Instant::now() + options.ok_wait;
        let why = loop {
            let ended = !matches!(child.try_wait(), Ok(None));
            if ok.is_file() {
                break None;
            }
            if ended {
                break Some("the new version ended without starting");
            }
            if Instant::now() >= until {
                break Some("the new version did not start in time");
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if let Some(why) = why {
            let _ = child.kill();
            let _ = child.wait();
            *running = take();
            return undo(why.into());
        }
    }
    // The new version is in: a failure to tidy up changes nothing about that.
    let _ = finish(&data, from);
    Outcome::Updated
}
