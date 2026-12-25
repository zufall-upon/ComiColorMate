//! The update, start to finish, without GitHub: a release and its ZIP in a
//! folder (curl reads them as file://), a made-up app folder, and small Windows
//! programs standing in for the app. No window, no network.
use super::*;
use crate::update_swap::{records, run, Host, Job, Options, Outcome, State};
use std::process::Child;
use std::time::Duration;

const OLD: &str = env!("CARGO_PKG_VERSION");

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ccm-update-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn put(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn text(path: PathBuf) -> String {
    fs::read_to_string(&path).unwrap_or_else(|_| "(none)".into())
}

fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::FileOptions::default();
    for (name, body) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn url(path: &Path) -> String {
    format!("file:///{}", path.to_string_lossy().replace('\\', "/").replace(' ', "%20"))
}

fn digest(bytes: &[u8]) -> String {
    let mut sha = Sha256::new();
    sha.update(bytes);
    hex(&sha.finish())
}

/// Writes a release into `site`: its JSON and its ZIP.
fn publish(site: &Path, version: &str, zip: &[u8], sha256: &str) -> Source {
    let asset = format!("ComiColorMate-v{version}-windows-x64.zip");
    let downloads = format!("{}/", url(&site.join("download")));
    let folder = site.join("download").join(format!("v{version}"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(&asset), zip).unwrap();
    let json = format!(
        r#"{{"tag_name":"v{version}","draft":false,"body":"notes \"quoted\" \u3042 \ud83d\ude00","assets":[
            {{"name":"other.txt","size":1,"digest":null}},
            {{"name":"{asset}","size":{},"digest":"sha256:{sha256}","browser_download_url":"{downloads}v{version}/{asset}"}}]}}"#,
        zip.len()
    );
    fs::write(site.join("latest.json"), json).unwrap();
    Source { api: url(&site.join("latest.json")), downloads, protocol: "=file" }
}

fn new_files(version: &str) -> Vec<(String, String)> {
    [
        ("ComiColorMate.exe", "app"),
        // Like the released ZIP: a file that is swapped before the updater.
        ("ComiColorMate-AiLoop.exe", "loop"),
        ("ComiColorMate-Updater.exe", "updater"),
        ("tools/x.ps1", "tool"),
        ("tools/new/added.txt", "added"),
        ("はじめる.html", "guide"),
    ]
    .map(|(name, what)| (name.into(), format!("{what} {version}")))
    .into()
}

fn release_zip(version: &str) -> Vec<u8> {
    let files = new_files(version);
    zip_of(&files.iter().map(|(n, b)| (n.as_str(), b.as_str())).collect::<Vec<_>>())
}

/// An installed app of version OLD, with things the update must not touch.
fn install(dir: &Path) -> PathBuf {
    let app = dir.join("app");
    put(app.join("ComiColorMate.exe"), &format!("app {OLD}"));
    put(app.join("ComiColorMate-AiLoop.exe"), &format!("loop {OLD}"));
    put(app.join("ComiColorMate-Updater.exe"), &format!("updater {OLD}"));
    put(app.join("tools/x.ps1"), &format!("tool {OLD}"));
    put(app.join("mine.txt"), "mine");
    put(app.join("ComiColorMate-data/settings"), "settings");
    app
}

fn untouched(app: &Path) {
    assert_eq!(text(app.join("mine.txt")), "mine");
    assert_eq!(text(app.join("ComiColorMate-data/settings")), "settings");
}

fn installed(app: &Path, version: &str) {
    assert_eq!(text(app.join("ComiColorMate.exe")), format!("app {version}"));
    assert_eq!(text(app.join("ComiColorMate-AiLoop.exe")), format!("loop {version}"));
    assert_eq!(text(app.join("ComiColorMate-Updater.exe")), format!("updater {version}"));
    assert_eq!(text(app.join("tools/x.ps1")), format!("tool {version}"));
    let added = if version == OLD { "(none)".to_owned() } else { format!("added {version}") };
    assert_eq!(text(app.join("tools/new/added.txt")), added);
    untouched(app);
}

fn get(site: &Path, app: &Path, current: &str, version: &str) -> Release {
    let zip = release_zip(version);
    let source = publish(site, version, &zip, &digest(&zip));
    let data = app.join("ComiColorMate-data");
    let release = check(&source, current).unwrap().unwrap();
    assert_eq!((release.version.as_str(), release.size), (version, zip.len() as u64));
    let progress = data.join("progress.txt");
    prepare(&source, &data, &release, &progress, &AtomicBool::new(false)).unwrap();
    assert_eq!(crate::install_progress::parse(&text(progress)).unwrap().0, crate::install_progress::Stage::Finish);
    assert!(ready(&data, version));
    release
}

#[derive(Clone, Copy, PartialEq)]
enum NewApp {
    Starts,
    Hangs,
    Ends,
    CannotStart,
}

struct Fake {
    new: NewApp,
    helpers: Vec<String>,
    /// What ComiColorMate.exe held each time it was started.
    launched: Vec<String>,
}

fn fake(new: NewApp) -> Fake {
    Fake { new, helpers: Vec::new(), launched: Vec::new() }
}

fn program(args: &[&str]) -> io::Result<Child> {
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    Command::new(system.join(args[0])).args(&args[1..]).stdout(Stdio::null()).stdin(Stdio::null()).creation_flags(NO_WINDOW).spawn()
}

impl Host for Fake {
    fn busy(&mut self, _app: &Path) -> Vec<String> {
        self.helpers.clone()
    }
    fn launch(&mut self, app: &Path, _args: &[String]) -> io::Result<Child> {
        let exe = text(app.join("ComiColorMate.exe"));
        let new = exe != format!("app {OLD}") && !self.launched.iter().any(|l| *l == exe);
        self.launched.push(exe.clone());
        // Stays for a while, like an app: the loopback ping takes half a minute.
        let stays = ["ping.exe", "-n", "30", "127.0.0.1"];
        if !new {
            return program(&["cmd.exe", "/c", "exit", "0"]);
        }
        // The running app holds this; the updater must have let go of it.
        assert!(swap::lock(&app.join("ComiColorMate-data/running.lock")).is_some());
        match self.new {
            NewApp::Starts => {
                let version = exe.trim_start_matches("app ");
                put(app.join(format!("ComiColorMate-data/update/ok-v{version}")), "ok");
                program(&["cmd.exe", "/c", "exit", "0"])
            }
            NewApp::Hangs => program(&stays),
            NewApp::Ends => program(&["cmd.exe", "/c", "exit", "1"]),
            NewApp::CannotStart => Err(io::Error::other("blocked")),
        }
    }
}

fn options(restart: bool, ok_wait: u64) -> Options {
    Options { restart, app_args: Vec::new(), quit_wait: Duration::from_millis(400), ok_wait: Duration::from_millis(ok_wait) }
}

fn apply(version: &str) -> Job {
    Job::Apply { from: OLD.into(), to: version.into() }
}

#[test]
fn an_update_and_back_to_the_previous_version() {
    let dir = temp("round");
    let (site, app) = (dir.join("site"), install(&dir));
    let data = app.join("ComiColorMate-data");
    let up = data.join("update");
    // Another installation sharing a file as a hard link keeps its own.
    fs::hard_link(app.join("tools/x.ps1"), dir.join("shared.ps1")).unwrap();

    get(&site, &app, OLD, "9.9.9");
    let mut host = fake(NewApp::Starts);
    assert_eq!(run(&app, &apply("9.9.9"), &options(true, 10_000), &mut host), Outcome::Updated);
    installed(&app, "9.9.9");
    assert_eq!(text(app.join("はじめる.html")), "guide 9.9.9");
    assert_eq!(host.launched, ["app 9.9.9"]);
    assert_eq!(text(dir.join("shared.ps1")), format!("tool {OLD}"));
    let backup = up.join(format!("backup-v{OLD}"));
    assert_eq!(text(backup.join("ComiColorMate.exe")), format!("app {OLD}"));
    assert_eq!(previous_version(&data, "9.9.9").as_deref(), Some(OLD));
    assert!(!up.join("v9.9.9").exists() && !up.join("ComiColorMate-v9.9.9-windows-x64.zip").exists());
    assert!(!needs_recovery(&data) && held_back(&data).is_none());

    // One generation of backup.
    get(&site, &app, "9.9.9", "9.9.10");
    let next = Job::Apply { from: "9.9.9".into(), to: "9.9.10".into() };
    assert_eq!(run(&app, &next, &options(true, 10_000), &mut fake(NewApp::Starts)), Outcome::Updated);
    installed(&app, "9.9.10");
    assert!(!backup.exists() && up.join("backup-v9.9.9").is_dir());
    assert_eq!(records(&up).len(), 1);
    assert_eq!(previous_version(&data, "9.9.10").as_deref(), Some("9.9.9"));

    let mut host = fake(NewApp::Starts);
    let back = Job::Restore { from: "9.9.10".into() };
    assert_eq!(run(&app, &back, &options(true, 10_000), &mut host), Outcome::Restored);
    installed(&app, "9.9.9");
    assert_eq!(host.launched, ["app 9.9.9"]);
    assert_eq!(held_back(&data).as_deref(), Some("9.9.10"));
    assert!(previous_version(&data, "9.9.9").is_none() && records(&up).is_empty());
    // Nothing further back.
    assert!(matches!(run(&app, &back, &options(true, 10_000), &mut host), Outcome::Aborted(_)));
    installed(&app, "9.9.9");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_new_version_that_does_not_start_is_taken_out_again() {
    for (name, new) in [("hangs", NewApp::Hangs), ("ends", NewApp::Ends), ("blocked", NewApp::CannotStart)] {
        let dir = temp(name);
        let (site, app) = (dir.join("site"), install(&dir));
        let data = app.join("ComiColorMate-data");
        get(&site, &app, OLD, "9.9.9");
        // An ok from an earlier try does not count.
        put(data.join("update/ok-v9.9.9"), "ok");
        let mut host = fake(new);
        let outcome = run(&app, &apply("9.9.9"), &options(true, 1_000), &mut host);
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{name}: {outcome:?}");
        installed(&app, OLD);
        assert!(!app.join("はじめる.html").exists());
        assert_eq!(host.launched, ["app 9.9.9".to_owned(), format!("app {OLD}")], "{name}");
        assert_eq!(held_back(&data).as_deref(), Some("9.9.9"));
        assert!(records(&data.join("update")).is_empty() && previous_version(&data, OLD).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_file_that_cannot_be_moved_rolls_back_the_ones_already_swapped() {
    use std::os::windows::fs::OpenOptionsExt;
    // Stopping at the updater leaves it unpacked, without what went before it.
    for (name, locked) in [("locked", "tools/x.ps1"), ("locked-updater", "ComiColorMate-Updater.exe")] {
        let dir = temp(name);
        let (site, app) = (dir.join("site"), install(&dir));
        let data = app.join("ComiColorMate-data");
        get(&site, &app, OLD, "9.9.9");
        let held = OpenOptions::new().read(true).share_mode(1).open(app.join(locked)).unwrap();
        let mut host = fake(NewApp::Starts);
        let outcome = run(&app, &apply("9.9.9"), &options(true, 1_000), &mut host);
        drop(held);
        assert!(matches!(outcome, Outcome::RolledBack(_)), "{name}: {outcome:?}");
        installed(&app, OLD);
        assert_eq!(host.launched, [format!("app {OLD}")]);
        // What is left of the unpacked version is not offered; the kept
        // download unpacks into a whole set again.
        assert!(!ready(&data, "9.9.9"), "{name}");
        get(&site, &app, OLD, "9.9.9");
        assert_eq!(run(&app, &apply("9.9.9"), &options(true, 10_000), &mut fake(NewApp::Starts)), Outcome::Updated);
        installed(&app, "9.9.9");
        fs::remove_dir_all(dir).unwrap();
    }
}

/// A ZIP made by tools/package-portable.ps1, unpacked, swapped in and taken
/// out again by the app's own code:
/// CCM_UPDATE_ZIP=<path> cargo test --release the_packaged_zip -- --ignored
#[test]
#[ignore = "needs a packaged ZIP in CCM_UPDATE_ZIP"]
fn the_packaged_zip_is_unpacked_and_swapped_in() {
    let zip = fs::read(std::env::var_os("CCM_UPDATE_ZIP").expect("CCM_UPDATE_ZIP")).unwrap();
    let dir = temp("packaged");
    let (site, app) = (dir.join("site"), install(&dir));
    let data = app.join("ComiColorMate-data");
    let source = publish(&site, "9.9.9", &zip, &digest(&zip));
    let release = check(&source, OLD).unwrap().unwrap();
    prepare(&source, &data, &release, &data.join("progress.txt"), &AtomicBool::new(false)).unwrap();
    assert!(ready(&data, "9.9.9"));
    // No restart: nothing of the packaged app is run.
    let mut host = fake(NewApp::Starts);
    assert_eq!(run(&app, &apply("9.9.9"), &options(false, 1_000), &mut host), Outcome::Updated);
    for name in [swap::APP_EXE, swap::UPDATER_EXE, "ComiColorMate-AiLoop.exe", "motion-lite/wd-convnext-int8.onnx"] {
        assert!(fs::metadata(app.join(name)).unwrap().len() > 100_000, "{name}");
    }
    untouched(&app);
    let back = Job::Restore { from: "9.9.9".into() };
    assert_eq!(run(&app, &back, &options(false, 1_000), &mut host), Outcome::Restored);
    installed(&app, OLD);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn neeview_mode_swaps_and_starts_nothing() {
    let dir = temp("neeview");
    let (site, app) = (dir.join("site"), install(&dir));
    get(&site, &app, OLD, "9.9.9");
    let mut host = fake(NewApp::Starts);
    assert_eq!(run(&app, &apply("9.9.9"), &options(false, 1_000), &mut host), Outcome::Updated);
    installed(&app, "9.9.9");
    assert!(host.launched.is_empty());
    assert_eq!(previous_version(&app.join("ComiColorMate-data"), "9.9.9").as_deref(), Some(OLD));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nothing_changes_while_the_app_or_a_helper_runs() {
    let dir = temp("busy");
    let (site, app) = (dir.join("site"), install(&dir));
    get(&site, &app, OLD, "9.9.9");
    let running = swap::lock(&app.join("ComiColorMate-data/running.lock")).unwrap();
    let mut host = fake(NewApp::Starts);
    assert!(matches!(run(&app, &apply("9.9.9"), &options(true, 1_000), &mut host), Outcome::Aborted(_)));
    assert!(host.launched.is_empty());
    drop(running);
    host.helpers = vec!["ComiColorMate-AiLoop.exe".into()];
    let outcome = run(&app, &apply("9.9.9"), &options(true, 1_000), &mut host);
    assert!(matches!(&outcome, Outcome::Aborted(why) if why.contains("AiLoop")), "{outcome:?}");
    installed(&app, OLD);
    assert_eq!(host.launched, [format!("app {OLD}")]);
    // Not newer: refused.
    host.helpers.clear();
    assert!(matches!(run(&app, &apply("0.0.1"), &options(true, 1_000), &mut host), Outcome::Aborted(_)));
    installed(&app, OLD);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_swap_cut_off_half_way_is_undone() {
    let dir = temp("cut");
    let app = install(&dir);
    let data = app.join("ComiColorMate-data");
    let up = data.join("update");
    // As after a power cut: one file swapped, one added, one moved away only,
    // and one not reached.
    let backup = up.join(format!("backup-v{OLD}"));
    fs::create_dir_all(backup.join("tools")).unwrap();
    fs::rename(app.join("tools/x.ps1"), backup.join("tools/x.ps1")).unwrap();
    put(app.join("tools/x.ps1"), "tool 9.9.9");
    put(app.join("tools/new/added.txt"), "added 9.9.9");
    fs::rename(app.join("ComiColorMate-Updater.exe"), backup.join("ComiColorMate-Updater.exe")).unwrap();
    put(up.join("v9.9.9/ComiColorMate-Updater.exe"), "updater 9.9.9");
    put(up.join("v9.9.9/ComiColorMate.exe"), "app 9.9.9");
    put(
        up.join(format!("backup-v{OLD}.txt")),
        &format!("from={OLD}\nto=9.9.9\nstate=swapping\nreplace=tools/x.ps1\nadd=tools/new/added.txt\nreplace=ComiColorMate-Updater.exe\nreplace=ComiColorMate.exe\n"),
    );
    assert_eq!(records(&up)[0].state, State::Swapping);
    assert!(needs_recovery(&data) && previous_version(&data, "9.9.9").is_none());
    let updating = swap::lock(&up.join("updater.lock")).unwrap();
    assert!(!needs_recovery(&data));
    drop(updating);

    let mut host = fake(NewApp::Starts);
    assert_eq!(run(&app, &Job::Recover, &options(true, 1_000), &mut host), Outcome::Recovered);
    installed(&app, OLD);
    assert_eq!(host.launched, [format!("app {OLD}")]);
    assert!(!needs_recovery(&data) && !backup.exists() && held_back(&data).is_none());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_swap_cut_off_at_the_updater_itself_still_has_one_to_undo_it() {
    let dir = temp("no-updater");
    let app = install(&dir);
    let data = app.join("ComiColorMate-data");
    let copy = data.join("update/ComiColorMate-Updater.exe");
    put(copy.clone(), "an earlier copy");
    // The app's own one comes first.
    assert_eq!(copy_updater(&data, None), Ok(copy.clone()));
    assert_eq!(text(copy.clone()), format!("updater {OLD}"));
    // Moved to the backup, the new one not in yet: the copy that did it is left.
    fs::remove_file(app.join("ComiColorMate-Updater.exe")).unwrap();
    assert_eq!(copy_updater(&data, None), Ok(copy.clone()));
    assert_eq!(text(copy.clone()), format!("updater {OLD}"));
    // An unpacked version's is used before that; with none at all it fails.
    put(data.join("update/v9.9.9/ComiColorMate-Updater.exe"), "updater 9.9.9");
    assert_eq!(copy_updater(&data, Some("9.9.9")), Ok(copy.clone()));
    assert_eq!(text(copy.clone()), "updater 9.9.9");
    fs::remove_file(&copy).unwrap();
    assert!(matches!(copy_updater(&data, None), Err(Failure::Io(_))));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_zip_with_a_dangerous_or_doubled_name_is_not_unpacked() {
    let dir = temp("names");
    let data = dir.join("app/ComiColorMate-data");
    let up = data.join("update");
    fs::create_dir_all(&up).unwrap();
    let release = Release { version: "9.9.9".into(), size: 0, url: String::new(), sha256: String::new() };
    let progress = data.join("progress.txt");
    let unpacked = |entries: &[(&str, &str)]| {
        let zip = up.join("test.zip");
        fs::write(&zip, zip_of(entries)).unwrap();
        unpack(&data, &release, &zip, &progress, &AtomicBool::new(false))
    };
    let good = [("ComiColorMate.exe", "a"), ("ComiColorMate-Updater.exe", "u")];
    for bad in [
        "../evil", "a/../../evil", "/evil", "\\evil", "C:/evil", "C:evil", "a\\b", "a//b", "./a", "a./b", "a /b",
        "a:stream", "con", "Aux.txt", "tools/COM1.ps1", "lpt¹", "ComiColorMate-data/settings",
        "comicolormate-DATA/x", "COMICO~1/x", "ComiColorMate.exe", "comicolormate.EXE", "ComiColorMate.exe/x",
    ] {
        let outcome = unpacked(&[good[0], good[1], (bad, "x")]);
        assert!(matches!(outcome, Err(Failure::Archive(_))), "{bad}: {outcome:?}");
        assert!(!up.join("v9.9.9").exists() && !up.join("v9.9.9.part").exists(), "{bad}");
    }
    assert!(!dir.join("evil").exists() && !dir.join("app/evil").exists() && !up.join("evil").exists());
    assert!(unpacked(&[("Tools/a", "1"), ("tools/b", "2"), good[0], good[1]]).is_err());
    for missing in [&good[..1], &good[1..], &[("comicolormate.exe", "a"), good[1]]] {
        assert!(unpacked(missing).is_err(), "{missing:?}");
    }
    unpacked(&[good[0], good[1], ("tools/", ""), ("tools/a", "1")]).unwrap();
    assert!(ready(&data, "9.9.9"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn downloads_resume_and_a_wrong_file_is_deleted() {
    let dir = temp("download");
    let (site, data) = (dir.join("site"), dir.join("app/ComiColorMate-data"));
    let up = data.join("update");
    fs::create_dir_all(&up).unwrap();
    let progress = data.join("progress.txt");
    let go = AtomicBool::new(false);
    let zip = release_zip("9.9.9");

    let source = publish(&site, "9.9.9", &zip, &"0".repeat(64));
    let release = check(&source, OLD).unwrap().unwrap();
    assert_eq!(prepare(&source, &data, &release, &progress, &go), Err(Failure::Digest));
    let left: Vec<_> = fs::read_dir(&up)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with('C') || e.file_name().to_string_lossy().starts_with('v'))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // A half download of this file is continued: its start is not fetched again.
    let source = publish(&site, "9.9.9", &zip, &digest(&zip));
    let release = check(&source, OLD).unwrap().unwrap();
    let part = up.join(format!("ComiColorMate-v9.9.9-windows-x64.zip.{}.part", &release.sha256[..16]));
    fs::write(&part, &zip[..zip.len() / 2]).unwrap();
    // One of another file is thrown away.
    let other = up.join("ComiColorMate-v9.9.8-windows-x64.zip.0123456789abcdef.part");
    fs::write(&other, b"other").unwrap();
    let served = site.join("download/v9.9.9/ComiColorMate-v9.9.9-windows-x64.zip");
    let mut damaged = zip.clone();
    damaged[0] ^= 0xff;
    fs::write(&served, &damaged).unwrap();
    let fetched = download(&source, &data, &release, &progress, &go).unwrap();
    assert_eq!(fs::read(&fetched).unwrap(), zip);
    assert!(!part.exists() && !other.exists());
    // Complete already: not fetched at all.
    fs::remove_file(&served).unwrap();
    assert_eq!(download(&source, &data, &release, &progress, &go), Ok(fetched.clone()));
    fs::remove_file(&fetched).unwrap();
    assert!(matches!(download(&source, &data, &release, &progress, &go), Err(Failure::Fetch(_))));
    let stop = AtomicBool::new(true);
    fs::write(&served, &zip).unwrap();
    assert_eq!(download(&source, &data, &release, &progress, &stop), Err(Failure::Cancelled));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_a_newer_complete_release_from_the_known_place_counts() {
    let downloads = "https://github.com/zufall-upon/ComiColorMate/releases/download/";
    let json = |tag: &str, digest: &str, url: &str| {
        let name = tag.trim_start_matches('v');
        format!(
            r#"{{"tag_name":"{tag}","assets":[{{"name":"ComiColorMate-v{name}-windows-x64.zip","size":12,
            "digest":{digest},"browser_download_url":"{url}"}}]}}"#
        )
    };
    let hash = format!(r#""sha256:{}""#, "a".repeat(64));
    let at = |v: &str| format!("{downloads}v{v}/ComiColorMate-v{v}-windows-x64.zip");
    let read = |text: &str| parse_release(text, "0.6.1", downloads);
    assert_eq!(read(&json("v0.10.0", &hash, &at("0.10.0"))).unwrap().unwrap().version, "0.10.0");
    for old in ["v0.6.1", "v0.6.0", "v0.0.9"] {
        assert_eq!(read(&json(old, &hash, &at(&old[1..]))), Ok(None), "{old}");
    }
    for tag in ["v0.7", "v0.7.0.1", "v0.7.0-rc1", "v0.07.0", "v+1.0.0", "v../../x", "nightly"] {
        assert!(read(&json(tag, &hash, &at(tag))).is_err(), "{tag}");
    }
    for digest in ["null", r#""""#, r#""md5:00""#, r#""sha256:zz""#] {
        assert!(read(&json("v0.7.0", digest, &at("0.7.0"))).is_err(), "{digest}");
    }
    for url in [
        "http://github.com/zufall-upon/ComiColorMate/releases/download/v0.7.0/ComiColorMate-v0.7.0-windows-x64.zip",
        "https://example.com/ComiColorMate-v0.7.0-windows-x64.zip",
    ] {
        assert!(read(&json("v0.7.0", &hash, url)).is_err(), "{url}");
    }
    for broken in ["", "{", "[]", r#"{"message":"rate limit"}"#, &"[".repeat(100_000)] {
        assert!(read(broken).is_err());
    }
    let github = Source::github();
    assert!(github.api.starts_with("https://api.github.com/repos/zufall-upon/ComiColorMate/"));
    assert_eq!((github.downloads.as_str(), github.protocol), (downloads, "=https"));
}

#[test]
fn the_updater_is_told_how_the_app_was_started() {
    let own = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let job = own(&["--apply=9.9.9"]);
    assert_eq!(updater_args(&job, "1.0.0", "ja", &own(&["--cpu"])), own(&["--apply=9.9.9", "--from=1.0.0", "--lang=ja", "--", "--cpu"]));
    assert_eq!(
        updater_args(&job, "1.0.0", "en", &own(&["--only=neeview.exe", "--caller-pid=5"])),
        own(&["--apply=9.9.9", "--from=1.0.0", "--lang=en", "--no-restart", "--", "--only=neeview.exe"])
    );
}
