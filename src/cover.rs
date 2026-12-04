//! Optional cover lookup for an exact path published by NeeView. All work runs off the UI thread.
use crate::{scene, window::Frame};
use image::{io::Limits, io::Reader as ImageReader, ImageFormat};
use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

const MAX_ENCODED: u64 = 24 * 1024 * 1024;
const MAX_PIXELS: u64 = 24_000_000;
const MAX_ENTRIES: usize = 6000;
const COVER_EDGE: u32 = 384;

pub fn candidate(book_key: &str) -> Result<Option<Frame>, String> {
    let Some(path) = book_key.strip_prefix("book:").map(Path::new) else {
        return Ok(None);
    };
    if !path.is_absolute() {
        return Ok(None);
    }
    if path.is_dir() {
        let entries = fs::read_dir(path).map_err(|e| e.to_string())?;
        let mut pages = Vec::new();
        for entry in entries.take(MAX_ENTRIES).flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let item = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(is_cover) = image_name(&name) {
                pages.push((name, is_cover, item));
            }
        }
        for item in prioritized(pages) {
            if let Ok(file) = File::open(item) {
                if let Some(cover) = decode_source(file) {
                    return Ok(Some(cover));
                }
            }
        }
        return Ok(None);
    }
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("zip") || s.eq_ignore_ascii_case("cbz"))
    {
        return Ok(None);
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > 2 * 1024 * 1024 * 1024 {
        return Ok(None);
    }
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    if archive.len() > MAX_ENTRIES {
        return Ok(None);
    }
    // Use the central directory in memory. Seeking each member is costly on network drives.
    let pages = archive
        .file_names()
        .filter_map(|name| {
            image_name(name).map(|is_cover| (name.to_owned(), is_cover, name.to_owned()))
        })
        .collect();
    for name in prioritized(pages) {
        if let Ok(entry) = archive.by_name(&name) {
            if entry.size() <= MAX_ENCODED {
                if let Some(cover) = decode_source(entry) {
                    return Ok(Some(cover));
                }
            }
        }
    }
    Ok(None)
}

fn image_name(name: &str) -> Option<bool> {
    let pieces = name.split(['/', '\\']);
    if pieces
        .clone()
        .any(|p| p.starts_with('.') || p.eq_ignore_ascii_case("__MACOSX"))
    {
        return None;
    }
    let base = pieces.last()?.to_lowercase();
    let (stem, ext) = base.rsplit_once('.')?;
    if !matches!(ext, "jpg" | "jpeg" | "png" | "webp") {
        return None;
    }
    let cover = (!stem.contains("back") && !stem.contains("裏"))
        && (stem.starts_with("cover")
            || stem.ends_with("cover")
            || stem.contains("frontcover")
            || stem.contains("表紙"));
    Some(cover)
}

// Compare digit runs by magnitude so "2" comes before "10", including inside folder names.
fn page_order(left: &str, right: &str) -> Ordering {
    let (mut a, mut b) = (left.as_bytes(), right.as_bytes());
    while !a.is_empty() && !b.is_empty() {
        if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
            let n = a
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(a.len());
            let m = b
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(b.len());
            let ca = &a[..n];
            let cb = &b[..m];
            let sa = &ca[ca.iter().position(|c| *c != b'0').unwrap_or(ca.len())..];
            let sb = &cb[cb.iter().position(|c| *c != b'0').unwrap_or(cb.len())..];
            let cmp = sa.len().cmp(&sb.len()).then_with(|| sa.cmp(sb));
            if cmp != Ordering::Equal {
                return cmp;
            }
            a = &a[n..];
            b = &b[m..];
        } else {
            let cmp = a[0].to_ascii_lowercase().cmp(&b[0].to_ascii_lowercase());
            if cmp != Ordering::Equal {
                return cmp;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len()).then_with(|| left.cmp(right))
}

fn prioritized<T>(mut pages: Vec<(String, bool, T)>) -> Vec<T> {
    pages.sort_by(|a, b| page_order(&a.0, &b.0));
    let mut named = Vec::new();
    let mut first = Vec::new();
    for (index, (_, is_cover, item)) in pages.into_iter().enumerate() {
        if is_cover && named.len() < 3 {
            named.push(item);
        } else if index < 3 {
            first.push(item);
        }
    }
    named.extend(first);
    named
}

fn decode_source(reader: impl Read) -> Option<Frame> {
    let mut bytes = Vec::new();
    reader.take(MAX_ENCODED + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_ENCODED {
        return None;
    }
    let format = image::guess_format(&bytes).ok()?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
    ) {
        return None;
    }
    let make_reader = || ImageReader::with_format(Cursor::new(bytes.as_slice()), format);
    let (width, height) = make_reader().into_dimensions().ok()?;
    if width < 8 || height < 8 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(12000);
    limits.max_image_height = Some(12000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut decoder = make_reader();
    decoder.limits(limits);
    let page = decoder.decode().ok()?;
    let thumbnail = if width.max(height) > COVER_EDGE {
        page.thumbnail(COVER_EDGE, COVER_EDGE)
    } else {
        page
    };
    let rgb = thumbnail.into_rgb8();
    let (w, h) = rgb.dimensions();
    let pixels = rgb.into_raw();
    let info = scene::inspect(w, h, &pixels)?;
    info.reference_eligible.then_some(Frame {
        width: w,
        height: h,
        rgb: pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_candidates_prefer_named_front_cover_and_limit_reads() {
        let files = [
            "10.png",
            "3.png",
            "7.png",
            "2.png",
            "4.png",
            "my-frontcover.jpg",
        ];
        let pages = files
            .iter()
            .map(|&n| (n.into(), image_name(n).unwrap(), n))
            .collect();
        assert_eq!(
            prioritized(pages),
            ["my-frontcover.jpg", "2.png", "3.png", "4.png"]
        );
        assert_eq!(image_name("__MACOSX/._cover.jpg"), None);
        assert_eq!(image_name("backcover.jpg"), Some(false));
    }
}
