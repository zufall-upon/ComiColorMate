//! ComiColorMate-Updater.exe: swaps the files while the app is not running.
//! The app copies it to ComiColorMate-data\update\ and starts it from there
//! (src/update.rs), then quits.
//!
//!   --apply=VERSION --from=CURRENT   install the unpacked VERSION
//!   --restore --from=CURRENT         go back to the version before CURRENT
//!   (nothing) or --recover           undo a half-done swap and start the app
//!   --no-restart   start nothing (NeeView-only mode)
//!   --quiet        no message box
//!   --lang=ja|en|zh
//!   -- ARGS        passed on to the app
#![cfg_attr(windows, windows_subsystem = "windows")]

// Some of it is only for the app.
#[cfg(windows)]
#[allow(dead_code)]
mod update_swap;

#[cfg(windows)]
fn main() {
    std::process::exit(windows::main());
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod windows {
    use crate::update_swap::{self as swap, Host, Job, Options, Outcome};
    use std::ffi::c_void;
    use std::io::Write;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::time::Duration;

    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn QueryFullProcessImageNameW(process: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetUserDefaultUILanguage() -> u16;
    }
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *const c_void, text: *const u16, title: *const u16, kind: u32) -> i32;
    }

    /// The full path of every process that lets itself be asked.
    fn processes() -> Vec<(u32, PathBuf)> {
        let mut out = Vec::new();
        // SAFETY: the entry carries its own size; each handle is closed once.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(0x2, 0); // TH32CS_SNAPPROCESS
            if snapshot == -1 {
                return out;
            }
            let mut entry: ProcessEntry = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more != 0 {
                let process = OpenProcess(0x1000, 0, entry.pid); // QUERY_LIMITED_INFORMATION
                if process != 0 {
                    let mut name = vec![0u16; 32768];
                    let mut size = name.len() as u32;
                    if QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut size) != 0 {
                        out.push((entry.pid, std::ffi::OsString::from_wide(&name[..size as usize]).into()));
                    }
                    CloseHandle(process);
                }
                more = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        out
    }

    /// Programs in the app folder, such as ComiColorMate-AiLoop.exe. The update
    /// folder, where this one runs, does not count.
    pub fn running_from(app: &Path) -> Vec<String> {
        let plain = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.into()).to_string_lossy().to_lowercase();
        let inside = format!("{}\\", plain(app));
        let update = format!("{}\\", plain(&swap::update_dir(&app.join(swap::DATA_DIR))));
        processes()
            .into_iter()
            .filter(|(pid, _)| *pid != std::process::id())
            .filter(|(_, exe)| {
                let exe = plain(exe);
                exe.starts_with(&inside) && !exe.starts_with(&update)
            })
            .map(|(_, exe)| exe.file_name().unwrap_or_default().to_string_lossy().into_owned())
            .collect()
    }

    struct Real;

    impl Host for Real {
        fn busy(&mut self, app: &Path) -> Vec<String> {
            running_from(app)
        }
        fn launch(&mut self, app: &Path, args: &[String]) -> std::io::Result<Child> {
            Command::new(app.join(swap::APP_EXE)).args(args).current_dir(app).spawn()
        }
    }

    /// The app folder, from where this EXE is: ComiColorMate-data\update\.
    fn app_folder(exe: &Path) -> Option<PathBuf> {
        let update = exe.parent()?;
        let data = update.parent()?;
        let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name));
        (named(update, "update") && named(data, swap::DATA_DIR)).then(|| data.parent().map(Path::to_path_buf))?
    }

    fn notify(text: &str) {
        let wide = |s: &str| -> Vec<u16> { std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect() };
        // SAFETY: both strings are NUL-terminated and live through the call.
        unsafe {
            MessageBoxW(std::ptr::null(), wide(text).as_ptr(), wide("ComiColorMate").as_ptr(), 0x30 | 0x10000);
        }
    }

    /// The words for an outcome the user has to know about.
    fn message(outcome: &Outcome, lang: usize) -> Option<&'static str> {
        let text = match outcome {
            Outcome::Aborted(_) => [
                "更新を始められなかったため、何も変えずに中止しました。ComiColorMateと補助プログラムを終了してから、もう一度お試しください。",
                "The update could not start, so nothing was changed. Quit ComiColorMate and its helper programs, then try again.",
                "无法开始更新，因此未做任何更改。请退出 ComiColorMate 及其辅助程序后重试。",
            ],
            Outcome::RolledBack(_) => [
                "更新できなかったため、前の版に戻しました。",
                "The update failed, so the previous version was put back.",
                "更新失败，已恢复到之前的版本。",
            ],
            Outcome::Broken(_) => [
                "元に戻しきれませんでした。ComiColorMate-data\\update の backup-v で始まるフォルダーの中身を、ComiColorMateのフォルダーに上書きしてください。",
                "Not everything could be put back. Copy the contents of the backup-v folder in ComiColorMate-data\\update over the ComiColorMate folder.",
                "未能完全恢复。请将 ComiColorMate-data\\update 中 backup-v 开头的文件夹里的内容覆盖到 ComiColorMate 文件夹。",
            ],
            Outcome::Updated | Outcome::Restored | Outcome::Recovered => return None,
        };
        Some(text[lang])
    }

    /// None for arguments this updater does not know.
    pub fn job(args: &[String]) -> Option<Job> {
        let value = |key: &str| args.iter().find_map(|a| a.strip_prefix(key).map(str::to_owned));
        let from = value("--from=").unwrap_or_default();
        if let Some(to) = value("--apply=") {
            Some(Job::Apply { from, to })
        } else if args.iter().any(|a| a == "--restore") {
            Some(Job::Restore { from })
        } else {
            // Also when started by hand, with nothing.
            (args.is_empty() || args.iter().any(|a| a == "--recover")).then_some(Job::Recover)
        }
    }

    pub fn main() -> i32 {
        let mut args: Vec<String> = std::env::args().skip(1).collect();
        let app_args = match args.iter().position(|a| a == "--") {
            Some(at) => args.split_off(at).split_off(1),
            None => Vec::new(),
        };
        let value = |key: &str| args.iter().find_map(|a| a.strip_prefix(key).map(str::to_owned));
        let flag = |key: &str| args.iter().any(|a| a == key);
        let lang = match value("--lang=").as_deref() {
            Some("ja") => 0,
            Some("en") => 1,
            Some("zh") => 2,
            // SAFETY: no arguments.
            _ => match unsafe { GetUserDefaultUILanguage() } & 0x3ff {
                0x11 => 0,
                0x04 => 2,
                _ => 1,
            },
        };
        let Some(job) = job(&args) else {
            return 2;
        };
        let options = Options {
            restart: !flag("--no-restart"),
            app_args,
            quit_wait: Duration::from_secs(60),
            ok_wait: Duration::from_secs(60),
        };
        let Some(app) = std::env::current_exe().ok().and_then(|exe| app_folder(&exe)) else {
            return 2;
        };
        let outcome = swap::run(&app, &job, &options, &mut Real);
        let log = swap::update_dir(&app.join(swap::DATA_DIR)).join("updater.log");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            let _ = writeln!(file, "[{}] {} -> {outcome:?}", time.as_secs(), args.join(" "));
        }
        if !flag("--quiet") {
            if let Some(text) = message(&outcome, lang) {
                notify(text);
            }
        }
        match outcome {
            Outcome::Updated | Outcome::Restored | Outcome::Recovered => 0,
            _ => 1,
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn the_arguments_the_app_passes_name_the_job() {
        use crate::update_swap::Job;
        let job = |args: &[&str]| super::windows::job(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(matches!(job(&["--apply=1.0.1", "--from=1.0.0", "--lang=ja"]), Some(Job::Apply { from, to }) if from == "1.0.0" && to == "1.0.1"));
        assert!(matches!(job(&["--restore", "--from=1.0.0", "--lang=en", "--no-restart"]), Some(Job::Restore { from }) if from == "1.0.0"));
        assert!(matches!(job(&["--recover", "--from=1.0.0", "--lang=zh"]), Some(Job::Recover)));
        assert!(matches!(job(&[]), Some(Job::Recover)));
        assert!(job(&["--help"]).is_none());
    }

    #[test]
    fn helpers_in_the_app_folder_are_seen_but_not_the_update_folder() {
        let app = std::env::temp_dir().join(format!("ccm-helpers-{}", std::process::id()));
        let update = app.join("ComiColorMate-data").join("update");
        std::fs::create_dir_all(&update).unwrap();
        // The loopback ping stands in for a program that keeps running.
        let ping = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32\\ping.exe");
        let mut children: Vec<_> = [app.join("ComiColorMate-AiLoop.exe"), update.join("other.exe")]
            .iter()
            .map(|exe| {
                std::fs::copy(&ping, exe).unwrap();
                Command::new(exe).args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null()).creation_flags(0x0800_0000).spawn().unwrap()
            })
            .collect();
        let seen = super::windows::running_from(&app);
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(seen, ["ComiColorMate-AiLoop.exe"]);
        std::fs::remove_dir_all(app).unwrap();
    }
}
