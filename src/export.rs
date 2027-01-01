//! Colored book export: a new .zip or .cbz, or a folder of page files, made from a zip,
//! cbz, rar, cbr, 7z or cb7 book or an image folder. The original is only read. Finished pages wait in a work folder, so a stopped
//! export goes on where it was, and the result gets its final name only when it
//! is complete. How a page is drawn is a `Render`, how it is colored a
//! `Colorize`, where its motion comes from an `Analyze`: all can be replaced
//! (tests use fakes, CPU only). Pages drawn anew are WebP: a still picture, or
//! an endless animation when something on the page moves.

use crate::{ai_loop::Part, panel_motion::Cue, panel_motion::Tuning, scene, webp, window::Frame, window::PageMotion};
use image::{imageops, io::Limits, io::Reader as ImageReader, ImageFormat};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use zip::{write::FileOptions, CompressionMethod, ZipArchive, ZipWriter};

const MAX_ENTRIES: usize = 20_000;
const MAX_ENTRY: u64 = 256 << 20;
const MAX_PIXELS: u64 = 60_000_000;
/// This many colorizing failures in a row end the export: the colorizer itself
/// is in trouble then, and the book would come out mostly uncolored.
const FAILURES_IN_A_ROW: usize = 5;
/// Pages in a row whose AI parts fail that end the export: each try takes
/// minutes, and the tool or its model is then in trouble.
const AI_FAILURES_IN_A_ROW: usize = 3;
const LOWEST_QUALITY: u8 = 40;
/// The time between the frames of an animated page (ms): the smallest quality
/// choice has fewer, to stay light.
fn frame_ms(quality: u8) -> u32 {
    if quality > QUALITIES[2] { 33 } else { 80 }
}
/// WebP (and JPEG) quality choices, best first.
pub const QUALITIES: [u8; 3] = [92, 85, 75];
/// The one chosen at first.
pub const FIRST_QUALITY: usize = 2;
/// Largest size of one colored page in bytes; 0 is no limit.
pub const LIMITS: [u64; 4] = [0, 2 << 20, 1 << 20, 512 << 10];

/// Where the pages go. The page files are the same either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// One new .zip.
    Book,
    /// A new folder with one file per page.
    Files,
    /// One new .cbz: the same file under the name readers of comics look for.
    Cbz,
}

impl Output {
    fn extension(self) -> &'static str {
        match self {
            Self::Book => ".zip",
            Self::Cbz => ".cbz",
            Self::Files => "",
        }
    }
}

#[derive(Debug)]
pub enum Fault {
    Stopped,
    /// This page cannot be drawn: it stays as it is and counts as failed. From `run`: the
    /// book cannot be read.
    Page(String),
    /// Coloring failed. The page stays as it is; several in a row end the export.
    Colorizer(String),
    /// The AI's GPU or server gave out: nothing more is started, no other book either.
    Ai(String),
    Fatal(String),
}

/// A page as it goes into the result.
#[derive(Default)]
pub struct Drawn {
    /// Its new file (extension and bytes). None: the page goes in as it is.
    pub page: Option<(&'static str, Vec<u8>)>,
    pub colored: bool,
    pub moving: bool,
    pub over_limit: bool,
    /// It has motion, which does not fit in the size limit: it goes in still.
    pub held_still: bool,
    /// Its motion could not be worked out: it goes in still.
    pub unanalyzed: bool,
    /// The animation holds AI parts.
    pub ai: bool,
    /// Some of its AI parts could not be made: it is made again when the export goes on.
    pub ai_missed: bool,
}

pub trait Render {
    fn render(&mut self, name: &str, original: &[u8]) -> Result<Drawn, Fault>;
}

pub trait Colorize {
    /// A monochrome page (or a spread with a monochrome half) in the book's
    /// colors, at the same size.
    fn colorize(&mut self, page: Arc<Frame>, info: &scene::Scene) -> Result<Frame, Fault>;
}

/// Where the motion of a page comes from.
pub trait Analyze {
    /// The cues of one page on its own, in its pixels; empty: nothing moves. `name`: its
    /// name in the book.
    fn cues(&mut self, name: &str, page: Arc<Frame>) -> Result<Vec<Cue>, Fault>;
    /// AI loop parts for the page, saved or made now, played over its cues.
    fn parts(&mut self, _page: &Shown, _cues: &[Cue]) -> Result<AiParts, Fault> {
        Ok(AiParts::default())
    }
}

/// A moving page as its AI parts are wanted.
pub struct Shown<'a> {
    /// Its name in the book.
    pub name: &'a str,
    /// The page as it is in the book, and as it goes into the result (colored).
    pub original: &'a Arc<Frame>,
    pub drawn: &'a Arc<Frame>,
    /// It was in color from the start.
    pub color_picture: bool,
}

#[derive(Default)]
pub struct AiParts {
    pub parts: Vec<Part>,
    /// How many parts the page should have.
    pub planned: usize,
    /// How strongly they show, where the page has a choice of its own (percent).
    pub blend: Option<u8>,
}

/// Monochrome pages are colored; with `motion`, pages with something that moves
/// become animations.
pub struct Pages<'a, C> {
    pub colorize: C,
    pub quality: u8,
    pub limit: u64,
    pub motion: Option<Box<dyn Analyze + 'a>>,
    pub stop: &'a AtomicBool,
    /// Pages in a row whose motion could not be worked out.
    pub unanalyzed: usize,
    /// Pages in a row whose AI parts failed.
    pub ai_failures: usize,
}

/// The tries to fit a moving page in the limit: quality and time between frames
/// (ms). The resolution stays; a page that fits in none goes in still.
fn tries(quality: u8) -> Vec<(u8, u32)> {
    let mut tries = vec![(quality, frame_ms(quality)), (quality, 80), (quality.saturating_sub(20).max(LOWEST_QUALITY), 80), (LOWEST_QUALITY, 120), (LOWEST_QUALITY, 200)];
    tries.dedup();
    tries
}

enum Animated {
    Fits(Vec<u8>),
    TooLarge,
    /// Nothing on the page changes over the loop.
    Still,
}

impl<C: Colorize> Pages<'_, C> {
    fn animate(&self, motion: &mut PageMotion, width: u32, height: u32) -> Result<Animated, Fault> {
        let period = motion.period();
        let length = period.as_millis() as u32;
        let mut picture = Vec::new();
        for (quality, frame_ms) in tries(self.quality) {
            let count = ((length + frame_ms / 2) / frame_ms).max(2);
            let mut animation = webp::Animation::new(width, height, quality).map_err(Fault::Page)?;
            let mut moved = false;
            for k in 0..count {
                if self.stop.load(Ordering::Acquire) {
                    return Err(Fault::Stopped);
                }
                moved |= motion.frame(period * k / count, &mut picture);
                animation.add(&picture, (u64::from(length) * u64::from(k) / u64::from(count)) as u32).map_err(Fault::Page)?;
                // Leave the frame workers to the motion on screen in between, as the
                // AI drafts do.
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            if !moved {
                return Ok(Animated::Still);
            }
            let bytes = animation.finish(length).map_err(Fault::Page)?;
            if self.limit == 0 || bytes.len() as u64 <= self.limit {
                return Ok(Animated::Fits(bytes));
            }
        }
        Ok(Animated::TooLarge)
    }

    fn still(&self, frame: &Frame) -> Result<(&'static str, Vec<u8>, bool), Fault> {
        // WebP ends at MAX_SIDE; a longer strip stays a JPEG.
        let wide = frame.width.max(frame.height) > webp::MAX_SIDE;
        let mut quality = self.quality;
        loop {
            let bytes = if wide { jpeg(frame, quality) } else { webp::still(frame.width, frame.height, &frame.rgb, quality) }
                .map_err(Fault::Page)?;
            let over_limit = self.limit > 0 && bytes.len() as u64 > self.limit;
            if !over_limit || quality <= LOWEST_QUALITY {
                return Ok((if wide { "jpg" } else { "webp" }, bytes, over_limit));
            }
            quality = quality.saturating_sub(10).max(LOWEST_QUALITY);
        }
    }
}

impl<C: Colorize> Render for Pages<'_, C> {
    fn render(&mut self, name: &str, original: &[u8]) -> Result<Drawn, Fault> {
        let mut drawn = Drawn::default();
        let Some(page) = decode_page(original).map_err(Fault::Page)? else {
            return Ok(drawn);
        };
        let Some(info) = scene::inspect(page.width, page.height, &page.rgb) else {
            return Ok(drawn);
        };
        let mixed = f64::from(page.width) / f64::from(page.height) >= 1.14 && info.left_color != info.right_color;
        drawn.colored = !info.blank && (!info.is_color || mixed);
        // A page already in color is only drawn anew when it moves.
        if info.blank || (!drawn.colored && self.motion.is_none()) {
            return Ok(drawn);
        }
        let (width, height) = (page.width, page.height);
        let page = Arc::new(page);
        let shown = if drawn.colored {
            let colored = self.colorize.colorize(Arc::clone(&page), &info)?;
            if (colored.width, colored.height) != (width, height) {
                return Err(Fault::Colorizer("the colored page has another size".into()));
            }
            Arc::new(colored)
        } else {
            Arc::clone(&page)
        };
        if let Some(motion) = &mut self.motion {
            // The reader analyses pages as they are, before coloring; so does this.
            match motion.cues(name, Arc::clone(&page)) {
                Ok(cues) => {
                    self.unanalyzed = 0;
                    let fits = width.max(height) <= webp::MAX_SIDE;
                    let mut parts = Vec::new();
                    // Drawn with the page's own blend until it is done.
                    let mut _own = None;
                    if fits && !cues.is_empty() {
                        match motion.parts(&Shown { name, original: &page, drawn: &shown, color_picture: info.is_color }, &cues) {
                            Ok(made) => {
                                drawn.ai_missed = made.parts.len() < made.planned;
                                if made.planned > 0 && !drawn.ai_missed {
                                    self.ai_failures = 0;
                                }
                                _own = made.blend.map(|ai_blend| Tuning { ai_blend, ..Tuning::current() }.apply());
                                parts = made.parts;
                            }
                            Err(Fault::Page(_)) => drawn.ai_missed = true,
                            Err(other) => return Err(other),
                        }
                        self.ai_failures += usize::from(drawn.ai_missed);
                        if self.ai_failures >= AI_FAILURES_IN_A_ROW {
                            return Err(Fault::Fatal(crate::i18n::tr("AI生成が続けて失敗したため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。").into()));
                        }
                    }
                    let ai = !parts.is_empty();
                    let moving = if cues.is_empty() || !fits { None } else { PageMotion::new(&shown.rgb, width, height, &cues, parts) };
                    if let Some(mut moving) = moving {
                        match self.animate(&mut moving, width, height)? {
                            Animated::Fits(bytes) => {
                                drawn.page = Some(("webp", bytes));
                                drawn.moving = true;
                                drawn.ai = ai;
                                return Ok(drawn);
                            }
                            Animated::TooLarge => drawn.held_still = true,
                            Animated::Still => {}
                        }
                    }
                }
                Err(Fault::Page(error)) => {
                    self.unanalyzed += 1;
                    if self.unanalyzed >= FAILURES_IN_A_ROW {
                        return Err(Fault::Fatal(error));
                    }
                    drawn.unanalyzed = true;
                }
                Err(other) => return Err(other),
            }
        }
        if drawn.colored {
            let (extension, bytes, over_limit) = self.still(&shown)?;
            drawn.page = Some((extension, bytes));
            drawn.over_limit = over_limit;
        }
        Ok(drawn)
    }
}

fn jpeg(frame: &Frame, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(&frame.rgb, frame.width, frame.height, image::ColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// A page at its own size. None: a kind that is kept as it is (GIF, BMP, animated).
pub fn decode_page(bytes: &[u8]) -> Result<Option<Frame>, String> {
    if crate::avif::is_avif(bytes) {
        return crate::avif::decode(bytes, u32::MAX, MAX_PIXELS)?
            .ok_or_else(|| "unsupported image size".into())
            .map(Some);
    }
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    match format {
        ImageFormat::Jpeg => {}
        ImageFormat::Png if !animated_png(bytes) => {}
        ImageFormat::WebP if !(bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|f| f & 2 != 0)) => {}
        _ => return Ok(None),
    }
    let open = || ImageReader::with_format(Cursor::new(bytes), format);
    let (width, height) = open().into_dimensions().map_err(|e| e.to_string())?;
    if width < 8 || height < 8 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err("unsupported image size".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(30_000);
    limits.max_image_height = Some(30_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    let mut reader = open();
    reader.limits(limits);
    let mut image = reader.decode().map_err(|e| e.to_string())?;
    // The page drawn anew carries no EXIF: turn the pixels as viewers show them.
    if format == ImageFormat::Jpeg {
        image = match orientation(bytes) {
            2 => image.fliph(),
            3 => image.rotate180(),
            4 => image.flipv(),
            5 => image.rotate90().fliph(),
            6 => image.rotate90(),
            7 => image.rotate270().fliph(),
            8 => image.rotate270(),
            _ => image,
        };
    }
    let rgb = if image.color().has_alpha() {
        // Transparent parts are paper.
        let mut paper = image::RgbaImage::from_pixel(image.width(), image.height(), image::Rgba([255; 4]));
        imageops::overlay(&mut paper, &image.into_rgba8(), 0, 0);
        image::DynamicImage::ImageRgba8(paper).into_rgb8()
    } else {
        image.into_rgb8()
    };
    let (width, height) = rgb.dimensions();
    Ok(Some(Frame { width, height, rgb: rgb.into_raw() }))
}

fn animated_png(bytes: &[u8]) -> bool {
    let mut at = 8;
    while let Some(head) = bytes.get(at..at + 8) {
        match &head[4..8] {
            b"acTL" => return true,
            b"IDAT" => return false,
            _ => {}
        }
        at = at.saturating_add(12 + u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize);
    }
    false
}

/// The EXIF orientation of a JPEG (1 when it has none).
fn orientation(bytes: &[u8]) -> u16 {
    let mut at = 2;
    while let Some(&[0xff, marker, a, b]) = bytes.get(at..at + 4) {
        let length = usize::from(u16::from_be_bytes([a, b]));
        if marker == 0xda || length < 2 {
            break;
        }
        if marker == 0xe1 {
            if let Some(tiff) = bytes.get(at + 4..at + 2 + length).and_then(|s| s.strip_prefix(b"Exif\0\0")) {
                return tiff_orientation(tiff).unwrap_or(1);
            }
        }
        at += 2 + length;
    }
    1
}

fn tiff_orientation(tiff: &[u8]) -> Option<u16> {
    let little = tiff.get(..2)? == b"II";
    let short = |at: usize| {
        let b = [*tiff.get(at)?, *tiff.get(at + 1)?];
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let long = |at: usize| {
        let (a, b) = (u32::from(short(at)?), u32::from(short(at + 2)?));
        Some(if little { a | b << 16 } else { a << 16 | b })
    };
    let directory = long(4)? as usize;
    (0..usize::from(short(directory)?))
        .map(|i| directory + 2 + i * 12)
        .find(|&entry| short(entry) == Some(0x0112))
        .and_then(|entry| short(entry + 8))
}

struct Entry {
    /// Relative, '/' separated, safe as a Windows path.
    name: String,
    /// The member's index in a zip, or its file in a folder.
    index: usize,
    file: PathBuf,
}

/// One book: its pages in order.
pub struct Source {
    pub path: PathBuf,
    zip: Option<ZipArchive<File>>,
    /// The files of a rar or 7z book, which are read from there.
    unpacked: Option<Arc<Unpacked>>,
    /// The folder the result goes to; beside the book where none was chosen.
    pub to: Option<PathBuf>,
    pages: Vec<Entry>,
    /// ComicInfo.xml, copied as it is.
    extras: Vec<Entry>,
}

/// The pages of a rar or 7z book in a folder of their own, removed with the last use:
/// such a book is read from its start each time, too slow page by page.
struct Unpacked {
    dir: PathBuf,
    files: Vec<(String, PathBuf)>,
    /// Open while this lives, for nobody else: what tells the folder from one left by a crash.
    in_use: Option<File>,
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        self.in_use = None;
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const UNPACK_LIMIT: Duration = Duration::from_secs(30 * 60);
const UNPACKED_NAME: &str = "ccm-book-";
const IN_USE: &str = "in-use";

/// The book unpacked, by its path, size and time: used again while anything holds it.
type Held = (PathBuf, (u64, Option<std::time::SystemTime>), Weak<Unpacked>);

fn unpack(book: &Path, wanted: &dyn Fn() -> bool) -> Result<Arc<Unpacked>, String> {
    static HELD: Mutex<Option<Held>> = Mutex::new(None);
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let error = |e: std::io::Error| e.to_string();
    let meta = fs::metadata(book).map_err(error)?;
    let stamp = (meta.len(), meta.modified().ok());
    if let Some((path, was, unpacked)) = held.as_ref() {
        if let Some(unpacked) = unpacked.upgrade().filter(|_| path == book && *was == stamp) {
            return Ok(unpacked);
        }
    }
    let root = std::env::temp_dir();
    for old in fs::read_dir(&root).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with(UNPACKED_NAME) {
            clear_left(&old.path(), Duration::from_secs(24 * 3600));
        }
    }
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    let mut made = Unpacked { dir: root.join(format!("{UNPACKED_NAME}{}-{unique}", std::process::id())), files: Vec::new(), in_use: None };
    fs::create_dir(&made.dir).map_err(error)?;
    made.in_use = Some(held_open(&made.dir.join(IN_USE)).map_err(error)?);
    let (dir, files) = (made.dir.clone(), &mut made.files);
    crate::tar_archive::each(book, UNPACK_LIMIT, wanted, &mut |_, name, size, data| {
        let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
        if !image_name(base) && !base.eq_ignore_ascii_case("ComicInfo.xml") {
            return Ok(true);
        }
        if files.len() >= MAX_ENTRIES {
            return Err("too many files in the archive".into());
        }
        if size > MAX_ENTRY {
            return Err("too large".into());
        }
        // Its name in the book never becomes a path.
        let file = dir.join(files.len().to_string());
        if std::io::copy(data, &mut File::create(&file).map_err(error)?).map_err(error)? != size {
            return Err("書庫を読めません".into());
        }
        files.push((name.trim_start_matches("./").to_owned(), file));
        Ok(true)
    })?;
    made.files.sort_by(|a, b| crate::prebuild_batch::natural(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
    let made = Arc::new(made);
    *held = Some((book.to_owned(), stamp, Arc::downgrade(&made)));
    Ok(made)
}

/// A new file that nobody else can open or remove while this is open.
fn held_open(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    options.open(path)
}

/// Removes an unpacked book that a crash left behind, once it is older than `age`. One in
/// use stays however old it is: an export with AI motion can take days.
fn clear_left(dir: &Path, age: Duration) {
    let aged = fs::metadata(dir).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t > age);
    let free = || fs::remove_file(dir.join(IN_USE)).map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |()| true);
    if aged && free() {
        let _ = fs::remove_dir_all(dir);
    }
}

fn zipped(book: &Path) -> bool {
    book.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("cbz"))
}

/// Whether a file of this name can be exported.
pub fn book_file(path: &Path) -> bool {
    zipped(path) || crate::tar_archive::reads(path)
}

fn holds_pages(folder: &Path) -> bool {
    fs::read_dir(folder).is_ok_and(|entries| {
        entries.flatten().any(|e| e.file_type().is_ok_and(|t| t.is_file()) && image_name(&e.file_name().to_string_lossy()))
    })
}

/// The books a choice stands for: itself, or those in a folder without pages of its own
/// (book files and folders with pages, one level deep, in order). Results of earlier
/// exports are not taken for books.
pub fn books(chosen: &Path) -> Vec<PathBuf> {
    if !chosen.is_dir() || holds_pages(chosen) {
        return vec![chosen.to_owned()];
    }
    let mut found: Vec<(String, PathBuf)> = fs::read_dir(chosen).into_iter().flatten().flatten().filter_map(|entry| {
        let (path, kind) = (entry.path(), entry.file_type().ok()?);
        let stem = if kind.is_dir() { path.file_name() } else { path.file_stem() }?.to_string_lossy().into_owned();
        let book = if kind.is_dir() { holds_pages(&path) } else { kind.is_file() && book_file(&path) };
        (book && !is_result(&stem)).then(|| (entry.file_name().to_string_lossy().into_owned(), path))
    }).collect();
    found.sort_by(|a, b| crate::prebuild_batch::natural(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
    if found.is_empty() {
        return vec![chosen.to_owned()];
    }
    found.into_iter().map(|(_, path)| path).collect()
}

/// "name (color)" and "name (color) (2)".
fn is_result(stem: &str) -> bool {
    let plain = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")).filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).map_or(stem, |(s, _)| s);
    plain.ends_with(MARK)
}

fn image_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".jpg", ".jpeg", ".png", ".webp", ".avif", ".gif", ".bmp"].iter().any(|e| lower.ends_with(e))
}

/// A member or file name without anything that would leave the folder or that
/// Windows does not take.
fn safe_name(name: &str) -> String {
    let parts: Vec<String> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .map(|part| {
            let mut part: String = part
                .chars()
                .map(|c| if c < ' ' || "<>:\"|?*".contains(c) { '_' } else { c })
                .collect();
            part.truncate(part.trim_end_matches(['.', ' ']).len());
            let device = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
            let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.as_bytes()[3].is_ascii_digit());
            if part.is_empty() || reserved {
                part.insert(0, '_');
            }
            part
        })
        .collect();
    parts.join("/")
}

/// `name` with " (2)", " (3)"... before its extension until `taken` says no.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let dot = name.rfind('.').filter(|&at| at > name.rfind('/').map_or(0, |s| s + 1));
    let (stem, extension) = name.split_at(dot.unwrap_or(name.len()));
    let mut candidate = name.to_owned();
    let mut n = 2;
    while taken(&candidate.to_lowercase()) {
        candidate = format!("{stem} ({n}){extension}");
        n += 1;
    }
    candidate
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_while(path, &|| true)
    }

    /// `open`, given up as soon as `wanted` says no: a rar or 7z book is unpacked first.
    pub fn open_while(path: &Path, wanted: &dyn Fn() -> bool) -> Result<Self, String> {
        let mut source = Self { path: path.to_owned(), zip: None, unpacked: None, to: None, pages: Vec::new(), extras: Vec::new() };
        let mut found: Vec<(String, usize, PathBuf)> = Vec::new();
        if path.is_dir() {
            for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_type().map_err(|e| e.to_string())?.is_file() {
                    found.push((entry.file_name().to_string_lossy().into_owned(), 0, entry.path()));
                }
            }
            found.sort_by(|a, b| crate::prebuild_batch::natural(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
        } else if crate::tar_archive::reads(path) {
            let unpacked = unpack(path, wanted)?;
            found.extend(unpacked.files.iter().map(|(name, file)| (name.clone(), 0, file.clone())));
            source.unpacked = Some(unpacked);
        } else {
            if !zipped(path) {
                return Err(crate::i18n::tr("書き出せるのは zip・cbz・rar・cbr・7z・cb7 と画像フォルダーです。").into());
            }
            let file = File::open(path).map_err(|e| e.to_string())?;
            let mut zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
            if zip.len() > MAX_ENTRIES {
                return Err("too many files in the archive".into());
            }
            for index in 0..zip.len() {
                let entry = zip.by_index_raw(index).map_err(|e| e.to_string())?;
                if !entry.is_dir() {
                    found.push((crate::prefetch::local_name(entry.name_raw()), index, PathBuf::new()));
                }
            }
            source.zip = Some(zip);
        }
        if found.len() > MAX_ENTRIES {
            return Err("too many files in the book".into());
        }
        let mut used = HashSet::new();
        for (name, index, file) in found {
            let name = safe_name(&name);
            let base = name.rsplit('/').next().unwrap_or_default();
            if base.starts_with("._") || name.split('/').any(|p| p == "__MACOSX") {
                continue;
            }
            let page = image_name(base);
            if !page && !base.eq_ignore_ascii_case("ComicInfo.xml") {
                continue;
            }
            let name = free_name(&name, |n| used.contains(n));
            used.insert(name.to_lowercase());
            let list = if page { &mut source.pages } else { &mut source.extras };
            list.push(Entry { name, index, file });
        }
        if source.pages.is_empty() {
            return Err(crate::i18n::tr("この本にはページの画像がありません。").into());
        }
        Ok(source)
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// The pages' names, in order.
    pub fn names(&self) -> Vec<String> {
        self.pages.iter().map(|p| p.name.clone()).collect()
    }

    /// Where a rar or 7z book's pages lie while this lives, in the order of `names`.
    pub fn unpacked_files(&self) -> Option<Vec<PathBuf>> {
        self.unpacked.as_ref().map(|_| self.pages.iter().map(|p| p.file.clone()).collect())
    }

    pub fn read(&mut self, page: usize) -> Result<Vec<u8>, String> {
        read_entry(&mut self.zip, &self.pages[page])
    }

    /// Changes when the book's content changes.
    pub fn identity(&mut self) -> Result<String, String> {
        let stamp = |path: &Path| -> Result<(u64, u128), String> {
            let meta = fs::metadata(path).map_err(|e| e.to_string())?;
            let time = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            Ok((meta.len(), time.map_or(0, |t| t.as_nanos())))
        };
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        let one_file = self.zip.is_some() || self.unpacked.is_some();
        for entry in self.pages.iter().chain(&self.extras) {
            entry.name.hash(&mut hash);
            if !one_file {
                stamp(&entry.file)?.hash(&mut hash);
            }
        }
        if one_file {
            stamp(&self.path)?.hash(&mut hash);
        }
        Ok(format!("{} {:016x}", self.pages.len(), hash.finish()))
    }
}

fn read_entry(zip: &mut Option<ZipArchive<File>>, entry: &Entry) -> Result<Vec<u8>, String> {
    let fail = |e: String| format!("{}: {e}", entry.name);
    let mut bytes = Vec::new();
    match zip {
        Some(zip) => zip
            .by_index(entry.index)
            .map_err(|e| fail(e.to_string()))?
            .take(MAX_ENTRY + 1)
            .read_to_end(&mut bytes),
        None => File::open(&entry.file)
            .map_err(|e| fail(e.to_string()))?
            .take(MAX_ENTRY + 1)
            .read_to_end(&mut bytes),
    }
    .map_err(|e| fail(e.to_string()))?;
    if bytes.len() as u64 > MAX_ENTRY {
        return Err(fail("too large".into()));
    }
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: usize,
    pub done: usize,
    pub colored: usize,
    /// Pages saved as animations (colored ones count in `colored` too).
    pub moving: usize,
    /// Pages that went in as they are.
    pub kept: usize,
    pub failed: usize,
    pub over_limit: usize,
    /// Pages with motion that went in still to fit the size limit.
    pub held_still: usize,
    /// Pages whose motion could not be worked out.
    pub unanalyzed: usize,
    /// Animations with AI parts.
    pub ai: usize,
    /// Pages where some AI parts could not be made.
    pub ai_missed: usize,
}

const OVER_LIMIT: u8 = 1;
const HELD_STILL: u8 = 2;
const UNANALYZED: u8 = 4;
const COLORED: u8 = 8;
const AI: u8 = 16;
const AI_MISSED: u8 = 32;

impl Drawn {
    /// The record's kind and flags (see `Record`).
    fn kind(&self) -> char {
        match &self.page {
            Some(_) if self.moving => 'm',
            Some(_) => 'c',
            None => 'k',
        }
    }

    fn flags(&self) -> u8 {
        u8::from(self.over_limit) * OVER_LIMIT
            + u8::from(self.held_still) * HELD_STILL
            + u8::from(self.unanalyzed) * UNANALYZED
            + u8::from(self.colored && self.page.is_some()) * COLORED
            + u8::from(self.ai) * AI
            + u8::from(self.ai_missed) * AI_MISSED
    }
}

impl Counts {
    fn add(&mut self, record: &Record) {
        self.done += 1;
        match record.kind {
            'c' => self.colored += 1,
            'm' => {
                self.moving += 1;
                self.colored += usize::from(record.flags & COLORED != 0);
            }
            'k' => self.kept += 1,
            _ => self.failed += 1,
        }
        self.over_limit += usize::from(record.flags & OVER_LIMIT != 0);
        self.held_still += usize::from(record.flags & HELD_STILL != 0);
        self.unanalyzed += usize::from(record.flags & UNANALYZED != 0);
        self.ai += usize::from(record.flags & AI != 0);
        self.ai_missed += usize::from(record.flags & AI_MISSED != 0);
    }
}

#[derive(Debug)]
pub struct Summary {
    pub counts: Counts,
    pub path: PathBuf,
}

/// One finished page in the work folder.
#[derive(Clone)]
struct Record {
    /// 'c' colored still, 'm' animation, 'k' kept, 'f' failed.
    kind: char,
    flags: u8,
    length: u64,
    name: String,
}

/// The work folder of one book's export.
pub fn work_folder(root: &Path, source: &Path) -> PathBuf {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    source.to_string_lossy().to_lowercase().hash(&mut hash);
    root.join(format!("{:016x}", hash.finish()))
}

/// Empties the work folder unless it was made from this book with these choices,
/// and returns the pages finished in it.
fn prepare(work: &Path, recipe: &str) -> Result<HashMap<usize, Record>, String> {
    let error = |e: std::io::Error| e.to_string();
    if fs::read_to_string(work.join("recipe.txt")).ok().as_deref() != Some(recipe) {
        if work.exists() {
            fs::remove_dir_all(work).map_err(error)?;
        }
        fs::create_dir_all(work.join("pages")).map_err(error)?;
        fs::write(work.join("recipe.txt"), recipe).map_err(error)?;
    }
    fs::create_dir_all(work.join("pages")).map_err(error)?;
    let mut records = HashMap::new();
    for line in fs::read_to_string(work.join("done.tsv")).unwrap_or_default().lines() {
        let mut fields = line.splitn(5, '\t');
        let (Some(index), Some(kind), Some(flags), Some(length), Some(name)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(index), Ok(length), Ok(flags), Some(kind)) = (index.parse::<usize>(), length.parse::<u64>(), flags.parse::<u8>(), kind.chars().next()) else {
            continue;
        };
        let whole = safe_name(name) == name && fs::metadata(work.join("pages").join(name)).is_ok_and(|m| m.len() == length);
        // Failures are made again, motion or AI parts that could not be made too.
        if whole && matches!(kind, 'c' | 'm' | 'k') && flags & (UNANALYZED | AI_MISSED) == 0 {
            records.insert(index, Record { kind, flags, length, name: name.to_owned() });
        } else {
            records.remove(&index);
        }
    }
    Ok(records)
}

/// The name a drawn page gets: its own with the new extension. Pages that differ
/// only by their extension keep it ("001.png.jpg"), so they stay apart.
fn drawn_name(original: &str, extension: &str, shared: bool) -> String {
    let dot = original.rfind('.').unwrap_or(original.len());
    let own = original[dot..].trim_start_matches('.').to_ascii_lowercase();
    if own == extension || (extension == "jpg" && own == "jpeg") {
        original.to_owned()
    } else if shared {
        format!("{original}.{extension}")
    } else {
        format!("{}.{extension}", &original[..dot])
    }
}

fn stem_of(name: &str) -> String {
    name[..name.rfind('.').unwrap_or(name.len())].to_lowercase()
}

/// Exports `source` beside itself, or to the folder chosen in it. `recipe` describes the choices that decide the
/// pages' content: finished pages are reused only while it and the book are the same.
pub fn run(
    source: &mut Source,
    output: Output,
    work: &Path,
    recipe: &str,
    render: &mut dyn Render,
    stop: &AtomicBool,
    told: &mut dyn FnMut(Counts),
) -> Result<Summary, Fault> {
    // Another book's preset may arrive meanwhile: the whole export moves alike.
    let _fixed = Tuning::current().apply();
    let stopped = || if stop.load(Ordering::Acquire) { Err(Fault::Stopped) } else { Ok(()) };
    let fatal = |e: std::io::Error| Fault::Fatal(e.to_string());
    let recipe = format!("{}\n{recipe}", source.identity().map_err(Fault::Fatal)?);
    // Say so now, not after the whole book, when nothing can be made there.
    let named = result_name(&source.path, source.to.as_deref()).map_err(Fault::Fatal)?;
    let folder = named.parent().ok_or_else(|| Fault::Fatal("the book has no parent folder".into()))?;
    let trial = folder.join(format!("ccm-export-{}.part", std::process::id()));
    OpenOptions::new().write(true).create_new(true).open(&trial).map_err(fatal)?;
    fs::remove_file(&trial).map_err(fatal)?;
    let mut records = prepare(work, &recipe).map_err(Fault::Fatal)?;
    let mut counts = Counts { total: source.len(), ..Counts::default() };
    let mut shared = HashMap::<String, usize>::new();
    for page in &source.pages {
        *shared.entry(stem_of(&page.name)).or_default() += 1;
    }
    let originals: HashMap<String, usize> = source.pages.iter().enumerate().map(|(i, p)| (p.name.to_lowercase(), i)).collect();
    let mut used: HashSet<String> = records.values().map(|r| r.name.to_lowercase()).collect();
    records.values().for_each(|r| counts.add(r));
    told(counts);
    let mut log = OpenOptions::new().create(true).append(true).open(work.join("done.tsv")).map_err(fatal)?;
    // A line cut short by a crash must not swallow the next one.
    log.write_all(b"\n").map_err(fatal)?;
    let mut in_a_row = 0;
    for index in 0..source.len() {
        if records.contains_key(&index) {
            continue;
        }
        stopped()?;
        let original = source.read(index).map_err(Fault::Page)?;
        let name = source.pages[index].name.clone();
        let (kind, flags, drawn) = match render.render(&name, &original) {
            Ok(drawn) => {
                in_a_row = 0;
                (drawn.kind(), drawn.flags(), drawn.page)
            }
            Err(Fault::Page(_)) => ('f', 0, None),
            Err(Fault::Colorizer(e)) => {
                in_a_row += 1;
                if in_a_row >= FAILURES_IN_A_ROW {
                    return Err(Fault::Colorizer(e));
                }
                ('f', 0, None)
            }
            Err(other) => return Err(other),
        };
        stopped()?;
        let (name, bytes) = match drawn {
            Some((extension, bytes)) => {
                let candidate = drawn_name(&name, extension, shared[&stem_of(&name)] > 1);
                let candidate = free_name(&candidate, |n| used.contains(n) || originals.get(n).is_some_and(|&i| i != index));
                (candidate, bytes)
            }
            None => (free_name(&name, |n| used.contains(n)), original),
        };
        used.insert(name.to_lowercase());
        let target = work.join("pages").join(&name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(fatal)?;
        }
        let part = work.join("page.part");
        fs::write(&part, &bytes).map_err(fatal)?;
        fs::rename(&part, &target).map_err(fatal)?;
        let record = Record { kind, flags, length: bytes.len() as u64, name };
        writeln!(log, "{index}\t{kind}\t{flags}\t{}\t{}", record.length, record.name).map_err(fatal)?;
        counts.add(&record);
        records.insert(index, record);
        told(counts);
    }
    stopped()?;
    let mut names: Vec<String> = (0..source.len()).map(|i| records[&i].name.clone()).collect();
    for extra in &source.extras {
        let bytes = read_entry(&mut source.zip, extra).map_err(Fault::Page)?;
        let target = work.join("pages").join(&extra.name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(fatal)?;
        }
        fs::write(target, bytes).map_err(fatal)?;
        names.push(extra.name.clone());
    }
    let path = finish(&named, output, &work.join("pages"), &names, stop)?;
    drop(log);
    // Only our own work folder; a failure here leaves files that the next export removes.
    let _ = fs::remove_dir_all(work);
    Ok(Summary { counts, path })
}

/// What tells a result from the book it lies beside.
const MARK: &str = " (color)";

/// The result's path without its extension: "name (color)" beside the book, and the
/// book's own name in another folder.
fn result_name(book: &Path, to: Option<&Path>) -> Result<PathBuf, String> {
    let own = book.parent().ok_or("the book has no parent folder")?;
    let stem = if book.is_dir() { book.file_name() } else { book.file_stem() };
    let stem = stem.map(|s| s.to_string_lossy()).unwrap_or_else(|| "book".into());
    let same = |a: &Path, b: &Path| a == b || fs::canonicalize(a).is_ok_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b));
    Ok(match to.filter(|to| !same(to, own)) {
        Some(to) => to.join(&*stem),
        None => own.join(format!("{stem}{MARK}")),
    })
}

/// Whether the book's result is there already.
pub fn made_before(book: &Path, to: Option<&Path>, output: Output) -> bool {
    result_name(book, to).is_ok_and(|named| {
        let mut name = named.into_os_string();
        name.push(output.extension());
        Path::new(&name).exists()
    })
}

/// Puts the finished pages at `named`, or under the next name nothing else has.
fn finish(named: &Path, output: Output, pages: &Path, names: &[String], stop: &AtomicBool) -> Result<PathBuf, Fault> {
    let fatal = |e: std::io::Error| Fault::Fatal(e.to_string());
    let folder = named.parent().ok_or_else(|| Fault::Fatal("the book has no parent folder".into()))?;
    let stem = named.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let extension = output.extension();
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    let part = folder.join(format!("{stem}{extension}.{}-{unique}.part", std::process::id()));
    // Both calls fail when the name exists: what is removed on failure is ours.
    let file = match output {
        Output::Book | Output::Cbz => Some(OpenOptions::new().write(true).create_new(true).open(&part).map_err(fatal)?),
        Output::Files => {
            fs::create_dir(&part).map_err(fatal)?;
            None
        }
    };
    let written = write_result(file, &part, pages, names, stop).and_then(|()| {
        for n in 1..1000 {
            let name = if n == 1 { format!("{stem}{extension}") } else { format!("{stem} ({n}){extension}") };
            let target = folder.join(name);
            if target.exists() {
                continue;
            }
            match rename_new(&part, &target) {
                Ok(()) => return Ok(target),
                Err(_) if target.exists() => continue,
                Err(e) => return Err(fatal(e)),
            }
        }
        Err(Fault::Fatal("no free name for the result".into()))
    });
    if written.is_err() {
        let _ = match output {
            Output::Book | Output::Cbz => fs::remove_file(&part),
            Output::Files => fs::remove_dir_all(&part),
        };
    }
    written
}

fn write_result(file: Option<File>, part: &Path, pages: &Path, names: &[String], stop: &AtomicBool) -> Result<(), Fault> {
    let fatal = |e: std::io::Error| Fault::Fatal(e.to_string());
    let zipped = |e: zip::result::ZipError| Fault::Fatal(e.to_string());
    let mut zip = file.map(ZipWriter::new);
    // The images are compressed already.
    let options = FileOptions::default().compression_method(CompressionMethod::Stored);
    for name in names {
        if stop.load(Ordering::Acquire) {
            return Err(Fault::Stopped);
        }
        match zip.as_mut() {
            Some(zip) => {
                let bytes = fs::read(pages.join(name)).map_err(fatal)?;
                zip.start_file(name.as_str(), options).map_err(zipped)?;
                zip.write_all(&bytes).map_err(fatal)?;
            }
            None => {
                let target = part.join(name);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(fatal)?;
                }
                fs::copy(pages.join(name), target).map_err(fatal)?;
            }
        }
    }
    if let Some(mut zip) = zip {
        zip.finish().map_err(zipped)?.sync_all().map_err(fatal)?;
    }
    Ok(())
}

/// Renames without ever replacing: std::fs::rename does replace a file on Windows.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    // SAFETY: both strings are nul terminated and live through the call.
    if unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::layout::Area;

    /// A monochrome page of drawn lines; `seed` makes pages differ.
    pub fn mono(width: u32, height: u32, seed: u32) -> Vec<u8> {
        encode(image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([if (x + seed * 7) % 23 < 3 || y % 31 < 3 { 20 } else { 245 }; 3])
        }))
    }
    pub fn color(width: u32, height: u32) -> Vec<u8> {
        encode(image::RgbImage::from_fn(width, height, |x, y| {
            let band = [[220u8, 60, 90], [50, 110, 210], [70, 170, 80]][(y * 3 / height) as usize];
            image::Rgb(if (x / 12 + y / 12) % 2 == 0 { band } else { [245, 215, 190] })
        }))
    }
    fn encode(image: image::RgbImage) -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut out), image::ImageOutputFormat::Png)
            .unwrap();
        out
    }
    pub fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ccm-export-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    pub fn book(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in files {
            zip.start_file(*name, FileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    pub fn members(path: &Path) -> Vec<(String, Vec<u8>)> {
        let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut entry = zip.by_index(i).unwrap();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                (entry.name().to_owned(), bytes)
            })
            .collect()
    }
    fn listed(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// Tints pages red instead of running a model.
    #[derive(Default)]
    struct Fake {
        calls: usize,
        /// Set `stop` once this many pages were colored.
        stop_after: Option<(usize, Arc<AtomicBool>)>,
        broken: bool,
    }
    impl Colorize for Fake {
        fn colorize(&mut self, page: Arc<Frame>, _: &scene::Scene) -> Result<Frame, Fault> {
            self.calls += 1;
            if self.broken {
                return Err(Fault::Colorizer("fake failure".into()));
            }
            if let Some((after, stop)) = &self.stop_after {
                if self.calls >= *after {
                    stop.store(true, Ordering::Release);
                }
            }
            let mut out = (*page).clone();
            for p in out.rgb.chunks_exact_mut(3) {
                p[1] /= 2;
                p[2] /= 2;
            }
            Ok(out)
        }
    }
    fn export(dir: &Path, source: &Path, output: Output, fake: Fake, stop: &AtomicBool, recipe: &str) -> (Result<Summary, Fault>, Fake) {
        let mut render = Pages { colorize: fake, quality: 90, limit: 0, motion: None, stop, unanalyzed: 0, ai_failures: 0 };
        let mut source = Source::open(source).unwrap();
        let work = work_folder(&dir.join("work"), &source.path);
        let done = run(&mut source, output, &work, recipe, &mut render, stop, &mut |_| {});
        (done, render.colorize)
    }

    #[test]
    fn a_book_keeps_names_order_count_sizes_and_the_original() {
        let dir = folder("book");
        let (small, large, painted) = (mono(120, 180, 1), mono(2000, 2600, 2), color(120, 180));
        let broken = b"not a picture".to_vec();
        let source = dir.join("sample.zip");
        book(&source, &[("b/002.png", &small), ("b/001.png", &painted), ("b/010.png", &large), ("b/003.png", &broken), ("ComicInfo.xml", b"<i/>"), ("note.txt", b"x")]);
        let before = fs::read(&source).unwrap();
        let (done, fake) = export(&dir, &source, Output::Book, Fake::default(), &AtomicBool::new(false), "r");
        let done = done.unwrap();
        assert_eq!(fake.calls, 2, "only the monochrome pages are colored");
        assert_eq!((done.counts.total, done.counts.colored, done.counts.kept, done.counts.failed), (4, 2, 1, 1));
        assert_eq!(done.path, dir.join("sample (color).zip"));
        let out = members(&done.path);
        let names: Vec<_> = out.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["b/002.webp", "b/001.png", "b/010.webp", "b/003.png", "ComicInfo.xml"]);
        assert!(out[1].1 == painted && out[3].1 == broken, "color and failed pages keep their bytes");
        let page = decode_page(&out[2].1).unwrap().unwrap();
        assert_eq!((page.width, page.height), (2000, 2600), "the page keeps its resolution");
        let paper = (15 * 2000 + 15) * 3;
        assert!(page.rgb[paper] > page.rgb[paper + 1].saturating_add(60), "the page is colored");
        assert!(fs::read(&source).unwrap() == before, "the original is unchanged");
        assert_eq!(listed(&dir), ["sample (color).zip", "sample.zip", "work"]);
        assert!(listed(&dir.join("work")).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_7z_book_comes_out_whole_and_in_order_in_the_chosen_folder() {
        let (one, two) = (mono(120, 180, 1), color(120, 180));
        let files: [(&str, &[u8]); 4] = [("b/10.png", &two), ("b/9.png", &one), ("ComicInfo.xml", b"<i/>"), ("note.txt", b"x")];
        let Some((dir, packed)) = crate::tar_archive::tests::make_7z("export-7z", &files) else { return };
        let to = dir.join("to");
        fs::create_dir(&to).unwrap();
        let mut source = Source::open(&packed).unwrap();
        let lying = source.unpacked_files().unwrap();
        assert!(lying.len() == 2 && lying.iter().all(|f| f.is_file()));
        assert_eq!(source.names(), ["b/9.png", "b/10.png"]);
        // Opened again meanwhile, it is not unpacked again.
        assert_eq!(Source::open(&packed).unwrap().unpacked_files().unwrap(), lying);
        source.to = Some(to.clone());
        let stop = AtomicBool::new(false);
        let mut render = Pages { colorize: Fake::default(), quality: 90, limit: 0, motion: None, stop: &stop, unanalyzed: 0, ai_failures: 0 };
        let done = run(&mut source, Output::Cbz, &dir.join("work"), "r", &mut render, &stop, &mut |_| {}).unwrap();
        assert_eq!(done.path, to.join("本 [1] あ.cbz"));
        let out = members(&done.path);
        assert_eq!(out.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["b/9.webp", "b/10.png", "ComicInfo.xml"]);
        assert!(out[1].1 == two);
        assert!(made_before(&packed, Some(&to), Output::Cbz) && !made_before(&packed, Some(&to), Output::Book));
        // An export can take longer than what a crash left is kept: another app's start leaves it alone.
        let unpacked = lying[0].parent().unwrap().to_owned();
        let left = unpacked.with_file_name(format!("{UNPACKED_NAME}left-{}", std::process::id()));
        fs::create_dir(&left).unwrap();
        fs::write(left.join("0"), b"x").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        for dir in [&unpacked, &left] {
            clear_left(dir, Duration::ZERO);
        }
        assert!(lying.iter().all(|f| f.is_file()), "the pages in use stay");
        assert!(!left.exists(), "what nobody holds goes");
        drop(source);
        assert!(lying.iter().all(|f| !f.exists()) && !unpacked.exists(), "what was unpacked is gone");
        assert!(Source::open_while(&packed, &|| false).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn earlier_results_are_told_from_books() {
        for (stem, result) in [("a (color)", true), ("a (color) (2)", true), ("a", false), ("a (2)", false), ("a (color) b", false)] {
            assert_eq!(is_result(stem), result, "{stem}");
        }
        // The book's own folder is no other folder, however it is written.
        let dir = folder("names");
        let book = dir.join("x.zip");
        assert_eq!(result_name(&book, Some(&dir.join("."))).unwrap(), dir.join("x (color)"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn results_never_replace_what_is_there() {
        let dir = folder("taken");
        let source = dir.join("sample.cbz");
        book(&source, &[("1.png", &mono(120, 180, 1))]);
        fs::write(dir.join("sample (color).zip"), b"mine").unwrap();
        fs::create_dir(dir.join("sample (color)")).unwrap();
        let go = AtomicBool::new(false);
        let (done, _) = export(&dir, &source, Output::Book, Fake::default(), &go, "r");
        assert_eq!(done.unwrap().path, dir.join("sample (color) (2).zip"));
        let (done, _) = export(&dir, &source, Output::Files, Fake::default(), &go, "r");
        assert_eq!(done.unwrap().path, dir.join("sample (color) (2)"));
        assert_eq!(fs::read(dir.join("sample (color).zip")).unwrap(), b"mine");
        assert!(listed(&dir.join("sample (color)")).is_empty());
        // The last step itself refuses an existing name (std::fs::rename would not).
        fs::write(dir.join("new"), b"new").unwrap();
        assert!(rename_new(&dir.join("new"), &dir.join("sample (color).zip")).is_err());
        assert_eq!(fs::read(dir.join("sample (color).zip")).unwrap(), b"mine");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stopped_export_leaves_no_result_and_goes_on_where_it_was() {
        let dir = folder("stopped");
        let source = dir.join("sample.zip");
        let pages: Vec<Vec<u8>> = (0..5).map(|i| mono(120, 180, i)).collect();
        let names = ["1.png", "2.png", "3.png", "4.png", "5.png"];
        book(&source, &names.iter().zip(&pages).map(|(n, p)| (*n, p.as_slice())).collect::<Vec<_>>());
        let stop = Arc::new(AtomicBool::new(false));
        let fake = Fake { stop_after: Some((3, Arc::clone(&stop))), ..Fake::default() };
        let (done, _) = export(&dir, &source, Output::Book, fake, &stop, "r");
        assert!(matches!(done, Err(Fault::Stopped)));
        assert_eq!(listed(&dir), ["sample.zip", "work"]);
        let go = AtomicBool::new(false);
        let (done, fake) = export(&dir, &source, Output::Book, Fake::default(), &go, "r");
        assert_eq!(fake.calls, 3, "the two finished pages are not colored again");
        let done = done.unwrap();
        assert_eq!((done.counts.done, done.counts.colored), (5, 5));
        assert_eq!(members(&done.path).len(), 5);
        // Other choices start over.
        stop.store(false, Ordering::Release);
        let fake = Fake { stop_after: Some((3, Arc::clone(&stop))), ..Fake::default() };
        let (done, _) = export(&dir, &source, Output::Book, fake, &stop, "r");
        assert!(matches!(done, Err(Fault::Stopped)));
        let (_, fake) = export(&dir, &source, Output::Book, Fake::default(), &go, "other");
        assert_eq!(fake.calls, 5);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_folder_book_gives_the_same_page_files_as_its_cbz() {
        let dir = folder("files");
        let source = dir.join("sample");
        fs::create_dir(&source).unwrap();
        for (name, bytes) in [("10.png", mono(120, 180, 1)), ("2.png", mono(120, 180, 2)), ("001.jpg", color(120, 180)), ("001.png", mono(120, 180, 3))] {
            fs::write(source.join(name), bytes).unwrap();
        }
        let go = AtomicBool::new(false);
        let (files, _) = export(&dir, &source, Output::Files, Fake::default(), &go, "r");
        let (cbz, _) = export(&dir, &source, Output::Book, Fake::default(), &go, "r");
        let (files, cbz) = (files.unwrap().path, cbz.unwrap().path);
        assert_eq!(files, dir.join("sample (color)"));
        let out = members(&cbz);
        // Pages that differ only by their extension stay apart.
        assert_eq!(out.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["001.jpg", "001.png.webp", "2.webp", "10.webp"]);
        assert_eq!(listed(&files).len(), 4);
        for (name, bytes) in out {
            assert!(fs::read(files.join(name)).unwrap() == bytes);
        }
        assert_eq!(listed(&source), ["001.jpg", "001.png", "10.png", "2.png"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_colorizer_that_keeps_failing_ends_the_export() {
        let dir = folder("failing");
        let source = dir.join("sample.zip");
        let page = mono(120, 180, 1);
        let names: Vec<String> = (0..8).map(|i| format!("{i}.png")).collect();
        book(&source, &names.iter().map(|n| (n.as_str(), page.as_slice())).collect::<Vec<_>>());
        let go = AtomicBool::new(false);
        let broken = Fake { broken: true, ..Fake::default() };
        let (done, fake) = export(&dir, &source, Output::Book, broken, &go, "r");
        assert!(matches!(done, Err(Fault::Colorizer(_))));
        assert_eq!(fake.calls, FAILURES_IN_A_ROW);
        assert_eq!(listed(&dir), ["sample.zip", "work"]);
        // Failed pages are tried again.
        let (done, fake) = export(&dir, &source, Output::Book, Fake::default(), &go, "r");
        assert_eq!((fake.calls, done.unwrap().counts.colored), (8, 8));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_size_limit_lowers_quality_and_not_resolution() {
        let noise = encode(image::RgbImage::from_fn(400, 600, |x, y| {
            image::Rgb([((x * 7919 + y * 104_729) % 251) as u8; 3])
        }));
        let go = AtomicBool::new(false);
        let draw = |limit| {
            let drawn = Pages { colorize: Fake::default(), quality: 92, limit, motion: None, stop: &go, unanalyzed: 0, ai_failures: 0 }.render("1.png", &noise).unwrap();
            (drawn.page.unwrap().1, drawn.over_limit)
        };
        let (free, _) = draw(0);
        let (held, over) = draw(free.len() as u64 * 3 / 4);
        assert!(held.len() < free.len() && !over);
        let (tiny, over) = draw(100);
        assert!(over);
        let page = decode_page(&tiny).unwrap().unwrap();
        assert_eq!((page.width, page.height), (400, 600));
    }

    #[test]
    fn member_names_cannot_leave_the_folder() {
        assert_eq!(safe_name("../../a\\..\\b:c.png"), "a/b_c.png");
        assert_eq!(safe_name("C:\\x\\con.jpg"), "C_/x/_con.jpg");
        assert_eq!(free_name("a/b.jpg", |n| n == "a/b.jpg"), "a/b (2).jpg");
    }

    #[test]
    fn a_turned_jpeg_is_saved_as_viewers_show_it() {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(40, 20))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageOutputFormat::Jpeg(90))
            .unwrap();
        let exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut turned = bytes[..2].to_vec();
        turned.extend([0xff, 0xe1]);
        turned.extend((exif.len() as u16 + 2).to_be_bytes());
        turned.extend(exif);
        turned.extend(&bytes[2..]);
        let size = |b: &[u8]| decode_page(b).unwrap().map(|f| (f.width, f.height)).unwrap();
        assert_eq!((size(&bytes), size(&turned)), ((40, 20), (20, 40)));
    }

    /// Stands in for the analysis: the same hand-made cues for every page, or a failure.
    struct Moves {
        cues: Vec<Cue>,
        fails: bool,
    }
    impl Analyze for Moves {
        fn cues(&mut self, _: &str, _: Arc<Frame>) -> Result<Vec<Cue>, Fault> {
            if self.fails {
                return Err(Fault::Page("fake analysis failure".into()));
            }
            Ok(self.cues.clone())
        }
    }

    /// Two moving areas of a 120 x 180 page, with different loop periods.
    pub fn cues() -> Vec<Cue> {
        let panel = |y| Area { x: 0, y, w: 120, h: 90 };
        let mut lower = Cue::grounded(panel(90), panel(90), "ripple").unwrap();
        lower.panel_index = 3;
        vec![Cue::grounded(panel(0), panel(0), "swim").unwrap(), lower]
    }

    fn moving<'a>(limit: u64, fails: bool, stop: &'a AtomicBool) -> Pages<'a, Fake> {
        let motion: Box<dyn Analyze> = Box::new(Moves { cues: cues(), fails });
        Pages { colorize: Fake::default(), quality: 90, limit, motion: Some(motion), stop, unanalyzed: 0, ai_failures: 0 }
    }

    fn export_moving(dir: &Path, source: &Path, render: &mut Pages<Fake>, stop: &AtomicBool) -> Result<Summary, Fault> {
        let mut source = Source::open(source).unwrap();
        let work = work_folder(&dir.join("work"), &source.path);
        run(&mut source, Output::Book, &work, "moving", render, stop, &mut |_| {})
    }

    /// Run by the test below in a process of its own: the motion settings it
    /// changes are the whole app's.
    #[test]
    #[ignore = "runs in a process of its own"]
    fn motion_settings_probe() {
        /// Another book's preset arrives while the second page is made.
        struct Retuned(usize);
        impl Analyze for Retuned {
            fn cues(&mut self, _: &str, _: Arc<Frame>) -> Result<Vec<Cue>, Fault> {
                self.0 += 1;
                if self.0 == 2 {
                    crate::panel_motion::set_speed(200);
                }
                Ok(cues())
            }
        }
        let dir = folder("retuned");
        let source = dir.join("sample.zip");
        book(&source, &[("1.png", &mono(120, 180, 1)), ("2.png", &mono(120, 180, 1))]);
        let go = AtomicBool::new(false);
        let mut render = moving(0, false, &go);
        render.motion = Some(Box::new(Retuned(0)));
        let done = export_moving(&dir, &source, &mut render, &go).unwrap();
        let out = members(&done.path);
        let length = |bytes: &[u8]| webp::frames(bytes).0.last().unwrap().1;
        assert_eq!(length(&out[0].1), length(&out[1].1), "the second page took the new speed");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_running_export_keeps_the_motion_settings_it_started_with() {
        let probe = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "export::tests::motion_settings_probe", "--ignored"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&probe.stdout);
        assert!(probe.status.success() && said.contains("1 passed"), "{said}");
    }

    /// A sweating face with drawn glints in a panel that moves, and stand-ins for its AI parts.
    pub mod rigged {
        use super::*;
        use std::cell::Cell;
        use std::rc::Rc;

        pub fn page() -> Vec<u8> {
            encode(image::RgbImage::from_fn(120, 180, |x, y| {
                // Glints down the face, so that the shine is on one of them at any time.
                let glint = (48..51).contains(&x) && [46, 63, 81].iter().any(|g| (*g..g + 3).contains(&y)) || (70..73).contains(&x) && [54, 72, 90].iter().any(|g| (*g..g + 3).contains(&y));
                image::Rgb(if glint { [255; 3] } else if x % 31 < 2 && y > 100 { [20; 3] } else { [150; 3] })
            }))
        }
        pub fn cue() -> Cue {
            let panel = Area { x: 0, y: 0, w: 120, h: 180 };
            let scene = crate::panel_motion::Scene::parse("P nervous 0 0 120 180 1 1 ff ff 60 90 100 0|F 10 30 100 100", 120, 180).unwrap();
            Cue::grounded(panel, panel, "scene").unwrap().with_scene(Some(Arc::new(scene)))
        }
        /// A plain green part below the face.
        pub fn part(cue: &Cue) -> Part {
            let frames = vec![[0u8, 255, 0, 255].repeat(80 * 50); 8];
            Part { cue: 0, area: cue.effect.area(), rect: (20, 120, 80, 50), frame_ms: 80, frames: frames.into(), shown: std::time::Instant::now(), eyes: Vec::new(), flows: Vec::new().into(), times: Vec::new().into(), next: None, last_phase: 0., sent: None, pinned: false }
        }
        /// Gives `given` of `planned` parts for every page and counts the pages asked for.
        pub struct Stand {
            pub given: usize,
            pub planned: usize,
            pub asked: Rc<Cell<usize>>,
        }
        impl Analyze for Stand {
            fn cues(&mut self, _: &str, _: Arc<Frame>) -> Result<Vec<Cue>, Fault> {
                Ok(vec![cue()])
            }
            fn parts(&mut self, page: &Shown, cues: &[Cue]) -> Result<AiParts, Fault> {
                assert!(page.name.ends_with(".png") && page.original.rgb != page.drawn.rgb, "the page as it goes out, colored");
                self.asked.set(self.asked.get() + 1);
                Ok(AiParts { parts: (0..self.given).map(|_| part(&cues[0])).collect(), planned: self.planned, blend: None })
            }
        }
        pub fn render<'a>(given: usize, planned: usize, asked: &Rc<Cell<usize>>, stop: &'a AtomicBool) -> Pages<'a, Fake> {
            let mut render = moving(0, false, stop);
            render.motion = Some(Box::new(Stand { given, planned, asked: Rc::clone(asked) }));
            render
        }
    }

    #[test]
    fn ai_parts_are_baked_into_the_animation_and_missing_ones_are_made_again() {
        let dir = folder("ai");
        let source = dir.join("sample.zip");
        let page = rigged::page();
        book(&source, &[("1.png", &page), ("2.png", &page)]);
        let go = AtomicBool::new(false);
        let asked = std::rc::Rc::default();
        let green = |bytes: &[u8]| {
            let (frames, _) = webp::frames(bytes);
            let at = (145 * 120 + 60) * 3;
            frames.iter().all(|f| f.0[at + 1] > f.0[at].saturating_add(90) && f.0[at + 1] > f.0[at + 2].saturating_add(90))
        };
        // Stop after the first page with one of its two parts missing.
        let stop = AtomicBool::new(false);
        let mut render = rigged::render(1, 2, &asked, &stop);
        let mut book_source = Source::open(&source).unwrap();
        let work = work_folder(&dir.join("work"), &book_source.path);
        let stopped = run(&mut book_source, Output::Book, &work, "ai", &mut render, &stop, &mut |c| {
            if c.done == 1 {
                assert_eq!((c.ai, c.ai_missed), (1, 1));
                stop.store(true, Ordering::Release);
            }
        });
        assert!(matches!(stopped, Err(Fault::Stopped)));
        // Gone on: that page is made again, the other one too.
        let done = export_moving_as(&dir, &source, &mut rigged::render(2, 2, &asked, &go), &go, "ai").unwrap();
        assert_eq!(asked.get(), 3);
        assert_eq!((done.counts.moving, done.counts.ai, done.counts.ai_missed), (2, 2, 0));
        let out = members(&done.path);
        assert!(out.iter().all(|(name, bytes)| name.ends_with(".webp") && green(bytes)), "the parts are in every frame");
        // Without parts the page has its light motion only.
        let plain = rigged::render(0, 0, &asked, &go).render("1.png", &page).unwrap();
        assert!(!plain.ai && !plain.ai_missed);
        assert!(plain.page.is_none_or(|(_, bytes)| webp::frames(&bytes).0.len() < 2 || !green(&bytes)));
        // The limit holds for pages with AI parts as well.
        let mut tight = rigged::render(2, 2, &asked, &go);
        tight.limit = 100;
        let held = tight.render("1.png", &page).unwrap();
        assert!(held.held_still && !held.moving && !held.ai);
        fs::remove_dir_all(dir).unwrap();
    }

    fn export_moving_as(dir: &Path, source: &Path, render: &mut Pages<Fake>, stop: &AtomicBool, recipe: &str) -> Result<Summary, Fault> {
        let mut source = Source::open(source).unwrap();
        let work = work_folder(&dir.join("work"), &source.path);
        run(&mut source, Output::Book, &work, recipe, render, stop, &mut |_| {})
    }

    #[test]
    fn ai_that_keeps_failing_ends_the_export() {
        let dir = folder("ai-fails");
        let source = dir.join("sample.zip");
        let page = rigged::page();
        book(&source, &[("1.png", &page), ("2.png", &page), ("3.png", &page), ("4.png", &page)]);
        let go = AtomicBool::new(false);
        let asked = std::rc::Rc::default();
        let done = export_moving_as(&dir, &source, &mut rigged::render(0, 1, &asked, &go), &go, "ai");
        assert!(matches!(done, Err(Fault::Fatal(_))));
        assert_eq!(asked.get(), AI_FAILURES_IN_A_ROW);
        assert_eq!(listed(&dir), ["sample.zip", "work"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tears_and_sweat_meet_at_the_seam_of_an_ai_animation() {
        let page = decode_page(&rigged::page()).unwrap().unwrap();
        let cue = rigged::cue();
        let mut motion = PageMotion::new(&page.rgb, 120, 180, std::slice::from_ref(&cue), vec![rigged::part(&cue)]).unwrap();
        let length = motion.period();
        let mut frame = |at| {
            let mut out = Vec::new();
            motion.frame(at, &mut out);
            out
        };
        // The pixels around the two drawn glints.
        let around = |f: &[u8]| (44..95).flat_map(|y| (44..77).map(move |x| (y * 120 + x) * 3)).map(|i| f[i]).collect::<Vec<_>>();
        let apart = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        let first = around(&frame(std::time::Duration::ZERO));
        let last = around(&frame(length - std::time::Duration::from_millis(1)));
        assert!(apart(&first, &last) <= 6, "{}", apart(&first, &last));
        let glistens = (1..40).any(|k| apart(&first, &around(&frame(length * k / 40))) > 25);
        assert!(glistens, "the drawn glints shimmer meanwhile");
    }

    #[test]
    fn moving_pages_become_endless_animations_of_the_colored_page() {
        let dir = folder("moving");
        let source = dir.join("sample.zip");
        book(&source, &[("1.png", &mono(120, 180, 1)), ("2.png", &color(120, 180)), ("3.png", b"broken")]);
        let go = AtomicBool::new(false);
        let done = export_moving(&dir, &source, &mut moving(0, false, &go), &go).unwrap();
        let counts = done.counts;
        assert_eq!((counts.total, counts.colored, counts.moving, counts.kept, counts.failed), (3, 1, 2, 0, 1));
        let out = members(&done.path);
        assert_eq!(out.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["1.webp", "2.webp", "3.png"]);
        let (frames, loops) = webp::frames(&out[0].1);
        assert_eq!(loops, 0, "loops forever");
        assert!(frames.len() > 10);
        // The longest motion decides the loop, with the shortest rest.
        let period = cues().iter().map(|c| c.effect.duration()).max().unwrap() + std::time::Duration::from_millis(350);
        assert_eq!(frames.last().unwrap().1 as u128, period.as_millis());
        // It starts and ends on the page at rest, so the seam does not show.
        let paper = (15 * 120 + 15) * 3;
        assert!(frames[0].0[paper] > frames[0].0[paper + 1].saturating_add(60), "the page is colored");
        let apart = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() / a.len() as u64;
        assert!(apart(&frames[0].0, &frames.last().unwrap().0) <= 2);
        assert!(frames.iter().any(|f| apart(&frames[0].0, &f.0) > 2), "something moves");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_smallest_quality_has_fewer_frames() {
        assert_eq!(QUALITIES.map(frame_ms), [33, 33, 80]);
        assert_eq!(tries(75), [(75, 80), (55, 80), (40, 120), (40, 200)]);
        assert_eq!(tries(85)[..3], [(85, 33), (85, 80), (65, 80)]);
    }

    #[test]
    fn a_moving_page_that_cannot_fit_the_limit_goes_in_still() {
        let dir = folder("held");
        let source = dir.join("sample.zip");
        let painted = color(120, 180);
        book(&source, &[("1.png", &mono(120, 180, 1)), ("2.png", &painted)]);
        let go = AtomicBool::new(false);
        let done = export_moving(&dir, &source, &mut moving(100, false, &go), &go).unwrap();
        let counts = done.counts;
        assert_eq!((counts.moving, counts.colored, counts.kept, counts.held_still, counts.over_limit), (0, 1, 1, 2, 1));
        let out = members(&done.path);
        assert_eq!(out[0].0, "1.webp");
        assert!(decode_page(&out[0].1).unwrap().is_some(), "a still WebP");
        assert!(out[1].0 == "2.png" && out[1].1 == painted);
        // A limit the animation fits in keeps it.
        let free = moving(0, false, &go).render("1.png", &mono(120, 180, 1)).unwrap().page.unwrap().1;
        let fitted = moving(free.len() as u64, false, &go).render("1.png", &mono(120, 180, 1)).unwrap();
        assert!(fitted.moving && !fitted.held_still);
        let tight = moving(free.len() as u64 - 1, false, &go).render("1.png", &mono(120, 180, 1)).unwrap();
        assert!(tight.page.unwrap().1.len() < free.len());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pages_without_an_analysis_go_in_still_and_are_analysed_again() {
        let dir = folder("unanalyzed");
        let source = dir.join("sample.zip");
        let page = mono(120, 180, 1);
        book(&source, &[("1.png", &page), ("2.png", &page)]);
        let go = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        // Stopped after the first page: the next run analyses it again.
        let mut render = moving(0, true, &go);
        let mut book_source = Source::open(&source).unwrap();
        let work = work_folder(&dir.join("work"), &book_source.path);
        let done = run(&mut book_source, Output::Book, &work, "moving", &mut render, &stop, &mut |c| stop.store(c.done == 1, Ordering::Release));
        assert!(matches!(done, Err(Fault::Stopped)));
        let done = export_moving(&dir, &source, &mut moving(0, true, &go), &go).unwrap();
        assert_eq!((done.counts.unanalyzed, done.counts.colored, render.colorize.calls), (2, 2, 1));
        // An analysis that never works ends the export.
        let names: Vec<String> = (0..8).map(|i| format!("{i}.png")).collect();
        book(&source, &names.iter().map(|n| (n.as_str(), page.as_slice())).collect::<Vec<_>>());
        assert!(matches!(export_moving(&dir, &source, &mut moving(0, true, &go), &go), Err(Fault::Fatal(_))));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stopped_animation_is_not_saved_and_finished_pages_stay() {
        let dir = folder("moving-stopped");
        let source = dir.join("sample.zip");
        book(&source, &[("1.png", &mono(120, 180, 1)), ("2.png", &mono(120, 180, 2))]);
        let stop = AtomicBool::new(false);
        // Stops while the second page is drawn.
        struct StopsAt<'a>(Moves, &'a AtomicBool, usize);
        impl Analyze for StopsAt<'_> {
            fn cues(&mut self, name: &str, page: Arc<Frame>) -> Result<Vec<Cue>, Fault> {
                self.2 += 1;
                self.1.store(self.2 == 2, Ordering::Release);
                self.0.cues(name, page)
            }
        }
        let motion = StopsAt(Moves { cues: cues(), fails: false }, &stop, 0);
        let mut render = Pages { colorize: Fake::default(), quality: 90, limit: 0, motion: Some(Box::new(motion)), stop: &stop, unanalyzed: 0, ai_failures: 0 };
        assert!(matches!(export_moving(&dir, &source, &mut render, &stop), Err(Fault::Stopped)));
        assert_eq!(listed(&dir), ["sample.zip", "work"]);
        drop(render);
        let go = AtomicBool::new(false);
        let mut render = moving(0, false, &go);
        let done = export_moving(&dir, &source, &mut render, &go).unwrap();
        assert_eq!((done.counts.moving, render.colorize.calls), (2, 1));
        fs::remove_dir_all(dir).unwrap();
    }
}
