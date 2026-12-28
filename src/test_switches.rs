//! Switches for measuring on one's own PC: a file `ccm-test.txt` next to the exe,
//! one `name = on` or `name = off` a line (`#` starts a comment), every one on
//! without the file. The running app reads it again within a second of a change,
//! so the same page can be watched with a switch on and then off.
//!
//! - `gpu_motion`: the page motion drawn by Direct3D 11 (off: the CPU, as in v0.7.1).
//!   `gpu-motion-off.txt` next to the exe or CCM_GPU_MOTION=0 also turn it off.
//! - `ai_gpu`: with gpu_motion, the AI parts laid by the GPU too (off: the CPU
//!   draws a patch with AI parts and copies it, as in test4).
//! - `rife`: AI parts' in-between motion from RIFE (off: as in v0.7.1).
//! - `rife_timing`: with RIFE, the AI frames' times from their motion
//!   (interp::retime; off: even times).
//! - `comfy_fast`: the ComfyUI speed-ups (drafts handed uncompressed, key pictures
//!   and uploads in parallel, the finish's tone match made once; off: as in v0.7.1).
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Switches {
    pub gpu_motion: bool,
    pub rife: bool,
    pub comfy_fast: bool,
    pub rife_timing: bool,
    pub ai_gpu: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Self { gpu_motion: true, rife: true, comfy_fast: true, rife_timing: true, ai_gpu: true }
    }
}

impl Switches {
    /// "gpu_motion=on ai_gpu=on rife=on rife_timing=on comfy_fast=off", for the log.
    pub fn line(&self) -> String {
        let w = |b: bool| if b { "on" } else { "off" };
        format!("gpu_motion={} ai_gpu={} rife={} rife_timing={} comfy_fast={}", w(self.gpu_motion), w(self.ai_gpu), w(self.rife), w(self.rife_timing), w(self.comfy_fast))
    }
}

struct Seen {
    checked: Instant,
    stamp: Option<(Option<SystemTime>, bool)>,
    value: Switches,
}
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn beside_exe(name: &str) -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|d| d.join(name))
}

/// The file's text into switches.
pub fn parse(text: &str) -> Switches {
    let mut s = Switches::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim().trim_start_matches('\u{feff}');
        let Some((key, value)) = line.split_once('=') else { continue };
        let on = match value.trim().to_ascii_lowercase().as_str() {
            "on" | "1" | "true" | "yes" => true,
            "off" | "0" | "false" | "no" => false,
            _ => continue,
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "gpu_motion" => s.gpu_motion = on,
            "rife" => s.rife = on,
            "comfy_fast" => s.comfy_fast = on,
            "rife_timing" => s.rife_timing = on,
            "ai_gpu" => s.ai_gpu = on,
            _ => {}
        }
    }
    s
}

/// Whether the numbers are wanted in the log: with a ccm-test.txt only (a line every
/// 2 s of motion would push the rest of the log out within hours).
pub fn measuring() -> bool {
    get();
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|s| s.stamp).is_some_and(|(file, _)| file.is_some())
}

/// The switches now (looked at again at most once a second).
pub fn get() -> Switches {
    let mut guard = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(seen) = guard.as_ref() {
        if seen.checked.elapsed() < Duration::from_secs(1) {
            return seen.value;
        }
    }
    let file = beside_exe("ccm-test.txt");
    let legacy_off = std::env::var("CCM_GPU_MOTION").as_deref() == Ok("0")
        || beside_exe("gpu-motion-off.txt").is_some_and(|f| f.is_file());
    let modified = file.as_ref().and_then(|f| std::fs::metadata(f).ok()).and_then(|m| m.modified().ok());
    let stamp = Some((modified, legacy_off));
    if let Some(seen) = guard.as_mut() {
        if seen.stamp == stamp {
            seen.checked = Instant::now();
            return seen.value;
        }
    }
    let mut value = file.and_then(|f| std::fs::read_to_string(f).ok()).map_or_else(Switches::default, |t| parse(&t));
    if legacy_off {
        value.gpu_motion = false;
    }
    *guard = Some(Seen { checked: Instant::now(), stamp, value });
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_lines() {
        let s = parse("\u{feff}# test\ngpu_motion = off\nRIFE=On # yes\ncomfy_fast: off\nunknown=off\n");
        assert_eq!(s, Switches { gpu_motion: false, rife: true, comfy_fast: true, rife_timing: true, ai_gpu: true });
        assert_eq!(parse("comfy_fast=0").line(), "gpu_motion=on ai_gpu=on rife=on rife_timing=on comfy_fast=off");
    }
}
