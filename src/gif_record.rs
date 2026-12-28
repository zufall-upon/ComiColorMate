//! "Save the page on screen as a GIF" (or an animated WebP): records the reader's page area with
//! its colors and motion for a few seconds and writes a looping GIF to
//! Videos\ComiColorMate. Works for any followed viewer or browser and needs
//! no FFmpeg. Capture runs on its own thread; encoding follows it there.

/// Seconds recorded and frames per second, as in the NeeView script.
pub const SECONDS: u32 = 6;
pub const FPS: u32 = 12;
/// Longest side of the GIF.
pub const MAX_SIDE: usize = 1200;
/// The WebP is as long and as large as the GIF, but smoother.
pub const WEBP_FPS: u32 = 30;
const WEBP_QUALITY: u8 = 85;
/// Lengths an MP4 can have, in seconds, and its frames per second.
pub const MP4_SECONDS: [u32; 3] = [6, 15, 30];
pub const MP4_FPS: u32 = 30;

/// Frames of one recording, RGB, all the same size.
pub struct Clip {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<Vec<u8>>,
}

/// Shrinks a top-down BGRA screen image to fit `MAX_SIDE` (box filter), as RGB.
pub fn shrink(bgra: &[u8], w: usize, h: usize) -> (usize, usize, Vec<u8>) {
    let scale = (MAX_SIDE as f64 / w.max(h).max(1) as f64).min(1.0);
    let (ow, oh) = (((w as f64 * scale).round() as usize).max(1), ((h as f64 * scale).round() as usize).max(1));
    let mut out = vec![0u8; ow * oh * 3];
    for oy in 0..oh {
        let (y0, y1) = (oy * h / oh, ((oy + 1) * h / oh).max(oy * h / oh + 1).min(h));
        for ox in 0..ow {
            let (x0, x1) = (ox * w / ow, ((ox + 1) * w / ow).max(ox * w / ow + 1).min(w));
            let mut sum = [0u32; 3];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 4;
                    sum[0] += bgra[i + 2] as u32;
                    sum[1] += bgra[i + 1] as u32;
                    sum[2] += bgra[i] as u32;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)).max(1) as u32;
            let o = (oy * ow + ox) * 3;
            for j in 0..3 {
                out[o + j] = (sum[j] / n) as u8;
            }
        }
    }
    (ow, oh, out)
}

/// Whether anything moved during the recording. Slow motion shows against the first
/// frame only.
pub fn moves(clip: &Clip) -> bool {
    let differ = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| (**a as i32 - **b as i32).abs() > 24).count() > 30;
    (1..clip.frames.len()).any(|i| differ(&clip.frames[i - 1], &clip.frames[i]) || differ(&clip.frames[0], &clip.frames[i]))
}

/// A looping GIF: one shared 255-color palette, and after the first frame
/// only the changed rectangle, with unchanged pixels transparent.
pub fn encode(clip: &Clip) -> Result<Vec<u8>, String> {
    let (palette, frames) = quantize(clip)?;
    encode_body(clip, palette, frames)
}

/// A draft for the ComfyUI bridge: the GIF's own colors (`quantize`), uncompressed,
/// so the bridge reads the pictures the GIF holds without coding 44 frames there
/// and back (comfy.rs key_pictures). "CCMKQ001", width, height, frames and the
/// delay of one frame in 1/100 s (u32 LE), the 256-color palette, one byte a pixel.
pub const INDEXED_MAGIC: &[u8; 8] = b"CCMKQ001";
pub fn encode_indexed(clip: &Clip) -> Result<Vec<u8>, String> {
    let (palette, frames) = quantize(clip)?;
    let mut out = INDEXED_MAGIC.to_vec();
    for v in [clip.width as u32, clip.height as u32, frames.len() as u32, 100 / FPS] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&palette);
    for f in &frames {
        out.extend_from_slice(f);
    }
    Ok(out)
}

/// The palette (256 RGB) and each frame's palette indices, as `encode` writes them.
fn quantize(clip: &Clip) -> Result<(Vec<u8>, Vec<Vec<u8>>), String> {
    let (w, h) = (clip.width, clip.height);
    if clip.frames.is_empty() || w == 0 || h == 0 || w > 65535 || h > 65535 {
        return Err("empty recording".into());
    }
    // Palette from pixels spread over every frame.
    let total = w * h * clip.frames.len();
    let step = (total / 400_000).max(1);
    let mut samples = Vec::with_capacity(total / step * 4 + 4);
    let mut k = 0;
    while k < total {
        let (f, p) = (k / (w * h), k % (w * h));
        let px = &clip.frames[f][p * 3..p * 3 + 3];
        samples.extend_from_slice(&[px[0], px[1], px[2], 255]);
        k += step;
    }
    let quant = color_quant::NeuQuant::new(10, 255, &samples);
    let mut palette = quant.color_map_rgb();
    palette.resize(256 * 3, 0);
    // 15-bit color to palette index, filled as colors appear.
    let mut table = vec![u16::MAX; 1 << 15];
    let mut index = |p: &[u8]| -> u8 {
        let key = ((p[0] as usize >> 3) << 10) | ((p[1] as usize >> 3) << 5) | (p[2] as usize >> 3);
        if table[key] == u16::MAX {
            let c = |v: u8| (v & 0xf8) | 4;
            table[key] = quant.index_of(&[c(p[0]), c(p[1]), c(p[2]), 255]) as u16;
        }
        table[key] as u8
    };
    let frames: Vec<Vec<u8>> = clip.frames.iter().map(|f| f.chunks_exact(3).map(&mut index).collect()).collect();
    Ok((palette, frames))
}

fn encode_body(clip: &Clip, palette: Vec<u8>, frames: Vec<Vec<u8>>) -> Result<Vec<u8>, String> {
    let (w, h) = (clip.width, clip.height);
    const CLEAR: u8 = 255;
    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, w as u16, h as u16, &palette).map_err(|e| e.to_string())?;
        encoder.set_repeat(gif::Repeat::Infinite).map_err(|e| e.to_string())?;
        let delay = (100 / FPS) as u16;
        let mut shown = frames[0].clone();
        // (left, top, width, height, pixels) waiting for its delay.
        let mut pending: Option<(usize, usize, usize, usize, Vec<u8>, u16)> = Some((0, 0, w, h, frames[0].clone(), delay));
        let mut write = |e: &mut gif::Encoder<&mut Vec<u8>>, f: (usize, usize, usize, usize, Vec<u8>, u16), first: bool| {
            let (left, top, fw, fh, buffer, d) = f;
            let mut frame = gif::Frame {
                left: left as u16,
                top: top as u16,
                width: fw as u16,
                height: fh as u16,
                delay: d,
                dispose: gif::DisposalMethod::Keep,
                transparent: if first { None } else { Some(CLEAR) },
                ..gif::Frame::default()
            };
            frame.buffer = std::borrow::Cow::Owned(buffer);
            e.write_frame(&frame).map_err(|e| e.to_string())
        };
        let mut first = true;
        for next in &frames[1..] {
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
            for y in 0..h {
                for x in 0..w {
                    if next[y * w + x] != shown[y * w + x] {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x + 1);
                        y1 = y1.max(y + 1);
                    }
                }
            }
            if x1 == 0 {
                // Nothing changed: the frame on screen stays longer.
                if let Some(p) = pending.as_mut() {
                    p.5 += delay;
                }
                continue;
            }
            if let Some(p) = pending.take() {
                write(&mut encoder, p, first)?;
                first = false;
            }
            let (fw, fh) = (x1 - x0, y1 - y0);
            let mut buffer = Vec::with_capacity(fw * fh);
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = y * w + x;
                    buffer.push(if next[i] == shown[i] { CLEAR } else { next[i] });
                }
            }
            for y in y0..y1 {
                shown[y * w + x0..y * w + x1].copy_from_slice(&next[y * w + x0..y * w + x1]);
            }
            pending = Some((x0, y0, fw, fh, buffer, delay));
        }
        if let Some(p) = pending.take() {
            write(&mut encoder, p, first)?;
        }
    }
    Ok(out)
}

/// An endless animated WebP, in full color. `shown`: when each frame starts (ms).
pub fn encode_webp(clip: &Clip, shown: &[u32]) -> Result<Vec<u8>, String> {
    let mut animation = crate::webp::Animation::new(clip.width as u32, clip.height as u32, WEBP_QUALITY)?;
    for (frame, &at) in clip.frames.iter().zip(shown) {
        animation.add(frame, at)?;
    }
    animation.finish(SECONDS * 1000)
}

#[cfg(windows)]
pub use platform::*;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    type Handle = isize;

    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }
    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDC(hwnd: Handle) -> Handle;
        fn ReleaseDC(hwnd: Handle, dc: Handle) -> i32;
        fn SetWindowDisplayAffinity(hwnd: Handle, affinity: u32) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(dc: Handle) -> Handle;
        fn CreateDIBSection(dc: Handle, info: *const BitmapInfoHeader, usage: u32, bits: *mut *mut u8,
                            section: Handle, offset: u32) -> Handle;
        fn SelectObject(dc: Handle, object: Handle) -> Handle;
        fn DeleteObject(object: Handle) -> i32;
        fn DeleteDC(dc: Handle) -> i32;
        fn BitBlt(dst: Handle, x: i32, y: i32, w: i32, h: i32, src: Handle, sx: i32, sy: i32, rop: u32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: Handle, path: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(p: *mut std::ffi::c_void);
    }

    /// Hides `hwnd` from screen capture (true) or shows it again (false).
    pub fn exclude_from_capture(hwnd: Handle, exclude: bool) {
        if hwnd != 0 {
            unsafe {
                SetWindowDisplayAffinity(hwnd, if exclude { 0x11 } else { 0 });
            }
        }
    }

    /// Videos\ComiColorMate (the user's Videos folder, wherever it was moved).
    pub fn folder() -> PathBuf {
        // FOLDERID_Videos {18989B1D-99B5-455B-841C-AB7C74E4DDFC}
        let id = Guid(0x18989B1D, 0x99B5, 0x455B, [0x84, 0x1C, 0xAB, 0x7C, 0x74, 0xE4, 0xDD, 0xFC]);
        let mut path = std::ptr::null_mut();
        let videos = unsafe {
            if SHGetKnownFolderPath(&id, 0, 0, &mut path) == 0 && !path.is_null() {
                let len = (0..).take_while(|&i| *path.add(i) != 0).count();
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(path, len));
                CoTaskMemFree(path.cast());
                Some(PathBuf::from(s))
            } else {
                if !path.is_null() {
                    CoTaskMemFree(path.cast());
                }
                None
            }
        };
        videos
            .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Videos")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ComiColorMate")
    }

    fn file_name(extension: &str) -> String {
        let mut t = SystemTime::default();
        unsafe { GetLocalTime(&mut t) };
        format!(
            "ComiColorMate-{:04}{:02}{:02}-{:02}{:02}{:02}.{extension}",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        )
    }

    /// Shows the saved GIF selected in Explorer.
    pub fn reveal(path: &std::path::Path) {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }

    pub enum Progress {
        /// Seconds recorded so far.
        Recording(u32),
        /// Capture is over; the GIF is being made.
        Encoding,
        Done(Result<PathBuf, String>),
    }

    /// A name in the folder that is not taken yet.
    fn free_path(extension: &str) -> Result<PathBuf, String> {
        let dir = folder();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let name = file_name(extension);
        let mut path = dir.join(&name);
        let mut n = 2;
        while path.exists() {
            path = dir.join(name.replace(&format!(".{extension}"), &format!("-{n}.{extension}")));
            n += 1;
        }
        Ok(path)
    }

    fn still() -> String {
        crate::i18n::tr("録画中に絵の変化がありませんでした。動きが見えるページで試してください。").into()
    }

    /// Records screen pixels (x, y, w, h) as an MP4 of `seconds`, encoded while it
    /// is captured. `stop` ends it early with an error, and no file stays.
    pub fn start_mp4(area: (i32, i32, u32, u32), seconds: u32, stop: Arc<AtomicBool>, tx: Sender<Progress>) {
        std::thread::spawn(move || {
            let result = free_path("mp4").and_then(|path| {
                let part = path.with_extension("part.mp4");
                let made = record_mp4(&part, area, seconds, &stop, &tx)
                    .and_then(|()| std::fs::rename(&part, &path).map_err(|e| e.to_string()));
                if made.is_err() {
                    let _ = std::fs::remove_file(&part);
                }
                made.map(|()| path)
            });
            let _ = tx.send(Progress::Done(result));
        });
    }

    pub(super) fn record_mp4(part: &std::path::Path, area: (i32, i32, u32, u32), seconds: u32, stop: &AtomicBool,
                  tx: &Sender<Progress>) -> Result<(), String> {
        let (w, h) = (area.2 as usize, area.3 as usize);
        let (ow, oh) = crate::mp4::fitted(w, h);
        let mut writer = None;
        let mut first: Vec<u8> = Vec::new();
        let mut moved = false;
        grab(area, MP4_FPS, seconds, true, stop, tx, &mut |i, pixels| {
            let frame = crate::mp4::nv12(pixels, w, h, ow, oh);
            if writer.is_none() {
                writer = Some(crate::mp4::Writer::create(part, ow, oh, MP4_FPS)?);
                first = frame[..ow * oh].to_vec();
            } else if !moved {
                moved = first.iter().zip(&frame).filter(|(a, b)| a.abs_diff(**b) > 24).count() > 30;
            }
            writer.as_mut().unwrap().write(i, &frame)
        })?;
        let _ = tx.send(Progress::Encoding);
        writer.ok_or("empty recording")?.finish()?;
        if moved { Ok(()) } else { Err(still()) }
    }

    /// Records screen pixels (x, y, w, h) for `SECONDS`, then writes the GIF, or the
    /// WebP.
    /// `stop` ends the capture early with an error (the page changed).
    pub fn start(area: (i32, i32, u32, u32), webp: bool, stop: Arc<AtomicBool>, tx: Sender<Progress>) {
        std::thread::spawn(move || {
            let result = record(area, webp, &stop, &tx).and_then(|(clip, shown)| {
                let _ = tx.send(Progress::Encoding);
                if !moves(&clip) {
                    return Err(still());
                }
                let data = if webp { encode_webp(&clip, &shown) } else { encode(&clip) }?;
                let path = free_path(if webp { "webp" } else { "gif" })?;
                std::fs::write(&path, data).map_err(|e| e.to_string())?;
                Ok(path)
            });
            let _ = tx.send(Progress::Done(result));
        });
    }

    /// The frames and when each starts (ms).
    fn record(area: (i32, i32, u32, u32), webp: bool, stop: &AtomicBool, tx: &Sender<Progress>) -> Result<(Clip, Vec<u32>), String> {
        let mut clip = Clip { width: 0, height: 0, frames: Vec::new() };
        let mut shown = Vec::new();
        let fps = if webp { WEBP_FPS } else { FPS };
        grab(area, fps, SECONDS, webp, stop, tx, &mut |i, pixels| {
            let (ow, oh, rgb) = shrink(pixels, area.2 as usize, area.3 as usize);
            // Nothing new: the frame before just stays longer (the GIF finds that itself).
            if webp && clip.frames.last() == Some(&rgb) {
                return Ok(());
            }
            clip.width = ow;
            clip.height = oh;
            clip.frames.push(rgb);
            shown.push(i * 1000 / fps);
            Ok(())
        })?;
        Ok((clip, shown))
    }

    #[cfg(test)]
    pub(super) static GRABBED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// Calls `each` with the frame number and the area's BGRA pixels, `fps` times a
    /// second. When that takes too long, `skip` leaves numbers out to stay on time.
    fn grab(area: (i32, i32, u32, u32), fps: u32, seconds: u32, skip: bool, stop: &AtomicBool, tx: &Sender<Progress>,
            each: &mut dyn FnMut(u32, &[u8]) -> Result<(), String>) -> Result<(), String> {
        let (x, y, w, h) = (area.0, area.1, area.2 as usize, area.3 as usize);
        if w < 32 || h < 32 {
            return Err(crate::i18n::tr("録画する範囲が小さすぎます。").into());
        }
        unsafe {
            let screen = GetDC(0);
            let mem = CreateCompatibleDC(screen);
            let info = BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32, width: w as i32, height: -(h as i32),
                planes: 1, bit_count: 32, compression: 0, size_image: 0, x_ppm: 0, y_ppm: 0, clr_used: 0, clr_important: 0,
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem, &info, 0, &mut bits, 0, 0);
            let result = if bitmap == 0 || bits.is_null() {
                Err("CreateDIBSection".to_owned())
            } else {
                let old = SelectObject(mem, bitmap);
                let start = Instant::now();
                let frame = Duration::from_secs(1) / fps;
                let mut result = Ok(());
                let mut i = 0;
                while i < seconds * fps {
                    if stop.load(Ordering::Acquire) {
                        result = Err(crate::i18n::tr("録画中に表示が変わったため、中断しました。").to_owned());
                        break;
                    }
                    let due = start + frame * i;
                    if let Some(wait) = due.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    // SRCCOPY | CAPTUREBLT: layered windows (the colors) included.
                    BitBlt(mem, 0, 0, w as i32, h as i32, screen, x, y, 0x00CC_0020 | 0x4000_0000);
                    let pixels = std::slice::from_raw_parts(bits, w * h * 4);
                    #[cfg(test)]
                    GRABBED.fetch_add(1, Ordering::Relaxed);
                    result = each(i, pixels);
                    if result.is_err() {
                        break;
                    }
                    let late = if skip { (start.elapsed().as_secs_f64() * f64::from(fps)) as u32 } else { 0 };
                    let next = late.clamp(i + 1, seconds * fps);
                    if next / fps > i / fps {
                        let _ = tx.send(Progress::Recording(next / fps));
                    }
                    i = next;
                }
                SelectObject(mem, old);
                DeleteObject(bitmap);
                result
            };
            DeleteDC(mem);
            ReleaseDC(0, screen);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_webp_plays_as_long_as_the_recording() {
        let (width, height) = (64, 48);
        let frames = [10u8, 60, 110].iter().map(|&v| vec![v; width * height * 3]).collect();
        let clip = Clip { width, height, frames };
        // The second frame stayed for a while.
        let bytes = encode_webp(&clip, &[0, 33, 500]).unwrap();
        let (frames, loops) = crate::webp::frames(&bytes);
        assert_eq!((frames.iter().map(|f| f.1).collect::<Vec<_>>(), loops), (vec![33, 500, 6000], 0));
    }

    #[test]
    fn slow_motion_counts_as_motion() {
        let (width, height) = (32, 32);
        let frames = (0..10u8).map(|i| vec![i * 10; width * height * 3]).collect();
        assert!(moves(&Clip { width, height, frames }));
    }

    #[test]
    fn shrinks_to_the_longest_side() {
        let (w, h) = (1920, 1080);
        let bgra = vec![200u8; w * h * 4];
        let (ow, oh, rgb) = shrink(&bgra, w, h);
        assert_eq!((ow, oh), (1200, 675));
        assert_eq!(rgb.len(), 1200 * 675 * 3);
        assert!(rgb.iter().all(|&v| v == 200));
        let (sw, sh, _) = shrink(&vec![0u8; 100 * 50 * 4], 100, 50);
        assert_eq!((sw, sh), (100, 50));
    }

    /// cargo test --release mp4_pace_of_a_big_area -- --ignored --nocapture: how many
    /// frames of a big area are kept while encoding. The file goes at once.
    #[test]
    #[ignore]
    fn mp4_pace_of_a_big_area() {
        for (w, h) in [(810, 1080), (1920, 1080)] {
            let (tx, rx) = std::sync::mpsc::channel();
            let part = std::env::temp_dir().join(format!("ccm-pace-{}.mp4", std::process::id()));
            let start = std::time::Instant::now();
            let result = platform::record_mp4(&part, (0, 0, w, h), 6, &std::sync::atomic::AtomicBool::new(false), &tx);
            let size = std::fs::metadata(&part).map_or(0, |m| m.len());
            let _ = std::fs::remove_file(&part);
            drop(tx);
            println!("{w}x{h}: {:.2}s {} KB, {} frames, {result:?}, {} messages", start.elapsed().as_secs_f32(), size / 1024,
                platform::GRABBED.load(std::sync::atomic::Ordering::Relaxed), rx.iter().count());
        }
    }

    #[test]
    fn encodes_a_looping_gif_that_reads_back() {
        let (w, h) = (64, 48);
        let mut frames = Vec::new();
        for f in 0..6 {
            let mut rgb = vec![240u8; w * h * 3];
            // A red square moving right; a still blue bar.
            for y in 10..20 {
                for x in (f * 5)..(f * 5 + 10) {
                    let i = (y * w + x) * 3;
                    rgb[i..i + 3].copy_from_slice(&[220, 40, 40]);
                }
            }
            for y in 30..34 {
                for x in 0..w {
                    let i = (y * w + x) * 3;
                    rgb[i..i + 3].copy_from_slice(&[40, 60, 200]);
                }
            }
            frames.push(rgb);
        }
        // Two equal frames at the end merge into a longer delay.
        frames.push(frames[5].clone());
        let clip = Clip { width: w, height: h, frames };
        assert!(moves(&clip));
        let data = encode(&clip).unwrap();
        assert_eq!(&data[..6], b"GIF89a");
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(std::io::Cursor::new(&data)).unwrap();
        let mut count = 0;
        let mut last = None;
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            count += 1;
            last = Some((frame.delay, frame.width));
        }
        assert_eq!(count, 6);
        let (delay, width) = last.unwrap();
        assert_eq!(delay, 16);
        assert!(width < w as u16, "later frames carry only what changed");
        let still = Clip { width: w, height: h, frames: vec![clip.frames[0].clone(), clip.frames[0].clone()] };
        assert!(!moves(&still));
    }
}
