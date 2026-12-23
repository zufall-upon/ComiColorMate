//! AVIF pages, decoded by Windows (its image codecs, with the AV1 and HEIF
//! extensions from the Store). Without them the page is not read ahead.
use crate::window::Frame;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

/// An AVIF picture by its first bytes ("ftyp" with an AVIF brand).
pub fn is_avif(bytes: &[u8]) -> bool {
    let Some(size) = bytes.get(..4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize) else {
        return false;
    };
    let head = &bytes[..size.min(bytes.len()).min(256)];
    head.get(4..8) == Some(b"ftyp") && head[8..].chunks_exact(4).any(|brand| brand == b"avif" || brand == b"avis")
}

/// COM on this thread for as long as it lives.
struct Com(bool);
impl Com {
    fn start() -> Self {
        // SAFETY: balanced by CoUninitialize when it succeeded.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: see start.
            unsafe { CoUninitialize() }
        }
    }
}

fn open<T>(bytes: &[u8], read: impl FnOnce(&IWICImagingFactory, IWICBitmapFrameDecode) -> windows::core::Result<T>) -> Result<T, String> {
    let _com = Com::start();
    // SAFETY: plain COM calls; `bytes` outlives every object made from it, all of
    // which are released before this returns.
    unsafe {
        let picture = || {
            let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = factory.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
            read(&factory, decoder.GetFrame(0)?)
        };
        picture().map_err(|e| format!("WindowsでAVIFを読めないため、先読みしません: {}", e.message()))
    }
}

fn size_of(source: &IWICBitmapSource) -> windows::core::Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    // SAFETY: two out values.
    unsafe { source.GetSize(&mut w, &mut h)? };
    Ok((w, h))
}

pub fn dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    open(bytes, |_, frame| size_of(&frame.into()))
}

/// The picture, reduced to `edge` pixels on its long side; None when it is
/// smaller than 8 pixels or has more than `max_pixels`.
pub fn decode(bytes: &[u8], edge: u32, max_pixels: u64) -> Result<Option<Frame>, String> {
    open(bytes, |factory, frame| {
        let mut source: IWICBitmapSource = frame.into();
        let (mut w, mut h) = size_of(&source)?;
        if w < 8 || h < 8 || u64::from(w) * u64::from(h) > max_pixels {
            return Ok(None);
        }
        // SAFETY: the buffer is as large as the stride and size passed with it.
        unsafe {
            if w.max(h) > edge {
                let long = u64::from(w.max(h));
                let fit = |v: u32| ((u64::from(v) * u64::from(edge) + long / 2) / long).max(1) as u32;
                let scaler = factory.CreateBitmapScaler()?;
                (w, h) = (fit(w), fit(h));
                scaler.Initialize(&source, w, h, WICBitmapInterpolationModeFant)?;
                source = scaler.into();
            }
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(&source, &GUID_WICPixelFormat24bppRGB, WICBitmapDitherTypeNone, None, 0., WICBitmapPaletteTypeCustom)?;
            let mut rgb = vec![0u8; w as usize * h as usize * 3];
            converter.CopyPixels(std::ptr::null(), w * 3, &mut rgb)?;
            Ok(Some(Frame { width: w, height: h, rgb }))
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 160 x 120, pink above and blue below.
    pub const SMALL: &[u8] = include_bytes!("../app-assets/test/small.avif");

    #[test]
    fn avif_pages_are_decoded_by_windows_or_refused() {
        assert!(is_avif(SMALL));
        assert!(!is_avif(b"\x89PNG\r\n\x1a\n0000avif") && !is_avif(b"") && !is_avif(b"\0\0\0\x20ftyp"));
        assert!(decode(&SMALL[..120], 1600, 1 << 20).is_err());
        let page = match decode(SMALL, 1600, 1 << 20) {
            Ok(page) => page.unwrap(),
            Err(e) => return eprintln!("no AVIF on this Windows: {e}"),
        };
        assert_eq!((page.width, page.height), (160, 120));
        assert_eq!(dimensions(SMALL), Ok((160, 120)));
        let near = |at: usize, want: [u8; 3]| page.rgb[at * 3..at * 3 + 3].iter().zip(want).all(|(a, b)| a.abs_diff(b) < 12);
        assert!(near(160 * 20 + 80, [0xe0, 0x6e, 0xa0]) && near(160 * 100 + 80, [0x3c, 0x5a, 0xc8]), "{:?}", &page.rgb[..3]);
        let small = decode(SMALL, 80, 1 << 20).unwrap().unwrap();
        assert_eq!((small.width, small.height, small.rgb.len()), (80, 60, 80 * 60 * 3));
        assert!(decode(SMALL, 1600, 10_000).unwrap().is_none());
    }
}
