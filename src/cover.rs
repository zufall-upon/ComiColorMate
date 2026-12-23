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

/// The longest the names, then the pages, of a rar or 7z book are read for its
/// cover: the page on screen waits for it.
const TAR_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

pub fn candidate(book_key: &str, wanted: &dyn Fn() -> bool) -> Result<Option<Frame>, String> {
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
    if crate::tar_archive::reads(path) {
        return packed(path, wanted);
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

/// The cover of a rar or 7z book. Its names come first, so only the few files that
/// may be the cover are kept while the book is read once.
fn packed(path: &Path, wanted: &dyn Fn() -> bool) -> Result<Option<Frame>, String> {
    let names = crate::tar_archive::listing(path, TAR_LIMIT, wanted)?;
    if names.len() > MAX_ENTRIES {
        return Ok(None);
    }
    let pages = names
        .iter()
        .filter_map(|(at, name)| {
            let name = crate::prefetch::local_name(name);
            image_name(name.trim_start_matches("./")).map(|is_cover| (name, is_cover, *at))
        })
        .collect();
    let chosen = prioritized(pages);
    let mut files: Vec<Option<Vec<u8>>> = vec![None; chosen.len()];
    let end = crate::tar_archive::each(path, TAR_LIMIT, wanted, &mut |at, _, size, data| {
        if size <= MAX_ENCODED && chosen.contains(&at) {
            let mut bytes = Vec::new();
            data.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            for (file, _) in files.iter_mut().zip(&chosen).filter(|(_, &i)| i == at) {
                *file = Some(bytes.clone());
            }
        }
        Ok(chosen.iter().any(|&i| i > at))
    });
    let cover = files.into_iter().flatten().find_map(|bytes| decode_source(bytes.as_slice()));
    if cover.is_none() {
        end?;
    }
    Ok(cover)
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
    if !matches!(ext, "jpg" | "jpeg" | "png" | "webp" | "avif") {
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
    if crate::avif::is_avif(&bytes) {
        let page = crate::avif::decode(&bytes, COVER_EDGE, MAX_PIXELS).ok()??;
        return scene::inspect(page.width, page.height, &page.rgb)?.reference_eligible.then_some(page);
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
    fn the_cover_of_a_7z_book_is_found_by_name_or_order() {
        let page = |color: bool| {
            let mut out = Vec::new();
            let image = image::RgbImage::from_fn(300, 420, |x, y| {
                let v = (x * 7 + y * 3) as u8;
                image::Rgb(if color { [v, (x / 2) as u8, 255 - (y / 2) as u8] } else { [v; 3] })
            });
            image::DynamicImage::ImageRgb8(image).write_to(&mut Cursor::new(&mut out), image::ImageOutputFormat::Png).unwrap();
            out
        };
        let (color, gray) = (page(true), page(false));
        assert!(decode_source(color.as_slice()).is_some() && decode_source(gray.as_slice()).is_none());
        for (files, found) in [
            (vec![("a/1.png", &gray), ("a/2.png", &gray), ("a/3.png", &gray), ("a/4.png", &gray), ("z/表紙.png", &color)], true),
            (vec![("a/1.png", &gray), ("a/2.png", &color), ("a/3.png", &gray)], true),
            (vec![("a/1.png", &gray), ("a/2.png", &gray), ("a/3.png", &gray), ("a/4.png", &color)], false),
        ] {
            let files: Vec<(&str, &[u8])> = files.into_iter().map(|(n, b)| (n, b.as_slice())).collect();
            let Some((dir, book)) = crate::tar_archive::tests::make_7z("cover-7z", &files) else { return };
            assert_eq!(candidate(&format!("book:{}", book.display()), &|| true).unwrap().is_some(), found);
            assert!(candidate(&format!("book:{}", book.display()), &|| false).is_err());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
    /// A RAR5 book of stored files; a name without bytes is a folder, which RAR lists
    /// without a slash.
    fn stored_rar(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
        fn number(mut n: usize) -> Vec<u8> {
            let mut out = Vec::new();
            while n >= 128 {
                out.push(n as u8 | 128);
                n >>= 7;
            }
            out.push(n as u8);
            out
        }
        fn crc(bytes: &[u8]) -> [u8; 4] {
            let sum = bytes.iter().fold(u32::MAX, |sum, &b| {
                (0..8).fold(sum ^ u32::from(b), |s, _| if s & 1 == 1 { s >> 1 ^ 0xEDB8_8320 } else { s >> 1 })
            });
            (!sum).to_le_bytes()
        }
        let block = |fields: &[u8]| {
            let head = [number(fields.len()), fields.to_vec()].concat();
            [crc(&head).to_vec(), head].concat()
        };
        let mut book = b"Rar!\x1a\x07\x01\x00".to_vec();
        book.extend(block(&[1, 0, 0]));
        for (name, bytes) in entries {
            let name = [number(name.len()), name.as_bytes().to_vec()].concat();
            if let Some(bytes) = bytes {
                let size = number(bytes.len());
                let fields = [vec![2, 2], size.clone(), vec![4], size, vec![0x20], crc(bytes).to_vec(), vec![0, 0], name].concat();
                book.extend(block(&fields));
                book.extend(*bytes);
            } else {
                book.extend(block(&[vec![2, 0, 1, 0, 0x10, 0, 0], name].concat()));
            }
        }
        book.extend(block(&[5, 0, 0]));
        book
    }
    #[test]
    fn folders_listed_in_a_rar_book_do_not_shift_its_cover() {
        let page = |rgb: [u8; 3]| {
            let mut out = Vec::new();
            let image = image::RgbImage::from_fn(300, 420, |x, y| {
                image::Rgb(if (x / 30 + y / 30) % 2 == 0 { rgb } else { [(x / 2) as u8, 90, (y / 2) as u8] })
            });
            image::DynamicImage::ImageRgb8(image).write_to(&mut Cursor::new(&mut out), image::ImageOutputFormat::Png).unwrap();
            out
        };
        let (cover, other) = (page([230, 40, 40]), page([40, 60, 230]));
        let book = stored_rar(&[("book", None), ("book/a", None), ("book/a/cover.png", Some(&cover)), ("book/a/p1.png", Some(&other)),
            ("book/a/p2.png", Some(&other)), ("book/a/p3.png", Some(&other)), ("book/a/p4.png", Some(&other))]);
        let path = std::env::temp_dir().join(format!("ccm-cover-rar-{}.rar", std::process::id()));
        std::fs::write(&path, book).unwrap();
        let limit = std::time::Duration::from_secs(20);
        let known = crate::tar_archive::listing(&path, limit, &|| true).is_ok_and(|names| !names.is_empty());
        let found = candidate(&format!("book:{}", path.display()), &|| true);
        std::fs::remove_file(path).unwrap();
        if !known {
            return eprintln!("this Windows's tar reads no rar: not tested");
        }
        let expected = decode_source(cover.as_slice()).unwrap();
        assert!(found.unwrap().is_some_and(|f| f.rgb == expected.rgb), "another page was taken for the cover");
    }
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
