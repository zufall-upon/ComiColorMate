//! Colored book export: a new .cbz, or a folder of page files, made from a zip,
//! cbz or image folder. The original is only read. Finished pages wait in a work
//! folder, so a stopped export goes on where it was, and the result gets its
//! final name only when it is complete. How a page is drawn is a `Render`, how it
//! is colored a `Colorize`: both can be replaced (tests use a fake, CPU only).

use crate::{scene, window::Frame};
use image::{imageops, io::Limits, io::Reader as ImageReader, ImageFormat};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use zip::{write::FileOptions, CompressionMethod, ZipArchive, ZipWriter};

const MAX_ENTRIES: usize = 20_000;
const MAX_ENTRY: u64 = 256 << 20;
const MAX_PIXELS: u64 = 60_000_000;
/// This many colorizing failures in a row end the export: the colorizer itself
/// is in trouble then, and the book would come out mostly uncolored.
const FAILURES_IN_A_ROW: usize = 5;
const LOWEST_QUALITY: u8 = 40;
/// JPEG quality choices, best first.
pub const QUALITIES: [u8; 3] = [92, 85, 75];
/// Largest size of one colored page in bytes; 0 is no limit.
pub const LIMITS: [u64; 4] = [0, 2 << 20, 1 << 20, 512 << 10];

/// Where the pages go. The page files are the same either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// One new .cbz.
    Book,
    /// A new folder with one file per page.
    Files,
}

#[derive(Debug)]
pub enum Fault {
    Stopped,
    /// This page cannot be drawn: it stays as it is and counts as failed.
    Page(String),
    /// Coloring failed. The page stays as it is; several in a row end the export.
    Colorizer(String),
    Fatal(String),
}

/// A page drawn anew.
pub struct Drawn {
    pub extension: &'static str,
    pub bytes: Vec<u8>,
    pub over_limit: bool,
}

pub trait Render {
    /// None: the page goes into the result as it is.
    fn render(&mut self, name: &str, original: &[u8]) -> Result<Option<Drawn>, Fault>;
}

pub trait Colorize {
    /// A monochrome page (or a spread with a monochrome half) in the book's
    /// colors, at the same size.
    fn colorize(&mut self, page: Arc<Frame>, info: &scene::Scene) -> Result<Frame, Fault>;
}

/// Still pages: monochrome ones are colored and saved as JPEG.
pub struct Still<C> {
    pub colorize: C,
    pub quality: u8,
    pub limit: u64,
}

impl<C: Colorize> Render for Still<C> {
    fn render(&mut self, _name: &str, original: &[u8]) -> Result<Option<Drawn>, Fault> {
        let Some(page) = decode_page(original).map_err(Fault::Page)? else {
            return Ok(None);
        };
        let Some(info) = scene::inspect(page.width, page.height, &page.rgb) else {
            return Ok(None);
        };
        let mixed = f64::from(page.width) / f64::from(page.height) >= 1.14 && info.left_color != info.right_color;
        if info.blank || (info.is_color && !mixed) {
            return Ok(None);
        }
        let size = (page.width, page.height);
        let colored = self.colorize.colorize(Arc::new(page), &info)?;
        if (colored.width, colored.height) != size {
            return Err(Fault::Colorizer("the colored page has another size".into()));
        }
        let mut quality = self.quality;
        loop {
            let bytes = jpeg(&colored, quality).map_err(Fault::Page)?;
            let over_limit = self.limit > 0 && bytes.len() as u64 > self.limit;
            if !over_limit || quality <= LOWEST_QUALITY {
                return Ok(Some(Drawn { extension: "jpg", bytes, over_limit }));
            }
            quality = quality.saturating_sub(10).max(LOWEST_QUALITY);
        }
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
    // The saved JPEG carries no EXIF: turn the pixels as viewers show them.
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
    pages: Vec<Entry>,
    /// ComicInfo.xml, copied as it is.
    extras: Vec<Entry>,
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
        let mut source = Self { path: path.to_owned(), zip: None, pages: Vec::new(), extras: Vec::new() };
        let mut found: Vec<(String, usize, PathBuf)> = Vec::new();
        if path.is_dir() {
            for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_type().map_err(|e| e.to_string())?.is_file() {
                    found.push((entry.file_name().to_string_lossy().into_owned(), 0, entry.path()));
                }
            }
            found.sort_by(|a, b| crate::prebuild_batch::natural(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
        } else {
            let archive = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("cbz"));
            if !archive {
                return Err(crate::i18n::tr("書き出せるのは zip・cbz と画像フォルダーです。").into());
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
        for entry in self.pages.iter().chain(&self.extras) {
            entry.name.hash(&mut hash);
            if self.zip.is_none() {
                stamp(&entry.file)?.hash(&mut hash);
            }
        }
        if self.zip.is_some() {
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
    /// Color and blank pages, and kinds that are not colored.
    pub kept: usize,
    pub failed: usize,
    pub over_limit: usize,
}

impl Counts {
    fn add(&mut self, record: &Record) {
        self.done += 1;
        match record.kind {
            'c' => self.colored += 1,
            'k' => self.kept += 1,
            _ => self.failed += 1,
        }
        self.over_limit += usize::from(record.over_limit);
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
    /// 'c' colored, 'k' kept, 'f' failed (made again when the export goes on).
    kind: char,
    over_limit: bool,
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
        let (Some(index), Some(kind), Some(over), Some(length), Some(name)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(index), Ok(length), Some(kind)) = (index.parse::<usize>(), length.parse::<u64>(), kind.chars().next()) else {
            continue;
        };
        let whole = safe_name(name) == name && fs::metadata(work.join("pages").join(name)).is_ok_and(|m| m.len() == length);
        if whole && matches!(kind, 'c' | 'k') {
            records.insert(index, Record { kind, over_limit: over == "1", length, name: name.to_owned() });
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

/// Exports `source` beside itself. `recipe` describes the choices that decide the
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
    let stopped = || if stop.load(Ordering::Acquire) { Err(Fault::Stopped) } else { Ok(()) };
    let fatal = |e: std::io::Error| Fault::Fatal(e.to_string());
    let recipe = format!("{}\n{recipe}", source.identity().map_err(Fault::Fatal)?);
    // Say so now, not after the whole book, when nothing can be made beside it.
    let folder = source.path.parent().ok_or_else(|| Fault::Fatal("the book has no parent folder".into()))?;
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
        let original = source.read(index).map_err(Fault::Fatal)?;
        let name = source.pages[index].name.clone();
        let (kind, drawn) = match render.render(&name, &original) {
            Ok(Some(drawn)) => {
                in_a_row = 0;
                ('c', Some(drawn))
            }
            Ok(None) => ('k', None),
            Err(Fault::Page(_)) => ('f', None),
            Err(Fault::Colorizer(e)) => {
                in_a_row += 1;
                if in_a_row >= FAILURES_IN_A_ROW {
                    return Err(Fault::Colorizer(e));
                }
                ('f', None)
            }
            Err(other) => return Err(other),
        };
        stopped()?;
        let (name, bytes, over_limit) = match drawn {
            Some(drawn) => {
                let candidate = drawn_name(&name, drawn.extension, shared[&stem_of(&name)] > 1);
                let candidate = free_name(&candidate, |n| used.contains(n) || originals.get(n).is_some_and(|&i| i != index));
                (candidate, drawn.bytes, drawn.over_limit)
            }
            None => (free_name(&name, |n| used.contains(n)), original, false),
        };
        used.insert(name.to_lowercase());
        let target = work.join("pages").join(&name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(fatal)?;
        }
        let part = work.join("page.part");
        fs::write(&part, &bytes).map_err(fatal)?;
        fs::rename(&part, &target).map_err(fatal)?;
        let record = Record { kind, over_limit, length: bytes.len() as u64, name };
        writeln!(log, "{index}\t{kind}\t{}\t{}\t{}", u8::from(over_limit), record.length, record.name).map_err(fatal)?;
        counts.add(&record);
        records.insert(index, record);
        told(counts);
    }
    stopped()?;
    let mut names: Vec<String> = (0..source.len()).map(|i| records[&i].name.clone()).collect();
    for extra in &source.extras {
        let bytes = read_entry(&mut source.zip, extra).map_err(Fault::Fatal)?;
        let target = work.join("pages").join(&extra.name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(fatal)?;
        }
        fs::write(target, bytes).map_err(fatal)?;
        names.push(extra.name.clone());
    }
    let path = finish(&source.path, output, &work.join("pages"), &names, stop)?;
    drop(log);
    // Only our own work folder; a failure here leaves files that the next export removes.
    let _ = fs::remove_dir_all(work);
    Ok(Summary { counts, path })
}

/// Puts the finished pages beside the book under a name nothing else has.
fn finish(book: &Path, output: Output, pages: &Path, names: &[String], stop: &AtomicBool) -> Result<PathBuf, Fault> {
    let fatal = |e: std::io::Error| Fault::Fatal(e.to_string());
    let folder = book.parent().ok_or_else(|| Fault::Fatal("the book has no parent folder".into()))?;
    let stem = if book.is_dir() { book.file_name() } else { book.file_stem() };
    let stem = format!("{} (color)", stem.map(|s| s.to_string_lossy()).unwrap_or_else(|| "book".into()));
    let extension = match output {
        Output::Book => ".cbz",
        Output::Files => "",
    };
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    let part = folder.join(format!("{stem}{extension}.{}-{unique}.part", std::process::id()));
    // Both calls fail when the name exists: what is removed on failure is ours.
    let file = match output {
        Output::Book => Some(OpenOptions::new().write(true).create_new(true).open(&part).map_err(fatal)?),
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
            Output::Book => fs::remove_file(&part),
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
        let mut render = Still { colorize: fake, quality: 90, limit: 0 };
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
        assert_eq!(done.path, dir.join("sample (color).cbz"));
        let out = members(&done.path);
        let names: Vec<_> = out.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["b/002.jpg", "b/001.png", "b/010.jpg", "b/003.png", "ComicInfo.xml"]);
        assert!(out[1].1 == painted && out[3].1 == broken, "color and failed pages keep their bytes");
        let page = decode_page(&out[2].1).unwrap().unwrap();
        assert_eq!((page.width, page.height), (2000, 2600), "the page keeps its resolution");
        let paper = (15 * 2000 + 15) * 3;
        assert!(page.rgb[paper] > page.rgb[paper + 1].saturating_add(60), "the page is colored");
        assert!(fs::read(&source).unwrap() == before, "the original is unchanged");
        assert_eq!(listed(&dir), ["sample (color).cbz", "sample.zip", "work"]);
        assert!(listed(&dir.join("work")).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn results_never_replace_what_is_there() {
        let dir = folder("taken");
        let source = dir.join("sample.cbz");
        book(&source, &[("1.png", &mono(120, 180, 1))]);
        fs::write(dir.join("sample (color).cbz"), b"mine").unwrap();
        fs::create_dir(dir.join("sample (color)")).unwrap();
        let go = AtomicBool::new(false);
        let (done, _) = export(&dir, &source, Output::Book, Fake::default(), &go, "r");
        assert_eq!(done.unwrap().path, dir.join("sample (color) (2).cbz"));
        let (done, _) = export(&dir, &source, Output::Files, Fake::default(), &go, "r");
        assert_eq!(done.unwrap().path, dir.join("sample (color) (2)"));
        assert_eq!(fs::read(dir.join("sample (color).cbz")).unwrap(), b"mine");
        assert!(listed(&dir.join("sample (color)")).is_empty());
        // The last step itself refuses an existing name (std::fs::rename would not).
        fs::write(dir.join("new"), b"new").unwrap();
        assert!(rename_new(&dir.join("new"), &dir.join("sample (color).cbz")).is_err());
        assert_eq!(fs::read(dir.join("sample (color).cbz")).unwrap(), b"mine");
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
        assert_eq!(out.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["001.jpg", "001.png.jpg", "2.jpg", "10.jpg"]);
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
        let draw = |limit| Still { colorize: Fake::default(), quality: 92, limit }.render("1.png", &noise).unwrap().unwrap();
        let free = draw(0);
        let held = draw(free.bytes.len() as u64 * 3 / 4);
        assert!(held.bytes.len() < free.bytes.len() && !held.over_limit);
        let tiny = draw(100);
        assert!(tiny.over_limit);
        let page = decode_page(&tiny.bytes).unwrap().unwrap();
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
}
