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

/// Reads page images from folders and zip/cbz archives, keeping the last archive open.
#[derive(Default)]
pub struct Loader {
    archive: Option<(PathBuf, ZipArchive<File>)>,
    /// Member names read with the system code page (NeeView's reading of
    /// archives whose names are not marked UTF-8, e.g. Shift_JIS), lowercase.
    local_names: Option<Vec<(String, usize)>>,
}

impl Loader {
    /// `page` is NeeView's page path: a file, or an archive path followed by the member
    /// name ("D:\\books\\a.zip\\001.jpg"). Large pages are reduced to EDGE.
    pub fn load(&mut self, page: &str) -> Result<Frame, String> {
        self.open(page, |r| decode(r))
    }

    /// The page's size from its image header, without decoding it.
    pub fn dimensions(&mut self, page: &str) -> Result<(u32, u32), String> {
        self.open(page, header_size)
    }

    fn open<T>(&mut self, page: &str, read: impl FnOnce(&mut dyn Read) -> Result<T, String>) -> Result<T, String> {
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
        if !archive
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("zip") || s.eq_ignore_ascii_case("cbz"))
        {
            return Err("zip・cbz以外の書庫は先読みしません".into());
        }
        let member: Vec<String> = path
            .strip_prefix(archive)
            .map_err(|e| e.to_string())?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let member = member.join("/");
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

/// A page image name (jpg, png, webp; GIF pages are not read ahead).
pub fn is_page_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".jpg", ".jpeg", ".png", ".webp"].iter().any(|e| lower.ends_with(e))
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
fn local_name(raw: &[u8]) -> String {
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

/// An image's size from its first bytes (64 KB, more while the header goes on).
fn header_size(reader: &mut dyn Read) -> Result<(u32, u32), String> {
    let mut bytes = Vec::new();
    let mut limit: u64 = 64 * 1024;
    loop {
        let want = limit - bytes.len() as u64;
        (&mut *reader).take(want).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let ended = (bytes.len() as u64) < limit;
        let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
        if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) {
            return Err("JPEG・PNG・WebP以外の画像は先読みしません".into());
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

fn decode(reader: impl Read) -> Result<Frame, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_ENCODED + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_ENCODED {
        return Err("ページの画像が大きすぎます".into());
    }
    let format = image::guess_format(&bytes).map_err(|e| e.to_string())?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) {
        return Err("JPEG・PNG・WebP以外の画像は先読みしません".into());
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
    let (sw, sh) = (width as usize, height as usize);
    let mut rgb = Vec::with_capacity(sw * sh * 3);
    for _ in 0..sw * sh {
        rgb.extend_from_slice(&background);
    }
    for (page, r) in pages.iter().zip(&rects) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn another_page_is_rejected() {
        let (a, b) = (page(300, 420, 0), page(300, 420, 1));
        let screen = shown(&[&b], 600, 500);
        let pa = Prepared::new(&a, &a).unwrap();
        assert!(compose(&screen, &[&pa]).is_err());
    }
}
