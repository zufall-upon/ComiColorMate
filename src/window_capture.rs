//! Windows can block in PrintWindow or a graphics driver. Keep the native
//! handles on one capture thread and never wait for it from the tray thread.
use super::*;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

enum Command {
    Frame(u64, View, bool),
    Reset,
}
struct Reply {
    epoch: u64,
    view: View,
    name: String,
    result: Result<Option<Frame>, String>,
}
pub(super) struct Capture {
    commands: SyncSender<Command>,
    replies: Receiver<Reply>,
    epoch: u64,
    pending: bool,
    pub name: String,
}

impl Capture {
    pub fn new() -> Result<Self, String> {
        let (commands, requests) = mpsc::sync_channel(1);
        let (results, replies) = mpsc::channel();
        std::thread::Builder::new()
            .name("window-capture".into())
            .spawn(move || {
                let mut source: Option<wgc::Source> = None;
                let mut bitmap = None;
                let mut epoch = 0;
                let log = std::env::current_exe().ok().and_then(|exe| {
                    Some(exe.parent()?.join("ComiColorMate-data/ComiColorMate.log"))
                });
                while let Ok(command) = requests.recv() {
                    let Command::Frame(next, view, force) = command else {
                        source = None;
                        bitmap = None;
                        continue;
                    };
                    if next != epoch {
                        source = None;
                        bitmap = None;
                        epoch = next;
                    }
                    let started = Instant::now();
                    let result = if foreground(&view) {
                        if !source.as_ref().is_some_and(|s| s.matches(&view)) {
                            source = Some(wgc::Source::start(&view));
                            bitmap = None;
                        }
                        read(source.as_mut().unwrap(), &mut bitmap, &view, force)
                    } else {
                        Ok(None)
                    };
                    let name = source.as_ref().map_or("none", wgc::Source::name).to_owned();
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
                            epoch,
                            view,
                            name,
                            result,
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
            epoch: 0,
            pending: false,
            name: "none".into(),
        })
    }
    pub fn pending(&self) -> bool {
        self.pending
    }
    pub fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        let _ = self.commands.try_send(Command::Reset);
    }
    pub fn poll(&mut self, view: &View, force: bool) -> Result<Option<Frame>, String> {
        match self.replies.try_recv() {
            Ok(reply) => {
                self.pending = false;
                if reply.epoch == self.epoch && reply.view == *view && foreground(view) {
                    self.name = reply.name;
                    return reply.result;
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Err("画面取得スレッドが終了しました".into()),
        }
        if !self.pending {
            match self
                .commands
                .try_send(Command::Frame(self.epoch, view.clone(), force))
            {
                Ok(()) => self.pending = true,
                Err(mpsc::TrySendError::Full(_)) => {}
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err("画面取得スレッドが終了しました".into())
                }
            }
        }
        Ok(None)
    }
}

fn foreground(view: &View) -> bool {
    let mut pid = 0;
    unsafe {
        GetForegroundWindow() == view.hwnd
            && GetWindowThreadProcessId(view.hwnd, &mut pid) != 0
            && pid == view.pid
    }
}

fn read(
    source: &mut wgc::Source,
    bitmap: &mut Option<CaptureBitmap>,
    view: &View,
    force: bool,
) -> Result<Option<Frame>, String> {
    if let Some(result) = source.next(view) {
        return result;
    }
    match paint(bitmap, view, force) {
        Ok(frame) => Ok(frame),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::PermissionDenied
                && source.try_wgc_after_paint_failure(view)
            {
                if let Some(result) = source.next(view) {
                    return result;
                }
            }
            Err(error.to_string())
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
            "対象ウィンドウはキャプチャを禁止しています",
        ));
    }
    // Use a source-owned paint, not BitBlt from the desktop. Even if the
    // overlay is opaque this buffer contains only the source application.
    if buffer.as_ref().map(|b| (b.w, b.h)) != Some((view.width, view.height)) {
        *buffer = unsafe { CaptureBitmap::new(view.hwnd, view.width, view.height) };
    }
    let b = buffer
        .as_mut()
        .ok_or_else(|| Error::other("画面取得用メモリを確保できません"))?;
    b.prepare_paint();
    unsafe {
        SetLastError(0);
        if PrintWindow(view.hwnd, b.dc, 3) == 0 {
            let error = Error::last_os_error();
            return Err(if error.raw_os_error() == Some(0) {
                Error::other("このウィンドウから画像を取得できません")
            } else {
                error
            });
        }
        GdiFlush();
    }
    b.painted_frame(need_frame)
}
