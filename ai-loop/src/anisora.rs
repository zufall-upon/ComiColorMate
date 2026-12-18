//! AniSora V3.1 (Index-AniSora, Apache-2.0; Wan2.1-I2V-14B) "any frame" image-to-video on ONNX Runtime DirectML.
//! The CG at frames 0 and 44, the draft at 11 / 22 / 33; 8 UniPC steps (a fixed linear map from the pack), no CFG.
//! Pack: temp/wan22-dml/scripts/ani_pack.py (manifest.txt + tables.bin + ONNX graphs). Mirrors anisora_gen.py.
use std::collections::HashMap;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::Instant;

use image::imageops::{self, FilterType};
use image::RgbImage;

use crate::ort::{Owned, F16, F32, I64};
use crate::pack::gauss;
use crate::{clip, dump_bytes, f32_bytes, find_up, gif, gpu, json_str, Args, Duty};

struct Blob {
    off: u64,
    len: usize,
}

struct Grid {
    name: String,
    h: usize,
    w: usize,
    lh: usize,
    lw: usize,
    l: usize,
    stack: String,
}

struct Man {
    root: PathBuf,
    frames: usize,
    lat_f: usize,
    steps: usize,
    dim: usize,
    blocks: usize,
    img_tokens: usize,
    txt_tokens: usize,
    venc_caches: usize,
    vdec_caches: usize,
    keys: Vec<usize>,
    coef: Vec<Vec<f64>>,
    mean: Vec<f32>,
    std: Vec<f32>,
    blobs: HashMap<String, Blob>,
    grids: Vec<Grid>,
}

impl Man {
    fn open(root: &Path) -> Result<Self, String> {
        let p = root.join("manifest.txt");
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let mut kv: HashMap<String, String> = HashMap::new();
        let mut coef = Vec::new();
        let mut blobs = HashMap::new();
        let mut grids = Vec::new();
        let bad = |l: &str| format!("anisora manifest: bad line '{l}'");
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let v: Vec<&str> = rest.split_whitespace().collect();
            match key {
                "coef" => coef.push(v[1..].iter().map(|x| x.parse::<f64>()).collect::<Result<Vec<_>, _>>().map_err(|_| bad(line))?),
                "blob" => {
                    if v.len() < 4 {
                        return Err(bad(line));
                    }
                    blobs.insert(v[0].to_string(), Blob { off: v[2].parse().map_err(|_| bad(line))?, len: v[3].parse().map_err(|_| bad(line))? });
                }
                "grid" => {
                    let n = |i: usize| v.get(i).and_then(|x| x.parse::<usize>().ok()).ok_or_else(|| bad(line));
                    grids.push(Grid { name: v[0].into(), h: n(1)?, w: n(2)?, lh: n(3)?, lw: n(4)?, l: n(5)?, stack: v.get(6).ok_or_else(|| bad(line))?.to_string() });
                }
                _ => {
                    kv.insert(key.to_string(), rest.to_string());
                }
            }
        }
        let num = |k: &str| kv.get(k).and_then(|v| v.trim().parse::<usize>().ok()).ok_or(format!("anisora manifest: missing {k}"));
        let floats = |k: &str| -> Result<Vec<f32>, String> {
            kv.get(k).ok_or(format!("anisora manifest: missing {k}"))?.split_whitespace().map(|x| x.parse::<f32>().map_err(|_| format!("anisora manifest: {k}"))).collect()
        };
        let keys = kv.get("key_frames").ok_or("anisora manifest: missing key_frames")?.split_whitespace().map(|x| x.parse::<usize>().map_err(|_| "key_frames".to_string())).collect::<Result<Vec<_>, _>>()?;
        let m = Man {
            root: root.to_path_buf(),
            frames: num("frames")?,
            lat_f: num("latent_frames")?,
            steps: num("steps")?,
            dim: num("dim")?,
            blocks: num("blocks")?,
            img_tokens: num("img_tokens")?,
            txt_tokens: num("txt_tokens")?,
            venc_caches: num("venc_caches")?,
            vdec_caches: num("vdec_caches")?,
            keys,
            coef,
            mean: floats("latents_mean")?,
            std: floats("latents_std")?,
            blobs,
            grids,
        };
        if m.coef.len() != m.steps + 1 || m.coef.iter().any(|r| r.len() != m.steps + 1) || m.mean.len() != 16 || m.std.len() != 16 {
            return Err("anisora manifest: bad coef / latents_mean / latents_std".into());
        }
        Ok(m)
    }

    fn blob(&self, name: &str) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        let b = self.blobs.get(name).ok_or(format!("anisora pack: no blob {name}"))?;
        let p = self.root.join("tables.bin");
        let mut f = std::fs::File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        f.seek(SeekFrom::Start(b.off)).map_err(|e| e.to_string())?;
        let mut v = vec![0u8; b.len];
        f.read_exact(&mut v).map_err(|e| format!("{}: {e}", p.display()))?;
        Ok(v)
    }

    fn u16s(&self, name: &str) -> Result<Vec<u16>, String> {
        Ok(self.blob(name)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
    }

    fn f32s(&self, name: &str) -> Result<Vec<f32>, String> {
        Ok(self.blob(name)?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }
}

const CKPT_MAGIC: &[u8; 8] = b"CCMAK001";
/// The run's dedicated VRAM peak (288x352, 4752 tokens: 11.00 GB measured) and the margin kept free
/// beside the other processes; the run needs peak + 2 x margin free (12.0 GB), on any card size.
const VRAM_PEAK_GB: f64 = 11.0;
const VRAM_MARGIN_GB: f64 = 0.5;
const VRAM_NEED_GB: f64 = VRAM_PEAK_GB + 2.0 * VRAM_MARGIN_GB;

/// The saved denoise state: (L, latent size, steps, seed) then x_T and the model outputs so far.
fn load_ckpt(p: &Path, l: usize, nlat: usize, steps: usize, seed: u64) -> Option<Vec<Vec<f32>>> {
    let b = std::fs::read(p).ok()?;
    let rest = b.strip_prefix(CKPT_MAGIC)?;
    let u = |i: usize| rest.get(i * 4..i * 4 + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let (cl, cn, cs, k) = (u(0)?, u(1)?, u(2)?, u(3)?);
    let cseed = u64::from_le_bytes(rest.get(16..24)?.try_into().ok()?);
    let body = rest.get(24..)?;
    if (cl, cn, cs, cseed) != (l, nlat, steps, seed) || k > steps || body.len() != (k + 1) * nlat * 4 {
        return None;
    }
    Some(body.chunks_exact(nlat * 4).map(|v| v.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()).collect())
}

fn save_ckpt(p: &Path, l: usize, nlat: usize, steps: usize, seed: u64, basis: &[Vec<f32>]) -> Result<(), String> {
    let mut b = CKPT_MAGIC.to_vec();
    for v in [l, nlat, steps, basis.len() - 1] {
        b.extend_from_slice(&(v as u32).to_le_bytes());
    }
    b.extend_from_slice(&seed.to_le_bytes());
    for v in basis {
        b.extend(v.iter().flat_map(|x| x.to_le_bytes()));
    }
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, &b).and_then(|_| std::fs::rename(&tmp, p)).map_err(|e| format!("{}: {e}", p.display()))
}

fn cnames(prefix: &str, n: usize) -> Vec<CString> {
    (0..n).map(|k| CString::new(format!("{prefix}{k}")).unwrap()).collect()
}

/// CLIP input: shortest side to 224 (bicubic), center crop 224, [0,1] CHW (the graph normalizes).
fn clip_pixels(img: &RgbImage) -> Vec<f32> {
    let (w, h) = (img.width() as f64, img.height() as f64);
    let s = 224.0 / w.min(h);
    let (nw, nh) = (((w * s).round() as u32).max(224), ((h * s).round() as u32).max(224));
    let r = imageops::resize(img, nw, nh, FilterType::CatmullRom);
    let (x0, y0) = ((nw - 224) / 2, (nh - 224) / 2);
    let mut out = vec![0f32; 3 * 224 * 224];
    for y in 0..224u32 {
        for x in 0..224u32 {
            let p = r.get_pixel(x0 + x, y0 + y);
            for c in 0..3 {
                out[(c * 224 + y as usize) * 224 + x as usize] = p[c] as f32 / 255.0;
            }
        }
    }
    out
}

/// One part of a batch: the draft GIF, its clean image, the output base and the checkpoint.
pub struct Job {
    pub gif: PathBuf,
    pub png: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub ckpt: Option<PathBuf>,
}

/// A part on its way through a batch (inputs, then latents) and its JSON record.
struct Part {
    i: usize,
    gi: usize,
    gif_s: f64,
    clip_src: RgbImage,
    vid: Vec<f32>,
    cond: Vec<f32>,
    ctx: Vec<u16>,
    fin: Vec<f32>,
    rec: Vec<(String, String)>,
    base: PathBuf,
    ckpt: Option<PathBuf>,
}

fn put(rec: &mut Vec<(String, String)>, k: &str, v: String) {
    rec.push((k.to_string(), v));
}

fn json_line(rec: &[(String, String)]) -> String {
    format!("{{{}}}", rec.iter().map(|(k, v)| format!("{}: {v}", json_str(k))).collect::<Vec<_>>().join(", "))
}

fn log_line(line: &str) {
    println!("{line}");
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("ai-loop-log.jsonl")) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// One part from the command line (the files, --out, --ckpt).
pub fn run(a: &Args) -> Result<(), String> {
    let is_gif = |p: &&PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
    let gif = a.files.iter().find(is_gif).ok_or("anisora: a draft GIF is required")?.clone();
    let png = a.files.iter().find(|p| !is_gif(p)).cloned();
    let mut res = Err("anisora: no result".to_string());
    run_batch(a, &[Job { gif, png, out: a.out.clone(), ckpt: a.ckpt.clone() }], &mut |_, r| res = r)?;
    res
}

/// A part's inputs, on the CPU: its grid, the draft clip, the CG and the condition video.
fn prep(a: &Args, m: &Man, i: usize, job: &Job) -> Result<Part, String> {
    let anim = gif::read(&std::fs::read(&job.gif).map_err(|e| format!("{}: {e}", job.gif.display()))?)?;
    let refimg = match &job.png {
        Some(p) => Some(image::open(p).map_err(|e| format!("{}: {e}", p.display()))?.to_rgb8()),
        None => None,
    };
    let aspect = match &refimg {
        Some(r) => r.width() as f64 / r.height() as f64,
        None => anim.width as f64 / anim.height as f64,
    };
    // face crops (--face) use the pack's own small square grid
    let gname = if a.face { "face" } else if aspect < 0.9 { "portrait" } else if aspect > 1.11 { "landscape" } else { "square" };
    let gi = m.grids.iter().position(|g| g.name == gname).ok_or(format!("anisora pack: no grid {gname}"))?;
    let g = &m.grids[gi];
    let (h, w) = (g.h, g.w);
    let nf = m.frames;
    let plane = h * w;
    let gif_s: f64 = anim.delays.iter().sum();
    let mut rec = Vec::new();
    put(&mut rec, "stage", json_str("ccm_ai_loop_anisora"));
    put(&mut rec, "part", i.to_string());
    put(&mut rec, "grid", json_str(gname));
    put(&mut rec, "seed", a.seed.to_string());

    println!("part {i}: draft clip ({w}x{h}, {nf} frames over the {gif_s:.2} s loop)");
    // frame N-1 lands on t = loop length = frame 0 again (the CG at both ends)
    let c = clip::make_clip(&anim, refimg.as_ref(), (w as u32, h as u32), nf, (nf - 1) as f64 / gif_s, a.whole)?;
    put(&mut rec, "gif_frames", c.gif_frames.to_string());
    put(&mut rec, "gif_s", format!("{gif_s:.2}"));
    let cg = match &refimg {
        Some(r) if !a.whole => {
            // the draft clip is the located box: the CG of the same box
            let b = c.boxed;
            let (rw, rh) = (r.width() as i64, r.height() as i64);
            if b[0] >= 0 && b[1] >= 0 && b[2] <= rw && b[3] <= rh && b[2] > b[0] && b[3] > b[1] && (rw, rh) == (anim.width as i64, anim.height as i64) {
                imageops::resize(&imageops::crop_imm(r, b[0] as u32, b[1] as u32, (b[2] - b[0]) as u32, (b[3] - b[1]) as u32).to_image(), w as u32, h as u32, FilterType::CatmullRom)
            } else {
                imageops::resize(r, w as u32, h as u32, FilterType::CatmullRom)
            }
        }
        Some(r) => imageops::resize(r, w as u32, h as u32, FilterType::CatmullRom),
        None => c.frames[0].clone(),
    };

    // condition video (1,3,N,H,W) in [-1,1]: zeros except the key frames
    let last = nf - 1;
    let mut vid = vec![0f32; 3 * nf * plane];
    for &k in &m.keys {
        let src = if k == 0 || k == last { &cg } else { &c.frames[k] };
        for (i, p) in src.pixels().enumerate() {
            for ch in 0..3 {
                vid[(ch * nf + k) * plane + i] = p[ch] as f32 / 127.5 - 1.0;
            }
        }
    }
    let base = job.out.clone().unwrap_or_else(|| {
        let stem = job.gif.file_stem().unwrap_or_default().to_string_lossy();
        job.gif.with_file_name(format!("{stem}-ai-loop"))
    });
    let clip_src = refimg.unwrap_or(cg);
    Ok(Part { i, gi, gif_s, clip_src, vid, cond: Vec::new(), ctx: Vec::new(), fin: Vec::new(), rec, base, ckpt: job.ckpt.clone() })
}

/// Several parts in phases, each model loaded once for all of them: CLIP, the VAE encoder
/// (per grid), the transformer stack (per stack graph) and the VAE decoder (per grid). Only one of them is on
/// the GPU at a time (as for one part), so the VRAM peak stays that of one part.
/// `done(i, result)` as each part is written, or fails on its own.
pub fn run_batch(a: &Args, jobs: &[Job], done: &mut dyn FnMut(usize, Result<(), String>)) -> Result<(), String> {
    let t_all = Instant::now();
    let pack_dir = a.pack.clone()
        .or_else(|| find_up("ComiColorMate-data/ai-pack-anisora"))
        .or_else(|| find_up("temp/wan22-dml/pack-anisora"))
        .ok_or("ai-pack-anisora not found (use --pack DIR)")?;
    let runtime = a.runtime.clone().or_else(|| find_up("ComiColorMate-data/runtime-0.1")).ok_or("ONNX Runtime directory not found (use --runtime DIR)")?;
    let m = Man::open(&pack_dir)?;

    // one GPU job at a time
    let lock_path = std::env::temp_dir().join("comicolormate-ai-loop.lock");
    let _lock = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).custom_flags(0x0400_0000)
            .open(&lock_path)
            .map_err(|_| "another AI loop is running".to_string())?
    };
    let free = crate::free_ram_gb();
    if free < 6.0 {
        eprintln!("SAFETY: free RAM {free:.1} GB < 6 GB");
        std::process::exit(90);
    }
    let api = crate::ort::Api::load(&runtime)?;
    let env = api.env()?;
    let cpu = api.cpu_memory()?;
    let mut gp = gpu::pick(a.adapter)?;
    let dml = api.dml_memory(gp.index)?;
    // AniSora is far heavier than the Kandinsky loop: never above 75 % GPU duty (a PC reset at ~90 %).
    let mut duty = Duty { util: a.util.min(0.75), vram_limit: crate::VRAM_LIMIT_GB, calls: Vec::new(), pause: 0.0 };
    // the app wants the GPU: stop before the next call (the checkpoint keeps the steps done)
    let stop = || -> Result<(), String> {
        if a.stop_file.as_ref().is_some_and(|p| p.exists()) { Err("stopped (GPU wanted)".into()) } else { Ok(()) }
    };
    let mut brec: Vec<(String, String)> = Vec::new();
    put(&mut brec, "stage", json_str("ccm_ai_loop_anisora_batch"));
    put(&mut brec, "parts", jobs.len().to_string());
    put(&mut brec, "gpu", json_str(&gp.name));
    put(&mut brec, "ort", json_str(&api.version));
    put(&mut brec, "util", format!("{:.2}", duty.util));
    if let Some((total, others)) = gp.vram() {
        // The guard follows the card: never past what the other processes leave (less a margin).
        duty.vram_limit = duty.vram_limit.min(total - others - VRAM_MARGIN_GB);
        println!("VRAM {total:.2} GB, used by other processes {others:.2} GB, limit {:.2} GB", duty.vram_limit);
        put(&mut brec, "vram_others_start_gb", format!("{others:.2}"));
        put(&mut brec, "vram_limit_gb", format!("{:.2}", duty.vram_limit));
    }

    let mut parts = Vec::new();
    for (i, job) in jobs.iter().enumerate() {
        match prep(a, &m, i, job) {
            Ok(p) => parts.push(p),
            Err(e) => done(i, Err(e)),
        }
    }
    let (it, tt, dim) = (m.img_tokens, m.txt_tokens, m.dim);
    let (nf, ff) = (m.frames, m.lat_f);
    // seconds spent creating the sessions: CLIP, VAE encoder, stack, VAE decoder
    let mut load = [0f64; 4];

    if !parts.is_empty() {
        println!("CLIP ({} parts)", parts.len());
        let tl = Instant::now();
        let s = api.session(&env, &pack_dir.join("clip.onnx"), Some(gp.index), true, 4)?;
        load[0] += tl.elapsed().as_secs_f64();
        let text = m.u16s("text_ctx")?;
        for p in &mut parts {
            let t0 = Instant::now();
            let mut ctx = vec![0u16; (it + tt) * dim];
            stop()?;
            let pix = clip_pixels(&p.clip_src);
            {
                let pt = api.tensor(&cpu, pix.as_ptr().cast(), pix.len() * 4, &[1, 3, 224, 224], F32)?;
                let ot = api.tensor(&cpu, ctx.as_mut_ptr().cast(), it * dim * 2, &[1, it as i64, dim as i64], F16)?;
                duty.call(&mut gp, || api.run(&s, &[(c"pix", &pt)], &[(c"ctx", &ot)]))?;
            }
            ctx[it * dim..].copy_from_slice(&text);
            dump_bytes(&a.dump, "ani_ctx_f16.bin", &ctx.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            p.ctx = ctx;
            put(&mut p.rec, "clip_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
        }
    }

    // grids in order of their first part
    let mut grids: Vec<usize> = Vec::new();
    for p in &parts {
        if !grids.contains(&p.gi) {
            grids.push(p.gi);
        }
    }
    let mut pre_post: Option<(Owned, Owned)> = None;
    for &gi in &grids {
        let g = &m.grids[gi];
        let gname = g.name.as_str();
        let (h, w, lh, lw) = (g.h, g.w, g.lh, g.lw);
        let (plane, lplane) = (h * w, lh * lw);
        let group: Vec<usize> = (0..parts.len()).filter(|&k| parts[k].gi == gi).collect();

        println!("VAE encode ({gname}, {} parts)", group.len());
        {
            let cin = cnames("c", m.venc_caches);
            let cout = cnames("o", m.venc_caches);
            let tl = Instant::now();
            let s0 = api.session(&env, &pack_dir.join("venc_e0a.onnx"), Some(gp.index), true, 4)?;
            let s2 = api.session(&env, &pack_dir.join("venc_e2.onnx"), Some(gp.index), true, 4)?;
            load[1] += tl.elapsed().as_secs_f64();
            for &k in &group {
                let p = &mut parts[k];
                let t0 = Instant::now();
                let vid = std::mem::take(&mut p.vid);
                let mut cond = vec![0f32; 16 * ff * lplane]; // (16, F, lh, lw) normalized latents
                {
                    let chunk = |f0: usize, n: usize| -> Vec<f32> {
                        let mut x = vec![0f32; 3 * n * plane];
                        for ch in 0..3 {
                            for j in 0..n {
                                x[(ch * n + j) * plane..(ch * n + j + 1) * plane].copy_from_slice(&vid[(ch * nf + f0 + j) * plane..(ch * nf + f0 + j + 1) * plane]);
                            }
                        }
                        x
                    };
                    let mut z = vec![0f32; 16 * lplane];
                    let mut put_z = |z: &[f32], fi: usize| {
                        for ch in 0..16 {
                            cond[(ch * ff + fi) * lplane..(ch * ff + fi + 1) * lplane].copy_from_slice(&z[ch * lplane..(ch + 1) * lplane]);
                        }
                    };
                    let mut bufs: [Vec<Owned>; 2] = [Vec::new(), Vec::new()];
                    {
                        let x = chunk(0, 1);
                        let xt = api.tensor(&cpu, x.as_ptr().cast(), x.len() * 4, &[1, 3, 1, h as i64, w as i64], F32)?;
                        let zt = api.tensor(&cpu, z.as_mut_ptr().cast(), z.len() * 4, &[1, 16, 1, lh as i64, lw as i64], F32)?;
                        stop()?;
                        let b = api.binding(&s0)?;
                        api.bind_input(&b, c"x", &xt)?;
                        api.bind_output(&b, c"z", &zt)?;
                        for n in &cout {
                            api.bind_output_device(&b, n, &dml)?;
                        }
                        duty.call(&mut gp, || api.run_binding(&s0, &b))?;
                        api.sync_outputs(&b)?;
                        bufs[0] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                    }
                    put_z(&z, 0);
                    for i in 1..ff {
                        let (src, dst) = if i % 2 == 1 { (0, 1) } else { (1, 0) };
                        stop()?;
                        let x = chunk(1 + 4 * (i - 1), 4);
                        let xt = api.tensor(&cpu, x.as_ptr().cast(), x.len() * 4, &[1, 3, 4, h as i64, w as i64], F32)?;
                        let zt = api.tensor(&cpu, z.as_mut_ptr().cast(), z.len() * 4, &[1, 16, 1, lh as i64, lw as i64], F32)?;
                        let b = api.binding(&s2)?;
                        api.bind_input(&b, c"x", &xt)?;
                        for (n, v) in cin.iter().zip(&bufs[src]) {
                            api.bind_input(&b, n, v)?;
                        }
                        api.bind_output(&b, c"z", &zt)?;
                        let fresh = bufs[dst].is_empty();
                        for (k, n) in cout.iter().enumerate() {
                            if fresh {
                                api.bind_output_device(&b, n, &dml)?;
                            } else {
                                api.bind_output(&b, n, &bufs[dst][k])?;
                            }
                        }
                        duty.call(&mut gp, || api.run_binding(&s2, &b))?;
                        api.sync_outputs(&b)?;
                        if fresh {
                            bufs[dst] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                        }
                        drop(b);
                        put_z(&z, i);
                    }
                }
                put(&mut p.rec, "encode_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
                dump_bytes(&a.dump, "ani_vid.bin", &f32_bytes(&vid));
                dump_bytes(&a.dump, "ani_cond.bin", &f32_bytes(&cond));
                p.cond = cond;
            }
        }
    }

    // Portrait and landscape share a stack graph (the same token count): it loads once for both.
    let mut stacks: Vec<&str> = Vec::new();
    for &gi in &grids {
        let s = m.grids[gi].stack.as_str();
        if !stacks.contains(&s) {
            stacks.push(s);
        }
    }
    for sname in stacks {
        // loaded for the first part with steps left, dropped before the next stack and the decoder
        let mut stack: Option<Owned> = None;
        for &gi in grids.iter().filter(|&&gi| m.grids[gi].stack == sname) {
            let g = &m.grids[gi];
            let gname = g.name.as_str();
            let (lh, lw, l) = (g.lh, g.lw, g.l);
            let lplane = lh * lw;
            let group: Vec<usize> = (0..parts.len()).filter(|&k| parts[k].gi == gi).collect();

            // frame mask (4, F, lh, lw): 1 on the key frames (first latent frame = pixel frame 0 four times)
            let mut msk_pix = vec![0f32; nf];
            for &k in &m.keys {
                msk_pix[k] = 1.0;
            }
            let mut mask = vec![0f32; 4 * ff * lplane];
            for c4 in 0..4 {
                for fi in 0..ff {
                    let v = if fi == 0 { msk_pix[0] } else { msk_pix[1 + 4 * (fi - 1) + c4] };
                    mask[(c4 * ff + fi) * lplane..(c4 * ff + fi + 1) * lplane].fill(v);
                }
            }
            let nlat = 16 * ff * lplane;
            let cos = m.f32s(&format!("rope_cos_{gname}"))?;
            let sin = m.f32s(&format!("rope_sin_{gname}"))?;
            if cos.len() != l * 128 {
                return Err("anisora pack: rope size mismatch".into());
            }
            let (th, tw) = (lh / 2, lw / 2);
            for &k in &group {
                let p = &mut parts[k];
                println!("part {}: AI animation ({} steps x {} blocks)", p.i, m.steps, m.blocks);
                let t0 = Instant::now();
                // CCM_ANI_NOISE: raw f32 initial noise (to compare with the Python reference); else the seeded gauss
                let noise = match std::env::var_os("CCM_ANI_NOISE") {
                    Some(np) => {
                        let b = std::fs::read(&np).map_err(|e| format!("CCM_ANI_NOISE: {e}"))?;
                        if b.len() != nlat * 4 {
                            return Err("CCM_ANI_NOISE: size mismatch".into());
                        }
                        b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
                    }
                    None => gauss(a.seed, nlat),
                };
                let mut basis: Vec<Vec<f32>> = vec![noise];
                if let Some(saved) = p.ckpt.as_deref().and_then(|c| load_ckpt(c, l, nlat, m.steps, a.seed)) {
                    basis = saved;
                    println!("   resumed after step {}", basis.len() - 1);
                }
                let k0 = basis.len() - 1;
                put(&mut p.rec, "resumed_steps", k0.to_string());
                let mut block_calls = Vec::new();
                let mut bad = None;
                if k0 < m.steps {
                    if pre_post.is_none() {
                        pre_post = Some((api.session(&env, &pack_dir.join("pre.onnx"), None, true, 6)?, api.session(&env, &pack_dir.join("post.onnx"), None, true, 6)?));
                    }
                    let (pre, post) = pre_post.as_ref().unwrap();
                    if stack.is_none() {
                        // The stack needs about 10.3 GB more: never into a GPU that is already full
                        // (with the app's models resident the driver reset, NOTES 2026-12-18 15:23).
                        let (total, others) = gp.vram().ok_or("VRAM不足を確かめられません（GPUのパフォーマンスカウンタが読めない）")?;
                        put(&mut p.rec, "vram_others_before_stack_gb", format!("{others:.2}"));
                        if total - others < VRAM_NEED_GB {
                            return Err(format!("VRAM不足: 他のプロセスが {others:.1} GB 使用中、空き {:.1} GB（AniSoraは{VRAM_NEED_GB} GB必要）", total - others));
                        }
                        let tl = Instant::now();
                        stack = Some(api.session(&env, &pack_dir.join(&g.stack), Some(gp.index), false, 4)?);
                        let s = tl.elapsed().as_secs_f64();
                        load[2] += s;
                        put(&mut p.rec, "stack_load_s", format!("{s:.1}"));
                        gp.usage();
                    }
                    let stack = stack.as_ref().unwrap();
                    let ctx_t = api.tensor(&cpu, p.ctx.as_ptr().cast(), p.ctx.len() * 2, &[1, (it + tt) as i64, dim as i64], F16)?;
                    let cos_t = api.tensor(&cpu, cos.as_ptr().cast(), cos.len() * 4, &[1, l as i64, 1, 128], F32)?;
                    let sin_t = api.tensor(&cpu, sin.as_ptr().cast(), sin.len() * 4, &[1, l as i64, 1, 128], F32)?;
                    let mut xa = vec![0u16; l * dim];
                    let mut xb = vec![0u16; l * dim];
                    let mut lat_in = vec![0f32; 36 * ff * lplane];
                    let mut y = vec![0f32; l * 64];
                    for k in k0..m.steps {
                        // the sample the model sees at step k = C[k] . (x_T, v_0 .. v_{k-1})
                        let mut sample = vec![0f32; nlat];
                        for (j, bv) in basis.iter().enumerate() {
                            let cf = m.coef[k][j] as f32;
                            if cf != 0.0 {
                                sample.iter_mut().zip(bv).for_each(|(s, v)| *s += cf * v);
                            }
                        }
                        lat_in[..nlat].copy_from_slice(&sample);
                        lat_in[nlat..nlat + 4 * ff * lplane].copy_from_slice(&mask);
                        lat_in[nlat + 4 * ff * lplane..].copy_from_slice(&p.cond);
                        {
                            let li = api.tensor(&cpu, lat_in.as_ptr().cast(), lat_in.len() * 4, &[1, 36, ff as i64, lh as i64, lw as i64], F32)?;
                            let xo = api.tensor(&cpu, xa.as_mut_ptr().cast(), xa.len() * 2, &[1, l as i64, dim as i64], F16)?;
                            api.run(pre, &[(c"lat", &li)], &[(c"x", &xo)])?;
                        }
                        let e0 = m.u16s(&format!("e0_{k}"))?;
                        let e = m.f32s(&format!("e_{k}"))?;
                        let tp = api.tensor(&cpu, e0.as_ptr().cast(), e0.len() * 2, &[1, 6, dim as i64], F16)?;
                        for bi in 0..m.blocks {
                            let biv = [bi as i64];
                            let bt = api.tensor(&cpu, biv.as_ptr().cast(), 8, &[], I64)?;
                            let (src, dst) = if bi % 2 == 0 { (&xa, &mut xb) } else { (&xb, &mut xa) };
                            let xi = api.tensor(&cpu, src.as_ptr().cast(), src.len() * 2, &[1, l as i64, dim as i64], F16)?;
                            let xo = api.tensor(&cpu, dst.as_mut_ptr().cast(), dst.len() * 2, &[1, l as i64, dim as i64], F16)?;
                            stop()?;
                            let tc = Instant::now();
                            duty.call(&mut gp, || api.run(stack, &[(c"x", &xi), (c"ctx", &ctx_t), (c"tproj", &tp), (c"cos", &cos_t), (c"sin", &sin_t), (c"bi", &bt)], &[(c"out", &xo)]))?;
                            block_calls.push(tc.elapsed().as_secs_f64());
                        }
                        let xf = if m.blocks % 2 == 0 { &xa } else { &xb };
                        if xf.iter().any(|&v| (v & 0x7c00) == 0x7c00) {
                            bad = Some(format!("anisora: non-finite values at step {k}"));
                            break;
                        }
                        {
                            let xi = api.tensor(&cpu, xf.as_ptr().cast(), xf.len() * 2, &[1, l as i64, dim as i64], F16)?;
                            let et = api.tensor(&cpu, e.as_ptr().cast(), e.len() * 4, &[1, dim as i64], F32)?;
                            let yo = api.tensor(&cpu, y.as_mut_ptr().cast(), y.len() * 4, &[1, l as i64, 64], F32)?;
                            api.run(post, &[(c"x", &xi), (c"e", &et)], &[(c"y", &yo)])?;
                        }
                        // unpatchify (1, L, 64) -> (16, F, lh, lw); 64 = (ph, pw, c)
                        let mut v = vec![0f32; nlat];
                        for f in 0..ff {
                            for i in 0..th {
                                for j in 0..tw {
                                    let q = (f * th + i) * tw + j;
                                    for ph in 0..2 {
                                        for pw in 0..2 {
                                            for ch in 0..16 {
                                                v[((ch * ff + f) * lh + 2 * i + ph) * lw + 2 * j + pw] = y[q * 64 + (ph * 2 + pw) * 16 + ch];
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        basis.push(v);
                        if let Some(c) = &p.ckpt {
                            save_ckpt(c, l, nlat, m.steps, a.seed, &basis)?;
                        }
                        println!("   step {}/{} ({:.1} s)", k + 1, m.steps, t0.elapsed().as_secs_f64());
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                }
                if let Some(e) = bad {
                    done(p.i, Err(e));
                    continue;
                }
                put(&mut p.rec, "denoise_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
                let bc = &block_calls;
                put(&mut p.rec, "block_call_s", format!("[{:.3}, {:.3}]", bc.iter().sum::<f64>() / bc.len().max(1) as f64, bc.iter().cloned().fold(0.0, f64::max)));
                let mut fin = vec![0f32; nlat];
                for (j, bv) in basis.iter().enumerate() {
                    let cf = m.coef[m.steps][j] as f32;
                    fin.iter_mut().zip(bv).for_each(|(s, v)| *s += cf * v);
                }
                dump_bytes(&a.dump, "ani_fin_norm.bin", &f32_bytes(&fin));
                for ch in 0..16 {
                    for v in &mut fin[ch * ff * lplane..(ch + 1) * ff * lplane] {
                        *v = *v * m.std[ch] + m.mean[ch];
                    }
                }
                p.fin = fin;
            }
        }
        drop(stack);
    }

    for &gi in &grids {
        let g = &m.grids[gi];
        let gname = g.name.as_str();
        let (h, w, lh, lw) = (g.h, g.w, g.lh, g.lw);
        let (plane, lplane) = (h * w, lh * lw);
        let group: Vec<usize> = (0..parts.len()).filter(|&k| parts[k].gi == gi).collect();
        let todo: Vec<usize> = group.iter().copied().filter(|&k| !parts[k].fin.is_empty()).collect();
        if todo.is_empty() {
            continue;
        }
        println!("VAE decode ({gname}, {} parts)", todo.len());
        let cin = cnames("c", m.vdec_caches);
        let cout = cnames("o", m.vdec_caches);
        let tl = Instant::now();
        let s0 = api.session(&env, &pack_dir.join("vdec_g0a.onnx"), Some(gp.index), true, 4)?;
        let s2 = api.session(&env, &pack_dir.join("vdec_g2.onnx"), Some(gp.index), true, 4)?;
        load[3] += tl.elapsed().as_secs_f64();
        for &k in &todo {
            let p = &mut parts[k];
            let t0 = Instant::now();
            let fin = std::mem::take(&mut p.fin);
            let mut video = vec![0f32; 3 * nf * plane]; // (3, N, H, W) in [-1,1]
            {
                let zf = |fi: usize| -> Vec<f32> {
                    (0..16).flat_map(|ch| fin[(ch * ff + fi) * lplane..(ch * ff + fi + 1) * lplane].iter().copied()).collect()
                };
                let mut put_v = |v: &[f32], f0: usize, n: usize| {
                    for ch in 0..3 {
                        for j in 0..n {
                            video[(ch * nf + f0 + j) * plane..(ch * nf + f0 + j + 1) * plane].copy_from_slice(&v[(ch * n + j) * plane..(ch * n + j + 1) * plane]);
                        }
                    }
                };
                let mut bufs: [Vec<Owned>; 2] = [Vec::new(), Vec::new()];
                {
                    stop()?;
                    let z = zf(0);
                    let mut v = vec![0f32; 3 * plane];
                    let zt = api.tensor(&cpu, z.as_ptr().cast(), z.len() * 4, &[1, 16, 1, lh as i64, lw as i64], F32)?;
                    let vt = api.tensor(&cpu, v.as_mut_ptr().cast(), v.len() * 4, &[1, 3, 1, h as i64, w as i64], F32)?;
                    let b = api.binding(&s0)?;
                    api.bind_input(&b, c"z", &zt)?;
                    api.bind_output(&b, c"video", &vt)?;
                    for n in &cout {
                        api.bind_output_device(&b, n, &dml)?;
                    }
                    duty.call(&mut gp, || api.run_binding(&s0, &b))?;
                    api.sync_outputs(&b)?;
                    bufs[0] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                    drop(b);
                    put_v(&v, 0, 1);
                }
                let mut v = vec![0f32; 3 * 4 * plane];
                for i in 1..ff {
                    stop()?;
                    let (src, dst) = if i % 2 == 1 { (0, 1) } else { (1, 0) };
                    let z = zf(i);
                    let zt = api.tensor(&cpu, z.as_ptr().cast(), z.len() * 4, &[1, 16, 1, lh as i64, lw as i64], F32)?;
                    let vt = api.tensor(&cpu, v.as_mut_ptr().cast(), v.len() * 4, &[1, 3, 4, h as i64, w as i64], F32)?;
                    let b = api.binding(&s2)?;
                    api.bind_input(&b, c"z", &zt)?;
                    for (n, val) in cin.iter().zip(&bufs[src]) {
                        api.bind_input(&b, n, val)?;
                    }
                    api.bind_output(&b, c"video", &vt)?;
                    let fresh = bufs[dst].is_empty();
                    for (k, n) in cout.iter().enumerate() {
                        if fresh {
                            api.bind_output_device(&b, n, &dml)?;
                        } else {
                            api.bind_output(&b, n, &bufs[dst][k])?;
                        }
                    }
                    duty.call(&mut gp, || api.run_binding(&s2, &b))?;
                    api.sync_outputs(&b)?;
                    if fresh {
                        bufs[dst] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                    }
                    drop(b);
                    put_v(&v, 1 + 4 * (i - 1), 4);
                }
            }
            put(&mut p.rec, "decode_s", format!("{:.1}", t0.elapsed().as_secs_f64()));

            // frames 0 .. N-2: the last frame is the CG again (= frame 0), so the loop wraps there
            let out_n = nf - 1;
            let out_frames: Vec<Vec<u8>> = (0..out_n)
                .map(|f| {
                    let mut fr = vec![0u8; plane * 3];
                    for i in 0..plane {
                        for ch in 0..3 {
                            fr[i * 3 + ch] = ((video[(ch * nf + f) * plane + i].clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8;
                        }
                    }
                    fr
                })
                .collect();
            let frame_ms = (p.gif_s * 1000.0 / (nf - 1) as f64).round().max(10.0) as u32;
            let out = if a.raw {
                let raw_out = p.base.with_extension("rgb");
                let mut bytes = b"CCMAL001".to_vec();
                for v in [w as u32, h as u32, out_frames.len() as u32, frame_ms] {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
                for f in &out_frames {
                    bytes.extend_from_slice(f);
                }
                std::fs::write(&raw_out, bytes).map_err(|e| format!("{}: {e}", raw_out.display()))?;
                raw_out
            } else {
                let gif_out = p.base.with_extension("gif");
                gif::write(&gif_out, w, h, &out_frames, (frame_ms as f64 / 10.0).round() as u16)?;
                gif_out
            };
            if let Some(c) = &p.ckpt {
                let _ = std::fs::remove_file(c);
            }
            let loop_s = out_frames.len() as f64 * frame_ms as f64 / 1000.0;
            put(&mut p.rec, "loop_frames", out_frames.len().to_string());
            put(&mut p.rec, "loop_s", format!("{loop_s:.2}"));
            put(&mut p.rec, "ready_s", format!("{:.1}", t_all.elapsed().as_secs_f64()));
            put(&mut p.rec, "out", json_str(&out.to_string_lossy()));
            log_line(&json_line(&p.rec));
            println!("done: part {}: {} ({loop_s:.2} s loop) at {:.1} s", p.i, out.display(), t_all.elapsed().as_secs_f64());
            done(p.i, Ok(()));
        }
    }
    put(&mut brec, "clip_load_s", format!("{:.1}", load[0]));
    put(&mut brec, "enc_load_s", format!("{:.1}", load[1]));
    put(&mut brec, "stack_load_s", format!("{:.1}", load[2]));
    put(&mut brec, "dec_load_s", format!("{:.1}", load[3]));
    put(&mut brec, "total_s", format!("{:.1}", t_all.elapsed().as_secs_f64()));
    put(&mut brec, "pause_total_s", format!("{:.1}", duty.pause));
    put(&mut brec, "calls", duty.calls.len().to_string());
    put(&mut brec, "call_max_s", format!("{:.2}", duty.calls.iter().cloned().fold(0.0, f64::max)));
    put(&mut brec, "vram_gb", format!("{:.3}", gp.peak_local));
    put(&mut brec, "shared_gb", format!("{:.3}", gp.peak_shared));
    log_line(&json_line(&brec));
    Ok(())
}