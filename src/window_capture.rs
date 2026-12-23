//! Windows can block in PrintWindow or a graphics driver. Keep the native
//! handles on one capture thread and never wait for it from the tray thread.
use super::*;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Epoch {
    window: u64,
    page: u64,
}
enum Command {
    Frame(Epoch, View, bool, Pacing),
    Reset,
}
/// How a frame is asked for: `wait` until the window changes, for so long at most
/// (0: only what is there already), `fast` for the first change at once, and
/// `scrolling` while a page is being followed.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Pacing {
    pub wait: Duration,
    pub fast: bool,
    pub scrolling: bool,
}
struct Reply {
    epoch: Epoch,
    view: View,
    name: String,
    result: Result<Option<Frame>, String>,
    stamp: i64,
}
pub(super) struct Capture {
    commands: Sender<Command>,
    replies: Receiver<Reply>,
    faults: Receiver<String>,
    epoch: Epoch,
    pending: bool,
    active: bool,
    pub name: String,
    pub pacing: Pacing,
    /// When the frame `poll` gave last was drawn (100 ns); 0 if unknown.
    pub stamp: i64,
    /// A reply `wait` took, for the next `poll`.
    early: Option<Reply>,
}

impl Capture {
    pub fn new() -> Result<Self, String> {
        let (commands, requests) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        let (report_fault, faults) = mpsc::channel();
        std::thread::Builder::new()
            .name("window-capture".into())
            .spawn(move || {
                let mut source: Option<wgc::Source> = None;
                let mut bitmap = None;
                let mut epoch = Epoch::default();
                let mut timing = ReadTiming::default();
                let log = std::env::current_exe().ok().and_then(|exe| {
                    Some(exe.parent()?.join("ComiColorMate-data/ComiColorMate.log"))
                });
                while let Ok(command) = requests.recv() {
                    let Command::Frame(next, view, force, pacing) = command else {
                        source = None;
                        bitmap = None;
                        continue;
                    };
                    if next.window != epoch.window {
                        source = None;
                        bitmap = None;
                    }
                    let started = Instant::now();
                    timing.snapshot_used = false;
                    let result = if foreground(&view) {
                        if !source.as_ref().is_some_and(|s| s.matches(&view)) {
                            drop(source.take());
                            bitmap = None;
                            timing = ReadTiming::default();
                            source = Some(wgc::Source::start(&view));
                        } else if next != epoch && source.as_mut().unwrap().discard_buffered_page()
                        {
                            timing.page_changed(started);
                        }
                        epoch = next;
                        source.as_mut().unwrap().set_pacing(pacing.fast, pacing.scrolling);
                        if !pacing.wait.is_zero() {
                            source.as_ref().unwrap().wait(pacing.wait);
                        }
                        read(
                            source.as_mut().unwrap(),
                            &mut bitmap,
                            &view,
                            force,
                            &mut timing,
                            &report_fault,
                        )
                    } else {
                        Ok(None)
                    };
                    let name = if timing.snapshot_used {
                        "PrintWindow(still WGC page)"
                    } else {
                        source.as_ref().map_or("none", wgc::Source::name)
                    }
                    .to_owned();
                    if started.elapsed() > Duration::from_millis(750) {
                        if let Some(path) = &log {
                            crate::record(
                                path,
                                &format!("slow capture {name} {}ms", started.elapsed().as_millis()),
                            );
                        }
                    }
                    if results
                        .send(Reply {
                            epoch: next,
                            view,
                            name,
                            result,
                            stamp: source.as_ref().map_or(0, wgc::Source::stamp),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            commands,
            replies,
            faults,
            epoch: Epoch::default(),
            pending: false,
            active: false,
            name: "none".into(),
            pacing: Pacing::default(),
            stamp: 0,
            early: None,
        })
    }
    pub fn pending(&self) -> bool {
        self.pending
    }
    pub fn take_fault(&self) -> Option<String> {
        self.faults.try_recv().ok()
    }
    pub fn reset(&mut self) {
        self.epoch.window = self.epoch.window.wrapping_add(1);
        if self.active {
            // Pair the last native request with an actual release, even
            // when that request is still queued and polling stops here.
            self.active = false;
            let _ = self.commands.send(Command::Reset);
        }
    }
    pub fn page_changed(&mut self) {
        self.epoch.page = self.epoch.page.wrapping_add(1);
    }
    pub fn poll(&mut self, view: &View, force: bool) -> Result<Option<Frame>, String> {
        match self.early.take().map_or_else(|| self.replies.try_recv(), Ok) {
            Ok(reply) => {
                self.pending = false;
                if reply.epoch == self.epoch && reply.view == *view && foreground(view) {
                    self.name = reply.name;
                    self.stamp = reply.stamp;
                    return reply.result;
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Err(crate::i18n::tr("画面取得スレッドが終了しました").into()),
        }
        self.request(view, force)?;
        Ok(None)
    }
    /// Asks for a frame unless one is asked for already.
    pub fn request(&mut self, view: &View, force: bool) -> Result<(), String> {
        if !self.pending {
            // Only one frame can be outstanding, and reset enqueues at
            // most one release between frames. No unbounded page queue.
            self.commands
                .send(Command::Frame(self.epoch, view.clone(), force, self.pacing))
                .map_err(|_| crate::i18n::tr("画面取得スレッドが終了しました").to_owned())?;
            self.pending = true;
            self.active = true;
        }
        Ok(())
    }
    /// Sleeps for `limit`, or until the frame asked for is there.
    pub fn wait(&mut self, limit: Duration) {
        if !self.pending || self.early.is_some() {
            std::thread::sleep(limit);
            return;
        }
        match self.replies.recv_timeout(limit) {
            Ok(reply) => self.early = Some(reply),
            Err(RecvTimeoutError::Timeout) => {}
            // The next poll reports it.
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(limit),
        }
    }
}

fn foreground(view: &View) -> bool {
    let mut pid = 0;
    unsafe {
        is_front(view.hwnd) && GetWindowThreadProcessId(view.hwnd, &mut pid) != 0 && pid == view.pid
    }
}

#[derive(Default)]
struct ReadTiming {
    snapshot_due: Option<Instant>,
    last_paint: Option<Instant>,
    snapshot_used: bool,
}
impl ReadTiming {
    fn page_changed(&mut self, now: Instant) {
        // A static new page might already have arrived before the title hook.
        // Allow a fresh WGC frame first. A single source-owned snapshot then
        // recovers that page without creating a new D3D device and session.
        self.snapshot_due = Some(now + Duration::from_millis(300));
    }
    fn allow_paint(&mut self, now: Instant) -> bool {
        if self
            .last_paint
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(250))
        {
            return false;
        }
        self.last_paint = Some(now);
        true
    }
}

fn read(
    source: &mut wgc::Source,
    bitmap: &mut Option<CaptureBitmap>,
    view: &View,
    force: bool,
    timing: &mut ReadTiming,
    report_fault: &Sender<String>,
) -> Result<Option<Frame>, String> {
    let now = Instant::now();
    let next = source.next(view);
    // Send the transition before any potentially blocking PrintWindow call.
    // A stale page reply or a slow fallback must not hide a device fault.
    if let Some(reason) = source.take_fault() {
        let _ = report_fault.send(reason);
    }
    match next {
        Some(Ok(None)) if timing.snapshot_due.is_some_and(|due| now >= due) => {
            if !timing.allow_paint(now) {
                return Ok(None);
            }
            timing.snapshot_used = true;
            let result = paint(bitmap, view, true).map_err(|error| error.to_string());
            // A minimized or temporarily unpaintable reader may recover
            // without producing another WGC frame. Avoid a hot retry loop.
            timing.snapshot_due = if matches!(result, Ok(Some(_))) {
                None
            } else {
                Some(now + Duration::from_secs(2))
            };
            result
        }
        Some(result) => {
            if !matches!(result, Ok(None)) {
                timing.snapshot_due = None;
            }
            result
        }
        None => {
            timing.snapshot_due = None;
            if timing.allow_paint(now) {
                paint(bitmap, view, force).map_err(|error| error.to_string())
            } else {
                Ok(None)
            }
        }
    }
}

fn paint(
    buffer: &mut Option<CaptureBitmap>,
    view: &View,
    need_frame: bool,
) -> std::io::Result<Option<Frame>> {
    use std::io::{Error, ErrorKind};
    if !foreground(view) {
        return Ok(None);
    }
    let mut affinity = 0;
    if unsafe { GetWindowDisplayAffinity(view.hwnd, &mut affinity) } == 0 {
        let error = Error::last_os_error();
        // On older Windows an ordinary, non-layered window may not
        // support this query. Let WGC handle that case on its own.
        return Err(error);
    }
    if affinity != 0 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            crate::i18n::tr("対象ウィンドウはキャプチャを禁止しています"),
        ));
    }
    // Use a source-owned paint, not BitBlt from the desktop. Even if the
    // overlay is opaque this buffer contains only the source application.
    if buffer.as_ref().map(|b| (b.w, b.h)) != Some((view.width, view.height)) {
        *buffer = unsafe { CaptureBitmap::new(view.hwnd, view.width, view.height) };
    }
    let b = buffer
        .as_mut()
        .ok_or_else(|| Error::other(crate::i18n::tr("画面取得用メモリを確保できません")))?;
    b.prepare_paint();
    unsafe {
        SetLastError(0);
        if PrintWindow(view.hwnd, b.dc, 3) == 0 {
            let error = Error::last_os_error();
            return Err(if error.raw_os_error() == Some(0) {
                Error::other(crate::i18n::tr("このウィンドウから画像を取得できません"))
            } else {
                error
            });
        }
        GdiFlush();
    }
    b.painted_frame(need_frame)
}

#[cfg(test)]
mod capture_turn_tests {
    use super::*;

    #[test]
    fn queued_old_frame_is_ignored_and_turns_share_one_window_epoch() {
        let (commands, requests) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        let mut capture = Capture {
            commands,
            replies,
            faults: mpsc::channel().1,
            epoch: Epoch::default(),
            pending: false,
            active: false,
            name: String::new(),
            pacing: Pacing::default(),
            stamp: 0,
            early: None,
        };
        let mut view = View {
            hwnd: 0,
            pid: 0,
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            title: "first".into(),
            kind: ReaderKind::NeeView,
        };
        assert!(capture.poll(&view, true).unwrap().is_none());
        let Command::Frame(old, _, _, _) = requests.recv().unwrap() else {
            panic!("expected frame request");
        };
        for page in 1..=100 {
            capture.page_changed();
            view.title = page.to_string();
        }
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
        results
            .send(Reply {
                epoch: old,
                view: view.clone(),
                name: "previous".into(),
                result: Err("obsolete capture".into()),
                stamp: 0,
            })
            .unwrap();
        assert!(capture.poll(&view, true).unwrap().is_none());
        // Suspend while the fresh request is still waiting in the queue.
        let new = capture.epoch;
        assert_eq!(new.window, old.window);
        assert_ne!(new.page, old.page);
        for _ in 0..100 {
            capture.reset();
        }
        assert_ne!(capture.epoch.window, new.window);
        assert!(matches!(requests.recv(), Ok(Command::Frame(epoch, _, _, _)) if epoch == new));
        assert!(matches!(requests.recv(), Ok(Command::Reset)));
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn waiting_ends_early_only_once_for_each_reply() {
        let (commands, _requests) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        let view = View { hwnd: 0, pid: 0, x: 0, y: 0, width: 640, height: 480, title: String::new(), kind: ReaderKind::NeeView };
        let mut capture = Capture {
            commands,
            replies,
            faults: mpsc::channel().1,
            epoch: Epoch::default(),
            pending: false,
            active: false,
            name: String::new(),
            pacing: Pacing::default(),
            stamp: 0,
            early: None,
        };
        capture.request(&view, false).unwrap();
        results.send(Reply { epoch: capture.epoch, view, name: String::new(), result: Ok(None), stamp: 0 }).unwrap();
        let started = Instant::now();
        capture.wait(Duration::from_secs(20));
        assert!(started.elapsed() < Duration::from_secs(10));
        // Not polled yet: the main loop must not run without a pause until it is.
        let started = Instant::now();
        capture.wait(Duration::from_millis(30));
        assert!(started.elapsed() >= Duration::from_millis(30));
        assert!(capture.early.is_some());
    }

    #[test]
    fn source_paints_remain_rate_limited_across_multiple_turns() {
        let mut timing = ReadTiming::default();
        let now = Instant::now();
        assert!(timing.allow_paint(now));
        for ms in 1..250 {
            let tick = now + Duration::from_millis(ms);
            timing.page_changed(tick);
            assert!(!timing.allow_paint(tick));
            assert_eq!(timing.snapshot_due, Some(tick + Duration::from_millis(300)));
        }
        assert!(timing.allow_paint(now + Duration::from_millis(250)));
    }
}
