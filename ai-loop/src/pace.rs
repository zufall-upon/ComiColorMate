//! When the quick AniSora path must rest between GPU calls. By default it does not; it does
//! with the gentle setting, without the Vulkan FFN, and on a card that failed at full pace:
//! a GPU error, or a PC that went down while parts were being made (gpu-rest.txt in the pack
//! folder then names the card; deleting the file tries full pace again).
use std::fs::File;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const REST: &str = "gpu-rest.txt";
const RUNNING: &str = "gpu-running.txt";

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

/// When this PC started, in seconds since 1970.
fn booted() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    now.saturating_sub(unsafe { GetTickCount64() } / 1000)
}

/// The clock may be set a little in between.
fn same_start(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= 120
}

fn read(path: &Path) -> Option<(u64, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let (boot, gpu) = text.trim_end().split_once(' ')?;
    Some((boot.parse().ok()?, gpu.to_owned()))
}

fn write(path: &Path, flags: u32, boot: u64, gpu: &str) -> Option<File> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let mut f = File::options().write(true).create(true).truncate(true).custom_flags(flags).open(path).ok()?;
    writeln!(f, "{boot} {gpu}").ok()?;
    f.sync_all().ok()?; // It has to outlast a power cut.
    Some(f)
}

/// This card failed at full pace before.
pub fn must_rest(dir: &Path, gpu: &str) -> bool {
    let boot = booted();
    let running = dir.join(RUNNING);
    if let Some((was, card)) = read(&running) {
        // Windows removes the mark however the worker ends; only a PC that went down leaves it.
        if !same_start(was, boot) {
            write(&dir.join(REST), 0, was, &card);
            let _ = std::fs::remove_file(&running);
        }
    }
    read(&dir.join(REST)).is_some_and(|(_, card)| card == gpu || card == "*")
}

/// The GPU failed: rest from now on. (When the worker itself went down with it, the app
/// writes the file: note_gpu_crash in src/ai_loop.rs, with `*` for the card.)
pub fn failed(dir: &Path, gpu: &str, error: &str) {
    if ["887A0005", "887A0006", "887A0007", "FFN BLOCK"].iter().any(|c| error.to_ascii_uppercase().contains(c)) {
        write(&dir.join(REST), 0, booted(), gpu);
    }
}

/// Marks a run at full pace while it lasts.
pub struct Running {
    _mark: Option<File>,
}
impl Running {
    pub fn start(dir: &Path, gpu: &str) -> Self {
        const DELETE_ON_CLOSE: u32 = 0x0400_0000;
        Self { _mark: write(&dir.join(RUNNING), DELETE_ON_CLOSE, booted(), gpu) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_rests_only_after_the_pc_went_down_or_the_gpu_failed() {
        let dir = std::env::temp_dir().join(format!("ccm-pace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let card = "Some Card 16GB";
        assert!(!must_rest(&dir, card));
        let running = Running::start(&dir, card);
        assert!(dir.join(RUNNING).exists() && !must_rest(&dir, card));
        drop(running);
        assert!(!dir.join(RUNNING).exists() && !must_rest(&dir, card));
        // The PC started again with the mark still there.
        drop(write(&dir.join(RUNNING), 0, booted() - 3600, card));
        assert!(must_rest(&dir, card) && !dir.join(RUNNING).exists());
        assert!(must_rest(&dir, card) && !must_rest(&dir, "Another Card"));
        std::fs::remove_file(dir.join(REST)).unwrap();
        assert!(!must_rest(&dir, card));
        failed(&dir, card, "stopped (GPU wanted)");
        assert!(!must_rest(&dir, card));
        for error in ["HRESULT 0x887a0006", "FFN block 7 failed"] {
            failed(&dir, card, error);
            assert!(must_rest(&dir, card));
            std::fs::remove_file(dir.join(REST)).unwrap();
        }
        std::fs::write(dir.join(REST), "0 *\n").unwrap();
        assert!(must_rest(&dir, card));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
