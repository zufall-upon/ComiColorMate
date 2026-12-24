//! AI loop parts on disk, apart from the main database: one AVI file (MJPEG,
//! JPEG quality 90 frames) per part under ComiColorMate-data/ai-cache/<variant>/,
//! and a small index database beside them (the near-match looks, use order).
//! The main database no longer grows with the parts; this cache has its own
//! budget, the files used longest ago going first.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Disk budget for the parts (user choice, 2026-12-18): about 140,000 whole
/// parts at 0.8 MB (推測 from the q90 test); trimmed to 90 % when passed.
pub const BUDGET: u64 = 100 * 1024 * 1024 * 1024;
/// Free space left on the cache's drive (review 2026-12-19): below it the oldest
/// parts go to make room, and a part is not saved when that is not enough.
const FREE_MIN: u64 = 10 * 1024 * 1024 * 1024;
/// Disk budget for the parts a book export makes, kept apart from the reader's:
/// its oldest files go first. Nothing of the reader's is removed for an export.
const EXPORT_BUDGET: u64 = 20 * 1024 * 1024 * 1024;
/// JPEG quality of the frames: 0.81 MB a whole part, 0.37 MB a face (PSNR 38-39 dB).
const QUALITY: u8 = 90;
/// Bytes of parts on disk, counted once per run (u64::MAX: not yet).
static TOTAL: AtomicU64 = AtomicU64::new(u64::MAX);

/// A key filed in the index as another part's frames instead of its own AVI:
/// "ref <key>", or "fit <key> x y w h x y w h" (moved and scaled from the first
/// rect to the second, screen pixels). Other index entries ("avi") are files.
#[derive(Debug, PartialEq)]
enum Link {
    Same(String),
    Fit(String, [f64; 4], [f64; 4]),
}

impl Link {
    fn parse(entry: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(entry).ok()?;
        let f: Vec<&str> = text.split(' ').collect();
        let n = |i: usize| f.get(i)?.parse::<f64>().ok();
        match (f.first()?, f.get(1)) {
            (&"ref", Some(k)) if f.len() == 2 => Some(Self::Same((*k).to_owned())),
            (&"fit", Some(k)) if f.len() == 10 => Some(Self::Fit((*k).to_owned(), [n(2)?, n(3)?, n(4)?, n(5)?], [n(6)?, n(7)?, n(8)?, n(9)?])),
            _ => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Same(k) => format!("ref {k}"),
            Self::Fit(k, a, t) => format!("fit {k} {} {} {} {} {} {} {} {}", a[0], a[1], a[2], a[3], t[0], t[1], t[2], t[3]),
        }
    }
}

pub struct Cache {
    dir: PathBuf,
    /// motion_cache: key -> b"avi" marker, page_signs: the looks (book "ai-loop").
    pub index: crate::store::Store,
}

impl Cache {
    pub fn open(data: &Path) -> Result<Self, String> {
        let dir = data.join("ai-cache");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let index = crate::store::Store::open(&dir.join("index.sqlite3"))?;
        Ok(Self { dir, index })
    }

    /// The cache under `data` when there is one: looking into it makes nothing.
    pub fn existing(data: &Path) -> Option<Self> {
        data.join("ai-cache").join("index.sqlite3").is_file().then(|| Self::open(data).ok()).flatten()
    }

    fn selected_variant(variant: &str) -> bool {
        variant.rsplit_once("-page-").is_some_and(|(base, id)|
            base.starts_with("ai-loop-") && id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()))
    }

    fn file(&self, key: &str, variant: &str) -> PathBuf {
        let name: String = key.rsplit('/').next().unwrap_or(key).chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let ext = if Self::selected_variant(variant) { "rgb" } else { "avi" };
        self.dir.join(variant).join(format!("{name}.{ext}"))
    }

    /// The part saved under `key` as the tool's raw frames (CCMAL001), marked as used now;
    /// a key filed as a link (see `link`) reads its part's file.
    pub fn read(&self, key: &str, variant: &str) -> Option<Vec<u8>> {
        self.follow(key, variant, true)
    }

    /// `read` without marking it used: which parts go first stays as it was.
    pub fn peek(&self, key: &str, variant: &str) -> Option<Vec<u8>> {
        self.follow(key, variant, false)
    }

    fn follow(&self, key: &str, variant: &str, used: bool) -> Option<Vec<u8>> {
        self.read_file(key, variant, used).or_else(|| match Link::parse(&self.index.peek_motion(key, variant).ok()??)? {
            Link::Same(from) => self.read_file(&from, variant, used),
            Link::Fit(from, at, to) => crate::ai_loop::fit_raw(&self.read_file(&from, variant, used)?, at, to),
        })
    }

    /// Files `key` as a link to the saved part `from` instead of another AVI (user
    /// choice 2026-12-19): the same frames, or (`fit`) moved and scaled from `at` to `to`
    /// on the screen; with the look for near matches. Links lead to a file in one step:
    /// Err when `from` is a fitted link and this one is fitted too (save the frames then).
    pub fn link(&self, key: &str, variant: &str, from: &str, fit: Option<([f64; 4], [f64; 4])>, look: &[u8]) -> Result<(), String> {
        let text = match (self.index.peek_motion(from, variant)?.as_deref().and_then(Link::parse), fit) {
            (None, _) if !self.file(from, variant).exists() => return Err(format!("{from} はありません")),
            (None, None) => Link::Same(from.to_owned()),
            (None, Some((at, to))) => Link::Fit(from.to_owned(), at, to),
            (Some(Link::Fit(..)), Some(_)) => return Err("ずらした保存をさらにずらすので動画で保存します".into()),
            (Some(same @ Link::Same(_)), None) | (Some(same @ Link::Fit(..)), None) => same,
            (Some(Link::Same(root)), Some((at, to))) => Link::Fit(root, at, to),
        }
        .text();
        self.index.put_motion(key, variant, text.as_bytes())?;
        self.index.put_sign(crate::ai_loop::AI_BOOK, key, look)
    }

    fn read_file(&self, key: &str, variant: &str, used: bool) -> Option<Vec<u8>> {
        let p = self.file(key, variant);
        let bytes = std::fs::read(&p).ok()?;
        if Self::selected_variant(variant) {
            crate::ai_loop::decode(&bytes)?;
            return Some(bytes);
        }
        let (w, h, frame_ms, frames) = read_avi(&bytes)?;
        if used {
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&p) {
                let _ = f.set_modified(std::time::SystemTime::now());
            }
        }
        Some(crate::ai_loop::encode_raw(w, h, frame_ms, &frames))
    }

    /// Saves a part (raw frames from the tool) with its look for near matches.
    pub fn put(&self, key: &str, variant: &str, raw: &[u8], look: &[u8]) -> Result<(), String> {
        if Self::selected_variant(variant) { self.put_selected(key, variant, raw, look) }
        else { self.put_inner(key, variant, raw, look) }
    }

    // Do not evict an older result to make room for a replacement which
    // may not finish. Namespaced files only become visible after commit.
    pub fn put_selected(&self, key: &str, variant: &str, raw: &[u8], look: &[u8]) -> Result<(), String> {
        if !Self::selected_variant(variant) || crate::ai_loop::raw_layout(raw).is_none() {
            return Err("invalid selected animation".into());
        }
        if free_bytes(&self.dir).is_some_and(|free| free < FREE_MIN + raw.len() as u64) {
            return Err("ディスクの空きを確保してください".into());
        }
        let p = self.file(key, variant);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, raw).and_then(|()| std::fs::rename(&tmp, &p)).map_err(|e| e.to_string())?;
        self.index.put_motion(key, variant, b"raw")?;
        self.index.put_sign(crate::ai_loop::AI_BOOK, key, look)
    }

    fn put_inner(&self, key: &str, variant: &str, raw: &[u8], look: &[u8]) -> Result<(), String> {
        let (w, h, frame_ms, frames) = crate::ai_loop::decode(raw).ok_or("AI part unreadable")?;
        let avi = write_avi(w, h, frame_ms, &frames)?;
        let need = FREE_MIN + avi.len() as u64;
        if free_bytes(&self.dir).is_some_and(|free| free < need) {
            self.make_room(need);
            if free_bytes(&self.dir).is_some_and(|free| free < need) {
                return Err("ディスクの空きが10GB未満なので保存しません".into());
            }
        }
        let p = self.file(key, variant);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, &avi).and_then(|()| std::fs::rename(&tmp, &p)).map_err(|e| format!("{}: {e}", p.display()))?;
        self.index.put_motion(key, variant, b"avi")?;
        self.index.put_sign(crate::ai_loop::AI_BOOK, key, look)?;
        self.trim(avi.len() as u64);
        Ok(())
    }

    /// Saves a part a book export made, into the export's own cache: no part is
    /// removed to make room on the drive, and only this cache's oldest go past its
    /// budget. (`put` counts the reader's cache, so it is not used here.)
    pub fn keep(&self, key: &str, variant: &str, raw: &[u8], look: &[u8]) -> Result<(), String> {
        self.keep_within(key, variant, raw, look, EXPORT_BUDGET)
    }

    fn keep_within(&self, key: &str, variant: &str, raw: &[u8], look: &[u8], budget: u64) -> Result<(), String> {
        let (w, h, frame_ms, frames) = crate::ai_loop::decode(raw).ok_or("AI part unreadable")?;
        let avi = write_avi(w, h, frame_ms, &frames)?;
        if free_bytes(&self.dir).is_some_and(|free| free < FREE_MIN + avi.len() as u64) {
            return Err("ディスクの空きが10GB未満なので保存しません".into());
        }
        let p = self.file(key, variant);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, &avi).and_then(|()| std::fs::rename(&tmp, &p)).map_err(|e| format!("{}: {e}", p.display()))?;
        self.index.put_motion(key, variant, b"avi")?;
        self.index.put_sign(crate::ai_loop::AI_BOOK, key, look)?;
        let mut all = self.files();
        let mut total: u64 = all.iter().map(|f| f.1).sum();
        all.sort();
        for (_, len, path) in all {
            if total <= budget {
                break;
            }
            if path != p && std::fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
        Ok(())
    }

    /// After an explicit replacement, retire only the old selection's
    /// regular raw parts. Never walk links or remove neighboring caches.
    pub fn retire_selected(&self, id: u64) {
        let suffix = format!("-page-{id:016x}");
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if !name.to_str().is_some_and(|v| Self::selected_variant(v) && v.ends_with(&suffix))
                || !entry.file_type().is_ok_and(|t| t.is_dir()) { continue; }
            let dir = entry.path();
            for part in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let p = part.path();
                if p.extension().is_some_and(|e| e == "rgb" || e == "tmp")
                    && part.file_type().is_ok_and(|t| t.is_file()) {
                    let _ = std::fs::remove_file(p);
                }
            }
            let _ = std::fs::remove_dir(dir);
        }
    }

    /// Parts filed under a page file: (rect in the page's pixels, part key).
    pub fn page_parts(&self, page: &str, variant: &str) -> Vec<([f64; 4], String)> {
        let Some(text) = self.index.peek_motion(page, variant).ok().flatten() else { return Vec::new() };
        String::from_utf8_lossy(&text)
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(' ').collect();
                let n = |i: usize| f.get(i)?.parse::<f64>().ok();
                Some(([n(0)?, n(1)?, n(2)?, n(3)?], f.get(4)?.to_string()))
            })
            .collect()
    }

    /// Files a saved part under a page file too (the newest 200 a page are kept).
    pub fn add_page_part(&self, page: &str, variant: &str, rect: [f64; 4], key: &str) -> Result<(), String> {
        let mut parts: Vec<_> = self.page_parts(page, variant).into_iter().filter(|(_, k)| k != key).collect();
        parts.push((rect, key.to_owned()));
        let skip = parts.len().saturating_sub(200);
        let text: String = parts[skip..].iter().map(|(r, k)| format!("{:.1} {:.1} {:.1} {:.1} {k}\n", r[0], r[1], r[2], r[3])).collect();
        self.index.put_motion(page, variant, text.as_bytes())
    }

    /// The saved parts: (last used, bytes, file).
    fn files(&self) -> Vec<(std::time::SystemTime, u64, PathBuf)> {
        let mut out = Vec::new();
        for v in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(v.path()).into_iter().flatten().flatten() {
                let p = f.path();
                if p.extension().is_some_and(|e| e == "avi") {
                    if let Ok(m) = f.metadata() {
                        out.push((m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), p));
                    }
                }
            }
        }
        out
    }

    /// Deletes the parts used longest ago until the drive has `need` bytes free
    /// (or none are left).
    fn make_room(&self, need: u64) {
        let mut all = self.files();
        all.sort();
        for (_, _, p) in all {
            if free_bytes(&self.dir).is_none_or(|free| free >= need) {
                break;
            }
            let _ = std::fs::remove_file(&p);
        }
        // Counted again on the next save.
        TOTAL.store(u64::MAX, Ordering::Relaxed);
    }

    /// Keeps the parts under BUDGET: the files used longest ago go first.
    fn trim(&self, added: u64) {
        let files = || self.files();
        let mut total = TOTAL.load(Ordering::Relaxed);
        if total == u64::MAX {
            total = files().iter().map(|f| f.1).sum();
        } else {
            total += added;
        }
        if total > BUDGET {
            let mut all = files();
            all.sort();
            total = all.iter().map(|f| f.1).sum();
            for (_, len, p) in all {
                if total <= BUDGET / 10 * 9 {
                    break;
                }
                if std::fs::remove_file(&p).is_ok() {
                    total -= len;
                }
            }
        }
        TOTAL.store(total, Ordering::Relaxed);
    }
}

/// Bytes free for this user on the drive holding `dir`.
pub(crate) fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    // SAFETY: a NUL-terminated path and one out value; the others may be null.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(available)
}

fn fourcc(out: &mut Vec<u8>, tag: &[u8; 4]) {
    out.extend_from_slice(tag);
}
fn u32le(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// An AVI (RIFF, one MJPEG video stream, an idx1 index) of RGB frames.
pub fn write_avi(w: usize, h: usize, frame_ms: u32, frames: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let mut jpegs = Vec::with_capacity(frames.len());
    for f in frames {
        let mut j = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut j, QUALITY)
            .encode(f, w as u32, h as u32, image::ColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        jpegs.push(j);
    }
    let biggest = jpegs.iter().map(Vec::len).max().unwrap_or(0) as u32;
    let n = jpegs.len() as u32;
    let (w32, h32) = (w as u32, h as u32);
    let mut avih = Vec::new();
    for v in [frame_ms * 1000, 0, 0, 0x10, n, 0, 1, biggest, w32, h32, 0, 0, 0, 0] {
        u32le(&mut avih, v); // AVIF_HASINDEX
    }
    let mut strh = Vec::new();
    fourcc(&mut strh, b"vids");
    fourcc(&mut strh, b"MJPG");
    for v in [0, 0, 0, frame_ms.max(1), 1000, 0, n, biggest, u32::MAX, 0] {
        u32le(&mut strh, v); // flags, priority+language, initial frames, scale, rate, start, length, buffer, quality, sample size
    }
    for v in [0u16, 0, w as u16, h as u16] {
        strh.extend_from_slice(&v.to_le_bytes());
    }
    let mut strf = Vec::new();
    for v in [40, w32, h32] {
        u32le(&mut strf, v);
    }
    strf.extend_from_slice(&1u16.to_le_bytes());
    strf.extend_from_slice(&24u16.to_le_bytes());
    fourcc(&mut strf, b"MJPG");
    for v in [w32 * h32 * 3, 0, 0, 0, 0] {
        u32le(&mut strf, v);
    }
    let chunk = |tag: &[u8; 4], body: &[u8]| -> Vec<u8> {
        let mut c = tag.to_vec();
        u32le(&mut c, body.len() as u32);
        c.extend_from_slice(body);
        if body.len() % 2 == 1 {
            c.push(0);
        }
        c
    };
    let list = |kind: &[u8; 4], body: &[u8]| -> Vec<u8> {
        let mut b = kind.to_vec();
        b.extend_from_slice(body);
        chunk(b"LIST", &b)
    };
    let strl = list(b"strl", &[chunk(b"strh", &strh), chunk(b"strf", &strf)].concat());
    let hdrl = list(b"hdrl", &[chunk(b"avih", &avih), strl].concat());
    let mut movi = Vec::new();
    let mut idx = Vec::new();
    for j in &jpegs {
        fourcc(&mut idx, b"00dc");
        u32le(&mut idx, 0x10); // AVIIF_KEYFRAME
        u32le(&mut idx, 4 + movi.len() as u32); // from the "movi" tag
        u32le(&mut idx, j.len() as u32);
        movi.extend_from_slice(&chunk(b"00dc", j));
    }
    let mut body = b"AVI ".to_vec();
    body.extend_from_slice(&hdrl);
    body.extend_from_slice(&list(b"movi", &movi));
    body.extend_from_slice(&chunk(b"idx1", &idx));
    let mut out = Vec::with_capacity(body.len() + 8);
    out.write_all(&chunk(b"RIFF", &body)).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The frames of an AVI written by `write_avi`: (width, height, frame ms, RGB frames).
pub fn read_avi(b: &[u8]) -> Option<(usize, usize, u32, Vec<Vec<u8>>)> {
    let u32at = |i: usize| b.get(i..i + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()));
    if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"AVI " {
        return None;
    }
    let (mut frame_ms, mut frames) = (0u32, Vec::new());
    let mut size = (0, 0);
    // Walks chunks; LIST bodies are entered (their kind skipped).
    let mut i = 12;
    while i + 8 <= b.len() {
        let (tag, len) = (b.get(i..i + 4)?, u32at(i + 4)? as usize);
        let body = i + 8;
        match tag {
            b"LIST" => {
                i = body + 4;
                continue;
            }
            b"avih" => frame_ms = (u32at(body)? / 1000).max(1),
            b"00dc" => {
                let img = image::load_from_memory_with_format(b.get(body..body + len)?, image::ImageFormat::Jpeg).ok()?.to_rgb8();
                size = (img.width() as usize, img.height() as usize);
                frames.push(img.into_raw());
            }
            _ => {}
        }
        i = body + len + len % 2;
    }
    (!frames.is_empty()).then_some((size.0, size.1, frame_ms, frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_read_their_part_without_another_file() {
        let data = std::env::temp_dir().join("opencode").join(format!("ccm-link-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let c = Cache::open(&data).unwrap();
        let (w, h) = (40, 40);
        let frames: Vec<Vec<u8>> = (0..3).map(|k| (0..w * h * 3).map(|i| ((i / 3 % w) * 5 + k * 30) as u8).collect()).collect();
        let raw = crate::ai_loop::encode_raw(w, h, 100, &frames);
        c.put("ai-loop/40x40-a", "v", &raw, b"look").unwrap();
        // The same frames under another key: no new file.
        c.link("ai-loop/40x40-b", "v", "ai-loop/40x40-a", None, b"look").unwrap();
        assert!(!c.file("ai-loop/40x40-b", "v").exists());
        assert_eq!(crate::ai_loop::decode(&c.read("ai-loop/40x40-b", "v").unwrap()).unwrap().3.len(), 3);
        // Moved a pixel and scaled: the frames redrawn (fit_raw keeps their size).
        let fit = Some(([0., 0., 40., 40.], [1., 0., 39., 39.]));
        c.link("ai-loop/39x39-c", "v", "ai-loop/40x40-b", fit, b"look").unwrap();
        assert_eq!(c.index.peek_motion("ai-loop/39x39-c", "v").unwrap().unwrap(), b"fit ai-loop/40x40-a 0 0 40 40 1 0 39 39");
        let (fw, fh, ms, back) = crate::ai_loop::decode(&c.read("ai-loop/39x39-c", "v").unwrap()).unwrap();
        assert_eq!((fw, fh, ms, back.len()), (40, 40, 100, 3));
        let (_, _, _, orig) = crate::ai_loop::decode(&c.read("ai-loop/40x40-a", "v").unwrap()).unwrap();
        assert_ne!(back[0], orig[0]);
        // A fitted link is not fitted again; a link of it keeps its fit.
        assert!(c.link("ai-loop/38x38-d", "v", "ai-loop/39x39-c", fit, b"look").is_err());
        c.link("ai-loop/39x39-e", "v", "ai-loop/39x39-c", None, b"look").unwrap();
        assert!(c.read("ai-loop/39x39-e", "v").is_some());
        // The part gone (trimmed): its links read nothing.
        std::fs::remove_file(c.file("ai-loop/40x40-a", "v")).unwrap();
        assert!(c.read("ai-loop/40x40-b", "v").is_none() && c.read("ai-loop/39x39-c", "v").is_none());
        assert!(c.link("ai-loop/40x40-f", "v", "ai-loop/40x40-a", None, b"look").is_err());
        drop(c);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn an_exports_cache_drops_only_its_own_oldest_parts() {
        let data = std::env::temp_dir().join("opencode").join(format!("ccm-keep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (reader, own) = (Cache::open(&data).unwrap(), Cache::open(&data.join("export-ai")).unwrap());
        let raw = crate::ai_loop::encode_raw(40, 40, 100, &[vec![120; 40 * 40 * 3]]);
        reader.put("ai-loop/40x40-a", "v", &raw, b"look").unwrap();
        own.keep("ai-loop/40x40-b", "v", &raw, b"look").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86_400);
        for path in [reader.file("ai-loop/40x40-a", "v"), own.file("ai-loop/40x40-b", "v")] {
            std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(old).unwrap();
        }
        // Looking leaves the time of use; reading marks it.
        let used = || std::fs::metadata(reader.file("ai-loop/40x40-a", "v")).unwrap().modified().unwrap();
        assert!(reader.peek("ai-loop/40x40-a", "v").is_some());
        assert_eq!(used(), old);
        // Room for one part: the export's older one goes, the reader's stays.
        let one = std::fs::metadata(own.file("ai-loop/40x40-b", "v")).unwrap().len();
        own.keep_within("ai-loop/40x40-c", "v", &raw, b"look", one + one / 2).unwrap();
        assert!(own.peek("ai-loop/40x40-b", "v").is_none() && own.peek("ai-loop/40x40-c", "v").is_some());
        assert!(reader.peek("ai-loop/40x40-a", "v").is_some());
        assert!(reader.read("ai-loop/40x40-a", "v").is_some());
        assert_ne!(used(), old);
        assert!(Cache::existing(&data.join("nothing")).is_none() && !data.join("nothing").exists());
        drop((reader, own));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn the_drive_reports_its_free_space() {
        let free = free_bytes(&std::env::temp_dir()).unwrap();
        assert!(free > 0);
    }

    #[test]
    fn avi_round_trip_keeps_size_timing_and_pictures() {
        let (w, h) = (48, 32);
        let frames: Vec<Vec<u8>> = (0..5).map(|k| (0..w * h * 3).map(|i| ((i / 3 % w) * 4 + k * 20) as u8).collect()).collect();
        let avi = write_avi(w, h, 126, &frames).unwrap();
        let (rw, rh, ms, back) = read_avi(&avi).unwrap();
        assert_eq!((rw, rh, ms, back.len()), (w, h, 126, 5));
        let err: f64 = frames.iter().zip(&back).flat_map(|(a, b)| a.iter().zip(b)).map(|(&x, &y)| (x as f64 - y as f64).abs()).sum::<f64>() / (5 * w * h * 3) as f64;
        assert!(err < 4., "mean error {err}");
    }

    /// Sizes of real parts as AVI (raw files from %TEMP%/opencode/rawparts); run by hand.
    #[test]
    #[ignore]
    fn measure_real_parts() {
        let dir = std::env::temp_dir().join("opencode").join("rawparts");
        for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "raw")) {
            let raw = std::fs::read(e.path()).unwrap();
            let (w, h, ms, frames) = crate::ai_loop::decode(&raw).unwrap();
            let t = std::time::Instant::now();
            let avi = write_avi(w, h, ms, &frames).unwrap();
            let enc = t.elapsed().as_secs_f32();
            std::fs::write(e.path().with_extension("avi"), &avi).unwrap();
            let t = std::time::Instant::now();
            let back = read_avi(&avi).unwrap().3;
            let dec = t.elapsed().as_secs_f32();
            let mse: f64 = frames.iter().zip(&back).flat_map(|(a, b)| a.iter().zip(b)).map(|(&x, &y)| (x as f64 - y as f64).powi(2)).sum::<f64>() / (frames.len() * w * h * 3) as f64;
            println!("MEASURE {} {}x{} raw {:.2} MB avi {:.2} MB psnr {:.1} enc {enc:.2}s dec {dec:.2}s", e.file_name().to_string_lossy(), w, h, raw.len() as f64 / 1e6, avi.len() as f64 / 1e6, 10. * (255f64 * 255. / mse).log10());
        }
    }

    #[test]
    fn saved_part_reads_back_by_key_and_near_look() {
        let dir = std::env::temp_dir().join(format!("ccm-ai-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = Cache::open(&dir).unwrap();
        let (w, h) = (16, 16);
        let raw = crate::ai_loop::encode_raw(w, h, 100, &vec![vec![128u8; w * h * 3]; 3]);
        c.put("ai-loop/16x16-00ff", "v", &raw, b"look").unwrap();
        let back = c.read("ai-loop/16x16-00ff", "v").unwrap();
        let (bw, bh, ms, frames) = crate::ai_loop::decode(&back).unwrap();
        assert_eq!((bw, bh, ms, frames.len()), (16, 16, 100, 3));
        assert!(c.read("ai-loop/16x16-0000", "v").is_none());
        assert_eq!(c.index.peek_motion("ai-loop/16x16-00ff", "v").unwrap().as_deref(), Some(&b"avi"[..]));
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }
}