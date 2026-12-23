//! H.264 in an MP4 file, made by the encoder that comes with Windows (Media
//! Foundation, on the CPU: the GPU may be busy with coloring or motion).
//! The functions are looked up when needed: Windows editions without the media
//! features must still start the app.
use std::ffi::c_void;
use std::path::Path;
use windows::core::{Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Media::MediaFoundation as mf;

/// Longest side of the picture.
pub const MAX_SIDE: usize = 1920;
const VERSION: u32 = 0x0002_0070;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: isize, flags: u32) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *const c_void;
}

type Make = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
struct Api {
    start: unsafe extern "system" fn(u32, u32) -> HRESULT,
    stop: unsafe extern "system" fn() -> HRESULT,
    media_type: Make,
    sample: Make,
    buffer: unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT,
    writer: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}

fn function(dll: &str, name: &'static std::ffi::CStr) -> Option<*const c_void> {
    let dll: Vec<u16> = dll.encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated names; the library is never unloaded.
    unsafe {
        let module = LoadLibraryExW(dll.as_ptr(), 0, 0x800); // LOAD_LIBRARY_SEARCH_SYSTEM32
        let found = if module == 0 { std::ptr::null() } else { GetProcAddress(module, name.as_ptr().cast()) };
        (!found.is_null()).then_some(found)
    }
}

impl Api {
    fn load() -> Option<Self> {
        let plat = |name| function("mfplat.dll", name);
        // SAFETY: the documented signatures of these functions.
        unsafe {
            Some(Self {
                start: std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, u32) -> HRESULT>(plat(c"MFStartup")?),
                stop: std::mem::transmute::<*const c_void, unsafe extern "system" fn() -> HRESULT>(plat(c"MFShutdown")?),
                media_type: std::mem::transmute::<*const c_void, Make>(plat(c"MFCreateMediaType")?),
                sample: std::mem::transmute::<*const c_void, Make>(plat(c"MFCreateSample")?),
                buffer: std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT>(plat(c"MFCreateMemoryBuffer")?),
                writer: std::mem::transmute::<*const c_void, unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT>(
                    function("mfreadwrite.dll", c"MFCreateSinkWriterFromURL")?,
                ),
            })
        }
    }
}

/// The object a creating function put out.
unsafe fn made<T: Interface>(create: impl FnOnce(*mut *mut c_void) -> HRESULT) -> windows::core::Result<T> {
    let mut raw = std::ptr::null_mut();
    unsafe {
        create(&mut raw).ok()?;
        Ok(T::from_raw(raw))
    }
}

/// The size a `w` x `h` picture is saved in: at most MAX_SIDE, both sides even.
pub fn fitted(w: usize, h: usize) -> (usize, usize) {
    let scale = (MAX_SIDE as f64 / w.max(h).max(1) as f64).min(1.);
    let side = |v: usize| ((v as f64 * scale) as usize / 2 * 2).max(2);
    (side(w), side(h))
}

/// A top-down BGRA picture as NV12 (BT.709, video range) of `ow` x `oh`, by box
/// averages. The rows are split over a few threads.
pub fn nv12(bgra: &[u8], w: usize, h: usize, ow: usize, oh: usize) -> Vec<u8> {
    let mut out = vec![0u8; ow * oh * 3 / 2];
    let (luma, chroma) = out.split_at_mut(ow * oh);
    // One averaged pixel, as sums of B, G, R over `n` pixels.
    let cell = |ox: usize, oy: usize| -> [f32; 3] {
        let (y0, x0) = (oy * h / oh, ox * w / ow);
        let (y1, x1) = (((oy + 1) * h / oh).max(y0 + 1).min(h), ((ox + 1) * w / ow).max(x0 + 1).min(w));
        let mut sum = [0u32; 3];
        for y in y0..y1 {
            for p in bgra[(y * w + x0) * 4..(y * w + x1) * 4].chunks_exact(4) {
                for c in 0..3 {
                    sum[c] += u32::from(p[c]);
                }
            }
        }
        let n = ((y1 - y0) * (x1 - x0)) as f32;
        sum.map(|s| s as f32 / n)
    };
    let pair = |row: usize, lines: &mut [u8], colors: &mut [u8]| {
        for cx in 0..ow / 2 {
            let mut mean = [0f32; 3];
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let [b, g, r] = cell(cx * 2 + dx, row * 2 + dy);
                let y = 16. + (0.2126 * r + 0.7152 * g + 0.0722 * b) * 219. / 255.;
                lines[dy * ow + cx * 2 + dx] = (y + 0.5) as u8;
                for (m, v) in mean.iter_mut().zip([b, g, r]) {
                    *m += v / 4.;
                }
            }
            let [b, g, r] = mean;
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let color = |d: f32, scale: f32| (128. + d / scale * 224. / 255. + 0.5).clamp(16., 240.) as u8;
            colors[cx * 2] = color(b - y, 1.8556);
            colors[cx * 2 + 1] = color(r - y, 1.5748);
        }
    };
    let rows = oh / 2;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 4);
    let per = rows.div_ceil(threads).max(1);
    let pair = &pair;
    std::thread::scope(|scope| {
        for (k, (lines, colors)) in luma.chunks_mut(per * ow * 2).zip(chroma.chunks_mut(per * ow)).enumerate() {
            scope.spawn(move || {
                for (r, (lines, colors)) in lines.chunks_mut(ow * 2).zip(colors.chunks_mut(ow)).enumerate() {
                    pair(k * per + r, lines, colors);
                }
            });
        }
    });
    out
}

/// An MP4 file being written.
pub struct Writer {
    writer: Option<mf::IMFSinkWriter>,
    stream: u32,
    api: Api,
    com: bool,
    size: usize,
    fps: u32,
}

impl Writer {
    pub fn create(path: &Path, w: usize, h: usize, fps: u32) -> Result<Self, String> {
        let missing = || crate::i18n::tr("このWindowsには動画の部品（メディア機能）がありません。").to_owned();
        let api = Api::load().ok_or_else(missing)?;
        let mut this = Self { writer: None, stream: 0, api, com: false, size: w * h * 3 / 2, fps };
        // SAFETY: COM and Media Foundation are started before their objects are made
        // and stopped in drop, after the writer is released.
        unsafe {
            this.com = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED).is_ok();
            (this.api.start)(VERSION, 1).ok().map_err(|_| missing())?; // MFSTARTUP_LITE
            this.open(path, w as u32, h as u32).map_err(|e| e.message())?;
        }
        Ok(this)
    }

    unsafe fn open(&mut self, path: &Path, w: u32, h: u32) -> windows::core::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        let url: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let kind = |format: &GUID| -> windows::core::Result<mf::IMFMediaType> {
            unsafe {
                let kind: mf::IMFMediaType = made(|out| (self.api.media_type)(out))?;
                kind.SetGUID(&mf::MF_MT_MAJOR_TYPE, &mf::MFMediaType_Video)?;
                kind.SetGUID(&mf::MF_MT_SUBTYPE, format)?;
                kind.SetUINT64(&mf::MF_MT_FRAME_SIZE, u64::from(w) << 32 | u64::from(h))?;
                kind.SetUINT64(&mf::MF_MT_FRAME_RATE, u64::from(self.fps) << 32 | 1)?;
                kind.SetUINT64(&mf::MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                kind.SetUINT32(&mf::MF_MT_INTERLACE_MODE, mf::MFVideoInterlace_Progressive.0 as u32)?;
                kind.SetUINT32(&mf::MF_MT_YUV_MATRIX, mf::MFVideoTransferMatrix_BT709.0 as u32)?;
                kind.SetUINT32(&mf::MF_MT_VIDEO_PRIMARIES, mf::MFVideoPrimaries_BT709.0 as u32)?;
                kind.SetUINT32(&mf::MF_MT_TRANSFER_FUNCTION, mf::MFVideoTransFunc_709.0 as u32)?;
                kind.SetUINT32(&mf::MF_MT_VIDEO_NOMINAL_RANGE, mf::MFNominalRange_16_235.0 as u32)?;
                Ok(kind)
            }
        };
        unsafe {
            let writer: mf::IMFSinkWriter =
                made(|out| (self.api.writer)(PCWSTR(url.as_ptr()), std::ptr::null_mut(), std::ptr::null_mut(), out))?;
            let output = kind(&mf::MFVideoFormat_H264)?;
            // Line art needs more than film: about 0.15 bits a pixel.
            let rate = (f64::from(w) * f64::from(h) * f64::from(self.fps) * 0.15) as u32;
            output.SetUINT32(&mf::MF_MT_AVG_BITRATE, rate.clamp(1_500_000, 16_000_000))?;
            self.stream = writer.AddStream(&output)?;
            let input = kind(&mf::MFVideoFormat_NV12)?;
            input.SetUINT32(&mf::MF_MT_DEFAULT_STRIDE, w)?;
            writer.SetInputMediaType(self.stream, &input, None)?;
            writer.BeginWriting()?;
            self.writer = Some(writer);
        }
        Ok(())
    }

    /// Frame number `index` (numbers may be left out: the one before stays longer).
    pub fn write(&mut self, index: u32, nv12: &[u8]) -> Result<(), String> {
        let Some(writer) = self.writer.as_ref().filter(|_| nv12.len() == self.size) else {
            return Err("MP4: frame size".into());
        };
        let time = |n: u32| i64::from(n) * 10_000_000 / i64::from(self.fps);
        // SAFETY: the buffer is locked at the length it was made with.
        unsafe {
            let add = || {
                let buffer: mf::IMFMediaBuffer = made(|out| (self.api.buffer)(nv12.len() as u32, out))?;
                let mut to = std::ptr::null_mut();
                buffer.Lock(&mut to, None, None)?;
                std::ptr::copy_nonoverlapping(nv12.as_ptr(), to, nv12.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(nv12.len() as u32)?;
                let sample: mf::IMFSample = made(|out| (self.api.sample)(out))?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(time(index))?;
                sample.SetSampleDuration(time(index + 1) - time(index))?;
                writer.WriteSample(self.stream, &sample)
            };
            add().map_err(|e: windows::core::Error| e.message())
        }
    }

    /// Completes the file.
    pub fn finish(mut self) -> Result<(), String> {
        let writer = self.writer.take().ok_or("MP4: not open")?;
        // SAFETY: a plain call on the writer.
        unsafe { writer.Finalize() }.map_err(|e| e.message())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.writer = None;
        // SAFETY: balances create; every object is released.
        unsafe {
            let _ = (self.api.stop)();
            if self.com {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_even_and_bounded() {
        assert_eq!(fitted(1601, 1673), (1600, 1672));
        assert_eq!(fitted(3840, 2160), (1920, 1080));
        assert_eq!(fitted(1000, 4000), (480, 1920));
    }

    /// The colors on the way in, and a written file read back by Windows.
    #[test]
    fn writes_an_mp4_that_reads_back() {
        let (w, h) = (322, 250);
        let frame = |i: usize| -> Vec<u8> {
            (0..w * h).flat_map(|p| if p % w < 40 + i * 2 { [40u8, 60, 220, 255] } else { [250, 250, 250, 255] }).collect()
        };
        let (ow, oh) = fitted(w, h);
        assert_eq!((ow, oh), (322, 250));
        let first = nv12(&frame(0), w, h, ow, oh);
        assert_eq!((first[0], first[100]), (96, 231));
        let half = nv12(&frame(0), w, h, 160, 124);
        assert_eq!((half.len(), half[0], half[159]), (160 * 186, 96, 231));

        let dir = std::env::temp_dir().join(format!("ccm-mp4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("動画 1.mp4");
        let mut writer = match Writer::create(&path, ow, oh, 30) {
            Ok(writer) => writer,
            Err(e) => return eprintln!("no encoder on this Windows: {e}"),
        };
        // Number 5 left out, as when a frame comes late.
        for i in (0..60).filter(|i| *i != 5) {
            writer.write(i, &nv12(&frame(i as usize), w, h, ow, oh)).unwrap();
        }
        assert!(writer.write(60, &first[1..]).is_err());
        writer.finish().unwrap();
        let data = std::fs::read(&path).unwrap();
        assert_eq!(&data[4..8], b"ftyp");
        for tag in [&b"moov"[..], b"avc1"] {
            assert!(data.windows(4).any(|b| b == tag));
        }

        type Reader = unsafe extern "system" fn(PCWSTR, *mut c_void, *mut *mut c_void) -> HRESULT;
        let api = Api::load().unwrap();
        unsafe {
            let open: Reader = std::mem::transmute(function("mfreadwrite.dll", c"MFCreateSourceReaderFromURL").unwrap());
            (api.start)(VERSION, 1).unwrap();
            let url: Vec<u16> = path.to_str().unwrap().encode_utf16().chain([0]).collect();
            let reader: mf::IMFSourceReader = made(|out| open(PCWSTR(url.as_ptr()), std::ptr::null_mut(), out)).unwrap();
            let kind: mf::IMFMediaType = made(|out| (api.media_type)(out)).unwrap();
            kind.SetGUID(&mf::MF_MT_MAJOR_TYPE, &mf::MFMediaType_Video).unwrap();
            kind.SetGUID(&mf::MF_MT_SUBTYPE, &mf::MFVideoFormat_NV12).unwrap();
            let video = mf::MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader.SetCurrentMediaType(video, None, &kind).unwrap();
            let (mut count, mut last, mut top) = (0, 0, [0u8; 2]);
            loop {
                let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample)).unwrap();
                if let Some(sample) = sample {
                    if count == 0 {
                        let buffer = sample.ConvertToContiguousBuffer().unwrap();
                        let mut at = std::ptr::null_mut();
                        buffer.Lock(&mut at, None, None).unwrap();
                        top = [*at.add(10), *at.add(100)];
                        buffer.Unlock().unwrap();
                    }
                    count += 1;
                    last = time;
                }
                if flags & mf::MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            drop((reader, kind));
            (api.stop)().unwrap();
            assert_eq!(count, 59);
            assert!((last / 10_000 - 1966).abs() <= 2, "{last}");
            assert!(top[0].abs_diff(96) <= 6 && top[1].abs_diff(231) <= 6, "{top:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
