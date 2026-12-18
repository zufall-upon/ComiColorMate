//! Minimal GIF89a reader (full-canvas RGB frames with delays, disposal 0-3, transparency, interlace)
//! and writer (per-frame median-cut palette, no dithering, infinite loop). No external crates.

pub struct Anim {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<Vec<u8>>, // RGB, width*height*3
    pub delays: Vec<f64>,     // seconds (min 0.01, missing -> 0.1)
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.p).ok_or("GIF: unexpected end")?;
        self.p += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(self.u8()? as u16 | (self.u8()? as u16) << 8)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.b.get(self.p..self.p + n).ok_or("GIF: unexpected end")?;
        self.p += n;
        Ok(s)
    }
    fn sub_blocks(&mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let n = self.u8()? as usize;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(self.take(n)?);
        }
    }
}

fn lzw_decode(min_size: u8, data: &[u8], npix: usize) -> Result<Vec<u8>, String> {
    let min = min_size.clamp(2, 11) as u32;
    let clear = 1u32 << min;
    let end = clear + 1;
    let mut prefix = vec![0u16; 4096];
    let mut suffix = vec![0u8; 4096];
    let mut first = vec![0u8; 4096];
    for i in 0..clear as usize {
        suffix[i] = i as u8;
        first[i] = i as u8;
    }
    let mut out = Vec::with_capacity(npix);
    let (mut size, mut next) = (min + 1, end + 1);
    let mut prev: Option<u32> = None;
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut stack = Vec::with_capacity(4096);
    for &byte in data {
        acc |= (byte as u32) << bits;
        bits += 8;
        while bits >= size {
            let code = acc & ((1 << size) - 1);
            acc >>= size;
            bits -= size;
            if code == clear {
                size = min + 1;
                next = end + 1;
                prev = None;
                continue;
            }
            if code == end {
                return Ok(out);
            }
            let Some(pc) = prev else {
                if code >= clear {
                    return Err("GIF: bad first code".into());
                }
                out.push(code as u8);
                prev = Some(code);
                continue;
            };
            let (emit, fc) = if code < next {
                (code, first[code as usize])
            } else if code == next {
                (pc, first[pc as usize]) // KwKwK: string(prev) + first(prev)
            } else {
                return Err("GIF: bad code".into());
            };
            stack.clear();
            let mut c = emit;
            while c >= clear {
                stack.push(suffix[c as usize]);
                c = prefix[c as usize] as u32;
            }
            stack.push(c as u8);
            out.extend(stack.iter().rev());
            if code == next {
                out.push(fc);
            }
            if next < 4096 {
                prefix[next as usize] = pc as u16;
                suffix[next as usize] = if code < next { first[code as usize] } else { fc };
                first[next as usize] = first[pc as usize];
                next += 1;
                if next == (1 << size) && size < 12 {
                    size += 1;
                }
            }
            prev = Some(code);
            if out.len() >= npix {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

pub fn read(bytes: &[u8]) -> Result<Anim, String> {
    let mut r = Reader { b: bytes, p: 0 };
    let sig = r.take(6)?;
    if sig != b"GIF89a" && sig != b"GIF87a" {
        return Err("not a GIF file".into());
    }
    let (w, h) = (r.u16()? as usize, r.u16()? as usize);
    let flags = r.u8()?;
    let bg_index = r.u8()? as usize;
    r.u8()?;
    let global = if flags & 0x80 != 0 { r.take(3 << ((flags & 7) + 1))?.to_vec() } else { Vec::new() };
    let bg = if global.len() >= bg_index * 3 + 3 { [global[bg_index * 3], global[bg_index * 3 + 1], global[bg_index * 3 + 2]] } else { [0, 0, 0] };
    let mut canvas = vec![0u8; w * h * 3];
    for px in canvas.chunks_exact_mut(3) {
        px.copy_from_slice(&bg);
    }
    let mut anim = Anim { width: w, height: h, frames: Vec::new(), delays: Vec::new() };
    let (mut delay, mut disposal, mut transparent) = (None::<u16>, 0u8, None::<u8>);
    loop {
        match r.u8()? {
            0x3b => break,
            0x21 => {
                let label = r.u8()?;
                let data = r.sub_blocks()?;
                if label == 0xf9 && data.len() >= 4 {
                    disposal = (data[0] >> 2) & 7;
                    transparent = if data[0] & 1 != 0 { Some(data[3]) } else { None };
                    delay = Some(data[1] as u16 | (data[2] as u16) << 8);
                }
            }
            0x2c => {
                let (fx, fy, fw, fh) = (r.u16()? as usize, r.u16()? as usize, r.u16()? as usize, r.u16()? as usize);
                let f = r.u8()?;
                let local = if f & 0x80 != 0 { Some(r.take(3 << ((f & 7) + 1))?.to_vec()) } else { None };
                let pal = local.as_deref().unwrap_or(&global);
                let min = r.u8()?;
                let data = r.sub_blocks()?;
                let idx = lzw_decode(min, &data, fw * fh)?;
                let rows: Vec<usize> = if f & 0x40 != 0 {
                    let mut v = Vec::with_capacity(fh);
                    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
                        v.extend((start..fh).step_by(step));
                    }
                    v
                } else {
                    (0..fh).collect()
                };
                let before = if disposal == 3 { Some(canvas.clone()) } else { None };
                for (k, &y) in rows.iter().enumerate() {
                    for x in 0..fw {
                        let Some(&ci) = idx.get(k * fw + x) else { break };
                        if Some(ci) == transparent || (cx(fx + x, fy + y, w, h)).is_none() {
                            continue;
                        }
                        let o = ((fy + y) * w + fx + x) * 3;
                        let c = ci as usize * 3;
                        if c + 2 < pal.len() {
                            canvas[o..o + 3].copy_from_slice(&pal[c..c + 3]);
                        }
                    }
                }
                anim.frames.push(canvas.clone());
                anim.delays.push((delay.map(|d| d as f64 * 10.0).unwrap_or(100.0)).max(10.0) / 1000.0);
                match disposal {
                    2 => {
                        for y in fy..(fy + fh).min(h) {
                            for x in fx..(fx + fw).min(w) {
                                let o = (y * w + x) * 3;
                                canvas[o..o + 3].copy_from_slice(&bg);
                            }
                        }
                    }
                    3 => canvas = before.unwrap(),
                    _ => {}
                }
                delay = None;
                disposal = 0;
                transparent = None;
            }
            b => return Err(format!("GIF: unknown block 0x{b:02x}")),
        }
    }
    if anim.frames.is_empty() {
        return Err("GIF has no frames".into());
    }
    Ok(anim)
}

fn cx(x: usize, y: usize, w: usize, h: usize) -> Option<()> {
    (x < w && y < h).then_some(())
}

// ---------------- writer ----------------

/// Median cut on a 15-bit histogram -> up to 256 colours.
fn palette(rgb: &[u8]) -> Vec<[u8; 3]> {
    let mut hist = vec![0u32; 1 << 15];
    for p in rgb.chunks_exact(3) {
        hist[((p[0] as usize >> 3) << 10) | ((p[1] as usize >> 3) << 5) | (p[2] as usize >> 3)] += 1;
    }
    let colors: Vec<(u16, u32)> = hist.iter().enumerate().filter(|(_, &n)| n > 0).map(|(i, &n)| (i as u16, n)).collect();
    let ch = |c: u16, k: usize| ((c >> (10 - 5 * k)) & 31) as u32;
    let mut boxes: Vec<Vec<(u16, u32)>> = vec![colors];
    while boxes.len() < 256 {
        // split the box with the largest (range * pixels)
        let mut best = None;
        for (i, b) in boxes.iter().enumerate() {
            if b.len() < 2 {
                continue;
            }
            let mut score = (0u64, 0usize);
            for k in 0..3 {
                let (lo, hi) = b.iter().fold((31, 0), |(lo, hi), &(c, _)| (lo.min(ch(c, k)), hi.max(ch(c, k))));
                let range = (hi - lo) as u64;
                if range > score.0 {
                    score = (range, k);
                }
            }
            let weight: u64 = b.iter().map(|&(_, n)| n as u64).sum();
            let s = score.0 * weight;
            if s > 0 && best.map_or(true, |(bs, _, _)| s > bs) {
                best = Some((s, i, score.1));
            }
        }
        let Some((_, i, k)) = best else { break };
        let mut b = boxes.swap_remove(i);
        b.sort_unstable_by_key(|&(c, _)| ch(c, k));
        let total: u64 = b.iter().map(|&(_, n)| n as u64).sum();
        let (mut acc, mut cut) = (0u64, 1);
        for (j, &(_, n)) in b.iter().enumerate() {
            acc += n as u64;
            if acc * 2 >= total {
                cut = (j + 1).clamp(1, b.len() - 1);
                break;
            }
        }
        let rest = b.split_off(cut);
        boxes.push(b);
        boxes.push(rest);
    }
    boxes
        .iter()
        .map(|b| {
            let n: u64 = b.iter().map(|&(_, n)| n as u64).sum::<u64>().max(1);
            let avg = |k: usize| (b.iter().map(|&(c, w)| (ch(c, k) * 8 + 4) as u64 * w as u64).sum::<u64>() / n).min(255) as u8;
            [avg(0), avg(1), avg(2)]
        })
        .collect()
}

fn lzw_encode(idx: &[u8], min: u32, out: &mut Vec<u8>) {
    let clear = 1u32 << min;
    let end = clear + 1;
    let mut dict: std::collections::HashMap<(u32, u8), u32> = std::collections::HashMap::with_capacity(8192);
    let (mut size, mut next) = (min + 1, end + 1);
    let mut data = Vec::new();
    let (mut acc, mut bits) = (0u64, 0u32);
    let mut emit = |code: u32, size: u32, data: &mut Vec<u8>| {
        acc |= (code as u64) << bits;
        bits += size;
        while bits >= 8 {
            data.push(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    };
    emit(clear, size, &mut data);
    let mut cur = idx[0] as u32;
    for &k in &idx[1..] {
        if let Some(&c) = dict.get(&(cur, k)) {
            cur = c;
            continue;
        }
        emit(cur, size, &mut data);
        if next < 4096 {
            dict.insert((cur, k), next);
            next += 1;
            if next > (1 << size) && size < 12 {
                size += 1;
            }
        } else {
            emit(clear, size, &mut data);
            dict.clear();
            size = min + 1;
            next = end + 1;
        }
        cur = k as u32;
    }
    emit(cur, size, &mut data);
    emit(end, size, &mut data);
    if bits > 0 {
        data.push(acc as u8);
    }
    out.push(min as u8);
    for chunk in data.chunks(255) {
        out.push(chunk.len() as u8);
        out.extend_from_slice(chunk);
    }
    out.push(0);
}

/// frames: RGB w*h*3 each. delay in 1/100 s.
pub fn write(path: &std::path::Path, w: usize, h: usize, frames: &[Vec<u8>], delay_cs: u16) -> Result<(), String> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&(w as u16).to_le_bytes());
    out.extend_from_slice(&(h as u16).to_le_bytes());
    out.extend_from_slice(&[0x00, 0, 0]); // no global table
    out.extend_from_slice(&[0x21, 0xff, 11]);
    out.extend_from_slice(b"NETSCAPE2.0");
    out.extend_from_slice(&[3, 1, 0, 0, 0]); // loop forever
    for f in frames {
        let pal = palette(f);
        // nearest palette entry per 15-bit colour (lazily filled)
        let mut lut = vec![u16::MAX; 1 << 15];
        let mut idx = Vec::with_capacity(w * h);
        for p in f.chunks_exact(3) {
            let key = ((p[0] as usize >> 3) << 10) | ((p[1] as usize >> 3) << 5) | (p[2] as usize >> 3);
            if lut[key] == u16::MAX {
                let c = [(p[0] & 0xf8) as i32 + 4, (p[1] & 0xf8) as i32 + 4, (p[2] & 0xf8) as i32 + 4];
                let mut best = (i32::MAX, 0usize);
                for (j, q) in pal.iter().enumerate() {
                    let d = (c[0] - q[0] as i32).pow(2) * 3 + (c[1] - q[1] as i32).pow(2) * 4 + (c[2] - q[2] as i32).pow(2) * 2;
                    if d < best.0 {
                        best = (d, j);
                    }
                }
                lut[key] = best.1 as u16;
            }
            idx.push(lut[key] as u8);
        }
        out.extend_from_slice(&[0x21, 0xf9, 4, 0x04]); // disposal 1 (keep), no transparency
        out.extend_from_slice(&delay_cs.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.push(0x2c);
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(w as u16).to_le_bytes());
        out.extend_from_slice(&(h as u16).to_le_bytes());
        out.push(0x80 | 7); // local table, 256 entries
        for j in 0..256 {
            out.extend_from_slice(pal.get(j).unwrap_or(&[0, 0, 0]));
        }
        lzw_encode(&idx, 8, &mut out);
    }
    out.push(0x3b);
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_small() {
        let (w, h) = (37usize, 23usize);
        let mut frames = Vec::new();
        for t in 0..3u8 {
            let mut f = vec![0u8; w * h * 3];
            for y in 0..h {
                for x in 0..w {
                    let o = (y * w + x) * 3;
                    f[o] = (x * 7) as u8 ^ t * 40;
                    f[o + 1] = (y * 11) as u8;
                    f[o + 2] = ((x + y) * 5) as u8;
                }
            }
            frames.push(f);
        }
        let p = std::env::temp_dir().join("ccm_ai_loop_gif_test.gif");
        write(&p, w, h, &frames, 8).unwrap();
        let a = read(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!((a.width, a.height, a.frames.len()), (w, h, 3));
        assert!((a.delays[0] - 0.08).abs() < 1e-9);
        let err: u64 = a.frames[1].iter().zip(&frames[1]).map(|(&a, &b)| (a as i32 - b as i32).unsigned_abs() as u64).sum();
        assert!(err / (w * h * 3) as u64 <= 6, "mean error {}", err / (w * h * 3) as u64);
        let _ = std::fs::remove_file(p);
    }
}