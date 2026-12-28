//! NeeView page prefetch. OnPageChanged.nvjs sends the shown and the next page
//! paths (`--command=pages`). The worker colors the next pages from their files
//! while it is idle. When such a page is shown, its colors are laid over the
//! captured screen, but only if the capture matches the file.
use crate::{scene, window::Frame};
use image::{imageops::FilterType, io::Limits, io::Reader as ImageReader, ImageFormat};
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

/// WM_COPYDATA tag for a page list ("CMPG").
pub const COPYDATA_TAG: usize = 0x434d_5047;
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// Pages the script may send ahead; the setting uses at most this many.
pub const MAX_NEXT: usize = 32;
/// The page script's version. Older scripts send two screens and no version.
pub const SCRIPT_VERSION: u32 = 2;
const MAX_ENCODED: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 60_000_000;
const MAX_ENTRIES: usize = 20_000;
/// Long side of a prefetched page. The models work at 768-1152 pixels and the
/// screen's own luminance supplies the detail when composing.
const EDGE: u32 = 1600;
/// Mean difference (0-255) between the screen and the file, averaged over cells.
const MATCH_LIMIT: f64 = 10.0;
const CELLS: (usize, usize) = (16, 24);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pages {
    /// The reader process that sent the list; 0 when unknown.
    pub pid: u32,
    pub book: String,
    /// Pages on screen, in NeeView's order.
    pub view: Vec<String>,
    /// The following pages, nearest first.
    pub next: Vec<String>,
    /// The script's version (0 for scripts older than v0.4.1).
    pub version: u32,
}

impl Pages {
    /// From `--book=PATH --view=PATH... --next=PATH...` command-line arguments.
    pub fn from_args(pid: u32, args: &[String]) -> Self {
        let mut pages = Self {
            pid,
            ..Self::default()
        };
        for arg in args {
            if let Some(v) = arg.strip_prefix("--book=") {
                pages.book = v.to_owned();
            } else if let Some(v) = arg.strip_prefix("--view=") {
                pages.view.push(v.to_owned());
            } else if let Some(v) = arg.strip_prefix("--next=") {
                pages.next.push(v.to_owned());
            } else if let Some(v) = arg.strip_prefix("--version=") {
                pages.version = v.trim().parse().unwrap_or(0);
            }
        }
        pages
    }

    pub fn encode(&self) -> String {
        let mut text = format!("pid\t{}\nbook\t{}\nversion\t{}\n", self.pid, self.book, self.version);
        for v in &self.view {
            text += &format!("view\t{v}\n");
        }
        for n in &self.next {
            text += &format!("next\t{n}\n");
        }
        text
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_PAYLOAD {
            return None;
        }
        let mut pages = Self::default();
        for line in text.lines() {
            let (key, value) = line.split_once('\t')?;
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            match key {
                "pid" => pages.pid = value.parse().ok()?,
                "book" => pages.book = value.to_owned(),
                "version" => pages.version = value.parse().unwrap_or(0),
                "view" if pages.view.len() < 2 => pages.view.push(value.to_owned()),
                "next" if pages.next.len() < MAX_NEXT => pages.next.push(value.to_owned()),
                _ => {}
            }
        }
        (!pages.view.is_empty()).then_some(pages)
    }
}

/// The pages last shown of each book (newest first, at most 50 books), in `file`:
/// NeeView sends the pages only on a page turn, so the screen shown when the app
/// starts is matched against these (app.rs, checked by `locate`).
pub fn remember(file: &Path, pages: &Pages) -> Result<(), String> {
    if pages.view.is_empty() || pages.book.is_empty() {
        return Ok(());
    }
    let same = |p: &Pages| p.book.to_lowercase() == pages.book.to_lowercase();
    let mut all = remembered(file);
    if all.first().is_some_and(|p| same(p) && p.view == pages.view) {
        return Ok(());
    }
    all.retain(|p| !same(p));
    all.insert(0, Pages { pid: 0, book: pages.book.clone(), view: pages.view.clone(), next: Vec::new(), version: pages.version });
    all.truncate(50);
    let text: String = all.iter().map(|p| p.encode() + "--\n").collect();
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, file)).map_err(|e| e.to_string())
}

/// The page lists saved by `remember`, newest first.
pub fn remembered(file: &Path) -> Vec<Pages> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    let mut out = Vec::new();
    let mut entry = String::new();
    for line in text.lines() {
        if line == "--" {
            out.extend(Pages::parse(&entry));
            entry.clear();
        } else {
            entry += line;
            entry.push('\n');
        }
    }
    out
}

/// Pages of a rar or 7z book read past the one asked for: the next ones are asked
/// for next, and each read starts from the front of the book again.
const AHEAD_FILES: usize = 8;
const AHEAD_BYTES: usize = 48 * 1024 * 1024;
/// The longest a rar or 7z book is read for one page.
const TAR_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Reads page images from folders and archives, keeping the last zip open.
#[derive(Default)]
pub struct Loader {
    archive: Option<(PathBuf, ZipArchive<File>)>,
    /// Member names read with the system code page (NeeView's reading of
    /// archives whose names are not marked UTF-8, e.g. Shift_JIS), lowercase.
    local_names: Option<Vec<(String, usize)>>,
    /// The last rar or 7z book, and the files read from it (normalized name, bytes).
    read_ahead: Option<(PathBuf, Vec<(String, Vec<u8>)>)>,
}

impl Loader {
    /// `page` is NeeView's page path: a file, or an archive path followed by the member
    /// name ("D:\\books\\a.zip\\001.jpg"). Large pages are reduced to EDGE.
    pub fn load(&mut self, page: &str) -> Result<Frame, String> {
        self.load_while(page, &|| true)
    }

    /// `load`, given up as soon as `wanted` says no: finding a page in a solid
    /// book can take seconds.
    pub fn load_while(&mut self, page: &str, wanted: &dyn Fn() -> bool) -> Result<Frame, String> {
        self.open(page, wanted, |r| decode(r))
    }

    /// The page's size from its image header, without decoding it.
    pub fn dimensions(&mut self, page: &str) -> Result<(u32, u32), String> {
        self.open(page, &|| true, header_size)
    }

    /// Whether the page is a picture that plays by itself (animated WebP or GIF), told
    /// from its file. False when it is not known: a book read from its start each time.
    pub fn plays(&mut self, page: &str) -> bool {
        may_play(page) && !packed(page) && self.open(page, &|| true, |r| Ok(animated(&mut r.take(MAX_ENCODED)))).unwrap_or(false)
    }
    /// A file of a rar or 7z book, by its normalized name.
    fn unpacked(&mut self, archive: &Path, member: &str, wanted: &dyn Fn() -> bool) -> Result<&[u8], String> {
        if self.read_ahead.as_ref().is_none_or(|(p, files)| p != archive || files.iter().all(|(n, _)| n != member)) {
            self.read_ahead = None;
            let (mut files, mut found, mut bytes, mut count) = (Vec::new(), false, 0, 0);
            let end = crate::tar_archive::each(archive, TAR_LIMIT, wanted, &mut |_, name, size, data| {
                count += 1;
                if count > MAX_ENTRIES {
                    return Err("書庫のファイル数が多すぎます".into());
                }
                let name = normalized(name.trim_start_matches("./"));
                let this = name == member;
                if this && size > MAX_ENCODED {
                    return Err("ページの画像が大きすぎます".into());
                }
                if this || (found && size <= MAX_ENCODED && is_page_name(&name)) {
                    let mut file = Vec::new();
                    data.read_to_end(&mut file).map_err(|e| e.to_string())?;
                    if file.len() as u64 != size {
                        return Err("書庫を読めません".into());
                    }
                    found = true;
                    bytes += file.len();
                    files.push((name, file));
                }
                Ok(files.len() < AHEAD_FILES && bytes < AHEAD_BYTES)
            });
            // Trouble after the page does not matter to it.
            if !found {
                end?;
                return Err("書庫の中にページが見つかりません".into());
            }
            self.read_ahead = Some((archive.to_owned(), files));
        }
        let files = &self.read_ahead.as_ref().unwrap().1;
        Ok(files.iter().find(|(n, _)| n == member).map(|(_, b)| b.as_slice()).unwrap_or_default())
    }

    fn open<T>(&mut self, page: &str, wanted: &dyn Fn() -> bool, read: impl FnOnce(&mut dyn Read) -> Result<T, String>) -> Result<T, String> {
        let path = Path::new(page);
        if !path.is_absolute() {
            return Err("ページのパスが絶対パスではありません".into());
        }
        if path.is_file() {
            return read(&mut File::open(path).map_err(|e| e.to_string())?);
        }
        let archive = path
            .ancestors()
            .skip(1)
            .find(|a| a.is_file())
            .ok_or("ページのファイルが見つかりません")?;
        let packed = crate::tar_archive::reads(archive);
        if !packed && !archive
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("zip") || s.eq_ignore_ascii_case("cbz"))
        {
            return Err("zip・cbz・rar・cbr・7z・cb7以外の書庫は先読みしません".into());
        }
        let member: Vec<String> = path
            .strip_prefix(archive)
            .map_err(|e| e.to_string())?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let member = member.join("/");
        if packed {
            return read(&mut self.unpacked(archive, &normalized(&member), wanted)?);
        }
        self.read_ahead = None;
        if self.archive.as_ref().is_none_or(|(p, _)| p != archive) {
            self.archive = None;
            let file = File::open(archive).map_err(|e| e.to_string())?;
            let zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
            if zip.len() > MAX_ENTRIES {
                return Err("書庫のファイル数が多すぎます".into());
            }
            self.archive = Some((archive.to_owned(), zip));
            self.local_names = None;
        }
        let (_, zip) = self.archive.as_mut().unwrap();
        let direct = zip.file_names().any(|n| n == member);
        let index = match direct {
            true => None,
            false => {
                if self.local_names.is_none() {
                    let mut names = Vec::with_capacity(zip.len());
                    for i in 0..zip.len() {
                        if let Ok(entry) = zip.by_index_raw(i) {
                            names.push((normalized(&local_name(entry.name_raw())), i));
                        }
                    }
                    self.local_names = Some(names);
                }
                let wanted = normalized(&member);
                let index = self
                    .local_names
                    .as_ref()
                    .and_then(|names| names.iter().find(|(n, _)| *n == wanted))
                    .map(|(_, i)| *i)
                    .ok_or("書庫の中にページが見つかりません")?;
                Some(index)
            }
        };
        let mut entry = match index {
            None => zip.by_name(&member),
            Some(index) => zip.by_index(index),
        }
        .map_err(|e| e.to_string())?;
        if entry.size() > MAX_ENCODED {
            return Err("ページの画像が大きすぎます".into());
        }
        read(&mut entry)
    }
}

/// Whether the page is in a rar or 7z book, which is read from its start each time.
pub fn packed(page: &str) -> bool {
    Path::new(page).ancestors().skip(1).any(|a| crate::tar_archive::reads(a) && a.is_file())
}

/// A page image name (jpg, png, webp, avif; GIF pages are not read ahead).
pub fn is_page_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".jpg", ".jpeg", ".png", ".webp", ".avif"].iter().any(|e| lower.ends_with(e))
}

/// The page images of a zip/cbz as NeeView names its pages ("archive\\member").
pub fn archive_pages(archive: &Path) -> Result<Vec<String>, String> {
    let file = File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
    if zip.len() > MAX_ENTRIES {
        return Err("書庫のファイル数が多すぎます".into());
    }
    let mut pages = Vec::new();
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index_raw(i) else { continue };
        if entry.is_dir() {
            continue;
        }
        let name = local_name(entry.name_raw()).replace('/', "\\");
        if is_page_name(&name) {
            pages.push(format!("{}\\{name}", archive.display()));
        }
    }
    Ok(pages)
}

fn normalized(name: &str) -> String {
    name.replace('\\', "/").to_lowercase()
}

/// A member name as NeeView shows it: UTF-8 when valid, else the system code page.
pub(crate) fn local_name(raw: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_owned();
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn MultiByteToWideChar(
                page: u32,
                flags: u32,
                text: *const u8,
                len: i32,
                wide: *mut u16,
                wide_len: i32,
            ) -> i32;
        }
        let len = raw.len().min(i32::MAX as usize) as i32;
        // CP_ACP: the code page NeeView uses for names without the UTF-8 flag.
        let need = unsafe { MultiByteToWideChar(0, 0, raw.as_ptr(), len, std::ptr::null_mut(), 0) };
        if need > 0 {
            let mut wide = vec![0u16; need as usize];
            let got = unsafe { MultiByteToWideChar(0, 0, raw.as_ptr(), len, wide.as_mut_ptr(), need) };
            if got > 0 {
                return String::from_utf16_lossy(&wide[..got as usize]);
            }
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// Whether the page's name leaves it open that it plays by itself (Loader::plays).
fn may_play(page: &str) -> bool {
    let kind = Path::new(page).extension().and_then(|e| e.to_str()).unwrap_or_default();
    kind.eq_ignore_ascii_case("webp") || kind.eq_ignore_ascii_case("gif")
}

/// The files being looked at (Loader::plays, on a thread) and where the answer comes.
pub type PlaysCheck = (Vec<String>, std::sync::mpsc::Receiver<bool>);

/// Starts looking whether one of the pages plays by itself; None when none can.
pub fn check_plays(view: &[String]) -> Option<PlaysCheck> {
    if !view.iter().any(|p| may_play(p)) {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let files = view.to_vec();
    std::thread::spawn(move || {
        let mut loader = Loader::default();
        let _ = tx.send(files.iter().any(|p| loader.plays(p)));
    });
    Some((view.to_vec(), rx))
}

/// Whether a WebP says it is animated, or a GIF has a second picture. Reads no further
/// than needed to tell.
fn animated(reader: &mut dyn Read) -> bool {
    fn skip(r: &mut dyn Read, n: u64) -> Option<()> {
        (std::io::copy(&mut r.take(n), &mut std::io::sink()).ok()? == n).then_some(())
    }
    fn bytes<const N: usize>(r: &mut dyn Read) -> Option<[u8; N]> {
        let mut out = [0; N];
        r.read_exact(&mut out).ok().map(|()| out)
    }
    /// The bytes of a GIF color table, from the flags before it.
    fn table(flags: u8) -> u64 {
        if flags & 0x80 == 0 { 0 } else { 3 << ((flags & 7) + 1) }
    }
    fn blocks(r: &mut dyn Read) -> Option<()> {
        loop {
            match bytes::<1>(r)?[0] {
                0 => return Some(()),
                n => skip(r, n.into())?,
            }
        }
    }
    fn look(r: &mut dyn Read) -> Option<bool> {
        let head = bytes::<12>(r)?;
        if head.starts_with(b"RIFF") && head.ends_with(b"WEBP") {
            let chunk = bytes::<9>(r)?;
            return Some(chunk.starts_with(b"VP8X") && chunk[8] & 2 != 0);
        }
        if !head.starts_with(b"GIF8") {
            return Some(false);
        }
        skip(r, 1 + table(head[10]))?;
        let mut pictures = 0;
        loop {
            match bytes::<1>(r)?[0] {
                0x21 => skip(r, 1)?,
                0x2C => {
                    pictures += 1;
                    if pictures == 2 {
                        return Some(true);
                    }
                    let flags = bytes::<9>(r)?[8];
                    skip(r, table(flags) + 1)?;
                }
                _ => return Some(false),
            }
            blocks(r)?;
        }
    }
    look(&mut std::io::BufReader::new(reader)).unwrap_or(false)
}
/// An image's size from its first bytes (64 KB, more while the header goes on).
fn header_size(reader: &mut dyn Read) -> Result<(u32, u32), String> {
    let mut bytes = Vec::new();
    let mut limit: u64 = 64 * 1024;
    loop {
        let want = limit - bytes.len() as u64;
        (&mut *reader).take(want).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let ended = (bytes.len() as u64) < limit;
        if crate::avif::is_avif(&bytes) {
            // Windows wants the whole picture for its size too.
            reader.take(MAX_ENCODED).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            return crate::avif::dimensions(&bytes);
        }
        let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
        if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) {
            return Err("JPEG・PNG・WebP・AVIF以外の画像は先読みしません".into());
        }
        if let Ok(size) = ImageReader::with_format(Cursor::new(bytes.as_slice()), format).into_dimensions() {
            return Ok(size);
        }
        if ended || limit > MAX_ENCODED {
            return Err("ページの画像の大きさが読めません".into());
        }
        limit *= 4;
    }
}

/// A page as the reader shows it alone in a view this large, for its analysis.
pub fn as_shown(page: &Frame, view: (u32, u32)) -> Frame {
    let (w, h) = (f64::from(page.width), f64::from(page.height));
    let fit = (f64::from(view.0) / w).min(f64::from(view.1) / h);
    let (sw, sh) = (((w * fit).round() as u32).max(8), ((h * fit).round() as u32).max(8));
    let whole = [Rect { x: 0., y: 0., w: f64::from(sw), h: f64::from(sh) }];
    // Large pages are reduced first, as `decode` does.
    if page.width.max(page.height) > EDGE {
        let (lw, lh) = loaded_size(page.width, page.height);
        if let Some(full) = image::ImageBuffer::<image::Rgb<u8>, &[u8]>::from_raw(page.width, page.height, &page.rgb[..]) {
            let small = image::imageops::resize(&full, lw, lh, FilterType::Triangle);
            return draw(sw, sh, [255; 3], &[&Frame { width: lw, height: lh, rgb: small.into_raw() }], &whole, true);
        }
    }
    draw(sw, sh, [255; 3], &[page], &whole, true)
}

/// The size a page of this size is loaded at: `decode` reduces large ones to EDGE.
pub fn loaded_size(width: u32, height: u32) -> (u32, u32) {
    if width.max(height) <= EDGE {
        return (width, height);
    }
    let ratio = f64::min(f64::from(EDGE) / f64::from(width), f64::from(EDGE) / f64::from(height));
    let reduced = |v: u32| ((f64::from(v) * ratio).round() as u32).max(1);
    (reduced(width), reduced(height))
}

fn decode(reader: impl Read) -> Result<Frame, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_ENCODED + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_ENCODED {
        return Err("ページの画像が大きすぎます".into());
    }
    if crate::avif::is_avif(&bytes) {
        return crate::avif::decode(&bytes, EDGE, MAX_PIXELS)?.ok_or_else(|| "ページの画像の大きさに対応していません".into());
    }
    let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) {
        return Err("JPEG・PNG・WebP・AVIF以外の画像は先読みしません".into());
    }
    let open = || ImageReader::with_format(Cursor::new(bytes.as_slice()), format);
    let (width, height) = open().into_dimensions().map_err(|e| e.to_string())?;
    if width < 8 || height < 8 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err("ページの画像の大きさに対応していません".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    let mut decoder = open();
    decoder.limits(limits);
    let mut page = decoder.decode().map_err(|e| e.to_string())?;
    if width.max(height) > EDGE {
        page = page.resize(EDGE, EDGE, FilterType::Triangle);
    }
    let rgb = page.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(Frame {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

/// Whether a page file is worth coloring ahead: a monochrome, non-blank single page.
pub fn wants_color(page: &Frame) -> bool {
    f64::from(page.width) / f64::from(page.height) < 1.14
        && scene::inspect(page.width, page.height, &page.rgb).is_some_and(|i| !i.blank && !i.is_color)
}

/// Whether a page file is a color page the colorizer leaves as it is on screen. Of a
/// wide one both halves: the other half would be colored there.
pub fn stays_as_drawn(page: &Frame) -> bool {
    let wide = f64::from(page.width) / f64::from(page.height) >= 1.14;
    scene::inspect(page.width, page.height, &page.rgb).is_some_and(|i| if wide { i.left_color && i.right_color } else { i.is_color })
}

/// A page colored ahead from its file: its luminance and the model's colors.
pub struct Prepared {
    width: usize,
    height: usize,
    gray: Vec<u8>,
    color: Vec<u8>,
}

impl Prepared {
    /// The page in the model's colors.
    pub fn colored(&self) -> Frame {
        Frame { width: self.width as u32, height: self.height as u32, rgb: self.color.clone() }
    }

    pub fn new(source: &Frame, colored: &Frame) -> Option<Self> {
        if (source.width, source.height) != (colored.width, colored.height)
            || source.rgb.len() != colored.rgb.len()
        {
            return None;
        }
        Some(Self {
            width: source.width as usize,
            height: source.height as usize,
            gray: source.rgb.chunks_exact(3).map(luma).collect(),
            color: colored.rgb.clone(),
        })
    }
}

fn luma(p: &[u8]) -> u8 {
    ((299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]) + 500) / 1000) as u8
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// NeeView's default view: the pages side by side with equal heights, fit inside
/// the capture and centered.
fn layout(width: u32, height: u32, pages: &[&Prepared]) -> Vec<Rect> {
    let aspects: Vec<f64> = pages
        .iter()
        .map(|p| p.width as f64 / p.height as f64)
        .collect();
    layout_aspects(width, height, &aspects)
}

/// The pages' bounds (x, y, w, h) on a `width` x `height` screen laid out as
/// NeeView does (whole pixels, centered): the cut the motion is analysed on.
pub fn page_union(width: u32, height: u32, pages: &[&Frame]) -> (u32, u32, u32, u32) {
    let aspects: Vec<f64> = pages.iter().map(|p| p.width as f64 / p.height.max(1) as f64).collect();
    let rects = layout_aspects(width, height, &aspects);
    let x0 = rects.iter().map(|r| r.x).fold(f64::MAX, f64::min).max(0.);
    let y0 = rects.iter().map(|r| r.y).fold(f64::MAX, f64::min).max(0.);
    let x1 = rects.iter().map(|r| r.x + r.w).fold(0., f64::max).min(f64::from(width));
    let y1 = rects.iter().map(|r| r.y + r.h).fold(0., f64::max).min(f64::from(height));
    if rects.is_empty() || x1 <= x0 || y1 <= y0 {
        return (0, 0, width, height);
    }
    (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32)
}

/// A capture usually shows part of the reader's view (what is not plain margin), while
/// NeeView centres the pages in its whole view. These take the view's width
/// `view_w` (as tall as the capture) and where the capture starts in it, `left`.
///
/// `page_rects` on such a capture.
pub fn page_rects_in(view_w: u32, left: u32, width: u32, height: u32, pages: &[&Frame]) -> Vec<(f64, f64, f64, f64)> {
    page_rects(view_w.max(left + width), height, pages).into_iter().map(|(x, y, w, h)| (x - f64::from(left), y, w, h)).collect()
}

/// `render` of such a capture: the view drawn whole, cut to the capture.
pub fn render_in(view_w: u32, left: u32, width: u32, height: u32, background: [u8; 3], pages: &[&Frame]) -> Frame {
    if left == 0 && view_w <= width {
        return render(width, height, background, pages);
    }
    crop(&render(view_w.max(left + width), height, background, pages), (left, 0, width, height))
}

/// `frame` cut to (x, y, w, h), which must lie inside it.
pub fn crop(frame: &Frame, (x, y, w, h): (u32, u32, u32, u32)) -> Frame {
    let fw = frame.width as usize;
    let rgb = (y as usize..(y + h) as usize)
        .flat_map(|r| {
            let s = (r * fw + x as usize) * 3;
            frame.rgb[s..s + w as usize * 3].iter().copied()
        })
        .collect();
    Frame { width: w, height: h, rgb }
}

fn layout_aspects(width: u32, height: u32, aspects: &[f64]) -> Vec<Rect> {
    let total: f64 = aspects.iter().sum();
    let (sw, sh) = (f64::from(width), f64::from(height));
    let gh = sh.min(sw / total);
    // NeeView puts each page on whole pixels: the start and each page's size cut
    // down. With the fractional layout the second page of a spread sat 1 px left
    // of the one drawn (P0 of the AI prebuild, NOTES 2026-12-18).
    let mut x = ((sw - gh * total) / 2.).floor();
    let y = ((sh - gh) / 2.).floor();
    let h = gh.floor();
    aspects
        .iter()
        .map(|a| {
            let w = (gh * a).floor();
            let r = Rect { x, y, w, h };
            x += w;
            r
        })
        .collect()
}

/// Mean absolute difference of cell averages between the screen and the pages.
fn difference(screen: &Frame, pages: &[&Prepared], rects: &[Rect]) -> f64 {
    let (cx, cy) = CELLS;
    let sw = screen.width as usize;
    let mut total = 0.;
    let mut count = 0usize;
    for (page, r) in pages.iter().zip(rects) {
        let mut on_screen = vec![(0u64, 0u64); cx * cy];
        let x0 = r.x.ceil().max(0.) as usize;
        let x1 = ((r.x + r.w).floor() as usize).min(sw);
        let y0 = r.y.ceil().max(0.) as usize;
        let y1 = ((r.y + r.h).floor() as usize).min(screen.height as usize);
        if x1 <= x0 || y1 <= y0 {
            return f64::MAX;
        }
        let columns: Vec<usize> = (x0..x1)
            .map(|x| (((x as f64 + 0.5 - r.x) / r.w * cx as f64) as usize).min(cx - 1))
            .collect();
        for y in y0..y1 {
            let j = (((y as f64 + 0.5 - r.y) / r.h * cy as f64) as usize).min(cy - 1);
            let cells = &mut on_screen[j * cx..(j + 1) * cx];
            let line = &screen.rgb[(y * sw + x0) * 3..(y * sw + x1) * 3];
            for (p, &i) in line.chunks_exact(3).zip(&columns) {
                let cell = &mut cells[i];
                cell.0 += u64::from(luma(p));
                cell.1 += 1;
            }
        }
        let mut in_file = vec![(0u64, 0u64); cx * cy];
        for v in 0..page.height {
            let j = (v * cy / page.height).min(cy - 1);
            for u in 0..page.width {
                let i = (u * cx / page.width).min(cx - 1);
                let cell = &mut in_file[j * cx + i];
                cell.0 += u64::from(page.gray[v * page.width + u]);
                cell.1 += 1;
            }
        }
        for (a, b) in on_screen.iter().zip(&in_file) {
            if a.1 > 0 && b.1 > 0 {
                total += (a.0 as f64 / a.1 as f64 - b.0 as f64 / b.1 as f64).abs();
                count += 1;
            }
        }
    }
    if count == 0 {
        f64::MAX
    } else {
        total / count as f64
    }
}

/// Lays the prefetched colors over a capture showing these pages. The screen keeps
/// its own luminance; only each page's color offset is added. Err holds the best
/// mismatch score when no arrangement matches.
pub fn compose(screen: &Frame, pages: &[&Prepared]) -> Result<(Frame, f64), f64> {
    let orders: Vec<Vec<&Prepared>> = match pages {
        [a] => vec![vec![*a]],
        // Right-to-left manga first: the first page sits on the right.
        [a, b] => vec![vec![*b, *a], vec![*a, *b]],
        _ => return Err(f64::MAX),
    };
    let (score, order, rects) = orders
        .into_iter()
        .map(|order| {
            let rects = layout(screen.width, screen.height, &order);
            (difference(screen, &order, &rects), order, rects)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .ok_or(f64::MAX)?;
    if score > MATCH_LIMIT {
        return Err(score);
    }
    let sw = screen.width as usize;
    let mut out = screen.rgb.clone();
    for (page, r) in order.iter().zip(&rects) {
        let x0 = r.x.ceil().max(0.) as usize;
        let x1 = ((r.x + r.w).floor() as usize).min(sw);
        let y0 = r.y.ceil().max(0.) as usize;
        let y1 = ((r.y + r.h).floor() as usize).min(screen.height as usize);
        let sample = |pos: f64, origin: f64, extent: f64, size: usize| {
            let at = ((pos + 0.5 - origin) * size as f64 / extent - 0.5).clamp(0., (size - 1) as f64);
            let a = at as usize;
            (a, (a + 1).min(size - 1), (at - a as f64) as f32)
        };
        let xs: Vec<_> = (x0..x1).map(|x| sample(x as f64, r.x, r.w, page.width)).collect();
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let rows = &mut out[y0 * sw * 3..y1 * sw * 3];
        crate::par::rows(rows, sw * 3, |first, chunk| {
            for (n, line) in chunk.chunks_exact_mut(sw * 3).enumerate() {
                let y = y0 + first + n;
                let (va, vb, vt) = sample(y as f64, r.y, r.h, page.height);
                let (top, bottom) = (va * page.width, vb * page.width);
                for (k, &(ua, ub, ut)) in xs.iter().enumerate() {
                    let at = |plane: &dyn Fn(usize) -> f32| {
                        let row = |v: usize| plane(v + ua) * (1. - ut) + plane(v + ub) * ut;
                        row(top) * (1. - vt) + row(bottom) * vt
                    };
                    let gray = at(&|i| f32::from(page.gray[i]));
                    let p = (x0 + k) * 3;
                    let s = (y * sw + x0 + k) * 3;
                    let l = f32::from(luma(&screen.rgb[s..s + 3]));
                    for c in 0..3 {
                        let color = at(&|i| f32::from(page.color[i * 3 + c]));
                        line[p + c] = (l + color - gray).clamp(0., 255.).round() as u8;
                    }
                }
            }
        });
    }
    Ok((
        Frame {
            width: screen.width,
            height: screen.height,
            rgb: out,
        },
        score,
    ))
}

/// Where `render` puts these pages (x, y, width, height on the screen), in screen order.
pub fn page_rects(width: u32, height: u32, pages: &[&Frame]) -> Vec<(f64, f64, f64, f64)> {
    let aspects: Vec<f64> = pages.iter().map(|p| f64::from(p.width) / f64::from(p.height)).collect();
    layout_aspects(width, height, &aspects).into_iter().map(|r| (r.x, r.y, r.w, r.h)).collect()
}

/// The screen as NeeView would show these page files (gray, fit and centered
/// like `layout`), for analysing a page's motion before it is shown.
/// `pages` are in screen order, left to right.
pub fn render(width: u32, height: u32, background: [u8; 3], pages: &[&Frame]) -> Frame {
    render_with(width, height, background, pages, false)
}

/// `render` keeping the pages' colors (pages colored ahead, for the AI prebuild).
pub fn render_rgb(width: u32, height: u32, background: [u8; 3], pages: &[&Frame]) -> Frame {
    render_with(width, height, background, pages, true)
}

fn render_with(width: u32, height: u32, background: [u8; 3], pages: &[&Frame], color: bool) -> Frame {
    let aspects: Vec<f64> = pages.iter().map(|p| f64::from(p.width) / f64::from(p.height)).collect();
    let rects = layout_aspects(width, height, &aspects);
    draw(width, height, background, pages, &rects, color)
}

/// The pages drawn gray at the rects (x, y, w, h) given, as `locate` found them.
pub fn render_at(width: u32, height: u32, background: [u8; 3], pages: &[&Frame], rects: &[(f64, f64, f64, f64)]) -> Frame {
    let rects: Vec<Rect> = rects.iter().map(|&(x, y, w, h)| Rect { x, y, w, h }).collect();
    draw(width, height, background, pages, &rects, false)
}

fn draw(width: u32, height: u32, background: [u8; 3], pages: &[&Frame], rects: &[Rect], color: bool) -> Frame {
    let (sw, sh) = (width as usize, height as usize);
    let mut rgb = Vec::with_capacity(sw * sh * 3);
    for _ in 0..sw * sh {
        rgb.extend_from_slice(&background);
    }
    for (page, r) in pages.iter().zip(rects) {
        let (pw, ph) = (page.width as usize, page.height as usize);
        let x0 = r.x.ceil().max(0.) as usize;
        let x1 = ((r.x + r.w).floor() as usize).min(sw);
        let y0 = r.y.ceil().max(0.) as usize;
        let y1 = ((r.y + r.h).floor() as usize).min(sh);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let sample = |pos: usize, origin: f64, extent: f64, size: usize| {
            let at = ((pos as f64 + 0.5 - origin) * size as f64 / extent - 0.5).clamp(0., (size - 1) as f64);
            let a = at as usize;
            (a, (a + 1).min(size - 1), (at - a as f64) as f32)
        };
        let xs: Vec<_> = (x0..x1).map(|x| sample(x, r.x, r.w, pw)).collect();
        let gray = |i: usize| f32::from(luma(&page.rgb[i * 3..i * 3 + 3]));
        let rows = &mut rgb[y0 * sw * 3..y1 * sw * 3];
        crate::par::rows(rows, sw * 3, |first, chunk| {
            for (n, line) in chunk.chunks_exact_mut(sw * 3).enumerate() {
                let (va, vb, vt) = sample(y0 + first + n, r.y, r.h, ph);
                for (k, &(ua, ub, ut)) in xs.iter().enumerate() {
                    let p = (x0 + k) * 3;
                    if color {
                        for c in 0..3 {
                            let at = |i: usize| f32::from(page.rgb[i * 3 + c]);
                            let row = |v: usize| at(v * pw + ua) * (1. - ut) + at(v * pw + ub) * ut;
                            line[p + c] = (row(va) * (1. - vt) + row(vb) * vt).round().clamp(0., 255.) as u8;
                        }
                        continue;
                    }
                    let row = |v: usize| gray(v * pw + ua) * (1. - ut) + gray(v * pw + ub) * ut;
                    let g = (row(va) * (1. - vt) + row(vb) * vt).round().clamp(0., 255.) as u8;
                    line[p..p + 3].copy_from_slice(&[g; 3]);
                }
            }
        });
    }
    Frame { width, height, rgb }
}

/// Cell averages of a frame's luminance, to tell whether a rendered page is
/// the one on screen.
pub fn sketch(frame: &Frame) -> Vec<u8> {
    let (cx, cy) = CELLS;
    let (w, h) = (frame.width as usize, frame.height as usize);
    let mut sums = vec![(0u64, 0u64); cx * cy];
    // Every other pixel in each direction is plenty for 384 cells.
    for y in (0..h).step_by(2) {
        let row = (y * cy / h.max(1)).min(cy - 1) * cx;
        for x in (0..w).step_by(2) {
            let i = (y * w + x) * 3;
            let cell = &mut sums[row + (x * cx / w.max(1)).min(cx - 1)];
            cell.0 += u64::from(luma(&frame.rgb[i..i + 3]));
            cell.1 += 1;
        }
    }
    sums.iter().map(|(s, n)| if *n == 0 { 0 } else { (*s / *n) as u8 }).collect()
}

/// The sketch cells that lie wholly on the pages `render` draws. The reader's
/// background, bars or page numbers around the pages stay out of a comparison.
pub fn page_cells(width: u32, height: u32, pages: &[&Frame]) -> Vec<bool> {
    let (cx, cy) = CELLS;
    let aspects: Vec<f64> = pages.iter().map(|p| f64::from(p.width) / f64::from(p.height)).collect();
    let rects = layout_aspects(width, height, &aspects);
    let (Some(first), Some(last)) = (rects.first(), rects.last()) else {
        return vec![false; cx * cy];
    };
    let (left, right, top, bottom) = (first.x, last.x + last.w, first.y, first.y + first.h);
    let (w, h) = (f64::from(width), f64::from(height));
    (0..cy)
        .flat_map(|j| (0..cx).map(move |i| (i, j)))
        .map(|(i, j)| {
            let (x0, x1) = (i as f64 * w / cx as f64, (i + 1) as f64 * w / cx as f64);
            let (y0, y1) = (j as f64 * h / cy as f64, (j + 1) as f64 * h / cy as f64);
            x0 >= left && x1 <= right && y0 >= top && y1 <= bottom
        })
        .collect()
}

/// Mean absolute difference (0-255) of two sketches over the cells marked by
/// `page_cells`; MAX when they cannot compare.
pub fn sketch_distance_on(a: &[u8], b: &[u8], cells: &[bool]) -> f64 {
    if a.len() != b.len() || a.len() != cells.len() {
        return f64::MAX;
    }
    let (sum, n) = a.iter().zip(b).zip(cells).filter(|(_, on)| **on)
        .fold((0., 0usize), |(sum, n), ((x, y), _)| (sum + f64::from(x.abs_diff(*y)), n + 1));
    if n == 0 { f64::MAX } else { sum / n as f64 }
}

/// The largest sketch distance at which a rendered page counts as the screen.
pub const SKETCH_LIMIT: f64 = MATCH_LIMIT;

/// Mean luma difference (0-255) on the shrunk capture above which `locate` finds
/// no pages: the page files are not what is shown.
pub const LOCATE_LIMIT: f64 = MATCH_LIMIT;

fn gray(frame: &Frame) -> Vec<u8> {
    frame.rgb.chunks_exact(3).map(luma).collect()
}

/// `g` (w x h) averaged over k x k blocks: (pixels, width, height).
fn shrink(g: &[u8], w: usize, h: usize, k: usize) -> (Vec<u8>, usize, usize) {
    let (cw, ch) = (w / k, h / k);
    let mut out = vec![0u8; cw * ch];
    for y in 0..ch {
        for x in 0..cw {
            let s: u32 = (y * k..(y + 1) * k)
                .map(|r| g[r * w + x * k..r * w + (x + 1) * k].iter().map(|&v| u32::from(v)).sum::<u32>())
                .sum();
            out[y * cw + x] = (s / (k * k) as u32) as u8;
        }
    }
    (out, cw, ch)
}

/// Mean absolute difference of `part` (pw x ph) laid at (ox, oy) on `base` (bw
/// wide), every `step` pixels.
#[allow(clippy::too_many_arguments)]
fn difference_at(base: &[u8], bw: usize, part: &[u8], pw: usize, ph: usize, ox: usize, oy: usize, step: usize) -> f64 {
    let (mut sum, mut n) = (0u64, 0u64);
    for y in (0..ph).step_by(step) {
        let (b, p) = (&base[(oy + y) * bw + ox..], &part[y * pw..]);
        for x in (0..pw).step_by(step) {
            sum += u64::from(b[x].abs_diff(p[x]));
            n += 1;
        }
    }
    if n == 0 { f64::MAX } else { sum as f64 / n as f64 }
}

/// `difference_at` (every pixel) leaving out the quarter that differs most.
fn trimmed_difference_at(base: &[u8], bw: usize, part: &[u8], pw: usize, ph: usize, ox: usize, oy: usize) -> f64 {
    let mut counts = [0usize; 256];
    for y in 0..ph {
        let (b, p) = (&base[(oy + y) * bw + ox..], &part[y * pw..]);
        for x in 0..pw {
            counts[usize::from(b[x].abs_diff(p[x]))] += 1;
        }
    }
    let mut keep = pw * ph * 3 / 4;
    let n = keep.max(1);
    let mut sum = 0usize;
    for (d, &c) in counts.iter().enumerate() {
        let take = c.min(keep);
        sum += take * d;
        keep -= take;
        if keep == 0 {
            break;
        }
    }
    sum as f64 / n as f64
}

/// A page file's gray shrunk near the size it is drawn at, `k` times smaller than
/// `gh` tall: drawn small straight from a big file, the screentone and fine lines alias.
fn shrunk_for(p: &Frame, gh: usize, k: usize) -> Frame {
    let m = (p.height as usize * k / gh.max(1) / 2).max(1);
    if m == 1 {
        return p.clone();
    }
    let (g, w, h) = shrink(&gray(p), p.width as usize, p.height as usize, m);
    Frame { width: w.max(1) as u32, height: h.max(1) as u32, rgb: g.iter().flat_map(|&v| [v; 3]).collect() }
}

/// The page files' gray drawn as a strip side by side at page height `gh` (screen
/// pixels), shrunk `k` times, drawn from `src` (the files, or shrunk_for them):
/// gray, width, height, and the full-size rects.
fn strip(pages: &[&Frame], src: &[&Frame], gh: usize, k: usize) -> (Vec<u8>, usize, usize, Vec<Rect>) {
    let h = gh as f64;
    let mut x = 0.;
    let full: Vec<Rect> = pages
        .iter()
        .map(|p| {
            // Whole pixels like layout_aspects.
            let w = (h * f64::from(p.width) / f64::from(p.height)).floor();
            let r = Rect { x, y: 0., w, h };
            x += w;
            r
        })
        .collect();
    let s = k as f64;
    let small: Vec<Rect> = full.iter().map(|r| Rect { x: r.x / s, y: 0., w: r.w / s, h: h / s }).collect();
    let (sw, sh) = ((x / s).floor().max(1.) as u32, (h / s).floor().max(1.) as u32);
    (gray(&draw(sw, sh, [0; 3], src, &small, false)), sw as usize, sh as usize, full)
}

/// Where the page files are on a capture, found by looking for them instead of
/// assuming NeeView's layout (it centres pages in its own view, not in the capture,
/// shows them at other sizes as its bars come and go, fits a wide picture to the
/// width, and pairs pages by itself): the pages side by side at equal heights, at
/// any size from the largest that fits the capture down to 80 % of it, anywhere on it.
/// Looked for on the capture shrunk about 100 px wide, then about 400, then to the
/// pixel. Returns the screen order (indexes into `pages`) and each page's rect in
/// that order, or the best difference when the files are not on the capture.
pub fn locate(frame: &Frame, pages: &[&Frame]) -> Result<(Vec<usize>, Vec<(f64, f64, f64, f64)>), f64> {
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    if pages.is_empty() || pages.len() > 2 || fw < 32 || fh < 32 || pages.iter().any(|p| p.width == 0 || p.height == 0) {
        return Err(f64::MAX);
    }
    let shown = gray(frame);
    let (k1, k2) = ((fw.max(fh) / 100).max(1), (fw.max(fh) / 400).max(1));
    let (l1, w1, h1) = shrink(&shown, fw, fh, k1);
    let (l2, w2, h2) = shrink(&shown, fw, fh, k2);
    let orders: Vec<Vec<usize>> = if pages.len() == 2 { vec![vec![0, 1], vec![1, 0]] } else { vec![vec![0]] };
    let total: f64 = pages.iter().map(|p| f64::from(p.width) / f64::from(p.height)).sum();
    let top = (fh as f64).min(fw as f64 / total).floor() as usize;
    let low = (top * 4 / 5).max(16);
    if top < 16 {
        return Err(f64::MAX);
    }
    // Best place of a strip on a level near (x, y) (full pixels) within `reach` blocks
    // (None: anywhere): (difference, x, y) in full pixels.
    let place = |level: &[u8], lw: usize, lh: usize, k: usize, s: &[u8], sw: usize, sh: usize, near: Option<(usize, usize, usize)>| {
        let mut best = (f64::MAX, 0, 0);
        if sw > lw || sh > lh {
            return best;
        }
        let (xs, ys) = match near {
            Some((x, y, reach)) => ((x / k).saturating_sub(reach)..=(x / k + reach).min(lw - sw), (y / k).saturating_sub(reach)..=(y / k + reach).min(lh - sh)),
            None => (0..=lw - sw, 0..=lh - sh),
        };
        let step = ((sw * sh) as f64 / if near.is_some() { 5000. } else { 3000. }).sqrt().max(1.) as usize;
        for oy in ys {
            for ox in xs.clone() {
                let d = difference_at(level, lw, s, sw, sh, ox, oy, step);
                if d < best.0 {
                    best = (d, ox * k, oy * k);
                }
            }
        }
        best
    };
    // The files shrunk once for each level.
    let small1: Vec<Frame> = pages.iter().map(|p| shrunk_for(p, top, k1)).collect();
    let small2: Vec<Frame> = pages.iter().map(|p| shrunk_for(p, top, k2)).collect();
    let pick = |list: &[Frame], o: usize| -> Vec<Frame> { orders[o].iter().map(|&i| list[i].clone()).collect() };
    // 1: every size (a block apart) anywhere; the three best go on.
    let mut found: Vec<(f64, usize, usize, usize, usize)> = Vec::new();
    for (o, order) in orders.iter().enumerate() {
        let refs: Vec<&Frame> = order.iter().map(|&i| pages[i]).collect();
        let src = pick(&small1, o);
        let src: Vec<&Frame> = src.iter().collect();
        let mut gh = top;
        while gh >= low {
            let (s, sw, sh, _) = strip(&refs, &src, gh, k1);
            let (d, x, y) = place(&l1, w1, h1, k1, &s, sw, sh, None);
            found.push((d, o, gh, x, y));
            gh = gh.saturating_sub(k1.max(1));
            if k1 == 0 {
                break;
            }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.truncate(3);
    // 2: around each, sizes a level-2 block apart.
    let mut best: Option<(f64, usize, usize, usize, usize)> = None;
    for &(_, o, gh, x, y) in &found {
        let refs: Vec<&Frame> = orders[o].iter().map(|&i| pages[i]).collect();
        let src = pick(&small2, o);
        let src: Vec<&Frame> = src.iter().collect();
        let mut g = (gh + k1).min(top);
        while g + k1 >= gh && g >= low {
            let (s, sw, sh, _) = strip(&refs, &src, g, k2);
            let (d, px, py) = place(&l2, w2, h2, k2, &s, sw, sh, Some((x, y, k1 / k2 + 1)));
            let d = if d < f64::MAX { d.min(trimmed_difference_at(&l2, w2, &s, sw, sh, px / k2, py / k2)) } else { d };
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, o, g, px, py));
            }
            if g < k2 {
                break;
            }
            g -= k2;
        }
    }
    let Some((d, o, gh, x, y)) = best else {
        return Err(f64::MAX);
    };
    if d > LOCATE_LIMIT {
        return Err(d);
    }
    // 3: to the pixel. The size first, a level-1 block either way, keeping the middle
    // (where level 2 is surest), compared on the largest strip scaled to each size; then
    // the place at that size; then drawn at that size and placed exactly.
    let refs: Vec<&Frame> = orders[o].iter().map(|&i| pages[i]).collect();
    let dims = |g: usize| (refs.iter().map(|p| (g as f64 * f64::from(p.width) / f64::from(p.height)).floor() as usize).sum::<usize>(), g);
    let (big, bw, bh, _) = strip(&refs, &refs, top, 1);
    let scaled = |g: usize, ox: usize, oy: usize| -> f64 {
        let (sw, sh) = dims(g);
        if sw == 0 || ox + sw > fw || oy + sh > fh {
            return f64::MAX;
        }
        let (nu, nv) = (sw.min(150), sh.min(110));
        let xs: Vec<(usize, usize)> = (0..nu).map(|u| {
            let x = u * sw / nu;
            (x, (x * bw / sw).min(bw - 1))
        }).collect();
        let mut sum = 0u64;
        for v in 0..nv {
            let y = v * sh / nv;
            let (shown_row, big_row) = (&shown[(oy + y) * fw + ox..], &big[(y * bh / sh).min(bh - 1) * bw..]);
            for &(x, bx) in &xs {
                sum += u64::from(shown_row[x].abs_diff(big_row[bx]));
            }
        }
        sum as f64 / (nu * nv) as f64
    };
    let (sw, sh) = dims(gh);
    let middle = (x + sw / 2, y + sh / 2);
    let mut at = (f64::MAX, gh, x, y);
    for g in gh.saturating_sub(k1).max(low)..=(gh + k1).min(top) {
        let (sw, sh) = dims(g);
        let (px, py) = (middle.0.saturating_sub(sw / 2), middle.1.saturating_sub(sh / 2));
        for oy in py.saturating_sub(2)..=py + 2 {
            for ox in px.saturating_sub(2)..=px + 2 {
                let d = scaled(g, ox, oy);
                if d < at.0 {
                    at = (d, g, ox, oy);
                }
            }
        }
    }
    let (_, size, cx, cy) = at;
    let reach = k2 + 1;
    for oy in cy.saturating_sub(reach)..=cy + reach {
        for ox in cx.saturating_sub(reach)..=cx + reach {
            let d = scaled(size, ox, oy);
            if d < at.0 {
                at = (d, size, ox, oy);
            }
        }
    }
    // Drawn exactly at that size and two pixels either way (the scaled strip is a
    // pixel or two unsure), each placed within a pixel of the same middle.
    let (size, cx, cy) = (at.1, at.2, at.3);
    let middle = (cx + dims(size).0 / 2, cy + size / 2);
    let mut exact: Option<(f64, usize, usize, Vec<Rect>)> = None;
    for g in size.saturating_sub(2).max(low)..=(size + 2).min(top) {
        let (s, sw, sh, rects) = strip(&refs, &refs, g, 1);
        if sw > fw || sh > fh {
            continue;
        }
        let (px, py) = (middle.0.saturating_sub(sw / 2), middle.1.saturating_sub(sh / 2));
        let step = ((sw * sh) as f64 / 40_000.).sqrt().max(1.) as usize;
        for oy in py.saturating_sub(1)..=(py + 1).min(fh - sh) {
            for ox in px.saturating_sub(1)..=(px + 1).min(fw - sw) {
                let e = difference_at(&shown, fw, &s, sw, sh, ox, oy, step);
                if exact.as_ref().is_none_or(|b| e < b.0) {
                    exact = Some((e, ox, oy, rects.clone()));
                }
            }
        }
    }
    let Some(at) = exact else {
        return Err(f64::MAX);
    };
    Ok((orders[o].clone(), at.3.iter().map(|r| (r.x + at.1 as f64, r.y + at.2 as f64, r.w, r.h)).collect()))
}

/// A single-page notification can refer to a cover whose edge is cut by the
/// viewer. Only for read-ahead (not cache keys or current-page overlays), try a
/// narrowly clipped template. A real match must meet the corresponding edge.
pub fn locate_for_read_ahead(frame: &Frame, pages: &[&Frame]) -> Result<Vec<usize>, f64> {
    match locate(frame, pages) {
        Ok((order, _)) => Ok(order),
        Err(d) if pages.len() == 1 && d <= LOCATE_LIMIT * 2. && clipped_ahead_page(frame, pages[0]) => Ok(vec![0]),
        Err(d) => Err(d),
    }
}

fn clipped_ahead_page(frame: &Frame, page: &Frame) -> bool {
    // Try a 2–4% horizontal clip; keep the usual image acceptance threshold
    // and require the same edge of the capture. Reject interior partial matches.
    for pct in [3, 2, 4] {
        let cut = page.width * pct / 100;
        if cut == 0 { continue; }
        for left in [false, true] {
            let template = crop(page, (if left { cut } else { 0 }, 0, page.width - cut, page.height));
            if let Ok((_, rects)) = locate(frame, &[&template]) {
                let (x, _, w, _) = rects[0];
                let gap = if left { x } else { f64::from(frame.width) - (x + w) };
                if (0.0..=4.0).contains(&gap) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_plays_is_told_from_its_file() {
        let moving = |n: u8| {
            let mut a = crate::webp::Animation::new(16, 16, 75).unwrap();
            for i in 0..n {
                a.add(&[i * 60, 0, 0].repeat(256), u32::from(i) * 80).unwrap();
            }
            a.finish(u32::from(n) * 80).unwrap()
        };
        let still = crate::webp::still(16, 16, &[9; 768], 75).unwrap();
        // 1 x 1, a two-color table, a looping mark, then `n` pictures.
        let gif = |n: usize| {
            let mut b = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
            b.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0");
            for _ in 0..n {
                b.extend_from_slice(b"\x21\xf9\x04\0\x0a\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0");
            }
            b.push(0x3b);
            b
        };
        let is = |b: &[u8]| animated(&mut &b[..]);
        assert!(is(&moving(3)) && !is(&still));
        assert!(is(&gif(2)) && !is(&gif(1)) && !is(&gif(2)[..30]));
        assert!(!is(b"") && !is(&[0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        let dir = std::env::temp_dir().join(format!("ccm-plays-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in [("a.webp", moving(3)), ("b.webp", still), ("c.GIF", gif(2))] {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let mut loader = Loader::default();
        let seen = ["a.webp", "b.webp", "c.GIF", "none.webp"].map(|n| loader.plays(&dir.join(n).display().to_string()));
        assert_eq!(seen, [true, false, true, false]);
        let view = ["b.webp", "a.webp"].map(|n| dir.join(n).display().to_string());
        let (files, answer) = check_plays(&view).unwrap();
        assert!(files == view && answer.recv().unwrap());
        assert!(check_plays(&[dir.join("1.jpg").display().to_string()]).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_page_is_analysed_as_large_as_it_is_shown() {
        let page = |width: u32, height: u32| Frame { width, height, rgb: vec![90; (width * height * 3) as usize] };
        let size = |f: Frame| (f.width, f.height);
        assert_eq!(size(as_shown(&page(85, 120), (270, 168))), (119, 168));
        assert_eq!(size(as_shown(&page(200, 100), (270, 168))), (270, 135));
        let large = as_shown(&page(2000, 2000), (270, 168));
        assert!(large.rgb.iter().all(|&v| v == 90) && size(large) == (168, 168));
    }

    #[test]
    fn the_last_pages_of_each_book_are_remembered() {
        let file = std::env::temp_dir().join("opencode").join(format!("ccm-pages-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let pages = |book: &str, view: &[&str]| Pages { pid: 7, book: book.into(), view: view.iter().map(|v| (*v).into()).collect(), next: vec!["n".into()], version: 2 };
        remember(&file, &pages(r"D:\a.zip", &[r"D:\a.zip\1.jpg"])).unwrap();
        remember(&file, &pages(r"D:\b", &[r"D:\b\2.jpg", r"D:\b\3.jpg"])).unwrap();
        remember(&file, &pages(r"d:\A.zip", &[r"D:\a.zip\5.jpg"])).unwrap();
        let back = remembered(&file);
        assert_eq!(back.iter().map(|p| (p.book.as_str(), p.view.len(), p.pid, p.next.len())).collect::<Vec<_>>(), [(r"d:\A.zip", 1, 0, 0), (r"D:\b", 2, 0, 0)]);
        assert_eq!(back[0].view, [r"D:\a.zip\5.jpg"]);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn page_union_is_where_neeview_puts_the_pages() {
        // Measured (AI loop log): a spread of 1125x1600 pages in 2590x1675 at x 117 and
        // 1294, 1177 wide; one 1184 wide page at x 702.
        let page = Frame { width: 1125, height: 1600, rgb: Vec::new() };
        assert_eq!(page_union(2590, 1675, &[&page, &page]), (117, 0, 2354, 1675));
        let one = Frame { width: 1184, height: 1675, rgb: Vec::new() };
        assert_eq!(page_union(2590, 1675, &[&one]), (703, 0, 1184, 1675));
        // A capture of part of a 2707 wide view starting at x 162 (measured): the page
        // sits where NeeView centres it in the view.
        let page = Frame { width: 1000, height: 1415, rgb: Vec::new() };
        let (x, _, _, _) = page_union(2707, 1684, &[&page]);
        assert_eq!(page_rects_in(2707, 162, 2383, 1684, &[&page])[0].0, f64::from(x) - 162.);
        let f = Frame { width: 4, height: 3, rgb: (0..36).collect() };
        assert_eq!(crop(&f, (1, 1, 2, 2)).rgb, vec![15, 16, 17, 18, 19, 20, 27, 28, 29, 30, 31, 32]);
    }

    #[test]
    fn header_size_reads_the_size_without_decoding() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(40, 30));
        for format in [ImageFormat::Png, ImageFormat::Jpeg] {
            let mut bytes = Vec::new();
            img.write_to(&mut Cursor::new(&mut bytes), format).unwrap();
            assert_eq!(header_size(&mut bytes.as_slice()), Ok((40, 30)));
        }
        assert!(header_size(&mut &b"not an image"[..]).is_err());
    }

    fn page(width: u32, height: u32, seed: u32) -> Frame {
        let mut rgb = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let v = [30, 100, 170, 230][((x / 60) * 7 + (y / 70) * 3 + seed) as usize % 4];
                rgb.extend_from_slice(&[v as u8; 3]);
            }
        }
        Frame { width, height, rgb }
    }

    fn tinted(f: &Frame) -> Frame {
        let mut out = f.clone();
        for p in out.rgb.chunks_exact_mut(3) {
            p[0] = p[0].saturating_add(20);
        }
        out
    }

    fn shown(pages: &[&Frame], width: u32, height: u32) -> Frame {
        let prepared: Vec<Prepared> = pages.iter().map(|p| Prepared::new(p, p).unwrap()).collect();
        let refs: Vec<&Prepared> = prepared.iter().collect();
        let rects = layout(width, height, &refs);
        let mut rgb = vec![40u8; (width * height * 3) as usize];
        for (p, r) in pages.iter().zip(&rects) {
            for y in r.y.ceil() as u32..(r.y + r.h).floor() as u32 {
                for x in r.x.ceil() as u32..(r.x + r.w).floor() as u32 {
                    let u = (((f64::from(x) + 0.5 - r.x) / r.w * f64::from(p.width)) as u32).min(p.width - 1);
                    let v = (((f64::from(y) + 0.5 - r.y) / r.h * f64::from(p.height)) as u32).min(p.height - 1);
                    let s = ((v * p.width + u) * 3) as usize;
                    let d = ((y * width + x) * 3) as usize;
                    rgb[d..d + 3].copy_from_slice(&p.rgb[s..s + 3]);
                }
            }
        }
        Frame { width, height, rgb }
    }

    #[test]
    fn page_lists_round_trip_and_reject_garbage() {
        let args: Vec<String> = ["--command=pages", "--book=D:\\b\\a.zip", "--view=D:\\b\\a.zip\\1.jpg", "--next=D:\\b\\a.zip\\2.jpg"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let pages = Pages::from_args(42, &args);
        assert_eq!(Pages::parse(&pages.encode()), Some(pages));
        assert_eq!(Pages::parse("garbage"), None);
        assert_eq!(Pages::parse("pid\t1\nbook\tx\n"), None, "no page on screen");
    }

    #[test]
    fn a_spread_matches_in_reading_order_and_takes_the_colors() {
        let (a, b) = (page(300, 420, 0), page(300, 420, 1));
        let screen = shown(&[&b, &a], 900, 500);
        let pa = Prepared::new(&a, &tinted(&a)).unwrap();
        let pb = Prepared::new(&b, &tinted(&b)).unwrap();
        let (out, score) = compose(&screen, &[&pa, &pb]).unwrap();
        assert!(score < 3., "score {score}");
        let mid = ((250 * 900 + 450) * 3) as usize;
        assert!(out.rgb[mid] > out.rgb[mid + 1], "red offset applied");
        let margin = ((250 * 900 + 5) * 3) as usize;
        assert_eq!(&out.rgb[margin..margin + 3], &[40, 40, 40], "outside the pages untouched");
    }

    /// Manual check against a real archive (read only):
    #[test]
    fn pages_of_a_7z_book_are_read_with_the_ones_after_them() {
        let png = |shade: u8| {
            let mut out = Vec::new();
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(40, 60, image::Rgb([shade; 3])))
                .write_to(&mut Cursor::new(&mut out), image::ImageOutputFormat::Png)
                .unwrap();
            out
        };
        let pages: Vec<(String, Vec<u8>)> = (0..12u8).map(|i| (format!("第1話 [a]/頁{i:02}.png"), png(i * 20))).collect();
        let mut files: Vec<(&str, &[u8])> = pages.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        files.push(("z/small.avif", crate::avif::tests::SMALL));
        files.push(("第1話 [a]/readme.txt", b"no page"));
        let Some((dir, book)) = crate::tar_archive::tests::make_7z("prefetch-7z", &files) else { return };
        let path = |member: &str| format!("{}\\{}", book.display(), member.replace('/', "\\"));
        let mut loader = Loader::default();
        let first = loader.load(&path(&pages[2].0)).unwrap();
        assert_eq!((first.width, first.height, first.rgb[0]), (40, 60, 40));
        assert!(loader.read_ahead.as_ref().unwrap().1.len() > 1);
        // The next pages come from what was read with the first, without the book.
        let held = loader.read_ahead.as_ref().unwrap().1[1].0.clone();
        std::fs::rename(&book, dir.join("away")).unwrap();
        std::fs::write(&book, b"gone").unwrap();
        assert!(loader.load(&path(&held)).is_ok());
        std::fs::rename(dir.join("away"), &book).unwrap();
        for (i, (name, _)) in pages.iter().enumerate() {
            assert_eq!(loader.load(&path(name)).unwrap().rgb[0], i as u8 * 20);
            assert_eq!(loader.dimensions(&path(name)), Ok((40, 60)));
        }
        assert!(loader.load(&path("第1話 [a]/none.png")).is_err());
        assert!(Loader::default().load_while(&path(&pages[11].0), &|| false).is_err());
        if crate::avif::dimensions(crate::avif::tests::SMALL).is_ok() {
            let page = loader.load(&path("z/small.avif")).unwrap();
            assert_eq!((page.width, page.height), (160, 120));
            assert_eq!(loader.dimensions(&path("z/small.avif")), Ok((160, 120)));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// COMICOLORMATE_PAGE="D:\books\a.zip\001.jpg" cargo test --release real_archive_page -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_archive_page() {
        let page = std::env::var("COMICOLORMATE_PAGE").unwrap();
        let start = std::time::Instant::now();
        let frame = Loader::default().load(&page).unwrap();
        eprintln!(
            "{}x{} in {:.2}s, wants color: {}",
            frame.width,
            frame.height,
            start.elapsed().as_secs_f64(),
            wants_color(&frame)
        );
    }

    #[test]
    fn rendering_in_color_keeps_the_gray_layout_and_the_page_colors() {
        let (a, b) = (page(300, 420, 0), page(300, 420, 1));
        assert_eq!(render_rgb(700, 450, [20, 20, 20], &[&a, &b]).rgb, render(700, 450, [20, 20, 20], &[&a, &b]).rgb);
        let red = Frame { width: 300, height: 420, rgb: [200u8, 40, 10].repeat(300 * 420) };
        let out = render_rgb(700, 450, [0, 0, 0], &[&red]);
        let mid = ((225 * 700 + 350) * 3) as usize;
        assert_eq!(&out.rgb[mid..mid + 3], &[200, 40, 10]);
    }

    #[test]
    fn a_rendered_spread_matches_the_screen_and_another_does_not() {
        let (a, b, c) = (page(300, 420, 0), page(300, 420, 1), page(300, 420, 2));
        let screen = shown(&[&b, &a], 900, 500);
        let same = render(900, 500, [40; 3], &[&b, &a]);
        let other = render(900, 500, [40; 3], &[&c, &a]);
        let cells = page_cells(900, 500, &[&b, &a]);
        let d = sketch_distance_on(&sketch(&screen), &sketch(&same), &cells);
        assert!(d < 3., "same pages {d}");
        let d = sketch_distance_on(&sketch(&screen), &sketch(&other), &cells);
        assert!(d > SKETCH_LIMIT, "other pages {d}");
        // The two pages the other way round: the reading direction shows.
        let swapped = render(900, 500, [40; 3], &[&a, &b]);
        let d = sketch_distance_on(&sketch(&screen), &sketch(&swapped), &cells);
        assert!(d > SKETCH_LIMIT, "swapped pages {d}");
    }

    #[test]
    fn pages_are_found_wherever_the_reader_puts_them() {
        // A spread as tall as the capture, off centre, over a busy background (the
        // user's reader shows the windows behind it in its margins).
        let (a, b) = (page(300, 420, 0), page(300, 420, 1));
        // Another page with no repeating pattern (a shifted page() is another page()).
        let mut seed = 7u32;
        let c = Frame { width: 300, height: 420, rgb: (0..300 * 420).flat_map(|i| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            [((seed >> 16) as u8 / 2).wrapping_add((i % 300 / 3) as u8); 3]
        }).collect() };
        let mut capture = page(1000, 600, 3);
        let strip = render_at(856, 600, [0; 3], &[&b, &a], &[(0., 0., 428., 600.), (428., 0., 428., 600.)]);
        for y in 0..600usize {
            let d = (y * 1000 + 137) * 3;
            capture.rgb[d..d + 856 * 3].copy_from_slice(&strip.rgb[y * 856 * 3..(y + 1) * 856 * 3]);
        }
        let (order, rects) = locate(&capture, &[&a, &b]).unwrap();
        assert_eq!(order, vec![1, 0]);
        assert_eq!(rects, vec![(137., 0., 428., 600.), (565., 0., 428., 600.)]);
        assert!(locate(&capture, &[&c]).is_err());
        // A reader bar over the bottom of the pages: still found there.
        for v in &mut capture.rgb[520 * 1000 * 3..] {
            *v = 250;
        }
        assert_eq!(locate(&capture, &[&a, &b]).unwrap().1[0], (137., 0., 428., 600.));
        // Shown smaller than the capture (the reader's bars came into it): found at its size.
        let mut capture = page(1000, 600, 3);
        let strip = render_at(814, 570, [0; 3], &[&a, &b], &[(0., 0., 407., 570.), (407., 0., 407., 570.)]);
        for y in 0..570usize {
            let d = ((y + 13) * 1000 + 90) * 3;
            capture.rgb[d..d + 814 * 3].copy_from_slice(&strip.rgb[y * 814 * 3..(y + 1) * 814 * 3]);
        }
        assert_eq!(locate(&capture, &[&a, &b]).unwrap(), (vec![0, 1], vec![(90., 13., 407., 570.), (497., 13., 407., 570.)]));
        // A wide picture fit to the capture's width, lower than its middle.
        let wide = page(640, 360, 1);
        let mut capture = page(800, 600, 2);
        let strip = render_at(800, 450, [0; 3], &[&wide], &[(0., 0., 800., 450.)]);
        capture.rgb[100 * 800 * 3..550 * 800 * 3].copy_from_slice(&strip.rgb);
        assert_eq!(locate(&capture, &[&wide]).unwrap().1, vec![(0., 100., 800., 450.)]);
    }

    #[test]
    fn read_ahead_accepts_slightly_clipped_cover_at_reader_edge() {
        let cover = Frame { width: 500, height: 700, rgb: (0..500 * 700).flat_map(|i| {
            let (x, y) = (i % 500, i / 500);
            let v = if ((x / 19) + (y / 33) + (x / 127) * (y / 83)) % 2 == 0 { 48 } else { 208 };
            [v; 3]
        }).collect() };
        let mut seed = 7u32;
        let unrelated = Frame { width: 500, height: 700, rgb: (0..500 * 700).flat_map(|i| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            [((seed >> 16) as u8 / 2).wrapping_add((i % 500 / 3) as u8); 3]
        }).collect() };
        let mut capture = page(600, 710, 2);
        let clipped = crop(&cover, (0, 0, 485, 700));
        for y in 0..700usize {
            let d = ((y + 5) * 600 + 115) * 3;
            capture.rgb[d..d + 485 * 3].copy_from_slice(&clipped.rgb[y * 485 * 3..(y + 1) * 485 * 3]);
        }
        assert!(clipped_ahead_page(&capture, &cover));
        assert!(!clipped_ahead_page(&capture, &unrelated));
        assert_eq!(locate_for_read_ahead(&capture, &[&cover]), Ok(vec![0]));
        assert!(locate_for_read_ahead(&capture, &[&unrelated]).is_err());
    }

    /// Timing on a reader-sized capture (2707x1715, one page 1684 tall at y 31).
    #[test]
    #[ignore]
    fn locate_time_on_a_reader_sized_capture() {
        let mut seed = 3u32;
        let mut noise = |w: u32, h: u32| Frame { width: w, height: h, rgb: (0..w * h).flat_map(|i| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            [((seed >> 16) as u8 / 3).wrapping_add(((i % w) / 9 + (i / w) / 13) as u8); 3]
        }).collect() };
        let p = noise(1200, 1700);
        let mut capture = noise(2707, 1715);
        let gh = 1684usize;
        let pw = (gh as f64 * 1200. / 1700.).floor() as usize;
        let s = render_at(pw as u32, gh as u32, [0; 3], &[&p], &[(0., 0., pw as f64, gh as f64)]);
        for y in 0..gh {
            let d = ((y + 31) * 2707 + 700) * 3;
            capture.rgb[d..d + pw * 3].copy_from_slice(&s.rgb[y * pw * 3..(y + 1) * pw * 3]);
        }
        let t = std::time::Instant::now();
        let r = locate(&capture, &[&p]);
        println!("locate {:?} in {} ms", r, t.elapsed().as_millis());
        assert_eq!(r.unwrap().1, vec![(700., 31., pw as f64, gh as f64)]);
    }

    #[test]
    fn bars_beside_the_pages_do_not_count() {
        let (a, b) = (page(300, 420, 0), page(300, 420, 1));
        let mut screen = shown(&[&b, &a], 900, 500);
        // A reader's bar down the left edge and a lighter background.
        for y in 0..500usize {
            for x in 0..900usize {
                let i = (y * 900 + x) * 3;
                if x < 40 || screen.rgb[i] == 40 {
                    screen.rgb[i..i + 3].copy_from_slice(&[if x < 40 { 250 } else { 90 }; 3]);
                }
            }
        }
        let cells = page_cells(900, 500, &[&b, &a]);
        assert!(cells.iter().any(|c| *c) && !cells.iter().all(|c| *c));
        let drawn = render(900, 500, [40; 3], &[&b, &a]);
        let d = sketch_distance_on(&sketch(&screen), &sketch(&drawn), &cells);
        assert!(d < 3., "bars {d}");
    }

    #[test]
    fn page_lists_carry_the_script_version() {
        let args: Vec<String> = ["--version=2", "--book=a.zip", "--view=C:\\a.zip\\1.jpg"].iter().map(|s| s.to_string()).collect();
        let pages = Pages::from_args(1, &args);
        assert_eq!(pages.version, 2);
        assert_eq!(Pages::parse(&pages.encode()).unwrap().version, 2);
        assert_eq!(Pages::parse("pid\t1\nbook\tx\nview\ty\n").unwrap().version, 0);
    }

    #[test]
    fn only_color_pages_stay_as_drawn() {
        // Stripes, red where `red` says so.
        let page = |w: u32, h: u32, red: fn(u32) -> bool| Frame { width: w, height: h, rgb: (0..h).flat_map(|y| (0..w).flat_map(move |x| match (y / 9 % 2, red(x)) {
            (0, true) => [220u8, 40, 40],
            (0, false) => [90; 3],
            _ => [255; 3],
        })).collect() };
        assert!(stays_as_drawn(&page(300, 200, |_| true)) && stays_as_drawn(&page(200, 300, |_| true)));
        assert!(!stays_as_drawn(&page(300, 200, |_| false)) && !stays_as_drawn(&page(200, 300, |_| false)));
        assert!(!stays_as_drawn(&page(300, 200, |x| x < 150)));
        assert!(!wants_color(&page(200, 300, |_| true)) && wants_color(&page(200, 300, |_| false)));
    }

    #[test]
    fn another_page_is_rejected() {
        let (a, b) = (page(300, 420, 0), page(300, 420, 1));
        let screen = shown(&[&b], 600, 500);
        let pa = Prepared::new(&a, &a).unwrap();
        assert!(compose(&screen, &[&pa]).is_err());
    }
}
