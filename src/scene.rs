//! Inspection of original, packed RGB pixels. Never pass the composited overlay here.
use std::hash::{Hash, Hasher};

#[derive(Clone, Debug)]
pub struct Scene {
    /// Sparse screen signature used for change detection; use pixel_key for persistent cache entries.
    pub key: String,
    samples: Vec<u16>,
    pub is_color: bool,
    pub blank: bool,
    pub left_color: bool,
    pub right_color: bool,
    /// A small red logo can be original color but a poor reference for an entire book.
    pub reference_eligible: bool,
}
impl Scene {
    /// Small, local repaints (e.g. a hover indicator) do not move the paper.
    /// Compare to the accepted frame, so slow panning cannot accumulate drift.
    pub fn same_view(&self, next: &Self) -> bool {
        if (
            self.blank,
            self.left_color,
            self.right_color,
            self.reference_eligible,
        ) != (
            next.blank,
            next.left_color,
            next.right_color,
            next.reference_eligible,
        ) || self.samples.len() != next.samples.len()
        {
            return false;
        }
        if self.key == next.key {
            return true;
        }
        let budget = self.samples.len() / 250;
        self.samples
            .iter()
            .zip(&next.samples)
            .filter(|(a, b)| {
                [0, 5, 10].into_iter().any(|shift| {
                    let ca: u16 = (**a >> shift) & 31;
                    let cb: u16 = (**b >> shift) & 31;
                    ca.abs_diff(cb) > 1
                })
            })
            .take(budget + 1)
            .count()
            <= budget
    }
}

pub fn pixel_key(width: u32, height: u32, rgb: &[u8]) -> String {
    // The DefaultHasher algorithm can change with Rust releases. That only evicts older cache hits.
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (width, height).hash(&mut hash);
    hash.write(rgb);
    format!("{width}x{height}-{:016x}", hash.finish())
}

/// A coarse picture of a screen (64x48 block averages of luma). Two captures
/// of the same page that differ only by resampling or a stray pixel stay within
/// `near`; a changed speech bubble or a shifted page does not.
pub const SIGN_W: usize = 64;
pub const SIGN_H: usize = 48;
pub fn signature(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgb.len() != w * h * 3 {
        return Vec::new();
    }
    let column: Vec<usize> = (0..w).map(|x| x * SIGN_W / w).collect();
    let mut sums = vec![0u64; SIGN_W * SIGN_H];
    let mut counts = vec![0u32; SIGN_W * SIGN_H];
    for y in 0..h {
        let row = (y * SIGN_H / h) * SIGN_W;
        let line = &rgb[y * w * 3..(y + 1) * w * 3];
        for (x, p) in line.chunks_exact(3).enumerate() {
            let cell = row + column[x];
            sums[cell] += (u64::from(p[0]) * 77 + u64::from(p[1]) * 150 + u64::from(p[2]) * 29) >> 8;
            counts[cell] += 1;
        }
    }
    sums.iter()
        .zip(&counts)
        .map(|(s, c)| if *c == 0 { 0 } else { (*s / u64::from(*c)) as u8 })
        .collect()
}
/// Mean and largest block difference, or None for signatures of other sizes.
pub fn sign_distance(a: &[u8], b: &[u8]) -> Option<(f32, u8)> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let mut total = 0u32;
    let mut most = 0u8;
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        total += u32::from(d);
        most = most.max(d);
    }
    Some((total as f32 / a.len() as f32, most))
}
pub fn near(distance: (f32, u8)) -> bool {
    distance.0 <= 1.5 && distance.1 <= 12
}

/// Samples the inside of the selected comic rectangle, keeping common tinted-paper scans monochrome.
pub fn inspect(width: u32, height: u32, rgb: &[u8]) -> Option<Scene> {
    let w = width as usize;
    let h = height as usize;
    if w < 8 || h < 8 || w.checked_mul(h)?.checked_mul(3)? != rgb.len() {
        return None;
    }
    let nx = w.min(112);
    let ny = h.min(84);
    let count = nx * ny;
    let mut sampled = Vec::with_capacity(count);
    let mut positive = [0usize; 2];
    let mut totals = [0usize; 2];
    let mut strong = 0usize;
    let mut occupied = [false; 24];
    let mut edges = 0usize;
    let mut previous_row = vec![0u16; nx];
    for gy in 0..ny {
        let y = (gy * h + h / 2) / ny;
        let mut previous_luma = 0u16;
        for gx in 0..nx {
            let x = (gx * w + w / 2) / nx;
            let idx = 3 * (y * w + x);
            let r = rgb[idx] as u16;
            let g = rgb[idx + 1] as u16;
            let b = rgb[idx + 2] as u16;
            let hi = r.max(g).max(b);
            let lo = r.min(g).min(b);
            let spread = hi - lo;
            let luma = (r * 54 + g * 183 + b * 19) / 256;
            if gx > 0 && luma.abs_diff(previous_luma) >= 18 {
                edges += 1;
            }
            if gy > 0 && luma.abs_diff(previous_row[gx]) >= 18 {
                edges += 1;
            }
            previous_luma = luma;
            previous_row[gx] = luma;
            // Quantization tolerates 1-bit RGB noise in capture or compositing.
            sampled.push((((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3)) as u16);
            let side = usize::from(gx >= nx / 2);
            totals[side] += 1;
            // Paper yellowing is generally near-neutral or bright muted warm. A saturated sepia
            // whole page is conservatively left alone rather than painted a second time.
            let warm_paper = r >= g && g >= b && spread * 100 < hi * 22;
            if hi >= 35 && spread >= 20 && spread * 100 >= hi * 13 && !warm_paper {
                positive[side] += 1;
                occupied[(gy * 4 / ny) * 6 + gx * 6 / nx] = true;
                if spread >= 43 {
                    strong += 1;
                }
            }
        }
    }
    let mut signature = std::collections::hash_map::DefaultHasher::new();
    sampled.hash(&mut signature);
    let color_score = (positive[0] + positive[1]) as f32 / count as f32;
    let left_color = positive[0] * 100 >= totals[0] * 3;
    let right_color = positive[1] * 100 >= totals[1] * 3;
    let tiles = occupied.iter().filter(|&&v| v).count();
    let blank = edges * 250 < count && color_score < 0.01;
    let is_color = left_color || right_color;
    Some(Scene {
        key: format!("{width}x{height}-{:016x}", signature.finish()),
        samples: sampled,
        blank,
        left_color,
        right_color,
        is_color,
        reference_eligible: is_color
            && color_score >= 0.065
            && strong * 100 >= count
            && tiles >= 4
            && edges * 150 >= count,
    })
}

/// Accept a default NeeView page counter or recognizable archive/PDF name. Custom captions and naked
/// image names don't identify a volume; a caller can instead choose a strictly session-local key.
pub fn book_from_window_title(title: &str) -> Option<String> {
    let original = title.trim();
    // The default 1P and 2P NeeView titles begin "{Book} ({Page} / {PageMax}) - ...".
    // Folder books have no archive extension, so identify the validated page counter first.
    if let Some((before_page, _)) = original.split_once(") - ") {
        for (start, _) in before_page.match_indices(" (") {
            let counter = &before_page[start + 2..];
            if let Some((page, total)) = counter.rsplit_once('/') {
                let total = total.trim();
                let has_number = page.chars().any(|c| c.is_ascii_digit());
                if !total.is_empty()
                    && total.chars().all(|c| c.is_ascii_digit())
                    && has_number
                    && page
                        .chars()
                        .all(|c| c.is_ascii_digit() || " #-–,()+".contains(c))
                {
                    let book = original[..start].trim();
                    if !book.is_empty() {
                        return Some(format!("title:{}", book.to_lowercase()));
                    }
                }
            }
        }
    }
    let lower = original.to_ascii_lowercase();
    let suffixes = [
        ".cbz", ".cbr", ".cb7", ".zip", ".rar", ".7z", ".pdf", ".epub", ".cbt", ".lzh",
    ];
    for (pos, _) in lower.char_indices() {
        if let Some(suffix) = suffixes
            .iter()
            .find(|&&suffix| lower[pos..].starts_with(suffix))
        {
            let end = pos + suffix.len();
            if lower[end..]
                .chars()
                .next()
                .is_some_and(|v| v.is_ascii_alphanumeric())
            {
                continue;
            }
            let mut prefix = &original[..end];
            if let Some((_, tail)) = prefix.rsplit_once(" | ") {
                prefix = tail;
            }
            if prefix.to_ascii_lowercase().starts_with("neeview - ") {
                prefix = &prefix[10..];
            }
            let name = prefix.trim().trim_start_matches(['[', '(']).trim();
            if name.len() <= suffix.len() {
                continue;
            }
            return Some(format!("title:{}", name.to_lowercase()));
        }
    }
    None
}

/// The window title may already name the new book while the optional hook still
/// contains the old path. Compare only the book component, allowing hidden extensions.
pub fn matches_book_title(key: &str, title_key: &str) -> bool {
    let Some(path) = key.strip_prefix("book:") else {
        return false;
    };
    let Some(title) = title_key.strip_prefix("title:") else {
        return false;
    };
    let basename = |s: &str| {
        s.trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .to_lowercase()
    };
    let file = basename(path);
    let title = basename(title);
    !title.is_empty()
        && (file == title || file.rsplit_once('.').is_some_and(|(stem, _)| stem == title))
}

/// The optional OnBookLoaded script publishes the exact archive/folder path keyed by NeeView's
/// process ID and creation time, so an old file can never match a reused process ID.
#[cfg(windows)]
pub fn neeview_book(pid: u32) -> Option<String> {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn GetProcessTimes(
            process: isize,
            created: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    let handle = unsafe { OpenProcess(0x1000, 0, pid) };
    if handle == 0 {
        return None;
    }
    let mut times = [FileTime::default(); 4];
    let times_ptr = times.as_mut_ptr();
    let valid = unsafe {
        GetProcessTimes(
            handle,
            times_ptr,
            times_ptr.add(1),
            times_ptr.add(2),
            times_ptr.add(3),
        )
    };
    unsafe {
        CloseHandle(handle);
    }
    if valid == 0 {
        return None;
    }
    let start = ((times[0].high as u64) << 32) | times[0].low as u64;
    let path = std::env::temp_dir().join(format!("ComiColorMate-NeeView-{pid}-{start}.book"));
    if std::fs::metadata(&path).ok()?.len() > 131072 {
        return None;
    }
    let value = std::fs::read_to_string(path).ok()?;
    let (stamp, book) = value.trim_start_matches('\u{feff}').split_once('\n')?;
    let _ = stamp.trim().parse::<u64>().ok()?;
    let book = book.trim();
    if book.is_empty() {
        None
    } else {
        Some(format!("book:{book}"))
    }
}

#[cfg(not(windows))]
pub fn neeview_book(_pid: u32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_repaint_preserves_the_spread_but_moving_the_artwork_changes_it() {
        let (w, h) = (224, 168);
        let mut rgb = vec![255; w * h * 3];
        for (i, p) in rgb.chunks_exact_mut(3).enumerate() {
            if (i % w) / 8 % 2 == 0 {
                p.fill(45);
            }
        }
        let read = |pixels: &[u8]| inspect(w as u32, h as u32, pixels).unwrap();
        let original = read(&rgb);
        rgb[3 * (w + 1)..3 * (w + 1) + 3].fill(180);
        let hover = read(&rgb);
        assert_ne!(original.key, hover.key);
        assert!(original.same_view(&hover));
        rgb.rotate_left(3 * 4);
        assert!(!original.same_view(&read(&rgb)));
    }
    #[test]
    fn page_with_only_horizontal_marks_is_not_blank() {
        let (w, h) = (320, 256);
        let mut rgb = vec![255u8; w * h * 3];
        for (i, pixel) in rgb.chunks_exact_mut(3).enumerate() {
            if (i / w) % 8 < 4 {
                pixel.fill(33);
            }
        }
        let scene = inspect(w as u32, h as u32, &rgb).unwrap();
        assert!(!scene.blank);
        assert!(!scene.is_color);
    }

    #[test]
    fn archive_title_is_distinct_from_page_name_and_chrome() {
        assert!(matches_book_title(
            r"book:M:\漫画\夏の本.CBZ",
            "title:夏の本"
        ));
        assert!(!matches_book_title(
            r"book:M:\漫画\前の巻.zip",
            "title:次の巻.zip"
        ));
        assert_eq!(
            book_from_window_title("第1巻.CBZ - 0001.jpg - NeeView").as_deref(),
            Some("title:第1巻.cbz")
        );
        assert_eq!(book_from_window_title("0001.jpg - NeeView"), None);
        assert_eq!(book_from_window_title("NeeView"), None);
        assert_eq!(
            book_from_window_title("夏 (8 (1) / 99) - 0008.png | 0009.png").as_deref(),
            Some("title:夏")
        );
    }
    #[test]
    fn signature_keeps_resampled_pages_and_tells_changed_ones() {
        let (w, h) = (640u32, 480u32);
        let mut rgb = vec![255u8; (w * h * 3) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                if (x / 7 + y / 5) % 3 == 0 {
                    rgb[3 * (y * w as usize + x)..][..3].fill(20);
                }
            }
        }
        let a = signature(w, h, &rgb);
        let mut noisy = rgb.clone();
        for (i, v) in noisy.iter_mut().enumerate() {
            if i % 97 == 0 {
                *v = v.saturating_sub(40);
            }
        }
        assert!(near(sign_distance(&a, &signature(w, h, &noisy)).unwrap()));
        let mut bubble = rgb.clone();
        for y in 100..160usize {
            for x in 300..380usize {
                bubble[3 * (y * w as usize + x)..][..3].fill(255);
            }
        }
        assert!(!near(sign_distance(&a, &signature(w, h, &bubble)).unwrap()));
    }
}
