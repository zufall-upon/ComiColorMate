//! ai-pack reader (manifest.txt + raw blobs), PiFlow grid-DX step, reproducible noise, f16 helpers.
//! Mirrors temp/wan22-dml/scripts/k6_nt.py (the torch-free reference).
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct Grid {
    pub name: String,
    pub gh: usize,
    pub gw: usize,
    pub height: usize,
    pub width: usize,
    pub l: usize,
    pub rope_off: u64,
}

pub struct Weight {
    pub name: CString,
    pub src: CString,
    pub ty: i32,
    pub offset: u64,
    pub shape: Vec<i64>,
    pub bytes: usize,
}

pub struct Preset {
    pub tbias_off: u64,
    pub steps: Vec<(u64, u64, u64)>, // text, mods, temb offsets
}

pub struct Pack {
    pub root: PathBuf,
    pub t: usize,
    pub d: usize,
    pub time_dim: usize,
    pub s_max: usize,
    pub latent_ch: usize,
    pub n_blocks: usize,
    pub n_parts: usize,
    pub frames: usize,
    pub n_grid: usize,
    pub eps: f32,
    pub shift: f32,
    pub substeps: usize,
    pub raw: Vec<f32>,
    pub segments: Vec<f32>,
    pub sigmas: Vec<f32>,
    pub grids: Vec<Grid>,
    pub blocks_per_part: usize,
    pub weights: Vec<Weight>,
    pub presets: HashMap<String, Preset>,
}

fn num<T: std::str::FromStr>(s: Option<&str>, line: &str) -> Result<T, String> {
    s.and_then(|v| v.parse().ok()).ok_or_else(|| format!("manifest: bad line '{line}'"))
}

impl Pack {
    pub fn open(root: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(root.join("manifest.txt")).map_err(|e| format!("{}: {e}", root.join("manifest.txt").display()))?;
        let mut kv: HashMap<String, String> = HashMap::new();
        let mut grids = Vec::new();
        let mut weights = Vec::new();
        let mut presets: HashMap<String, Preset> = HashMap::new();
        let mut blocks_per_part = 0;
        let floats = |s: &str| s.split_whitespace().map(|v| v.parse::<f64>().map(|x| x as f32)).collect::<Result<Vec<f32>, _>>();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let mut it = rest.split_whitespace();
            match key {
                "grid" => grids.push(Grid {
                    name: it.next().unwrap_or("").to_string(),
                    gh: num(it.next(), line)?,
                    gw: num(it.next(), line)?,
                    height: num(it.next(), line)?,
                    width: num(it.next(), line)?,
                    l: num(it.next(), line)?,
                    rope_off: num(it.next(), line)?,
                }),
                "core" => blocks_per_part = num(it.next(), line)?,
                "w" => {
                    let name = it.next().unwrap_or("").to_string();
                    let (ty, size) = match it.next() {
                        Some("float16") => (crate::ort::F16, 2),
                        Some("float32") => (crate::ort::F32, 4),
                        _ => return Err(format!("manifest: dtype in '{line}'")),
                    };
                    let offset = num(it.next(), line)?;
                    let shape: Vec<i64> = it.next().unwrap_or("").split(',').map(|v| v.parse().unwrap_or(0)).collect();
                    let bytes = shape.iter().product::<i64>() as usize * size;
                    weights.push(Weight { src: CString::new(format!("src:{name}")).unwrap(), name: CString::new(name).unwrap(), ty, offset, shape, bytes });
                }
                "preset" => {
                    let name = it.next().unwrap_or("").to_string();
                    presets.insert(name, Preset { tbias_off: num(it.next(), line)?, steps: Vec::new() });
                }
                "step" => {
                    let name = it.next().unwrap_or("");
                    let k: usize = num(it.next(), line)?;
                    let e = (num(it.next(), line)?, num(it.next(), line)?, num(it.next(), line)?);
                    let p = presets.get_mut(name).ok_or_else(|| format!("manifest: step before preset '{line}'"))?;
                    if p.steps.len() != k {
                        return Err(format!("manifest: step order '{line}'"));
                    }
                    p.steps.push(e);
                }
                _ => {
                    kv.insert(key.to_string(), rest.to_string());
                }
            }
        }
        let get = |k: &str| kv.get(k).cloned().ok_or_else(|| format!("manifest: missing '{k}'"));
        let u = |k: &str| -> Result<usize, String> { get(k)?.trim().parse().map_err(|_| format!("manifest: '{k}'")) };
        let sched = get("sched")?;
        let mut s = sched.split_whitespace();
        let p = Pack {
            root: root.to_path_buf(),
            t: u("T")?,
            d: u("D")?,
            time_dim: u("time_dim")?,
            s_max: u("S_MAX")?,
            latent_ch: u("latent_ch")?,
            n_blocks: u("n_blocks")?,
            n_parts: u("n_parts")?,
            frames: u("frames")?,
            n_grid: num(s.next(), &sched)?,
            eps: num::<f64>(s.next(), &sched)? as f32,
            shift: num::<f64>(s.next(), &sched)? as f32,
            substeps: num(s.next(), &sched)?,
            raw: floats(&get("raw")?).map_err(|e| e.to_string())?,
            segments: floats(&get("segments")?).map_err(|e| e.to_string())?,
            sigmas: floats(&get("sigmas")?).map_err(|e| e.to_string())?,
            grids,
            blocks_per_part,
            weights,
            presets,
        };
        if p.raw.len() != 10 || p.segments.len() != 10 || p.sigmas.len() != 10 || p.n_blocks != p.n_parts * p.blocks_per_part {
            return Err("manifest: inconsistent schedule or block split".into());
        }
        Ok(p)
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn grid(&self, name: &str) -> Result<&Grid, String> {
        self.grids.iter().find(|g| g.name == name).ok_or_else(|| format!("grid {name} is not in the pack"))
    }

    pub fn read(&self, rel: &str, offset: u64, bytes: usize) -> Result<Vec<u8>, String> {
        let p = self.path(rel);
        let mut f = File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let mut v = vec![0u8; bytes];
        f.read_exact(&mut v).map_err(|e| format!("{}: {e}", p.display()))?;
        Ok(v)
    }

    /// (text f16 bytes (1,S_MAX,D), mods f32 (n_blocks*9D), temb f32 (time_dim))
    pub fn preset_step(&self, name: &str, k: usize) -> Result<(Vec<u8>, Vec<f32>, Vec<f32>), String> {
        let p = self.presets.get(name).ok_or_else(|| format!("preset '{name}' is not in the pack"))?;
        let (t, m, e) = p.steps[k];
        let rel = format!("presets/{name}.bin");
        let text = self.read(&rel, t, self.s_max * self.d * 2)?;
        let mods = to_f32(&self.read(&rel, m, self.n_blocks * 9 * self.d * 4)?);
        let temb = to_f32(&self.read(&rel, e, self.time_dim * 4)?);
        Ok((text, mods, temb))
    }

    pub fn tbias(&self, name: &str) -> Result<Vec<u8>, String> {
        let p = self.presets.get(name).ok_or_else(|| format!("preset '{name}' is not in the pack"))?;
        self.read(&format!("presets/{name}.bin"), p.tbias_off, self.s_max * 2)
    }

    pub fn rope(&self, g: &Grid) -> Result<Vec<f32>, String> {
        Ok(to_f32(&self.read(&format!("rope/{}.bin", g.name), g.rope_off, 2 * g.l * 64 * 4)?))
    }

    /// One PiFlow step (grid DX policy, batch 1). out: (N, n_grid*C), sample: (N, C), both flattened.
    pub fn piflow_step(&self, out: &[f32], sample: &mut [f32], k: usize) {
        let (n, c, eps, shift) = (self.n_grid, self.latent_ch, self.eps, self.shift);
        let sigma0 = self.sigmas[k];
        let raw_src = self.raw[k];
        let seg = self.segments[k];
        let raw_dst_policy = (raw_src - seg).max(0.0);
        let seg_size = (raw_src - raw_dst_policy).max(eps);
        let raw_dst = (raw_src - seg).max(eps);
        let delta = raw_src - raw_dst;
        let nsub = ((delta * self.substeps as f32).round() as usize).max(1);
        let sub = delta / nsub as f32;
        // the schedule is the same for every element: (t0, w1, 1/max(sigma,eps), sigma_next - sigma)
        let mut plan = Vec::with_capacity(nsub);
        let (mut raw_t, mut sigma) = (raw_src, sigma0);
        for _ in 0..nsub {
            let raw_cur = sigma / (shift + (1.0 - shift) * sigma);
            let tt = ((raw_cur - raw_dst_policy) / seg_size).clamp(0.0, 1.0) * (n - 1) as f32;
            let t0 = (tt.floor() as usize).min(n - 2);
            let w1 = tt - t0 as f32;
            raw_t = (raw_t - sub).max(0.0);
            let sigma_m = shift * raw_t / (1.0 + (shift - 1.0) * raw_t);
            plan.push((t0, w1, sigma.max(eps), sigma_m - sigma));
            sigma = sigma_m;
        }
        for (i, x) in sample.iter_mut().enumerate() {
            let (tok, ch) = (i / c, i % c);
            let base = tok * n * c + ch;
            let s0 = *x;
            let mut v = *x;
            for &(t0, w1, den, ds) in &plan {
                let a = s0 - sigma0 * out[base + t0 * c];
                let b = s0 - sigma0 * out[base + (t0 + 1) * c];
                let x0t = (1.0 - w1) * a + w1 * b;
                v += (v - x0t) / den * ds;
            }
            *x = v;
        }
    }
}

/// SplitMix64 (counter based) + Box-Muller in f64 -> f32, identical to k6_nt.gauss.
pub fn gauss(seed: u64, n: usize) -> Vec<f32> {
    let m = n + (n & 1);
    let u = |i: u64| -> f64 {
        let x = seed.wrapping_add((i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut z = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 * (1.0 / 9007199254740992.0)
    };
    let mut out = Vec::with_capacity(m);
    for j in 0..(m / 2) as u64 {
        let u1 = u(2 * j).max(1e-300);
        let u2 = u(2 * j + 1);
        let r = (-2.0 * u1.ln()).sqrt();
        let a = 2.0 * std::f64::consts::PI * u2;
        out.push((r * a.cos()) as f32);
        out.push((r * a.sin()) as f32);
    }
    out.truncate(n);
    out
}

pub fn to_f32(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

pub fn f32_to_f16(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rem = m & ((1u32 << shift) - 1);
        let mut r = m >> shift;
        if rem > half || (rem == half && (r & 1) == 1) {
            r += 1;
        }
        return sign | r as u16;
    }
    let mut r = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && (r & 1) == 1) {
        r += 1; // may carry into the exponent (correct rounding to the next binade / inf)
    }
    sign | r as u16
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            let mut e = 127 - 15 + 1;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn f16_roundtrip() {
        for &v in &[0.0f32, 1.0, -2.5, 65504.0, 1e-5, 0.1, 3.14159, -0.000061] {
            let h = f32_to_f16(v);
            assert!((f16_to_f32(h) - v).abs() <= v.abs() * 1e-3 + 6e-8, "{v}");
        }
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(-2.0), 0xc000);
    }
    #[test]
    fn gauss_matches_reference() {
        // k6_nt.gauss(7, 1000001)[:4]
        let g = gauss(7, 1_000_001);
        let want = [1.3649923f32, 0.14452122, -0.39652398, -0.22759631];
        for (a, b) in g.iter().zip(want) {
            assert!((a - b).abs() < 1e-6, "{a} vs {b}");
        }
    }
}