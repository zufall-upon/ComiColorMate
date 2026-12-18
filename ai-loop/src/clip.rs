//! ComiColorMate GIF (NeeView screen recording) -> draft clip, mirroring scripts/ccm_clip.py:
//! locate the original image in the first frame (coarse 1/4 then fine), crop to the target aspect,
//! resample to a constant fps from the GIF frame durations, resize with Lanczos.
use image::imageops::{self, FilterType};
use image::{Rgb, RgbImage};

pub struct Clip {
    pub frames: Vec<RgbImage>, // size.0 x size.1
    pub boxed: [i64; 4],       // x0, y0, x1, y1 in GIF pixels
    pub match_mad: Option<f64>,
    pub gif_frames: usize,
    pub gif_s: f64,
}

fn as_image(w: usize, h: usize, rgb: &[u8]) -> RgbImage {
    RgbImage::from_raw(w as u32, h as u32, rgb.to_vec()).expect("frame size")
}

/// Area that differs from the viewer background: (y0, y1, x0, x1).
pub fn content_box(f: &RgbImage) -> Result<(i64, i64, i64, i64), String> {
    let (w, h) = (f.width() as usize, f.height() as usize);
    let mut bg = [0i32; 3];
    for c in 0..3 {
        let mut v: Vec<i32> = (0..20.min(w)).map(|x| f.get_pixel(x as u32, (h / 2) as u32)[c] as i32).collect();
        v.sort_unstable();
        let n = v.len();
        bg[c] = if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2 };
    }
    let diff = |x: usize, y: usize| {
        let p = f.get_pixel(x as u32, y as u32);
        (0..3).map(|c| (p[c] as i32 - bg[c]).abs()).sum::<i32>() > 40
    };
    let rows: Vec<usize> = (0..h)
        .filter(|&y| (0..w).filter(|&x| diff(x, y)).count() as f64 / w as f64 > 0.05)
        .filter(|&y| y > 12 && y + 14 < h)
        .collect();
    let (ry0, ry1) = ((h as f64 * 0.1) as usize, (h as f64 * 0.9) as usize);
    let cols: Vec<usize> = (0..w)
        .filter(|&x| (ry0..ry1).filter(|&y| diff(x, y)).count() as f64 / (ry1 - ry0) as f64 > 0.05)
        .collect();
    if rows.is_empty() || cols.is_empty() {
        return Err("could not find the artwork in the GIF".into());
    }
    Ok((rows[0] as i64, *rows.last().unwrap() as i64 + 1, cols[0] as i64, *cols.last().unwrap() as i64 + 1))
}

fn to_f32(img: &RgbImage) -> Vec<f32> {
    img.as_raw().iter().map(|&v| v as f32).collect()
}

/// mean |frame[top..top+hh, lx0..lx1] - ref[:, lx0-left..lx1-left]| (both RGB f32, row-major)
fn mad(f: &[f32], fw: usize, r: &[f32], rw: usize, hh: usize, top: usize, left: i64, lx0: usize, lx1: usize) -> f64 {
    let mut s = 0f64;
    for y in 0..hh {
        let fo = ((top + y) * fw + lx0) * 3;
        let ro = (y * rw + (lx0 as i64 - left) as usize) * 3;
        let n = (lx1 - lx0) * 3;
        let mut row = 0f32;
        for (a, b) in f[fo..fo + n].iter().zip(&r[ro..ro + n]) {
            row += (a - b).abs();
        }
        s += row as f64;
    }
    s / (hh * (lx1 - lx0) * 3) as f64
}

/// (left, top, w, h, mad) of the original image inside the first frame.
pub fn locate(f0: &RgbImage, reference: &RgbImage) -> Result<(i64, i64, i64, i64, f64), String> {
    let (w, h) = (f0.width() as i64, f0.height() as i64);
    let (y0, y1, _, _) = content_box(f0)?;
    let refimg = {
        let (rw, rh) = (reference.width() as f64, reference.height() as f64);
        let s = (1024.0 / rw).min(1024.0 / rh).min(1.0);
        if s < 1.0 {
            imageops::resize(reference, (rw * s).round().max(1.0) as u32, (rh * s).round().max(1.0) as u32, FilterType::CatmullRom)
        } else {
            reference.clone()
        }
    };
    let (refw, refh) = (refimg.width() as f64, refimg.height() as f64);
    let q = 4i64;
    let (wq, hq) = (w / q, h / q);
    let fq = to_f32(&imageops::resize(f0, wq as u32, hq as u32, FilterType::Triangle));
    let mut coarse: Option<(f64, i64, i64, i64)> = None;
    for hh in (y1 - y0 - 6).div_euclid(q)..=(y1 - y0 + 7).div_euclid(q) {
        if hh < 1 {
            continue;
        }
        let ww = (refw * hh as f64 / refh).round() as i64;
        let r = to_f32(&imageops::resize(&refimg, ww as u32, hh as u32, FilterType::Triangle));
        for top in (y0.div_euclid(q) - 1).max(0)..y0.div_euclid(q) + 2 {
            if top + hh > hq {
                continue;
            }
            for left in (-ww + 12)..(wq - 12) {
                let (lx0, lx1) = (left.max(0), (left + ww).min(wq));
                if ((lx1 - lx0) as f64) < ww as f64 * 0.6 {
                    continue;
                }
                let d = mad(&fq, wq as usize, &r, ww as usize, hh as usize, top as usize, left, lx0 as usize, lx1 as usize);
                if coarse.map_or(true, |c| d < c.0) {
                    coarse = Some((d, top, left, hh));
                }
            }
        }
    }
    let (_, ctop, cleft, chh) = coarse.ok_or("could not match the original image")?;
    let f = to_f32(f0);
    let mut best: Option<(f64, i64, i64, i64, i64)> = None;
    let mut hh = chh * q - 6;
    while hh < chh * q + 7 {
        let ww = (refw * hh as f64 / refh).round() as i64;
        let r = to_f32(&imageops::resize(&refimg, ww as u32, hh as u32, FilterType::Triangle));
        for top in (ctop * q - 4)..(ctop * q + 5) {
            if top < 0 || top + hh > h {
                continue;
            }
            for left in (cleft * q - 8)..(cleft * q + 9) {
                let (lx0, lx1) = (left.max(0), (left + ww).min(w));
                if ((lx1 - lx0) as f64) < ww as f64 * 0.6 {
                    continue;
                }
                let d = mad(&f, w as usize, &r, ww as usize, hh as usize, top as usize, left, lx0 as usize, lx1 as usize);
                if best.map_or(true, |b| d < b.0) {
                    best = Some((d, top, left, hh, ww));
                }
            }
        }
        hh += 2;
    }
    let (d, top, left, hh, ww) = best.ok_or("could not match the original image")?;
    Ok((left, top, ww, hh, d))
}

/// Center-crop a box (x0, y0, x1, y1) to the aspect of `size` (w, h).
fn crop_to_aspect(b: [i64; 4], size: (u32, u32)) -> [i64; 4] {
    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
    let ta = size.0 as f64 / size.1 as f64;
    if bw as f64 / bh as f64 > ta {
        let nw = (bh as f64 * ta).round() as i64;
        let x0 = b[0] + (bw - nw).div_euclid(2);
        [x0, b[1], x0 + nw, b[3]]
    } else {
        let nh = (bw as f64 / ta).round() as i64;
        let y0 = b[1] + (bh - nh).div_euclid(2);
        [b[0], y0, b[2], y0 + nh]
    }
}

/// `whole`: the GIF is the artwork edge to edge, as the app's drafts are; the
/// search for it (made for screen recordings) would crop and so zoom the result.
pub fn make_clip(anim: &crate::gif::Anim, reference: Option<&RgbImage>, size: (u32, u32), frames: usize, fps: f64, whole: bool) -> Result<Clip, String> {
    let (w, h) = (anim.width as i64, anim.height as i64);
    let f0 = as_image(anim.width, anim.height, &anim.frames[0]);
    let (raw_box, match_mad) = match reference {
        _ if whole => ([0, 0, w, h], None),
        Some(r) => {
            let (left, top, ww, hh, d) = locate(&f0, r)?;
            ([left, top, left + ww, top + hh], Some(d))
        }
        None => {
            let (y0, y1, x0, x1) = content_box(&f0)?;
            ([x0, y0, x1, y1], None)
        }
    };
    // The app's drafts are stretched to the shape, not cropped: the app lays
    // the result back over the whole draft (a crop showed as a zoom there).
    let b = if whole { raw_box } else { crop_to_aspect(raw_box, size) };
    let mut t_end = Vec::with_capacity(anim.delays.len());
    let mut acc = 0.0;
    for d in &anim.delays {
        acc += d;
        t_end.push(acc);
    }
    let total = acc;
    let (bw, bh) = ((b[2] - b[0]) as u32, (b[3] - b[1]) as u32);
    let outside = b[0] < 0 || b[2] > w || b[1] < 0 || b[3] > h;
    let backdrop = outside.then(|| match reference {
        Some(r) => imageops::resize(r, bw, bh, FilterType::Triangle),
        None => RgbImage::from_pixel(bw, bh, Rgb([255, 255, 255])),
    });
    let mut out = Vec::with_capacity(frames);
    for k in 0..frames {
        let t = (k as f64 / fps) % total;
        let i = t_end.iter().filter(|&&e| e <= t).count().min(anim.frames.len() - 1);
        let fr = as_image(anim.width, anim.height, &anim.frames[i]);
        let cropped = if let Some(bd) = &backdrop {
            let mut canvas = bd.clone();
            let (sx0, sy0, sx1, sy1) = (b[0].max(0), b[1].max(0), b[2].min(w), b[3].min(h));
            let part = imageops::crop_imm(&fr, sx0 as u32, sy0 as u32, (sx1 - sx0) as u32, (sy1 - sy0) as u32).to_image();
            imageops::replace(&mut canvas, &part, sx0 - b[0], sy0 - b[1]);
            canvas
        } else {
            imageops::crop_imm(&fr, b[0] as u32, b[1] as u32, bw, bh).to_image()
        };
        out.push(imageops::resize(&cropped, size.0, size.1, FilterType::Lanczos3));
    }
    Ok(Clip { frames: out, boxed: b, match_mad, gif_frames: anim.frames.len(), gif_s: total })
}

/// Image-only mode: the still image, center-cropped to the aspect and repeated.
pub fn still_clip(img: &RgbImage, size: (u32, u32), frames: usize) -> Clip {
    let b = crop_to_aspect([0, 0, img.width() as i64, img.height() as i64], size);
    let cropped = imageops::crop_imm(img, b[0] as u32, b[1] as u32, (b[2] - b[0]) as u32, (b[3] - b[1]) as u32).to_image();
    let fr = imageops::resize(&cropped, size.0, size.1, FilterType::Lanczos3);
    Clip { frames: vec![fr; frames], boxed: b, match_mad: None, gif_frames: 0, gif_s: 0.0 }
}