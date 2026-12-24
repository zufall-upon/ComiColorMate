//! WebP writing through libwebp (bundled, BSD): a still picture, or an
//! animation that loops forever. Pictures are RGB, at most `MAX_SIDE` a side.

use libwebp_sys as sys;

/// The widest and tallest picture WebP holds.
pub const MAX_SIDE: u32 = 16_383;

fn fits(width: u32, height: u32, rgb: &[u8]) -> Result<(), String> {
    let size = width as usize * height as usize * 3;
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || rgb.len() != size {
        return Err("the picture does not fit in a WebP".into());
    }
    Ok(())
}

pub fn still(width: u32, height: u32, rgb: &[u8], quality: u8) -> Result<Vec<u8>, String> {
    fits(width, height, rgb)?;
    let mut out = std::ptr::null_mut();
    // SAFETY: `rgb` holds `height` rows of `width * 3` bytes (checked above);
    // the buffer libwebp hands out is copied and freed here.
    unsafe {
        let length = sys::WebPEncodeRGB(rgb.as_ptr(), width as i32, height as i32, width as i32 * 3, f32::from(quality), &mut out);
        if length == 0 || out.is_null() {
            return Err("the WebP could not be written".into());
        }
        let bytes = std::slice::from_raw_parts(out, length).to_vec();
        sys::WebPFree(out.cast());
        Ok(bytes)
    }
}

/// An animated WebP being written, frame by frame.
pub struct Animation {
    encoder: *mut sys::WebPAnimEncoder,
    config: sys::WebPConfig,
    width: u32,
    height: u32,
}

impl Animation {
    pub fn new(width: u32, height: u32, quality: u8) -> Result<Self, String> {
        let failed = || "the animation could not be started".to_owned();
        let mut config = sys::WebPConfig::new().map_err(|()| failed())?;
        config.quality = f32::from(quality);
        // SAFETY: the options are filled by libwebp before they are read; a
        // mismatched library version makes the calls fail.
        let encoder = unsafe {
            let mut options = std::mem::MaybeUninit::<sys::WebPAnimEncoderOptions>::zeroed();
            if sys::WebPAnimEncoderOptionsInitInternal(options.as_mut_ptr(), sys::WEBP_MUX_ABI_VERSION as _) == 0 {
                return Err(failed());
            }
            let mut options = options.assume_init();
            // 0: forever.
            options.anim_params.loop_count = 0;
            sys::WebPAnimEncoderNewInternal(width as i32, height as i32, &options, sys::WEBP_MUX_ABI_VERSION as _)
        };
        if encoder.is_null() {
            return Err(failed());
        }
        Ok(Self { encoder, config, width, height })
    }

    /// The picture shown from `at_ms` until the next one.
    pub fn add(&mut self, rgb: &[u8], at_ms: u32) -> Result<(), String> {
        fits(self.width, self.height, rgb)?;
        let mut picture = sys::WebPPicture::new().map_err(|()| "the frame could not be made".to_owned())?;
        picture.use_argb = 1;
        picture.width = self.width as i32;
        picture.height = self.height as i32;
        // SAFETY: `rgb` has the picture's size (checked above); the picture's own
        // memory is freed below, and the encoder keeps a copy.
        unsafe {
            let added = sys::WebPPictureImportRGB(&mut picture, rgb.as_ptr(), self.width as i32 * 3) != 0
                && sys::WebPAnimEncoderAdd(self.encoder, &mut picture, at_ms as i32, &self.config) != 0;
            sys::WebPPictureFree(&mut picture);
            if !added {
                return Err("a frame could not be written".into());
            }
        }
        Ok(())
    }

    /// The finished file; `end_ms` is where the last frame ends.
    pub fn finish(self, end_ms: u32) -> Result<Vec<u8>, String> {
        let failed = || "the animation could not be written".to_owned();
        // SAFETY: a null frame closes the last one; the assembled data is copied
        // and cleared here.
        unsafe {
            if sys::WebPAnimEncoderAdd(self.encoder, std::ptr::null_mut(), end_ms as i32, std::ptr::null()) == 0 {
                return Err(failed());
            }
            let mut data = sys::WebPData::default();
            if sys::WebPAnimEncoderAssemble(self.encoder, &mut data) == 0 || data.bytes.is_null() {
                return Err(failed());
            }
            let bytes = std::slice::from_raw_parts(data.bytes, data.size).to_vec();
            sys::WebPDataClear(&mut data);
            Ok(bytes)
        }
    }
}

impl Drop for Animation {
    fn drop(&mut self) {
        // SAFETY: the encoder is ours and is deleted once.
        unsafe { sys::WebPAnimEncoderDelete(self.encoder) }
    }
}

/// The frames of an animation as shown (RGB), with when each one ends (ms),
/// and how often it plays (0: forever). For tests.
#[cfg(test)]
pub fn frames(bytes: &[u8]) -> (Vec<(Vec<u8>, i32)>, u32) {
    // SAFETY: `bytes` outlives the decoder, and each frame is copied before the next.
    unsafe {
        let data = sys::WebPData { bytes: bytes.as_ptr(), size: bytes.len() };
        let mut options = std::mem::MaybeUninit::<sys::WebPAnimDecoderOptions>::zeroed();
        assert_ne!(sys::WebPAnimDecoderOptionsInit(options.as_mut_ptr()), 0);
        let options = options.assume_init();
        let decoder = sys::WebPAnimDecoderNew(&data, &options);
        assert!(!decoder.is_null(), "not an animation");
        let mut info = sys::WebPAnimInfo::default();
        assert_ne!(sys::WebPAnimDecoderGetInfo(decoder, &mut info), 0);
        let size = info.canvas_width as usize * info.canvas_height as usize * 4;
        let mut all = Vec::new();
        while sys::WebPAnimDecoderHasMoreFrames(decoder) != 0 {
            let (mut pixels, mut end) = (std::ptr::null_mut(), 0);
            assert_ne!(sys::WebPAnimDecoderGetNext(decoder, &mut pixels, &mut end), 0);
            let rgba = std::slice::from_raw_parts(pixels, size);
            all.push((rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect(), end));
        }
        sys::WebPAnimDecoderDelete(decoder);
        (all, info.loop_count)
    }
}
