#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod browser;
#[cfg(any(windows, test))]
mod cover;
mod engine;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod jobs;
#[cfg(windows)]
mod illustration;
#[cfg(windows)]
mod installer;
#[cfg(windows)]
mod layout;
mod page_cache;
#[cfg(windows)]
mod panel_motion;
#[cfg(windows)]
mod panels;
mod portable;
#[cfg(windows)]
mod profile;
#[cfg(windows)]
mod qwen;
mod scene;
mod store;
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
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = exe.parent().ok_or("exe フォルダを取得できません")?;
    let data = parent.join("ComiColorMate-data");
    fs::create_dir_all(&data)
        .map_err(|e| format!("exeの隣に書き込める場所が必要です。{}: {e}", data.display()))?;
    let args: Vec<String> = std::env::args().skip(1).collect();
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
                    "ComiColorMate はすでに起動しています。タスクトレイから操作できます。".into(),
                )
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let runtime = portable::prepare(&data)?;
    if args.iter().any(|arg| arg == "--prepare-only") {
        return Ok(());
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
fn main() {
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
