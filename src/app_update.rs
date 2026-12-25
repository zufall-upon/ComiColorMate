//! What the app keeps about updating itself: the automatic and manual checks,
//! the download, the recovery of a half-done swap at start, and what the
//! settings window, the tray and the notification say. The work is in update.rs.
use crate::install_progress::Tracker;
use crate::i18n::{tr, trf, Lang};
use crate::store::Store;
use crate::update::{self, Failure, Release, Source};
use crate::update_swap::{self as swap, State};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Saved settings. "0" turns the automatic check off.
const AUTO: &str = "update_auto";
const SKIP: &str = "update_skip";
/// The version the notification named last.
const NOTIFIED: &str = "update_notified";
/// Recoveries tried since the last time nothing was half done.
const RECOVERS: &str = "update_recover";
const MAX_RECOVERS: u32 = 2;

/// The buttons of "更新".
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Check,
    Auto(bool),
    Download,
    Skip,
    Restart,
    Restore,
    OpenPage,
}

/// Work a restart would break.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Busy {
    MakeAhead,
    Export,
    Install,
    FastPack,
}

impl Busy {
    fn reason(self) -> &'static str {
        match self {
            Self::MakeAhead => tr("AIの作り置きが終わるまで、再起動できません。"),
            Self::Export => tr("本の書き出しが終わるまで、再起動できません。"),
            Self::Install => tr("追加パックの導入が終わるまで、再起動できません。"),
            Self::FastPack => tr("高速版を作り終えるまで、再起動できません。"),
        }
    }
}

/// What "更新" in the settings window shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub auto: bool,
    /// A check or a download is running.
    pub busy: bool,
    /// What there is to say, one matter a line.
    pub text: String,
    /// The new version's button (Download or Restart) and whether it can be pressed.
    pub go: Option<(Action, bool)>,
    /// The download's line and bar, as for a pack.
    pub progress: Option<(String, Option<u16>)>,
    /// "前の版に戻す", when its backup is here, and whether it can be pressed.
    pub previous: Option<(String, bool)>,
}

enum Note {
    Latest,
    Skipped(String),
    CheckFailed(Failure),
    Failed(Failure),
    NotRecovered,
}

struct Download {
    version: String,
    tracker: Tracker,
    cancel: Arc<AtomicBool>,
    done: Receiver<Result<(), Failure>>,
    thread: Option<JoinHandle<()>>,
}

pub struct Updates {
    data: PathBuf,
    log: PathBuf,
    /// --no-update-check.
    no_auto: bool,
    auto: bool,
    last_auto: Option<Instant>,
    /// (asked for by hand, its result)
    check: Option<(bool, Receiver<Result<Option<Release>, Failure>>)>,
    found: Option<Release>,
    /// Skipped or taken back: shown after a manual check, not announced.
    quiet: bool,
    download: Option<Download>,
    /// Downloaded and unpacked in this run. An earlier run's folder is not
    /// trusted: a failed swap may have left part of it.
    ready: Option<String>,
    previous: Option<String>,
    note: Option<Note>,
}

#[derive(Debug, PartialEq)]
pub enum Recovery {
    Continue,
    /// The updater was started: quit.
    Quit,
    /// A swap is still half done: start anyway and say so.
    GaveUp,
}

fn setting(store: &Store, key: &str) -> Option<String> {
    store.setting(key).ok().flatten()
}

pub fn lang_code() -> &'static str {
    match crate::i18n::lang() {
        Lang::Ja => "ja",
        Lang::En => "en",
        Lang::Zh => "zh",
    }
}

/// At start: has the updater undo a swap that stopped half way. It starts the
/// app again, so the tries are counted: a swap that cannot be undone must not
/// keep the app from opening.
pub fn recover_at_start(data: &Path, store: &Store, log: &Path) -> Recovery {
    recover(data, store, log, || update::start_recover(data, lang_code()))
}

fn recover(data: &Path, store: &Store, log: &Path, start: impl FnOnce() -> Result<(), Failure>) -> Recovery {
    let half = swap::records(&swap::update_dir(data))
        .iter()
        .any(|r| matches!(r.state, State::Swapping | State::Restoring));
    let tries: u32 = setting(store, RECOVERS).and_then(|v| v.parse().ok()).unwrap_or(0);
    if !half {
        if tries != 0 {
            let _ = store.save_setting(RECOVERS, "0");
        }
        return Recovery::Continue;
    }
    // Not needed while an updater is at work.
    if !update::needs_recovery(data) {
        return Recovery::Continue;
    }
    if tries >= MAX_RECOVERS || store.save_setting(RECOVERS, &(tries + 1).to_string()).is_err() {
        crate::record(log, "中断した更新を元に戻せないまま起動を続けます");
        return Recovery::GaveUp;
    }
    match start() {
        Ok(()) => {
            crate::record(log, "中断した更新を元に戻すため、更新役を起動して終了します");
            Recovery::Quit
        }
        Err(e) => {
            crate::record(log, &format!("更新役を起動できません: {e}"));
            Recovery::GaveUp
        }
    }
}

/// The notification after `Recovery::GaveUp`.
pub fn not_recovered() -> &'static str {
    tr("前の更新を元に戻せませんでした。ComiColorMate-data\\update の backup-v で始まるフォルダーの中身を、ComiColorMateのフォルダーに上書きしてください。")
}

fn failure_text(failure: &Failure, checking: bool) -> String {
    match failure {
        Failure::Fetch(_) if checking => tr("確認できませんでした。通信を確認してもう一度お試しください。").into(),
        Failure::Fetch(_) => tr("ダウンロードできませんでした。もう一度押すと続きから取得します。").into(),
        Failure::Release(_) => tr("公開されている版の情報を読み取れませんでした。").into(),
        Failure::Space { need, free } => {
            trf("空き容量が足りません（あと約{}MB必要です）。", &[&need.saturating_sub(*free).div_ceil(1_000_000)])
        }
        Failure::Digest => tr("ダウンロードしたファイルが一致しないので削除しました。もう一度お試しください。").into(),
        Failure::Archive(_) => tr("更新のファイルを展開できませんでした。").into(),
        Failure::Busy => tr("別の更新の処理が動いています。少し待ってからお試しください。").into(),
        Failure::Cancelled => String::new(),
        Failure::Io(_) => tr("更新のファイルを扱えませんでした。（詳しくはログ）").into(),
    }
}

impl Updates {
    pub fn new(data: &Path, log: &Path, store: &Store, no_auto: bool) -> Self {
        Self {
            data: data.to_path_buf(),
            log: log.to_path_buf(),
            no_auto,
            auto: setting(store, AUTO).as_deref() != Some("0"),
            last_auto: None,
            check: None,
            found: None,
            quiet: false,
            download: None,
            ready: None,
            previous: update::previous_version(data, CURRENT),
            note: None,
        }
    }

    pub fn gave_up(&mut self) {
        self.note = Some(Note::NotRecovered);
    }

    fn start_check(&mut self, manual: bool) {
        let (send, receive) = channel();
        std::thread::spawn(move || {
            let _ = send.send(update::check(&Source::github(), CURRENT));
        });
        self.check = Some((manual, receive));
    }

    /// Once per loop: starts the automatic check when due and takes in finished
    /// work. Returns the notification to show, once per version.
    pub fn poll(&mut self, store: &Store, can_notify: bool) -> Option<String> {
        if self.auto && !self.no_auto && self.check.is_none() && self.last_auto.is_none_or(|at| at.elapsed() >= DAY) {
            self.last_auto = Some(Instant::now());
            self.start_check(false);
        }
        self.poll_download();
        let (manual, receive) = self.check.as_ref()?;
        let manual = *manual;
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(Failure::Fetch("the check ended".into())),
        };
        self.check = None;
        self.checked(store, manual, result, can_notify)
    }

    fn checked(&mut self, store: &Store, manual: bool, result: Result<Option<Release>, Failure>, can_notify: bool) -> Option<String> {
        let release = match result {
            Ok(release) => release,
            Err(e) => {
                crate::record(&self.log, &format!("更新の確認: {}", e.to_string().replace(['\r', '\n'], " ")));
                if manual {
                    self.note = Some(Note::CheckFailed(e));
                }
                return None;
            }
        };
        if self.download.is_some() {
            return None;
        }
        let Some(release) = release else {
            self.found = None;
            if manual {
                self.note = Some(Note::Latest);
            }
            return None;
        };
        let version = release.version.clone();
        let quiet = setting(store, SKIP).as_deref() == Some(version.as_str())
            || update::held_back(&self.data).as_deref() == Some(version.as_str());
        if quiet && !manual {
            return None;
        }
        self.note = None;
        self.found = Some(release);
        self.quiet = quiet;
        // Seen in the window (manual), or told now; else it waits for a chance.
        if quiet || setting(store, NOTIFIED).as_deref() == Some(version.as_str()) || !(manual || can_notify) {
            return None;
        }
        if let Err(e) = store.save_setting(NOTIFIED, &version) {
            crate::record(&self.log, &e);
        }
        (!manual).then(|| trf("ComiColorMate の新しい版 v{} があります。設定の「データ」タブから更新できます。", &[&version]))
    }

    fn poll_download(&mut self) {
        let Some(download) = &mut self.download else { return };
        let result = match download.done.try_recv() {
            Err(TryRecvError::Empty) => {
                download.tracker.poll();
                return;
            }
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(Failure::Io("the download ended".into())),
        };
        let _ = std::fs::remove_file(download.tracker.path());
        let version = download.version.clone();
        self.download = None;
        match result {
            Ok(()) => {
                crate::record(&self.log, &format!("更新 v{version} の準備ができました"));
                self.ready = Some(version);
                self.note = None;
            }
            Err(e) => {
                crate::record(&self.log, &format!("更新 v{version} を取得できません: {e}"));
                self.note = Some(Note::Failed(e));
            }
        }
    }

    fn start_download(&mut self) {
        let Some(release) = self.found.clone() else { return };
        if self.download.is_some() {
            return;
        }
        self.note = None;
        self.ready = None;
        let tracker = Tracker::new(swap::update_dir(&self.data).join("progress.txt"));
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, done) = channel();
        let (data, progress, stop) = (self.data.clone(), tracker.path().to_path_buf(), Arc::clone(&cancel));
        let version = release.version.clone();
        let thread = std::thread::spawn(move || {
            let _ = send.send(update::prepare(&Source::github(), &data, &release, &progress, &stop));
        });
        self.download = Some(Download { version, tracker, cancel, done, thread: Some(thread) });
    }

    /// A button. True: the updater was started and the app must quit now.
    pub fn act(&mut self, action: Action, store: &Store, busy: Option<Busy>) -> bool {
        match action {
            Action::Check => {
                self.note = None;
                match &mut self.check {
                    Some((manual, _)) => *manual = true,
                    None => self.start_check(true),
                }
            }
            Action::Auto(on) => match store.save_setting(AUTO, if on { "1" } else { "0" }) {
                Ok(()) => self.auto = on,
                Err(e) => crate::record(&self.log, &e),
            },
            Action::Download => self.start_download(),
            Action::Skip => {
                if let Some(release) = self.found.take() {
                    if let Err(e) = store.save_setting(SKIP, &release.version) {
                        crate::record(&self.log, &e);
                    }
                    self.note = Some(Note::Skipped(release.version));
                }
            }
            Action::Restart if busy.is_none() => {
                if let Some(version) = self.ready.clone() {
                    return self.started(update::start_apply(&self.data, &version, lang_code()));
                }
            }
            Action::Restore if busy.is_none() && self.previous.is_some() => {
                return self.started(update::start_restore(&self.data, lang_code()));
            }
            Action::Restart | Action::Restore => {}
            Action::OpenPage => {
                let _ = std::process::Command::new("explorer.exe").arg(update::RELEASES_PAGE).spawn();
            }
        }
        false
    }

    fn started(&mut self, result: Result<(), Failure>) -> bool {
        match result {
            Ok(()) => true,
            Err(e) => {
                crate::record(&self.log, &format!("更新役を起動できません: {e}"));
                self.note = Some(Note::Failed(e));
                false
            }
        }
    }

    /// The new version the tray names.
    pub fn announced(&self) -> Option<&str> {
        self.found.as_ref().filter(|_| !self.quiet).map(|r| r.version.as_str())
    }

    pub fn view(&self, busy: Option<Busy>) -> View {
        let mut text = Vec::new();
        let checking = matches!(self.check, Some((true, _)));
        if checking {
            text.push(tr("確かめています…").to_owned());
        }
        let ready = self.found.as_ref().is_some_and(|r| self.ready.as_deref() == Some(r.version.as_str()));
        if let Some(release) = &self.found {
            text.push(if ready {
                trf("v{} の準備ができました。", &[&release.version])
            } else {
                trf("v{} があります（約{}MB）", &[&release.version, &release.size.div_ceil(1_000_000)])
            });
        }
        match &self.note {
            Some(Note::Latest) => text.push(tr("今の版が最新です。").to_owned()),
            Some(Note::Skipped(version)) => text.push(trf("v{} はお知らせしません。", &[version])),
            Some(Note::CheckFailed(e)) => text.push(failure_text(e, true)),
            Some(Note::Failed(e)) => text.push(failure_text(e, false)),
            Some(Note::NotRecovered) => text.push(tr("前の更新を元に戻せませんでした。手で戻してください（ログと説明書を参照）。").to_owned()),
            None => {}
        }
        if let Some(busy) = busy.filter(|_| ready || self.previous.is_some()) {
            text.push(busy.reason().to_owned());
        }
        text.retain(|line| !line.is_empty());
        View {
            auto: self.auto,
            busy: checking || self.download.is_some(),
            text: text.join("\n"),
            go: (self.found.is_some() && self.download.is_none()).then(|| {
                if ready { (Action::Restart, busy.is_none()) } else { (Action::Download, true) }
            }),
            progress: self.download.as_ref().map(|d| {
                let p = d.tracker.progress();
                (p.text(true), p.permille())
            }),
            previous: self
                .previous
                .as_ref()
                .filter(|_| self.download.is_none())
                .map(|v| (trf("前の版に戻す（v{}）", &[v]), busy.is_none())),
        }
    }
}

impl Drop for Updates {
    /// Quitting stops the download's curl.exe; what it got is continued later.
    fn drop(&mut self) {
        let Some(download) = &mut self.download else { return };
        download.cancel.store(true, Ordering::Relaxed);
        let Some(thread) = download.thread.take() else { return };
        for _ in 0..200 {
            if thread.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// What the settings window's screenshots show.
#[cfg(test)]
pub fn sample(state: &str, data: &Path) -> View {
    let store = Store::open(&data.join("sample.sqlite3")).unwrap();
    let mut updates = Updates::new(data, &data.join("sample.log"), &store, true);
    updates.found = Some(Release::sample("9.9.9", 312_400_000));
    let mut busy = None;
    match state {
        "available" => {}
        "downloading" => {
            let tracker = Tracker::new(data.join("progress.txt"));
            std::fs::write(tracker.path(), "stage=download\nbase=104000000\ntotal=312400000").unwrap();
            let (_, done) = channel();
            let mut download = Download { version: "9.9.9".into(), tracker, cancel: Default::default(), done, thread: None };
            download.tracker.poll();
            updates.previous = Some("0.0.9".into());
            updates.download = Some(download);
        }
        "blocked" => {
            updates.ready = Some("9.9.9".into());
            updates.previous = Some("0.0.9".into());
            busy = Some(Busy::MakeAhead);
        }
        "failed" => {
            updates.note = Some(Note::Failed(Failure::Digest));
            updates.previous = Some("0.0.9".into());
        }
        _ => {
            updates.found = None;
            updates.note = Some(Note::CheckFailed(Failure::Fetch(String::new())));
        }
    }
    updates.view(busy)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> (Self, PathBuf, Store) {
            let root = std::env::temp_dir().join(format!("ccm-app-update-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let data = root.join("ComiColorMate-data");
            std::fs::create_dir_all(data.join("update")).unwrap();
            let store = Store::open(&data.join("test.sqlite3")).unwrap();
            (Self(root), data, store)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn found(version: &str) -> Result<Option<Release>, Failure> {
        Ok(Some(Release::sample(version, 1_500_000)))
    }

    #[test]
    fn a_new_version_is_notified_once_and_a_skipped_or_taken_back_one_is_not() {
        let (_temp, data, store) = Temp::new("announce");
        let log = data.join("log");
        let mut updates = Updates::new(&data, &log, &store, true);
        // Settings of an older version have none of the keys: checking is on.
        assert!(updates.view(None).auto);
        // NeeView-only mode cannot notify: the notification waits.
        assert!(updates.checked(&store, false, found("9.0.0"), false).is_none());
        assert!(updates.checked(&store, false, found("9.0.0"), true).unwrap().contains("9.0.0"));
        assert!(updates.checked(&store, false, found("9.0.0"), true).is_none());
        assert_eq!(updates.announced(), Some("9.0.0"));
        // Not again after a restart.
        let mut updates = Updates::new(&data, &log, &store, true);
        assert!(updates.checked(&store, false, found("9.0.0"), true).is_none());
        assert_eq!(updates.announced(), Some("9.0.0"));

        assert!(!updates.act(Action::Skip, &store, None));
        assert_eq!((updates.announced(), updates.view(None).go), (None, None));
        assert!(updates.checked(&store, false, found("9.0.0"), true).is_none());
        assert_eq!(updates.view(None).go, None);
        // Asked for by hand, it is shown and can be installed, still not announced.
        assert!(updates.checked(&store, true, found("9.0.0"), true).is_none());
        assert_eq!((updates.announced(), updates.view(None).go), (None, Some((Action::Download, true))));
        assert!(updates.checked(&store, false, found("9.0.1"), true).is_some());

        std::fs::write(data.join("update").join("reverted.txt"), "9.0.2").unwrap();
        let mut updates = Updates::new(&data, &log, &store, true);
        assert!(updates.checked(&store, false, found("9.0.2"), true).is_none());
        assert_eq!(updates.announced(), None);

        assert!(!updates.act(Action::Auto(false), &store, None));
        assert!(!Updates::new(&data, &log, &store, false).view(None).auto);
    }

    #[test]
    fn only_a_check_asked_for_shows_its_failure() {
        let (_temp, data, store) = Temp::new("failure");
        let log = data.join("log");
        let mut updates = Updates::new(&data, &log, &store, true);
        assert!(updates.checked(&store, false, Err(Failure::Fetch("a\r\nb".into())), true).is_none());
        assert_eq!(updates.view(None).text, "");
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        updates.checked(&store, true, Err(Failure::Fetch("offline".into())), true);
        assert!(!updates.view(None).text.is_empty());
        updates.checked(&store, true, Ok(None), true);
        assert_eq!(updates.view(None).text, tr("今の版が最新です。"));
        // --no-update-check: polling starts nothing.
        assert!(updates.poll(&store, true).is_none() && updates.check.is_none());
    }

    #[test]
    fn a_finished_download_offers_the_restart_unless_the_app_is_busy() {
        let (_temp, data, store) = Temp::new("download");
        let mut updates = Updates::new(&data, &data.join("log"), &store, true);
        updates.checked(&store, true, found("9.0.0"), true);
        for (result, go) in [(Err(Failure::Digest), Action::Download), (Ok(()), Action::Restart)] {
            let (send, done) = channel();
            let tracker = Tracker::new(data.join("update").join("progress.txt"));
            updates.download = Some(Download { version: "9.0.0".into(), tracker, cancel: Default::default(), done, thread: None });
            assert!(updates.view(None).progress.is_some() && updates.view(None).go.is_none());
            send.send(result).unwrap();
            updates.poll(&store, true);
            assert_eq!(updates.view(None).go, Some((go, true)));
        }
        updates.previous = Some("0.0.9".into());
        for busy in [Busy::MakeAhead, Busy::Export, Busy::Install, Busy::FastPack] {
            let view = updates.view(Some(busy));
            assert_eq!(view.go, Some((Action::Restart, false)));
            assert!(!view.previous.unwrap().1 && view.text.contains(busy.reason()));
            assert!(!updates.act(Action::Restart, &store, Some(busy)));
            assert!(!updates.act(Action::Restore, &store, Some(busy)));
        }
    }

    #[test]
    fn a_recovery_that_keeps_coming_back_lets_the_app_start() {
        let (_temp, data, store) = Temp::new("recover");
        let log = data.join("log");
        let try_it = || recover(&data, &store, &log, || Ok(()));
        assert_eq!(try_it(), Recovery::Continue);
        let record = data.join("update").join("backup-v0.0.9.txt");
        std::fs::write(&record, "from=0.0.9\nto=9.0.0\nstate=swapping\n").unwrap();
        assert_eq!([try_it(), try_it(), try_it(), try_it()], [Recovery::Quit, Recovery::Quit, Recovery::GaveUp, Recovery::GaveUp]);
        // While an updater holds its lock, nothing is started.
        let held = swap::lock(&data.join("update").join("updater.lock"));
        assert_eq!(try_it(), Recovery::Continue);
        drop(held);
        // Undone: a later half-done swap gets its tries again.
        std::fs::remove_file(&record).unwrap();
        assert_eq!(try_it(), Recovery::Continue);
        std::fs::write(&record, "from=0.0.9\nto=9.0.0\nstate=restoring\n").unwrap();
        assert_eq!(try_it(), Recovery::Quit);
    }
}
