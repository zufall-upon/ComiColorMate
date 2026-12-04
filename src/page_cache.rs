use image::{
    codecs::jpeg::{JpegDecoder, JpegEncoder},
    imageops::{resize, FilterType},
    ColorType, ImageDecoder, RgbImage,
};
use std::io::Cursor;

const ENTRY_LIMIT: usize = 2 * 1024 * 1024;
const PIXEL_LIMIT: u64 = 32_000_000;

pub fn dimensions(page: &str) -> Option<(u32, u32)> {
    let (w, h) = page.split_once('-')?.0.split_once('x')?;
    let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
    (w > 0 && h > 0 && u64::from(w) * u64::from(h) <= PIXEL_LIMIT).then_some((w, h))
}

pub fn encode(page: &str, rgb: &[u8]) -> Result<Vec<u8>, String> {
    let (mut w, mut h) = dimensions(page).ok_or("Invalid cache image dimensions")?;
    if rgb.len() != w as usize * h as usize * 3 {
        return Err("Invalid cache RGB length".into());
    }
    let mut pixels = std::borrow::Cow::Borrowed(rgb);
    loop {
        if w <= u16::MAX.into() && h <= u16::MAX.into() {
            let mut data = Vec::new();
            JpegEncoder::new_with_quality(&mut data, 90)
                .encode(&pixels, w, h, ColorType::Rgb8)
                .map_err(|e| e.to_string())?;
            if data.len() <= ENTRY_LIMIT {
                return Ok(data);
            }
        }
        let view: image::ImageBuffer<image::Rgb<u8>, &[u8]> =
            image::ImageBuffer::from_raw(w, h, pixels.as_ref()).ok_or("Invalid cache pixels")?;
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
        pixels = std::borrow::Cow::Owned(resize(&view, w, h, FilterType::Triangle).into_raw());
    }
}

pub fn decode(page: &str, data: &[u8]) -> Option<Vec<u8>> {
    let (w, h) = dimensions(page)?;
    if data.len() > ENTRY_LIMIT {
        return None;
    }
    let decoder = JpegDecoder::new(Cursor::new(data)).ok()?;
    let (cw, ch) = decoder.dimensions();
    if cw > w || ch > h || decoder.color_type() != ColorType::Rgb8 {
        return None;
    }
    let mut rgb = vec![0; cw as usize * ch as usize * 3];
    decoder.read_image(&mut rgb).ok()?;
    if (cw, ch) == (w, h) {
        return Some(rgb);
    }
    let img = RgbImage::from_raw(cw, ch, rgb)?;
    Some(resize(&img, w, h, FilterType::Triangle).into_raw())
}
