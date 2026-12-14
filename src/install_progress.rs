//! Progress of a pack download, read from the file the install script writes
//! (`stage=…` lines). While a file downloads, the script names it and the app
//! measures its size, so the script needs no progress loop of its own.
use crate::i18n::{tr, trf};

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Starting,
    Check,
    Download,
    Verify,
    Extract,
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    /// 0 when unknown.
    pub total: u64,
    /// Bytes per second while downloading, once measured.
    pub speed: Option<f64>,
}

impl Progress {
    /// 0..=1000, or None when the stage has no measure.
    pub fn permille(&self) -> Option<u16> {
        matches!(self.stage, Stage::Download | Stage::Verify | Stage::Extract)
            .then_some(())
            .filter(|_| self.total > 0)
            .map(|_| (self.done.min(self.total) * 1000 / self.total) as u16)
    }

    /// One line for the setup tab, e.g.
    /// "ダウンロード中 512 / 1,065 MB（48%）・8.2 MB/s・残り約1分".
    pub fn text(&self, steps: bool) -> String {
        let mb = |b: u64| group(b / 1_000_000);
        let percent = self.permille().map(|p| trf("（{}%）", &[&(p / 10)])).unwrap_or_default();
        let step = |n: u8, name: &'static str| if steps { format!("{n}/2 {}", tr(name)) } else { tr(name).to_owned() };
        match self.stage {
            Stage::Starting => tr("準備中…").into(),
            Stage::Check => tr("取得済みのファイルを確認中…").into(),
            Stage::Download => {
                let mut s = if self.total > 0 {
                    format!("{} {} / {} MB{percent}", step(1, "ダウンロード中"), mb(self.done), mb(self.total))
                } else {
                    format!("{} {} MB", step(1, "ダウンロード中"), mb(self.done))
                };
                if let Some(speed) = self.speed.filter(|s| *s > 1.) {
                    s += &trf("・{} MB/s", &[&format!("{:.1}", speed / 1e6)]);
                    if self.total > self.done {
                        s += &trf("・残り約{}", &[&duration((self.total - self.done) as f64 / speed)]);
                    }
                }
                s
            }
            Stage::Verify => format!("{} {} / {} MB{percent}{}", step(1, "ダウンロード中"), mb(self.done), mb(self.total), tr("・確認中")),
            Stage::Extract => format!("{} {} / {} MB{percent}", step(2, "展開・確認中"), mb(self.done), mb(self.total)),
            Stage::Finish => tr("仕上げ中…").into(),
        }
    }
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn duration(seconds: f64) -> String {
    let s = seconds.max(1.).round() as u64;
    if s < 60 {
        trf("{}秒", &[&s])
    } else if s < 3600 {
        trf("{}分", &[&s.div_ceil(60)])
    } else {
        trf("{}時間{}分", &[&(s / 3600), &((s % 3600) / 60)])
    }
}

/// Parses the script's lines. Unknown or half-written files give None.
pub fn parse(text: &str) -> Option<(Stage, Option<PathBuf>, u64, u64)> {
    let mut stage = None;
    let (mut file, mut base, mut done, mut total) = (None, 0, 0, 0);
    for line in text.lines() {
        let Some((k, v)) = line.trim().split_once('=') else { continue };
        let num = || v.trim().parse::<u64>().ok();
        match k.trim() {
            "stage" => {
                stage = Some(match v.trim() {
                    "check" => Stage::Check,
                    "download" => Stage::Download,
                    "verify" => Stage::Verify,
                    "extract" => Stage::Extract,
                    "finish" => Stage::Finish,
                    _ => return None,
                })
            }
            "file" if !v.trim().is_empty() => file = Some(PathBuf::from(v.trim())),
            "base" => base = num()?,
            "done" => done = num()?,
            "total" => total = num()?,
            _ => {}
        }
    }
    let stage = stage?;
    Some((stage, file, if stage == Stage::Download { base } else { done }, total))
}

/// Polls the progress file and measures the download speed.
pub struct Tracker {
    path: PathBuf,
    last: Progress,
    sample: Option<(Instant, u64)>,
}

impl Tracker {
    pub fn new(path: PathBuf) -> Self {
        let _ = std::fs::remove_file(&path);
        Self { path, last: Progress { stage: Stage::Starting, done: 0, total: 0, speed: None }, sample: None }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn progress(&self) -> Progress {
        self.last
    }
    pub fn poll(&mut self) -> Progress {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return self.last };
        let Some((stage, file, mut done, total)) = parse(&text) else { return self.last };
        if stage == Stage::Download {
            done += file.and_then(|f| std::fs::metadata(f).ok()).map_or(0, |m| m.len());
        }
        let now = Instant::now();
        let mut speed = if stage == Stage::Download { self.last.speed } else { None };
        match self.sample {
            Some((at, bytes)) if stage == Stage::Download && now - at >= Duration::from_secs(1) => {
                let rate = done.saturating_sub(bytes) as f64 / (now - at).as_secs_f64();
                speed = Some(speed.map_or(rate, |old| old * 0.6 + rate * 0.4));
                self.sample = Some((now, done));
            }
            Some(_) if stage == Stage::Download => {}
            _ => self.sample = (stage == Stage::Download).then_some((now, done)),
        }
        self.last = Progress { stage, done, total, speed };
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_script_lines() {
        let (stage, file, done, total) = parse("stage=download\nfile=C:\\x\\a.zip\nbase=10\ntotal=100").unwrap();
        assert_eq!((stage, done, total), (Stage::Download, 10, 100));
        assert_eq!(file.unwrap(), PathBuf::from("C:\\x\\a.zip"));
        assert_eq!(parse("stage=extract\ndone=5\ntotal=10").unwrap().2, 5);
        assert!(parse("stage=dow").is_none());
        assert!(parse("").is_none());
    }

    #[test]
    fn describes_the_progress() {
        let p = Progress { stage: Stage::Download, done: 512_000_000, total: 1_065_000_000, speed: Some(8e6) };
        assert_eq!(p.permille(), Some(480));
        assert_eq!(p.text(true), "1/2 ダウンロード中 512 / 1,065 MB（48%）・8.0 MB/s・残り約2分");
        let p = Progress { stage: Stage::Extract, done: 1, total: 4, speed: None };
        assert_eq!(p.text(true), "2/2 展開・確認中 0 / 0 MB（25%）");
        assert_eq!(Progress { stage: Stage::Starting, done: 0, total: 0, speed: None }.text(false), "準備中…");
    }

    #[test]
    fn measures_a_growing_download() {
        let dir = std::env::temp_dir().join(format!("ccm-progress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("part");
        std::fs::write(&file, vec![0u8; 1000]).unwrap();
        let mut t = Tracker::new(dir.join("progress.txt"));
        std::fs::write(t.path(), format!("stage=download\nfile={}\nbase=24\ntotal=2048", file.display())).unwrap();
        let p = t.poll();
        assert_eq!((p.done, p.total), (1024, 2048));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
