#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod ai_cache;
mod ai_loop;
mod ai_window;
#[cfg(windows)]
mod ai_preset_file;
#[cfg(windows)]
mod ai_prompt;
mod animeface;
#[cfg(windows)]
mod app;
#[cfg(windows)]
mod avif;
#[cfg(windows)]
mod balloons;
mod browser;
mod comfy;
mod comfy_progress;
#[cfg(windows)]
mod comfy_window;
#[cfg(any(windows, test))]
mod cover;
#[cfg(windows)]
mod crash;
mod effects;
mod engine;
#[cfg(windows)]
mod export;
#[cfg(windows)]
mod export_job;
mod fast_pack;
mod follow;
mod stray;
#[cfg(any(windows, test))]
mod frame_pool;
#[cfg(windows)]
mod gpu;
#[allow(dead_code)]
mod gif_record;
mod i18n;
#[cfg(windows)]
mod jobs;
#[allow(dead_code)]
mod judge;
#[cfg(windows)]
mod illustration;
mod interp;
#[cfg(windows)]
mod rife;
#[allow(dead_code)]
mod install_progress;
#[allow(dead_code)]
mod meter;
#[cfg(windows)]
mod installer;
#[cfg(any(windows, test))]
mod layout;
mod look;
mod mp4;
mod page_cache;
mod par;
#[cfg(any(windows, test))]
mod palette;
mod prefetch;
mod prebuild_batch;
#[cfg(windows)]
mod panel_motion;
#[cfg(windows)]
mod panels;
mod portable;
#[cfg(windows)]
mod profile;
#[cfg(windows)]
mod lite;
mod npu;
#[cfg(windows)]
mod qwen;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod settings_window;
mod welcome;
mod scene;
mod scene_words;
mod test_switches;
mod scroll;
mod store;
mod webp;
#[cfg(windows)]
mod tar_archive;
#[cfg(windows)]
mod app_update;
#[cfg(windows)]
mod update;
// Some of it is only for the updater.
#[cfg(windows)]
#[allow(dead_code)]
mod update_swap;
#[cfg(windows)]
mod window;

#[cfg(not(windows))]
mod window {
    #[derive(Clone, Debug)]
    pub struct Frame {
        pub width: u32,
        pub height: u32,
        pub rgb: Vec<u8>,
    }
}

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub fn record(path: &Path, text: &str) {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    if fs::metadata(path).is_ok_and(|m| m.len() > 1024 * 1024) {
        let _ = fs::rename(path, path.with_extension("previous.log"));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            f,
            "[{}.{:03}] {text}",
            timestamp.as_secs(),
            timestamp.subsec_millis()
        );
    }
}

fn diagnostic(data: &Path, runtime: &Path) -> Result<String, String> {
    use window::Frame;
    let db = store::Store::open(&data.join("self-test.sqlite3"))?;
    let now = Instant::now();
    let engine = engine::Engine::load(runtime)?;
    let (w, h) = (256usize, 384usize);
    let mut gray = Frame {
        width: w as u32,
        height: h as u32,
        rgb: Vec::with_capacity(w * h * 3),
    };
    let mut cover = gray.clone();
    for y in 0..h {
        for x in 0..w {
            let ink = x % 65 <= 2 || y % 91 <= 2;
            let v = if ink {
                22
            } else {
                ((x * 3 + y / 2) % 180 + 64) as u8
            };
            gray.rgb.extend_from_slice(&[v, v, v]);
            let c = if ink {
                [22; 3]
            } else if x < w / 2 {
                [132, 174, 197]
            } else {
                [206, 134, 92]
            };
            cover.rgb.extend_from_slice(&c);
        }
    }
    let tokens = engine.reference(&cover)?;
    db.put_reference("self-test", "cover-v1", &tokens)?;
    let saved = db
        .reference("self-test")?
        .ok_or("SQLite の参照読み出しに失敗")?;
    let color = engine.colorize(&gray, Some(&saved))?;
    let chromatic = color
        .rgb
        .chunks_exact(3)
        .filter(|p| p[0].abs_diff(p[1]).max(p[1].abs_diff(p[2])) > 3)
        .count();
    if chromatic == 0 || color.rgb.len() != gray.rgb.len() {
        return Err("推論結果に色がありません".into());
    }
    let page = scene::pixel_key(gray.width, gray.height, &gray.rgb);
    db.put_cached("self-test", &page, engine::MODEL_ID, &color.rgb)?;
    let cached = db
        .cached("self-test", &page, engine::MODEL_ID)?
        .ok_or("SQLite のキャッシュがありません")?;
    let error: u64 = cached
        .iter()
        .zip(&color.rgb)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    if cached.len() != color.rgb.len() || error > 6 * cached.len() as u64 {
        return Err("SQLite の色キャッシュの復元に失敗".into());
    }
    Ok(format!(
        "PASS / {} / 色の付いた画素 {} / {:.2} 秒",
        engine.device(),
        chromatic,
        now.elapsed().as_secs_f64()
    ))
}
#[cfg(windows)]
fn message(text: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, title: *const u16, kind: u32) -> i32;
    }
    let t: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "ComiColorMate".encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(0, t.as_ptr(), title.as_ptr(), 0x40);
    }
}
#[cfg(not(windows))]
fn message(text: &str) {
    eprintln!("{text}");
}

fn run() -> Result<(), String> {
    // Windows' display language until the saved choice is read.
    crate::i18n::set(crate::i18n::detect());
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = exe.parent().ok_or("exe フォルダを取得できません")?;
    let data = parent.join("ComiColorMate-data");
    fs::create_dir_all(&data)
        .map_err(|e| crate::i18n::trf("exeの隣に書き込める場所が必要です。\n{}: {}", &[&data.display(), &e]))?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `--command=on|off|toggle|color-*|motion-*|save-*|quit` controls the running
    // instance and exits: 0 sent, 2 not running, 3 unknown command. No dialog,
    // because NeeView scripts run it (neeview-scripts/).
    #[cfg(windows)]
    if let Some(command) = args.iter().enumerate().find_map(|(i, a)| {
        a.strip_prefix("--command=").map(str::to_owned)
            .or_else(|| (a == "--command").then(|| args.get(i + 1).cloned().unwrap_or_default()))
    }) {
        if command == "pages" {
            // NeeView's OnPageChanged.nvjs: hand over the page list, never start the app.
            let pid = window::caller().map_or(0, |(pid, _)| pid);
            let pages = prefetch::Pages::from_args(pid, &args);
            std::process::exit(match window::send_pages(&pages.encode()) {
                Ok(true) => 0,
                Ok(false) => 2,
                Err(_) => 3,
            });
        }
        std::process::exit(match window::send_command(&command) {
            Ok(true) => 0,
            Ok(false) => start_with(&command),
            Err(_) => 3,
        });
    }
    if args.iter().any(|arg| arg == "--cpu") {
        std::env::set_var("COMICOLORMATE_CPU_ONLY", "1");
    }
    #[cfg(windows)]
    let _instance = {
        use std::os::windows::fs::OpenOptionsExt;
        match OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .share_mode(0)
            .open(data.join("running.lock"))
        {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(32) => {
                return Err(
                    crate::i18n::tr("ComiColorMate はすでに起動しています。タスクトレイから操作できます。").into(),
                )
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let runtime = portable::prepare(&data)?;
    if args.iter().any(|arg| arg == "--prepare-only") {
        return Ok(());
    }
    #[cfg(windows)]
    if args.iter().any(|arg| arg == "--gpu-motion-check") {
        let report = crate::window::gpu_motion_check();
        fs::write(data.join("gpu-motion-check.txt"), report.as_bytes()).map_err(|e| e.to_string())?;
        return if report.starts_with("PASS") { Ok(()) } else { Err(report) };
    }
    if args.iter().any(|arg| arg == "--self-test") {
        let outcome = diagnostic(&data, &runtime);
        let report = match &outcome {
            Ok(s) => s.clone(),
            Err(e) => format!("FAIL / {e}"),
        };
        fs::write(data.join("self-test.txt"), report.as_bytes()).map_err(|e| e.to_string())?;
        return outcome.map(|_| ());
    }
    #[cfg(windows)]
    {
        app::run(&data, runtime)
    }
    #[cfg(not(windows))]
    {
        Err("画面着色はWindows専用です。".into())
    }
}
/// `--command` without a running instance: a command that turns something on
/// starts ComiColorMate and then sends it (a toggle becomes "on"). Others do
/// nothing. Returns the exit code.
#[cfg(windows)]
fn start_with(command: &str) -> i32 {
    use std::time::Duration;
    let on = match command {
        "on" | "toggle" => "on",
        "color-on" | "color-toggle" => "color-on",
        "motion-on" | "motion-toggle" => "motion-on",
        _ => return 2,
    };
    let Ok(exe) = std::env::current_exe() else { return 2 };
    let Some(dir) = exe.parent() else { return 2 };
    // Started for the calling program (a NeeView script, say): only its windows
    // are followed (see Platform::set_only_exe). Shells pass no restriction.
    let mut app = std::process::Command::new(&exe);
    if let Some((pid, caller)) = window::caller() {
        app.arg(format!("--only={caller}")).arg(format!("--caller-pid={pid}"));
    }
    if app.current_dir(dir).spawn().is_err() {
        return 2;
    }
    // The tray window appears once the app is up; then give it a moment to
    // find the reader in front, whose book the setting belongs to.
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(200));
        if window::instance_running() {
            std::thread::sleep(Duration::from_millis(1500));
            return if window::send_command(on) == Ok(true) { 0 } else { 2 };
        }
    }
    2
}

fn main() {
    // The AI parts made in ComfyUI: this exe as the app's child, before anything
    // that only the app itself does (data folder, instance lock, messages).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == comfy::FLAG) {
        std::process::exit(comfy::serve(&args[1..]));
    }
    if args.first().is_some_and(|a| a == npu::FLAG) {
        std::process::exit(npu::serve(&args[1..]));
    }
    #[cfg(windows)]
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        crash::watch(&dir.join("ComiColorMate-data/ComiColorMate.log"));
    }
    if let Err(e) = run() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                record(&dir.join("ComiColorMate-data/ComiColorMate.log"), &e);
            }
        }
        if !std::env::args().any(|arg| arg == "--self-test") {
            message(&e);
        }
        std::process::exit(1);
    }
}
