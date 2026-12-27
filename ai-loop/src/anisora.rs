//! Wan2.1-Fun 1.3B and AniSora V3.1 on DirectML. Both packs describe the key frames,
//! schedule, embedding tables and grids in manifest.txt. The VAE graphs own their
//! cache types (FP16 for Wan 1.3B), with FP32 pixels and latents at the CPU boundary.
use std::collections::HashMap;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::Instant;

use image::imageops::{self, FilterType};
use image::RgbImage;

use crate::ort::{Owned, F16, F32, I64};
use crate::model::Model;
use crate::pack::gauss;
use crate::vae::{self, Host, Pair};
use crate::{clip, dump_bytes, f32_bytes, find_up, gif, gpu, json_str, Args, Duty};

#[derive(Clone)]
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
    model: Model,
    tables: PathBuf,
    frames: usize,
    lat_f: usize,
    steps: usize,
    dim: usize,
    calls_per_step: usize,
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
    fn open(data: &Path, model: Model) -> Result<Self, String> {
        let p = data.join("manifest.txt");
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let mut kv: HashMap<String, String> = HashMap::new();
        let mut coef = Vec::new();
        let mut blobs = HashMap::new();
        let mut grids = Vec::new();
        let bad = |l: &str| format!("{} manifest: bad line '{l}'", model.name());
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let v: Vec<&str> = rest.split_whitespace().collect();
            match key {
                "coef" => coef.push(v.get(1..).ok_or_else(|| bad(line))?.iter().map(|x| x.parse::<f64>()).collect::<Result<Vec<_>, _>>().map_err(|_| bad(line))?),
                "blob" => {
                    if v.len() < 4 {
                        return Err(bad(line));
                    }
                    blobs.insert(v[0].to_string(), Blob { off: v[2].parse().map_err(|_| bad(line))?, len: v[3].parse().map_err(|_| bad(line))? });
                }
                "grid" => {
                    if v.len() < 7 {
                        return Err(bad(line));
                    }
                    let n = |i: usize| v.get(i).and_then(|x| x.parse::<usize>().ok()).ok_or_else(|| bad(line));
                    grids.push(Grid { name: v[0].into(), h: n(1)?, w: n(2)?, lh: n(3)?, lw: n(4)?, l: n(5)?, stack: v.get(6).ok_or_else(|| bad(line))?.to_string() });
                }
                _ => {
                    kv.insert(key.to_string(), rest.to_string());
                }
            }
        }
        let num = |k: &str| kv.get(k).and_then(|v| v.trim().parse::<usize>().ok()).ok_or(format!("{} manifest: missing {k}", model.name()));
        let blocks = num("blocks")?;
        // The original AniSora graphs evaluate one block for each index.
        let calls_per_step = if kv.contains_key("calls_per_step") { num("calls_per_step")? } else { blocks };
        if num(model.id())? != 1 || calls_per_step == 0 || blocks == 0 || blocks % calls_per_step != 0 {
            return Err(format!("{}: incompatible pack or block layout", model.name()));
        }
        if model == Model::Wan13B && (blocks, calls_per_step, num("dim")?, num("frames")?, num("steps")?) != (30, 5, 1536, 29, 3) {
            return Err("Wan 1.3B: expected 30 blocks in five calls, 29 frames and three steps".into());
        }
        let floats = |k: &str| -> Result<Vec<f32>, String> {
            kv.get(k).ok_or(format!("manifest: missing {k}"))?.split_whitespace().map(|x| x.parse::<f32>().map_err(|_| format!("manifest: {k}"))).collect()
        };
        let keys = kv.get("key_frames").ok_or("manifest: missing key_frames")?.split_whitespace().map(|x| x.parse::<usize>().map_err(|_| "key_frames".to_string())).collect::<Result<Vec<_>, _>>()?;
        let m = Man {
            model,
            tables: data.join("tables.bin"),
            frames: num("frames")?,
            lat_f: num("latent_frames")?,
            steps: num("steps")?,
            dim: num("dim")?,
            calls_per_step,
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
            return Err("manifest: bad coef / latents_mean / latents_std".into());
        }
        if m.frames < 5 || (m.frames - 1) % 4 != 0 || m.lat_f != (m.frames - 1) / 4 + 1 || m.keys.iter().any(|&k| k >= m.frames)
            || m.grids.iter().any(|g| g.h % 16 != 0 || g.w % 16 != 0 || g.h / 8 != g.lh || g.w / 8 != g.lw
                || g.l == 0 || g.l != m.lat_f * (g.lh / 2) * (g.lw / 2))
        {
            return Err("manifest: invalid frame or grid dimensions".into());
        }
        if m.blobs.get("text_ctx").map(|b| b.len) != Some(m.txt_tokens * m.dim * 2) {
            return Err("manifest: incorrect text context length".into());
        }
        Ok(m)
    }

    fn blob(&self, name: &str) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        let b = self.blobs.get(name).ok_or(format!("{} pack: no blob {name}", self.model.name()))?;
        let p = &self.tables;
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

impl Model {
    // The latent sizes and schedules coincide, but the two models' predictions do not.
    fn checkpoint_magic(self) -> &'static [u8; 8] {
        match self {
            Self::AniSora => b"CCMAK001",
            Self::Wan13B => b"CCMWK001",
        }
    }
}

const VRAM_MARGIN_GB: f64 = 0.5;

/// The saved denoise state: (L, latent size, steps, seed) then x_T and the model outputs so far.
fn load_ckpt(model: Model, p: &Path, l: usize, nlat: usize, steps: usize, seed: u64) -> Option<Vec<Vec<f32>>> {
    let b = std::fs::read(p).ok()?;
    let rest = b.strip_prefix(model.checkpoint_magic())?;
    let u = |i: usize| rest.get(i * 4..i * 4 + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let (cl, cn, cs, k) = (u(0)?, u(1)?, u(2)?, u(3)?);
    let cseed = u64::from_le_bytes(rest.get(16..24)?.try_into().ok()?);
    let body = rest.get(24..)?;
    if (cl, cn, cs, cseed) != (l, nlat, steps, seed) || k > steps || body.len() != (k + 1) * nlat * 4 {
        return None;
    }
    Some(body.chunks_exact(nlat * 4).map(|v| v.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()).collect())
}

fn save_ckpt(model: Model, p: &Path, l: usize, nlat: usize, steps: usize, seed: u64, basis: &[Vec<f32>]) -> Result<(), String> {
    let mut b = model.checkpoint_magic().to_vec();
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

fn reader_device_acts(gpu: &str, duty: f64, limit_gb: f64) -> bool {
    gpu.eq_ignore_ascii_case("AMD Radeon RX 6950 XT") && duty <= 0.75 && limit_gb >= 11.5
}

#[test]
fn resident_device_acts_only_use_the_measured_card_pace_and_headroom() {
    assert!(reader_device_acts("AMD Radeon RX 6950 XT", 0.5, 12.5));
    assert!(reader_device_acts("AMD Radeon RX 6950 XT", 0.75, 12.5));
    assert!(!reader_device_acts("AMD Radeon RX 6950 XT", 0.76, 12.5));
    assert!(!reader_device_acts("AMD Radeon RX 6950 XT", 0.5, 11.49));
    assert!(!reader_device_acts("AMD Radeon RX 7900 XTX", 0.5, 12.5));
}

fn step_rest(cpu_elapsed: std::time::Duration) -> std::time::Duration {
    std::time::Duration::from_secs(1).saturating_sub(cpu_elapsed)
}

#[test]
fn step_rest_preserves_a_full_second_before_resuming_gpu_work() {
    use std::time::Duration;
    for cpu_ms in [0, 1, 80, 400, 999, 1000, 1500] {
        let cpu = Duration::from_millis(cpu_ms);
        let sleep = step_rest(cpu);
        assert_eq!(cpu + sleep, cpu.max(Duration::from_secs(1)));
    }
}

fn reuse_window(range: Option<(usize, usize)>, calls: usize, steps: usize) -> Result<Option<(usize, usize)>, String> {
    if let Some((start, end)) = range {
        // An even span leaves ping-pong parity unchanged. Keep the first/last
        // graph calls and cap skipped calls for this quality experiment.
        if start == 0 || end < start || end >= calls.saturating_sub(1) || steps < 2
            || (end - start + 1) % 2 != 0 || end - start + 1 > 16 {
            return Err("AniSora reuse requires an even interior span of at most 16 calls".into());
        }
    }
    Ok(range)
}

#[test]
fn anisora_reuse_window_is_bounded_and_preserves_buffer_parity() {
    assert_eq!(reuse_window(None, 40, 3).unwrap(), None);
    assert_eq!(reuse_window(Some((12, 27)), 40, 3).unwrap(), Some((12, 27)));
    for range in [(0, 15), (12, 26), (12, 29), (24, 39), (30, 12)] {
        assert!(reuse_window(Some(range), 40, 3).is_err());
    }
    assert!(reuse_window(Some((12, 27)), 40, 1).is_err());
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
    face_guide: Vec<RgbImage>,
    liquid_receiver: Option<crate::liquid_receiver::Receiver>,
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
    let gif = a.files.iter().find(is_gif).ok_or("a draft GIF is required")?.clone();
    let png = a.files.iter().find(|p| !is_gif(p)).cloned();
    let mut res = Err("AI loop: no result".to_string());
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
    let gi = m.grids.iter().position(|g| g.name == gname).ok_or(format!("{} pack: no grid {gname}", m.model.name()))?;
    let g = &m.grids[gi];
    let (h, w) = (g.h, g.w);
    let nf = m.frames;
    let plane = h * w;
    let gif_s: f64 = anim.delays.iter().sum();
    let mut rec = Vec::new();
    put(&mut rec, "stage", json_str(&format!("ccm_ai_loop_{}", m.model.id())));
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
    let face_guide = if a.face && m.blobs.contains_key("face_e_1") { c.frames } else { Vec::new() };
    Ok(Part { i, gi, gif_s, clip_src, face_guide, liquid_receiver: None, vid, cond: Vec::new(), ctx: Vec::new(), fin: Vec::new(), rec, base, ckpt: job.ckpt.clone() })
}

/// The fast stack can take its attention keys ready made: 1.7 GB less to load (native/ffn/README.md).
fn ready_keys(hybrid: &Path, l: usize) -> bool {
    std::env::var_os("CCM_FFN_CTX").is_none()
        && ["keys_text.onnx", "keys_image.onnx", &format!("stack_{l}_prefix-kv.onnx")].iter().all(|f| hybrid.join(f).is_file())
}

/// Ends a stack still being opened on another thread when the run is left early.
struct CancelOpen;
impl Drop for CancelOpen {
    fn drop(&mut self) {
        crate::ort::cancel_open(true);
    }
}

/// Clears the flag however the loader thread ends.
struct NotBusy(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl Drop for NotBusy {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// (The card's dedicated VRAM, what the other processes use), when enough is free.
fn vram_budget(gp: &gpu::Gpu, model: Model) -> Result<(f64, f64), String> {
    let (total, others) = gp.vram().ok_or("VRAM不足を確かめられません（GPUのパフォーマンスカウンタが読めない）")?;
    let (free, need) = (total - others, needed_gb(model, total));
    if free < need {
        return Err(format!("VRAM不足: 他のプロセスが {others:.1} GB 使用中、空き {free:.1} GB（{}は{need} GB必要）", model.name()));
    }
    Ok((total, others))
}

// A 12 GB card (Model::small_card) runs the fast path only, with whole blocks in ggml, a smaller
// work buffer and the decoder after the stack: 9.16 GB for a body and 9.12 for a face, measured on
// an RX 6950 XT with 4.3 GB held by another process. With the larger card's 9.66 the weights did not
// all stay in VRAM there. (A face loads ahead from PRELOAD_FACE_GB on, and took 10.3.)
const SMALL_FREE_GB: f64 = 9.4;
const SMALL_LIMIT_GB: f64 = 9.8;

fn needed_gb(model: Model, total: f64) -> f64 {
    if model.small_card(total) { SMALL_FREE_GB } else { model.free_gb() }
}

/// The guard's limit on this card: never past what the other processes leave (less a margin).
fn card_limit(model: Model, total: f64, others: f64) -> f64 {
    if model.small_card(total) { (total - others).max(SMALL_LIMIT_GB) } else { total - others - VRAM_MARGIN_GB }
}

/// Without the fast path a 12 GB card has no room: the DirectML stack takes 10.7 GB.
fn no_room_for_directml(why: &str) -> String {
    format!("VRAM不足: 12GBのGPUでは高速版が必要ですが、使えません（{why}）")
}

#[test]
fn a_12_gb_card_gets_the_fast_paths_room_and_larger_ones_keep_theirs() {
    let ani = Model::AniSora;
    // An RTX 4070 and an RX 6700 XT; then 11 GB, 16 GB, and the other model.
    for total in [12.58, 12.87] {
        assert_eq!(needed_gb(ani, total), SMALL_FREE_GB);
        assert_eq!(card_limit(ani, total, total - SMALL_FREE_GB), SMALL_LIMIT_GB);
        assert!((card_limit(ani, total, 2.0) - (total - 2.0)).abs() < 1e-9);
        // A body's stack never loads beside its encoder there.
        assert!(card_limit(ani, total, 0.0) < PRELOAD_GB);
    }
    for total in [11.81, 13.0, 15.5, 17.16] {
        assert_eq!(needed_gb(ani, total), 12.0);
        assert!((card_limit(ani, total, 2.85) - (total - 2.85 - 0.5)).abs() < 1e-9);
    }
    assert_eq!(needed_gb(Model::Wan13B, 12.87), 7.0);
}

/// App instances also take tool.lock, but a standalone job only takes this
/// worker lock. Wait for it in server mode and honor a page turn while waiting.
fn acquire_worker_lock(path: &Path, wait: bool, stop: Option<&Path>) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;
    let start = Instant::now();
    loop {
        if stop.is_some_and(Path::exists) {
            return Err("stopped (GPU wanted)".into());
        }
        match std::fs::OpenOptions::new().write(true).create(true).truncate(true)
            .share_mode(0).custom_flags(0x0400_0000).open(path)
        {
            Ok(file) => return Ok(file),
            Err(e) if e.raw_os_error() == Some(32) => {
                if !wait || start.elapsed() >= Duration::from_secs(120) {
                    return Err("another AI loop is running".into());
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return Err(format!("AI loop lock: {e}")),
        }
    }
}

// Only an explicit --util 1 on Wan opts out of pacing. Keep the CLI
// default and the larger AniSora model capped even if a higher duty is requested.
fn gpu_policy(model: Model, requested: f64) -> (f64, bool) {
    if model == Model::Wan13B && requested == 1.0 {
        (1., true)
    } else {
        (requested.min(0.75), false)
    }
}

/// Full pace (no rest after each GPU call): the quick path with its Vulkan FFN, on a card that
/// never failed at it. The gentle setting (a duty under 0.75) always rests.
fn full_pace(quick: bool, util: f64, limit_gb: f64, must_rest: bool) -> bool {
    quick && util >= 0.75 && limit_gb >= 11.5 && !must_rest
}

/// The Vulkan FFN could not be used in this process: not tried again (each try costs seconds).
static NO_VULKAN_FFN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Draft frames given by hand (--ani-key-list): rising, the first and the last frame among them.
fn key_list_ok(keys: &[usize], frames: usize) -> bool {
    keys.len() >= 3 && keys.first() == Some(&0) && keys.last() == Some(&(frames - 1))
        && keys.windows(2).all(|w| w[0] < w[1])
}

/// `n` frames spread evenly over the loop, the first and the last among them.
fn key_frames(n: usize, frames: usize) -> Vec<usize> {
    (0..n).map(|i| (i * (frames - 1) + (n - 1) / 2) / (n - 1)).collect()
}

fn can_overlap(model: Model, fast17: bool, limit: f64, ram: f64, uniform_fresh_batch: bool) -> bool {
    model == Model::Wan13B && fast17 && limit >= 12. && ram >= 14. && uniform_fresh_batch
}

/// The portable update keeps the installed anisora-pack-1 intact. Its new
/// face graph resolves ONNX external tensors relative to the graph, so
/// publish only that new, uniquely named file beside the existing weights.
fn assets_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("tools").join("anisora-v051"))
}

fn packaged_overlay(pack: &Path, faces: bool) -> Result<Option<PathBuf>, String> {
    let Some(overlay) = assets_dir() else { return Ok(None) };
    let Ok(base_manifest) = std::fs::read(overlay.join("stock-manifest.txt")) else {
        return Ok(None);
    };
    let input = std::fs::read(pack.join("manifest.txt")).map_err(|e| e.to_string())?;
    if base_manifest != input {
        return Ok(None);
    }
    let checked_len = |path: &Path, size| path.metadata().is_ok_and(|m| m.is_file() && m.len() == size);
    if !checked_len(&pack.join("stack_w_bs32_lx.bin"), 9_095_102_464)
        || !checked_len(&overlay.join("tables.bin"), 17_604_608)
    {
        return Err("AniSora v0.5.1: update assets or original model pack are incomplete".into());
    }
    if faces {
        let file = "stack_960_v051.onnx";
        let src = std::fs::read(overlay.join("stack_960.onnx")).map_err(|e| format!("AniSora v0.5.1 face graph: {e}"))?;
        if src.len() != 47_446 {
            return Err("AniSora v0.5.1: invalid face graph".into());
        }
        let dst = pack.join(file);
        if !dst.exists() {
            let tmp = pack.join(format!("{file}.{}.tmp", std::process::id()));
            std::fs::write(&tmp, &src).map_err(|e| format!("AniSora v0.5.1: cannot stage face graph: {e}"))?;
            if let Err(e) = std::fs::rename(&tmp, &dst) {
                let _ = std::fs::remove_file(&tmp);
                if !dst.exists() { return Err(format!("AniSora v0.5.1: cannot install face graph: {e}")); }
            }
        }
        if std::fs::read(&dst).ok().as_deref() != Some(src.as_slice()) {
            return Err("AniSora v0.5.1: conflicting face graph in the model directory".into());
        }
    }
    Ok(Some(overlay))
}

fn mix_expression(base: &mut [u16], cue: &[u16], strength: u8) {
    if strength == 0 { return; }
    let amount = f32::from(strength.min(100)) / 100.;
    if strength >= 100 { base.copy_from_slice(cue); return; }
    for (b, e) in base.iter_mut().zip(cue) {
        let b0 = crate::pack::f16_to_f32(*b);
        let e0 = crate::pack::f16_to_f32(*e);
        *b = crate::pack::f32_to_f16(b0 + (e0 - b0) * amount);
    }
}

#[test]
fn expression_knob_has_exact_endpoints_and_a_midpoint() {
    use crate::pack::{f16_to_f32, f32_to_f16};
    let mut base = [f32_to_f16(0.25), f32_to_f16(-2.)];
    let cue = [f32_to_f16(0.75), f32_to_f16(4.)];
    let initial = base;
    mix_expression(&mut base, &cue, 0);
    assert_eq!(base, initial);
    mix_expression(&mut base, &cue, 50);
    assert_eq!(base.map(f16_to_f32), [0.5, 1.]);
    mix_expression(&mut base, &cue, 100);
    assert_eq!(base, cue);
}

/// Several parts in phases, each model loaded once for all of them: CLIP, the VAE encoder
/// (per grid), the transformer stack (per stack graph) and the VAE decoder (per grid).
/// Inference is sequential. With headroom, prepare the next session during this phase.
/// `done(i, result)` as each part is written, or fails on its own.
pub fn run_batch(a: &Args, jobs: &[Job], done: &mut dyn FnMut(usize, Result<(), String>)) -> Result<(), String> {
    run_batch_warm(a, jobs, &mut None, done)
}

// VRAM ceiling for the quick AniSora path on the measured card (approved by the owner, NOTES 2026-12-22).
const RESIDENT_VRAM_LIMIT_GB: f64 = 13.5;
/// Cards for the quick path and the Vulkan FFN: 16 GB of dedicated VRAM or more. Measured on
/// an RX 6950 XT; on other cards the VRAM guard still watches, and an FFN that cannot open
/// falls back to the DirectML stack.
fn fast_card(gp: &gpu::Gpu) -> bool {
    gp.vram().is_some_and(|(total, _)| total >= 15.5)
}
// Room a kept face stack must leave: the encoder and decoder sessions and the decode (2.9 GB measured).
const RESIDENT_ROOM_GB: f64 = 3.1;
// The fast stack loading while CLIP and the encoder run, with ready made attention keys and the fast
// VAE: 12.87 GB measured for a body. A face's encoder is 2.9 GB smaller.
const PRELOAD_GB: f64 = 13.2;
const PRELOAD_FACE_GB: f64 = 11.5;
// Room for the decode alone once the decoder sessions are loaded (2.3 GB measured).
const DECODE_ROOM_GB: f64 = 2.5;

/// CLIP on the CPU for the resident face path: kept in RAM with its own ORT env between batches.
static CPU_CLIP: std::sync::Mutex<Option<CpuClip>> = std::sync::Mutex::new(None);

struct CpuClip {
    // The session goes before its environment.
    session: Owned,
    _env: Owned,
    api: crate::ort::Api,
}

/// The image half of each part's context, on the CPU: runs beside the VAE encode on the GPU.
/// With each, the seconds it took (the first includes loading the model).
fn cpu_clip(runtime: &Path, model: &Path, pictures: &[Vec<f32>], tokens: usize, dim: usize,
    stop: &(dyn Fn() -> Result<(), String> + Sync)) -> Result<Vec<(Vec<u16>, f64)>, String> {
    let mut kept = CPU_CLIP.lock().map_err(|_| "CPU CLIP lock")?;
    let mut t0 = Instant::now();
    if kept.is_none() {
        let api = crate::ort::Api::load(runtime)?;
        let env = api.env()?;
        let session = api.session(&env, model, None, true, 8)?;
        *kept = Some(CpuClip { session, _env: env, api });
    }
    let clip = kept.as_ref().ok_or("CPU CLIP missing")?;
    let cpu = clip.api.cpu_memory()?;
    pictures.iter().map(|pix| {
        stop()?;
        let mut out = vec![0u16; tokens * dim];
        {
            let pt = clip.api.tensor(&cpu, pix.as_ptr().cast(), pix.len() * 4, &[1, 3, 224, 224], F32)?;
            let ot = clip.api.tensor(&cpu, out.as_mut_ptr().cast(), out.len() * 2, &[1, tokens as i64, dim as i64], F16)?;
            clip.api.run(&clip.session, &[(c"pix", &pt)], &[(c"ctx", &ot)])?;
        }
        let took = t0.elapsed().as_secs_f64();
        t0 = Instant::now();
        Ok((out, took))
    }).collect()
}

/// `saved`: the face stack (Vulkan FFN and its DirectML stages) a resident tool keeps between batches.
pub fn run_batch_warm(a: &Args, jobs: &[Job], saved: &mut Option<crate::ort::Hybrid>,
    done: &mut dyn FnMut(usize, Result<(), String>)) -> Result<(), String> {
    let mut carried = saved.take();
    let t_all = Instant::now();
    let model = a.engine.ok_or("missing AI loop model")?;
    let pack_dir = a.pack.clone()
        .or_else(|| find_up(&format!("ComiColorMate-data/{}", model.directory())))
        .or_else(|| find_up(&format!("temp/wan22-dml/pack-{}", model.id())))
        .ok_or_else(|| format!("{} not found (use --pack DIR)", model.directory()))?;
    let runtime = a.runtime.clone().or_else(|| find_up("ComiColorMate-data/runtime-0.1")).ok_or("ONNX Runtime directory not found (use --runtime DIR)")?;
    let overlay = if model == Model::AniSora { packaged_overlay(&pack_dir, a.face)? } else { None };
    let data = overlay.as_deref().unwrap_or(&pack_dir);
    if overlay.is_some() { println!("AniSora v0.5.1: using update tables with the installed base weights"); }
    let mut m = Man::open(data, model)?;
    let tuned_face = a.face && model == Model::AniSora && m.blobs.contains_key("face_e_1");
    if tuned_face {
        m.steps = 2;
        m.coef = vec![vec![1.,0.,0.], vec![1.,-1./6.,0.], vec![1.,-1./6.,-5./6.]];
        for name in ["e_1", "e0_1"] {
            let b = m.blobs.get(&format!("face_{name}")).ok_or("face: missing timestep")?.clone();
            m.blobs.insert(name.into(),b);
        }
    }
    if let Some(n) = a.ani_keys {
        // Checkpoints do not record it: the app passes it only for its reruns, which have their own.
        if model != Model::AniSora || n > m.frames {
            return Err("--ani-keys is for AniSora, up to its frame count".into());
        }
        m.keys = key_frames(n, m.frames);
    }
    if let Some(keys) = &a.ani_key_list {
        if model != Model::AniSora || a.ani_keys.is_some() || !key_list_ok(keys, m.frames) {
            return Err(format!("--ani-key-list: rising frame numbers from 0 to {}, without --ani-keys", m.frames - 1));
        }
        m.keys = keys.clone();
    }
    if a.fast17 {
        if model != Model::Wan13B || m.lat_f != 8 {
            return Err("--fast17 requires the 29-frame Wan 1.3B pack".into());
        }
        m.frames = 17;
        m.lat_f = 5;
        m.keys = vec![0, 4, 8, 12, 16];
        for grid in &mut m.grids {
            grid.l = grid.l / 8 * m.lat_f;
            grid.stack = format!("stack_{}.onnx", grid.l);
        }
    }

    // Only an explicit standalone run may use this experiment. Never mix
    // its outputs, residuals, or checkpoints into the ordinary reader.
    let reuse = if a.reuse.is_some() {
        if model != Model::AniSora || a.serve || a.util > 0.50 || a.stop_file.is_none()
            || jobs.len() != 1 || jobs.iter().any(|j| j.ckpt.is_some()) {
            return Err("AniSora reuse is a 50%-duty single-part benchmark with a stop file and no checkpoints".into());
        }
        reuse_window(a.reuse, m.calls_per_step, m.steps)?
    } else { None };

    if a.ani_device_acts && (model != Model::AniSora || a.serve || a.util > 0.50 || a.stop_file.is_none()
        || jobs.len() != 1 || reuse.is_some() || jobs.iter().any(|j| j.ckpt.is_some())) {
        return Err("GPU activation chaining is restricted to one standalone AniSora benchmark, 50% duty, with a stop file and without reuse/checkpoints".into());
    }
    // one GPU job at a time
    let lock_path = std::env::temp_dir().join("comicolormate-ai-loop.lock");
    let _lock = acquire_worker_lock(&lock_path, a.serve, a.stop_file.as_deref())?;
    let lock_wait = t_all.elapsed().as_secs_f64();
    let free = crate::free_ram_gb();
    if free < 6.0 {
        eprintln!("SAFETY: free RAM {free:.1} GB < 6 GB");
        std::process::exit(90);
    }
    let api = crate::ort::Api::load(&runtime)?;
    let env = api.env()?;
    let cpu = api.cpu_memory()?;
    let mut gp = gpu::pick(a.adapter)?;
    // ccm-ffn.dll opens the same adapter (by its DXGI index).
    std::env::set_var("CCM_FFN_ADAPTER", gp.index.to_string());
    // Integer dot products in the FFN: 100 -> 70 ms a block on the RX 6950 XT, and nearer to the CPU's answer in
    // its check. CCM_FFN_INTDOT=0: without. (A ggml from before the switch goes on without them.)
    if std::env::var_os("CCM_FFN_INTDOT").is_none() {
        std::env::set_var("CCM_FFN_INTDOT", "1");
    }
    let dml = api.dml_memory(gp.index)?;
    let (util, unpaced) = gpu_policy(model, a.util);
    let mut duty = Duty { util, unpaced, vram_limit: crate::VRAM_LIMIT_GB, calls: Vec::new(), pause: 0.0, loading: None, upload_wait: 0.0 };
    // the app wants the GPU: stop before the next call (the checkpoint keeps the steps done)
    let stop = || -> Result<(), String> {
        if a.stop_file.as_ref().is_some_and(|p| p.exists()) { Err("stopped (GPU wanted)".into()) } else { Ok(()) }
    };
    let gpu_name = gp.name.clone();
    let mut brec: Vec<(String, String)> = Vec::new();
    put(&mut brec, "stage", json_str(&format!("ccm_ai_loop_{}_batch", model.id())));
    put(&mut brec, "calls_per_step", m.calls_per_step.to_string());
    put(&mut brec, "key_frames", format!("{:?}", m.keys));
    if a.ani_device_acts { put(&mut brec, "device_acts", "true".into()); }
    if let Some((start, end)) = reuse {
        put(&mut brec, "final_step_reuse", format!("[{start}, {end}]"));
    }
    put(&mut brec, "parts", jobs.len().to_string());
    put(&mut brec, "frames", m.frames.to_string());
    put(&mut brec, "gpu", json_str(&gp.name));
    put(&mut brec, "ort", json_str(&api.version));
    put(&mut brec, "ffn_intdot", (std::env::var_os("CCM_FFN_INTDOT").is_some_and(|v| v == "1")).to_string());

    // On the measured card (NOTES 2026-12-22) the VAE sessions load beside other work and the
    // 1 s step rest is skipped. Faces only, for the app's warm worker, the face stack also stays
    // between batches and CLIP runs on the CPU.
    // The v0.5.1 update (overlay) only swaps the tables and the face graph: the same path.
    let (total, others) = vram_budget(&gp, model)?;
    let small = model.small_card(total);
    if small {
        // Before ccm-ffn.dll is loaded, which reads it: whole blocks or an error, never the
        // half DirectML way it would open by itself.
        std::env::set_var("CCM_BLOCKS", "1");
        // A smaller work buffer, for fewer heads at a time (a body's 485 MB instead of 677).
        std::env::set_var("CCM_BLOCK_TABLE_MB", "210");
        // Such a card can be much slower than the RX 6950 XT, and has no other way to go on:
        // twice the usual time for a block before its weights count as outside VRAM.
        if std::env::var_os("CCM_BLOCK_SLOW_MS").is_none() {
            std::env::set_var("CCM_BLOCK_SLOW_MS", if a.face { "760" } else { "1600" });
        }
    }
    let mut quick = a.serve && model == Model::AniSora && !a.fast17
        && a.stop_file.is_some() && reuse.is_none() && m.frames == 29 && m.calls_per_step == 40
        && (small || fast_card(&gp)) && !NO_VULKAN_FFN.load(std::sync::atomic::Ordering::Relaxed);
    let resident = quick && tuned_face && std::env::var_os("CCM_FFN_REUSE").is_some();
    if quick {
        duty.vram_limit = RESIDENT_VRAM_LIMIT_GB;
    }
    {
        // The guard follows the card.
        duty.vram_limit = duty.vram_limit.min(card_limit(model, total, others));
        let must_rest = quick && crate::pace::must_rest(&pack_dir, &gp.name);
        if must_rest { put(&mut brec, "must_rest", "true".into()); }
        // Duty::call still checks memory at every call.
        duty.unpaced |= full_pace(quick, duty.util, duty.vram_limit, must_rest);
        put(&mut brec, "util", format!("{:.2}", duty.util));
        put(&mut brec, "unpaced", duty.unpaced.to_string());
        println!("VRAM {total:.2} GB, used by other processes {others:.2} GB, limit {:.2} GB", duty.vram_limit);
        put(&mut brec, "vram_others_start_gb", format!("{others:.2}"));
        put(&mut brec, "vram_limit_gb", format!("{:.2}", duty.vram_limit));
    }

    // On the CPU (GIF decoding, scaling: 0.2 to 1 s each), a few side by side.
    let prep_start = Instant::now();
    let mut parts = Vec::new();
    for (few, base) in jobs.chunks(4).zip((0..).step_by(4)) {
        let ready: Vec<_> = std::thread::scope(|sc| {
            let m = &m;
            let running: Vec<_> = few.iter().enumerate().map(|(k, job)| sc.spawn(move || prep(a, m, base + k, job))).collect();
            running.into_iter().map(|r| r.join().unwrap_or_else(|_| Err("draft clip failed".into()))).collect()
        });
        for (k, r) in ready.into_iter().enumerate() {
            match r {
                Ok(p) => parts.push(p),
                Err(e) => done(base + k, Err(e)),
            }
        }
    }
    put(&mut brec, "prep_s", format!("{:.2}", prep_start.elapsed().as_secs_f64()));
    let resident = resident && !parts.is_empty() && parts.iter().all(|p| m.grids[p.gi].l == 960);
    if !quick {
        duty.vram_limit = duty.vram_limit.min(crate::VRAM_LIMIT_GB);
    }
    if carried.is_some() {
        let (ded, shared) = gp.usage();
        if !resident || ded + RESIDENT_ROOM_GB > duty.vram_limit || shared > crate::SHARED_LIMIT_GB {
            carried.take().unwrap().free();
        }
    }
    let running = (quick && duty.unpaced).then(|| crate::pace::Running::start(&pack_dir, &gp.name));
    put(&mut brec, "quick", quick.to_string());
    put(&mut brec, "resident", resident.to_string());
    put(&mut brec, "resident_hit", carried.is_some().to_string());
    let (it, tt, dim) = (m.img_tokens, m.txt_tokens, m.dim);
    let custom_text = if let Some(path) = &a.ani_custom_text {
        use std::io::Read;
        let size = tt * dim * 2;
        let mut bytes = Vec::with_capacity(size);
        std::fs::File::open(path).map_err(|_| "Custom prompt context is missing")?
            .take(size as u64 + 1).read_to_end(&mut bytes).map_err(|_| "Cannot read custom prompt context")?;
        if bytes.len() != size { return Err("Invalid custom prompt context size".into()); }
        Some(bytes.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect::<Vec<_>>())
    } else { None };
    let expression_text = if a.ani_expression > 0 && custom_text.is_none() {
        let root = assets_dir().ok_or("AniSora expression controls: asset directory missing")?;
        let bytes = std::fs::read(root.join("expression.f16")).map_err(|e| format!("AniSora expression controls: {e}"))?;
        if bytes.len() != tt * dim * 2 { return Err("AniSora expression controls: invalid embedding".into()); }
        Some(bytes.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect::<Vec<_>>())
    } else { None };
    // Use the existing sampler and profile slot. Never apply this preset outside face-only.
    let liquid_text = if custom_text.is_none() && tuned_face && parts.iter_mut().fold(false, |selected,p|{
        p.liquid_receiver=crate::liquid_receiver::detect(&p.clip_src);
        selected || p.liquid_receiver.is_some()
    }) {
        std::fs::read(data.join("text-ctx-viscous-jet.f16")).ok()
          .filter(|b| b.len()==tt*dim*2)
          .map(|b| b.chunks_exact(2).map(|x| u16::from_le_bytes([x[0],x[1]])).collect::<Vec<_>>())
    } else {None};
    for p in &mut parts {
        if liquid_text.is_none(){p.liquid_receiver=None;}
        if p.liquid_receiver.is_some() || expression_text.is_some() || custom_text.is_some() {p.ckpt=None;}
    }
    let (nf, ff) = (m.frames, m.lat_f);
    // Report completed GPU calls, including their safety pauses. Resumed
    // denoising steps are already complete when their checkpoint is loaded.
    let skip = reuse.map_or(0, |(start, end)| end - start + 1);
    let total = parts.len() * (1 + 2 * ff + m.steps * m.calls_per_step - skip);
    let mut completed = 0;
    let mut advance = |n: usize| {
        completed += n;
        if a.serve {
            println!("PROGRESS {completed} {total}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
    };
    advance(0);
    // seconds spent creating the sessions: CLIP, VAE encoder, stack, VAE decoder
    let mut load = [0f64; 4];

    // Only overlap session creation on roomy cards. A single grid bounds
    // the live set to two stages, even for a batch of several parts.
    let uniform = parts.first().is_some_and(|first|
        parts.iter().all(|p| p.gi == first.gi && !p.ckpt.as_ref().is_some_and(|f| f.exists())));
    let overlap = can_overlap(model, a.fast17, duty.vram_limit, crate::free_ram_gb(), uniform)
        && std::env::var_os("CCM_WAN_SERIAL").is_none();
    put(&mut brec, "lock_wait_s", format!("{lock_wait:.2}"));
    put(&mut brec, "overlap", overlap.to_string());
    let device = Some(gp.index);
    let fast_vae = model == Model::AniSora && vae::wanted();
    let load_pair = |first: &str, next: &str| -> Result<Pair, String> {
        if fast_vae {
            match vae::load(&api, &env, &pack_dir, first, next, device, &stop) {
                Ok(pair) => return Ok(pair),
                Err(e) => {
                    stop()?;
                    eprintln!("the fast VAE did not load, using the pack's own: {e}");
                }
            }
        }
        let s0 = api.session(&env, &pack_dir.join(first), device, true, 4)?;
        stop()?;
        let s2 = api.session(&env, &pack_dir.join(next), device, true, 4)?;
        Ok(Pair { first: s0, next: s2, half: false })
    };
    let encoder = || load_pair("venc_e0a.onnx", "venc_e2.onnx");
    let decoder = || load_pair("vdec_g0a.onnx", "vdec_g2.onnx");
    let transformer = |name: &str| api.session(&env, &pack_dir.join(name), device, false, 4);
    // The fast stack: DirectML with the Vulkan FFN.
    let hybrid_dir = pack_dir.join("hybrid");
    let fast_stack = model == Model::AniSora && (small || fast_card(&gp)) && m.frames == 29 && m.calls_per_step == 40 && reuse.is_none()
        && hybrid_dir.join("ffn-up.q4").is_file() && hybrid_dir.join("ffn-down.q4").is_file();
    if small && !fast_stack {
        return Err(no_room_for_directml("「高速版にする」で作るファイルがありません"));
    }
    if small && NO_VULKAN_FFN.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(no_room_for_directml("Vulkan"));
    }
    let open_hybrid = |l: usize, limit: f64, text: &[u16], picture: bool| {
        let cache_weights = a.serve && tuned_face && limit >= 12.0 && a.stop_file.is_some() && l == 960
            && std::env::var_os("CCM_FFN_REUSE").is_some();
        crate::ort::Hybrid::open(&hybrid_dir, l, cache_weights, (text.len() == 769 * 5120).then_some(text), picture)
    };
    crate::ort::cancel_open(false);
    // Highest dedicated VRAM of our own in each phase, in GB.
    let mut phases: Vec<(&str, f64)> = Vec::new();
    let mut phase = |gp: &mut gpu::Gpu, name: &'static str| {
        gp.usage();
        phases.push((name, std::mem::take(&mut gp.peak_local)));
    };
    std::thread::scope(|scope| -> Result<(), String> {
        let mut loading_enc = (overlap || quick).then(|| scope.spawn(encoder));
        let mut loading_stack = None;
        // Room for the image tokens, then the text tokens (the part's own, or the pack's).
        let text = m.u16s("text_ctx")?;
        let text_of = |p: &Part| {
            let mut ctx = vec![0u16; (it + tt) * dim];
            let selected = if p.liquid_receiver.is_some() {liquid_text.as_deref()} else {None};
            ctx[it * dim..].copy_from_slice(custom_text.as_deref().or(selected).unwrap_or(&text));
            if let Some(cue) = &expression_text {
                mix_expression(&mut ctx[it * dim..], cue, a.ani_expression);
            }
            ctx
        };
        // The first part's fast stack loads while CLIP and the encoder run, where all of them fit.
        // However this ends, an open nobody took yet stops early.
        let _cancel = CancelOpen;
        let first = parts.first().map(|p| &m.grids[p.gi]);
        let mut loading_hybrid = first.filter(|g| quick && fast_stack && carried.is_none() && fast_vae
            && duty.vram_limit >= if g.l == 960 { PRELOAD_FACE_GB } else { PRELOAD_GB } && crate::free_ram_gb() >= 12.
            && std::env::var_os("CCM_FFN_SERIAL").is_none_or(|v| v == "2") && ready_keys(&hybrid_dir, g.l)
            && parts.iter().any(|p| m.grids[p.gi].stack == g.stack && !p.ckpt.as_ref().is_some_and(|f| f.exists())))
            .map(|g| {
                let (l, limit, open) = (g.l, duty.vram_limit, &open_hybrid);
                let text = text_of(&parts[0]);
                // Beside a face's encoder (1.5 GB) there is room for the pictures' graph too.
                let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                duty.loading = Some(crate::Loading { busy: busy.clone(), stop_file: a.stop_file.clone() });
                (l, scope.spawn(move || {
                    let _done = NotBusy(busy);
                    open(l, limit, &text, l == 960)
                }))
            });
        put(&mut brec, "prefetch_fast_stack", loading_hybrid.is_some().to_string());
        let mut loading_dec = None;
        let context = |p: &mut Part, image: Vec<u16>| {
            let mut ctx = text_of(p);
            ctx[..it * dim].copy_from_slice(&image);
            if custom_text.is_some() { put(&mut p.rec, "text_profile", json_str("custom")); }
            if expression_text.is_some() {
                put(&mut p.rec, "expression_strength", a.ani_expression.to_string());
            }
            if p.liquid_receiver.is_some() && liquid_text.is_some(){put(&mut p.rec,"text_profile",json_str("viscous-face"));}

            if a.dump.is_some() {
                dump_bytes(&a.dump, "ani_ctx_f16.bin", &ctx.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            }
            p.ctx = ctx;
        };
        let mut clip_beside = None;
        if !parts.is_empty() {
            println!("CLIP ({} parts)", parts.len());
            if resident {
                let pictures: Vec<_> = parts.iter().map(|p| clip_pixels(&p.clip_src)).collect();
                let (runtime, pack_dir, stop) = (&runtime, &pack_dir, &stop);
                clip_beside = Some(scope.spawn(move || cpu_clip(runtime, &pack_dir.join("clip.onnx"), &pictures, it, dim, stop)));
                put(&mut brec, "cpu_clip", "true".into());
            } else {
                let tl = Instant::now();
                let clip = api.session(&env, &pack_dir.join("clip.onnx"), Some(gp.index), true, 4)?;
                load[0] += tl.elapsed().as_secs_f64();
                for p in &mut parts {
                    let t0 = Instant::now();
                    let mut image = vec![0u16; it * dim];
                    stop()?;
                    let pix = clip_pixels(&p.clip_src);
                    {
                        let pt = api.tensor(&cpu, pix.as_ptr().cast(), pix.len() * 4, &[1, 3, 224, 224], F32)?;
                        let ot = api.tensor(&cpu, image.as_mut_ptr().cast(), it * dim * 2, &[1, it as i64, dim as i64], F16)?;
                        duty.call(&mut gp, || api.run(&clip, &[(c"pix", &pt)], &[(c"ctx", &ot)]))?;
                        advance(1);
                    }
                    context(p, image);
                    put(&mut p.rec, "clip_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
                }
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
                let Pair { first: s0, next: s2, half } = match loading_enc.take() {
                    Some(h) => h.join().map_err(|_| "encoder loader failed")??,
                    None => encoder()?,
                };
                load[1] += tl.elapsed().as_secs_f64();
                put(&mut brec, "fast_vae_encoder", half.to_string());
                if !half {
                    // The pack's own encoder needs the room.
                    if let Some((_, h)) = loading_hybrid.take() {
                        crate::ort::cancel_open(true);
                        if let Ok(opened) = h.join().map_err(|_| "fast stack loader failed")? {
                            opened.free();
                        }
                        crate::ort::cancel_open(false);
                    }
                }
                if overlap {
                    stop()?;
                    let (total, others) = vram_budget(&gp, model)?;
                    duty.vram_limit = duty.vram_limit.min(card_limit(model, total, others));
                    if duty.vram_limit >= 12. && crate::free_ram_gb() >= 12. {
                        put(&mut brec, "prefetch_stack", "true".into());
                        loading_stack = Some(scope.spawn(|| transformer(&g.stack)));
                    }
                }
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
                        let mut z = Host::empty(16 * lplane, half);
                        let mut put_z = |z: &[f32], fi: usize| {
                            for ch in 0..16 {
                                cond[(ch * ff + fi) * lplane..(ch * ff + fi + 1) * lplane].copy_from_slice(&z[ch * lplane..(ch + 1) * lplane]);
                            }
                        };
                        let mut bufs: [Vec<Owned>; 2] = [Vec::new(), Vec::new()];
                        {
                            let x = Host::new(chunk(0, 1), half);
                            let xt = x.input(&api, &cpu, &[1, 3, 1, h as i64, w as i64])?;
                            let zt = z.output(&api, &cpu, &[1, 16, 1, lh as i64, lw as i64])?;
                            stop()?;
                            let b = api.binding(&s0)?;
                            api.bind_input(&b, c"x", &xt)?;
                            api.bind_output(&b, c"z", &zt)?;
                            for n in &cout {
                                api.bind_output_device(&b, n, &dml)?;
                            }
                            duty.call(&mut gp, || api.run_binding(&s0, &b))?;
                            api.sync_outputs(&b)?;
                            advance(1);
                            bufs[0] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                        }
                        put_z(&z.read()?, 0);
                        for i in 1..ff {
                            let (src, dst) = if i % 2 == 1 { (0, 1) } else { (1, 0) };
                            stop()?;
                            let x = Host::new(chunk(1 + 4 * (i - 1), 4), half);
                            let xt = x.input(&api, &cpu, &[1, 3, 4, h as i64, w as i64])?;
                            let zt = z.output(&api, &cpu, &[1, 16, 1, lh as i64, lw as i64])?;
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
                            advance(1);
                            if fresh {
                                bufs[dst] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                            }
                            drop(b);
                            put_z(&z.read()?, i);
                        }
                    }
                    put(&mut p.rec, "encode_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
                    if a.dump.is_some() {
                        dump_bytes(&a.dump, "ani_vid.bin", &f32_bytes(&vid));
                        dump_bytes(&a.dump, "ani_cond.bin", &f32_bytes(&cond));
                    }
                    p.cond = cond;
                }
            }
        }

        // Only the time still waited for counts as load time, like the sessions loaded ahead.
        if let Some(running) = clip_beside.take() {
            let tl = Instant::now();
            let images = running.join().map_err(|_| "CPU CLIP failed")??;
            load[0] += tl.elapsed().as_secs_f64();
            for (p, (image, took)) in parts.iter_mut().zip(images) {
                context(p, image);
                put(&mut p.rec, "clip_s", format!("{took:.1}"));
                advance(1);
            }
        }

        phase(&mut gp, "encode");
        // Portrait and landscape share a stack graph (the same token count): it loads once for both.
        let mut stacks: Vec<&str> = Vec::new();
        for &gi in &grids {
            let s = m.grids[gi].stack.as_str();
            if !stacks.contains(&s) {
                stacks.push(s);
            }
        }
        // On a 12 GB card the decoder is read after the denoising: the stack has left by then,
        // or stays for the next faces where both fit.
        if quick && !small && loading_dec.is_none() {
            loading_dec = Some(scope.spawn(decoder));
        }
        for sname in stacks {
            // loaded for the first part with steps left, dropped before the next stack and the decoder
            let mut stack: Option<Owned> = None;
            let mut hybrid: Option<crate::ort::Hybrid> = carried.take();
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
                let mut cos = m.f32s(&format!("rope_cos_{gname}"))?;
                let mut sin = m.f32s(&format!("rope_sin_{gname}"))?;
                // RoPE is time-major. Keep the first five planes of the original eight.
                if a.fast17 {
                    cos.truncate(l * 128);
                    sin.truncate(l * 128);
                }
                if cos.len() != l * 128 || sin.len() != l * 128 {
                    return Err("AI pack: rope size mismatch".into());
                }
                let (th, tw) = (lh / 2, lw / 2);
                for &k in &group {
                    let p = &mut parts[k];
                    println!("part {}: {} ({} steps x {} calls)", p.i, model.name(), m.steps, m.calls_per_step);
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
                    if let Some(saved) = p.ckpt.as_deref().and_then(|c| load_ckpt(model, c, l, nlat, m.steps, a.seed)) {
                        basis = saved;
                        println!("   resumed after step {}", basis.len() - 1);
                    }
                    let k0 = basis.len() - 1;
                    put(&mut p.rec, "resumed_steps", k0.to_string());
                    if k0 != 0 { advance(k0 * m.calls_per_step); }
                    let mut block_calls = Vec::new();
                    let mut bad = None;
                    if k0 < m.steps {
                        if pre_post.is_none() {
                            pre_post = Some((api.session(&env, &pack_dir.join(if a.fast17 { "pre17.onnx" } else { "pre.onnx" }), None, true, 6)?, api.session(&env, &pack_dir.join("post.onnx"), None, true, 6)?));
                        }
                        let (pre, post) = pre_post.as_ref().unwrap();
                        // A stack from the last group or batch takes this part's number of tokens, or makes room.
                        if let Some(e) = hybrid.as_ref().and_then(|h| h.grid(l).err()) {
                            println!("{e}; opening it again");
                            hybrid.take().unwrap().free();
                        }
                        if stack.is_none() && hybrid.is_none() {
                            stop()?;
                            let (total, others) = vram_budget(&gp, model)?;
                            duty.vram_limit = duty.vram_limit.min(card_limit(model, total, others));
                            put(&mut p.rec, "vram_others_before_stack_gb", format!("{others:.2}"));
                            let tl = Instant::now();
                            // What loaded beside the encoder, unless the first stack turned out to be another.
                            let ahead = match loading_hybrid.take() {
                                Some((of, h)) => {
                                    let opened = h.join().map_err(|_| "fast stack loader failed")?;
                                    if of == l || opened.as_ref().is_ok_and(|h| h.whole() && h.grid(l).is_ok()) { Some(opened) } else { None }
                                }
                                None => None,
                            };
                            let ffn = if fast_stack && !NO_VULKAN_FFN.load(std::sync::atomic::Ordering::Relaxed)
                                && (ahead.is_some() || small || duty.vram_limit >= 11.5) {
                                match ahead.unwrap_or_else(|| open_hybrid(l, duty.vram_limit, &p.ctx, true)) {
                                    // An older DLL opened its half DirectML way (12.3 GB).
                                    Ok(opened) if small && !opened.whole() => {
                                        opened.free();
                                        NO_VULKAN_FFN.store(true, std::sync::atomic::Ordering::Relaxed);
                                        return Err(no_room_for_directml("ggml"));
                                    }
                                    Ok(opened) => Some(opened),
                                    Err(e) => {
                                        // Not every card shares its memory with Vulkan: this job keeps DirectML.
                                        println!("Vulkan FFN unavailable, DirectML stack used: {e}");
                                        put(&mut p.rec, "vulkan_ffn_error", json_str(&e));
                                        NO_VULKAN_FFN.store(true, std::sync::atomic::Ordering::Relaxed);
                                        if small { return Err(no_room_for_directml(&e)); }
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            if let Some(opened) = ffn {
                                put(&mut p.rec, "vulkan_ffn", "true".into());
                                put(&mut p.rec, "ggml_blocks", opened.whole().to_string());
                                hybrid = Some(opened);
                                let (ded,shared)=gp.usage();
                                put(&mut p.rec, "vram_after_stack_gb", format!("{ded:.2}"));
                                if ded > duty.vram_limit || shared > crate::SHARED_LIMIT_GB {
                                    return Err(format!("FFN pack exceeded GPU budget on load: {ded:.2}/{shared:.2} GB"));
                                }
                            } else {
                            if quick && !reader_device_acts(&gp.name, duty.util, duty.vram_limit) {
                                // The whole stack on DirectML was only measured at speed on one card. Elsewhere the slower way:
                                // nothing else on the card, its lower ceiling, and rests.
                                quick = false;
                                if let Some(h) = loading_dec.take() {
                                    drop(h.join().map_err(|_| "decoder loader failed")??);
                                }
                                duty.unpaced = false;
                                duty.vram_limit = duty.vram_limit.min(crate::VRAM_LIMIT_GB);
                                put(&mut brec, "quick_dropped", "true".into());
                            }
                            stack = Some(match loading_stack.take() {
                                Some(h) => h.join().map_err(|_| "transformer loader failed")??,
                                None => transformer(&g.stack)?,
                            });
                            }
                            let s = tl.elapsed().as_secs_f64();
                            load[2] += s;
                            put(&mut p.rec, "stack_load_s", format!("{s:.1}"));
                            gp.usage();
                            if overlap && duty.vram_limit >= 12. && crate::free_ram_gb() >= 10. {
                                put(&mut brec, "prefetch_dec", "true".into());
                                loading_dec = Some(scope.spawn(decoder));
                            }
                        }
                        let stack = stack.as_ref();
                        let ctx_t = api.tensor(&cpu, p.ctx.as_ptr().cast(), p.ctx.len() * 2, &[1, (it + tt) as i64, dim as i64], F16)?;
                        let cos_t = api.tensor(&cpu, cos.as_ptr().cast(), cos.len() * 4, &[1, l as i64, 1, 128], F32)?;
                        let sin_t = api.tensor(&cpu, sin.as_ptr().cast(), sin.len() * 4, &[1, l as i64, 1, 128], F32)?;
                        let mut xa = vec![0u16; l * dim];
                        let mut xb = vec![0u16; l * dim];
                        let mut lat_in = vec![0f32; 36 * ff * lplane];
                        let mut y = vec![0f32; l * 64];
                        let mut step_rest_s = 0.0;
                        let mut step_rest_cpu_s = 0.0;
                        let mut reuse_in = Vec::<u16>::new();
                        let mut reuse_delta = Vec::<f32>::new();
                        // Only the layout, adapter, rate and 29-frame AniSora
                        // path covered by the release smoke test. Use the old
                        // host path on other cards/layouts or when VRAM is tight.
                        let device_acts = a.ani_device_acts || (a.serve && model == Model::AniSora
                            && m.frames == 29 && ((gname == "portrait" && g.h == 352 && g.w == 288) || (tuned_face && l == 960))
                            && a.stop_file.is_some() && reuse.is_none()
                            && reader_device_acts(&gp.name, duty.util, duty.vram_limit));
                        if device_acts {
                            put(&mut p.rec, "device_acts", "true".into());
                        }
                        let mut gpu_acts: [Option<Owned>; 2] = [None, None];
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
                            for bi in 0..m.calls_per_step {
                                if let Some((start, end)) = reuse {
                                    if k + 1 == m.steps && (start..=end).contains(&bi) {
                                        if bi == start {
                                            let here = if bi % 2 == 0 { &mut xa } else { &mut xb };
                                            if reuse_delta.len() != here.len() {
                                                return Err("AniSora: missing benchmark residual".into());
                                            }
                                            for (v, &dv) in here.iter_mut().zip(&reuse_delta) {
                                                *v = crate::pack::f32_to_f16(crate::pack::f16_to_f32(*v) + dv);
                                            }
                                        }
                                        continue;
                                    }
                                    if k + 2 == m.steps && bi == start {
                                        reuse_in = if bi % 2 == 0 { xa.clone() } else { xb.clone() };
                                    }
                                }
                                let biv = [bi as i64];
                                let bt = api.tensor(&cpu, biv.as_ptr().cast(), 8, &[], I64)?;
                                let (src, dst) = if bi % 2 == 0 { (&xa, &mut xb) } else { (&xb, &mut xa) };
                                let xi = api.tensor(&cpu, src.as_ptr().cast(), src.len() * 2, &[1, l as i64, dim as i64], F16)?;
                                let xo = api.tensor(&cpu, dst.as_mut_ptr().cast(), dst.len() * 2, &[1, l as i64, dim as i64], F16)?;
                                stop()?;
                                let tc = Instant::now();
                                let aux = [(c"ctx", &ctx_t), (c"tproj", &tp), (c"cos", &cos_t), (c"sin", &sin_t), (c"bi", &bt)];
                                if let Some(h) = hybrid.as_ref() {
                                    duty.call(&mut gp, || h.run(bi, &xi, aux, &xo))?;
                                } else if device_acts {
                                    let stack = stack.ok_or("missing transformer")?;
                                    let b = api.binding(stack)?;
                                    let (from, to) = (bi % 2, (bi + 1) % 2);
                                    let xi = if bi == 0 { &xi } else { gpu_acts[from].as_ref().ok_or("missing GPU activation")? };
                                    api.bind_input(&b, c"x", xi)?;
                                    for (name, arg) in aux {
                                        api.bind_input(&b, name, arg)?;
                                    }
                                    let last = bi + 1 == m.calls_per_step;
                                    let fresh = !last && gpu_acts[to].is_none();
                                    if last {
                                        api.bind_output(&b, c"out", &xo)?;
                                    } else if let Some(v) = &gpu_acts[to] {
                                        api.bind_output(&b, c"out", v)?;
                                    } else {
                                        api.bind_output_device(&b, c"out", &dml)?;
                                    }
                                    duty.call(&mut gp, || {
                                        api.run_binding(stack, &b)?;
                                        api.sync_outputs(&b)
                                    })?;
                                    if fresh {
                                        gpu_acts[to] = Some(api.bound_outputs(&b)?.pop().ok_or("missing bound GPU output")?);
                                    }
                                } else {
                                    duty.call(&mut gp, || api.run(stack.ok_or("missing transformer")?, &[(c"x", &xi), aux[0], aux[1], aux[2], aux[3], aux[4]], &[(c"out", &xo)]))?;
                                }
                                block_calls.push(tc.elapsed().as_secs_f64());
                                if reuse.is_some_and(|(_, end)| k + 2 == m.steps && bi == end) {
                                    reuse_delta = dst.iter().zip(&reuse_in).map(|(&out, &inp)| {
                                        crate::pack::f16_to_f32(out) - crate::pack::f16_to_f32(inp)
                                    }).collect();
                                }
                                advance(1);
                            }
                            // Duty already waited after the final GPU call. All work before
                            // the next step is CPU-only (post.onnx has no DirectML provider).
                            let step_cpu = (model == Model::AniSora).then(Instant::now);
                            let xf = if m.calls_per_step % 2 == 0 { &xa } else { &xb };
                            if xf.iter().any(|&v| (v & 0x7c00) == 0x7c00) {
                                bad = Some(format!("{}: non-finite values at step {k}", model.name()));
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
                                save_ckpt(model, c, l, nlat, m.steps, a.seed, &basis)?;
                            }
                            println!("   step {}/{} ({:.1} s)", k + 1, m.steps, t0.elapsed().as_secs_f64());
                            if let Some(step_cpu) = step_cpu.filter(|_| !quick) {
                                let remaining = step_rest(step_cpu.elapsed());
                                step_rest_cpu_s += 1.0 - remaining.as_secs_f64();
                                step_rest_s += remaining.as_secs_f64();
                                if !remaining.is_zero() { std::thread::sleep(remaining); }
                            }
                        }
                        if model == Model::AniSora {
                            put(&mut p.rec, "step_rest_s", format!("{step_rest_s:.3}"));
                            put(&mut p.rec, "step_rest_cpu_s", format!("{step_rest_cpu_s:.3}"));
                        }
                    }
                    if let Some(e) = bad {
                        done(p.i, Err(e));
                        continue;
                    }
                    if let Some((blocks, ms)) = hybrid.as_ref().and_then(|h| h.times()) {
                        // Of one block: attention and the first part, FFN up, GELU, FFN down, the rest.
                        put(&mut p.rec, "block_parts_ms", format!("[{}]", ms.iter().map(|v| format!("{:.1}", v * 1000. / blocks as f64)).collect::<Vec<_>>().join(",")));
                    }
                    put(&mut p.rec, "denoise_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
                    let bc = &block_calls;
                    put(&mut p.rec, "block_call_s", format!("[{:.3}, {:.3}]", bc.iter().sum::<f64>() / bc.len().max(1) as f64, bc.iter().cloned().fold(0.0, f64::max)));
                    let mut fin = vec![0f32; nlat];
                    for (j, bv) in basis.iter().enumerate() {
                        let cf = m.coef[m.steps][j] as f32;
                        fin.iter_mut().zip(bv).for_each(|(s, v)| *s += cf * v);
                    }
                    if a.dump.is_some() {
                        dump_bytes(&a.dump, "ani_fin_norm.bin", &f32_bytes(&fin));
                    }
                    for ch in 0..16 {
                        for v in &mut fin[ch * ff * lplane..(ch + 1) * ff * lplane] {
                            *v = *v * m.std[ch] + m.mean[ch];
                        }
                    }
                    p.fin = fin;
                }
            }
            drop(stack);
            // Whole blocks in ggml: the same weights serve the next number of tokens.
            if resident || hybrid.as_ref().is_some_and(|h| h.whole()) { carried = hybrid.take(); }
        }
        if !resident {
            carried = None; // the decoder needs the room
        }

        phase(&mut gp, "denoise");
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
            let Pair { first: s0, next: s2, half } = match loading_dec.take() {
                Some(h) => h.join().map_err(|_| "decoder loader failed")??,
                None => decoder()?,
            };
            load[3] += tl.elapsed().as_secs_f64();
            put(&mut brec, "fast_vae_decoder", half.to_string());
            if carried.is_some() && gp.usage().0 + DECODE_ROOM_GB > duty.vram_limit {
                carried.take().unwrap().free();
                put(&mut brec, "resident_dropped", "true".into());
            }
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
                        let z = Host::new(zf(0), half);
                        let mut v = Host::empty(3 * plane, half);
                        let zt = z.input(&api, &cpu, &[1, 16, 1, lh as i64, lw as i64])?;
                        let vt = v.output(&api, &cpu, &[1, 3, 1, h as i64, w as i64])?;
                        let b = api.binding(&s0)?;
                        api.bind_input(&b, c"z", &zt)?;
                        api.bind_output(&b, c"video", &vt)?;
                        for n in &cout {
                            api.bind_output_device(&b, n, &dml)?;
                        }
                        duty.call(&mut gp, || api.run_binding(&s0, &b))?;
                        api.sync_outputs(&b)?;
                        advance(1);
                        bufs[0] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                        drop(b);
                        put_v(&v.read()?, 0, 1);
                    }
                    let mut v = Host::empty(3 * 4 * plane, half);
                    for i in 1..ff {
                        stop()?;
                        let (src, dst) = if i % 2 == 1 { (0, 1) } else { (1, 0) };
                        let z = Host::new(zf(i), half);
                        let zt = z.input(&api, &cpu, &[1, 16, 1, lh as i64, lw as i64])?;
                        let vt = v.output(&api, &cpu, &[1, 3, 4, h as i64, w as i64])?;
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
                        advance(1);
                        if fresh {
                            bufs[dst] = api.bound_outputs(&b)?.into_iter().skip(1).collect();
                        }
                        drop(b);
                        put_v(&v.read()?, 1 + 4 * (i - 1), 4);
                    }
                }
                put(&mut p.rec, "decode_s", format!("{:.1}", t0.elapsed().as_secs_f64()));

                // frames 0 .. N-2: the last frame is the CG again (= frame 0), so the loop wraps there
                let out_n = nf - 1;
                let mut out_frames: Vec<Vec<u8>> = (0..out_n)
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
                if tuned_face {
                    if let Some(path) = find_up("motion-lite/animeface-2009.bin") {
                        if let Some((n, moving)) = crate::face_finish::finish(&mut out_frames,&p.clip_src,&p.face_guide,w,h,&path) {
                            put(&mut p.rec,"face_833_aligned_frames",n.to_string());
                            put(&mut p.rec,"face_833_guide_motion_frames",moving.to_string());
                        }
                    }
                }
                if let Some(receiver)=&p.liquid_receiver {
                    let n=receiver.apply(&mut out_frames,&p.face_guide,&p.clip_src,w,h);
                    put(&mut p.rec,"liquid_receiver_restored_pixels",n.to_string());
                }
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
        phase(&mut gp, "decode");
        Ok(())
    }).inspect_err(|e| if quick { crate::pace::failed(&pack_dir, &gpu_name, e) })?;
    drop(running);
    gp.peak_local = phases.iter().map(|p| p.1).fold(0., f64::max);
    put(&mut brec, "vram_phase_gb", format!("{{{}}}", phases.iter().map(|(n, v)| format!("\"{n}\":{v:.2}")).collect::<Vec<_>>().join(",")));
    if resident && stop().is_ok() {
        if let Some(h) = carried.take() {
            *saved = Some(h);
            // The app parks a warm worker only after this line.
            println!("FFN cached");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
    }
    // Load timings are exposed wait times, excluding work hidden by inference.
    put(&mut brec, "clip_load_s", format!("{:.1}", load[0]));
    put(&mut brec, "enc_load_s", format!("{:.1}", load[1]));
    put(&mut brec, "stack_load_s", format!("{:.1}", load[2]));
    put(&mut brec, "dec_load_s", format!("{:.1}", load[3]));
    put(&mut brec, "total_s", format!("{:.1}", t_all.elapsed().as_secs_f64()));
    put(&mut brec, "pause_total_s", format!("{:.1}", duty.pause));
    put(&mut brec, "calls", duty.calls.len().to_string());
    put(&mut brec, "call_max_s", format!("{:.2}", duty.calls.iter().cloned().fold(0.0, f64::max)));
    put(&mut brec, "vram_gb", format!("{:.3}", gp.peak_local));
    put(&mut brec, "upload_wait_s", format!("{:.2}", duty.upload_wait));
    put(&mut brec, "shared_gb", format!("{:.3}", gp.peak_shared));
    log_line(&json_line(&brec));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_full_duty_wan_skips_sleep() {
        assert_eq!(gpu_policy(Model::Wan13B, 1.), (1., true));
        assert_eq!(gpu_policy(Model::Wan13B, 0.5), (0.5, false));
        assert_eq!(gpu_policy(Model::Wan13B, 0.95), (0.75, false));
        assert_eq!(gpu_policy(Model::AniSora, 1.), (0.75, false));
        assert_eq!(gpu_policy(Model::AniSora, 0.5), (0.5, false));
    }

    #[test]
    fn full_pace_needs_the_quick_path_and_yields_to_gentle_and_to_failures() {
        assert!(full_pace(true, 0.75, 12.5, false));
        assert!(!full_pace(true, 0.50, 12.5, false));
        assert!(!full_pace(true, 0.75, 11.4, false));
        assert!(!full_pace(true, 0.75, 12.5, true));
        assert!(!full_pace(false, 0.75, 12.5, false));
    }

    #[test]
    fn a_key_list_rises_from_the_first_to_the_last_frame() {
        assert!(key_list_ok(&[0, 3, 6, 8, 11, 13, 18, 28], 29));
        assert!(key_list_ok(&key_frames(5, 29), 29));
        assert!(!key_list_ok(&[0, 3, 3, 28], 29));
        assert!(!key_list_ok(&[0, 6, 3, 28], 29));
        assert!(!key_list_ok(&[3, 6, 28], 29));
        assert!(!key_list_ok(&[0, 6, 27], 29));
        assert!(!key_list_ok(&[0, 6, 29], 29));
        assert!(!key_list_ok(&[0, 28], 29));
    }

    #[test]
    fn more_draft_frames_keep_a_faster_sway() {
        assert_eq!(key_frames(5, 29), [0, 7, 14, 21, 28]); // the pack's own
        assert_eq!(key_frames(8, 29), [0, 4, 8, 12, 16, 20, 24, 28]);
        assert_eq!(key_frames(15, 29), (0..29).step_by(2).collect::<Vec<_>>());
        for n in 3..=29 {
            let k = key_frames(n, 29);
            assert!(k[0] == 0 && k[n - 1] == 28 && k.windows(2).all(|w| w[0] < w[1]));
        }
        // How much of a sway of `cycles` per loop the frames show.
        let seen = |n, cycles: f64| key_frames(n, 29).iter()
            .map(|&k| (k as f64 / 28. * cycles * std::f64::consts::TAU).sin().abs()).fold(0., f64::max);
        assert!(seen(5, 1.) > 0.99 && seen(5, 2.) < 1e-9);
        assert!(seen(8, 2.) > 0.9 && seen(15, 4.) > 0.9);
    }

    #[test]
    fn overlap_needs_headroom_and_one_fresh_wan_grid() {
        assert!(can_overlap(Model::Wan13B, true, 12.5, 16., true));
        assert!(!can_overlap(Model::Wan13B, true, 11., 16., true));
        assert!(!can_overlap(Model::Wan13B, true, 12.5, 10., true));
        assert!(!can_overlap(Model::Wan13B, true, 12.5, 16., false));
        assert!(!can_overlap(Model::Wan13B, false, 12.5, 16., true));
        assert!(!can_overlap(Model::AniSora, true, 12.5, 16., true));
    }

    #[test]
    fn worker_contention_retries_and_page_turn_cancels() {
        let path = std::env::temp_dir().join(format!("ccm-worker-test-{}.lock", std::process::id()));
        let lock = acquire_worker_lock(&path, false, None).unwrap();
        assert_eq!(acquire_worker_lock(&path, false, None).unwrap_err(), "another AI loop is running");
        let cancel = path.with_extension("cancel");
        std::fs::write(&cancel, b"").unwrap();
        assert!(acquire_worker_lock(&path, true, Some(&cancel)).unwrap_err().contains("stopped"));
        std::fs::remove_file(cancel).unwrap();
        std::thread::scope(|scope| {
            let second = scope.spawn(|| acquire_worker_lock(&path, true, None));
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(lock);
            drop(second.join().unwrap().unwrap());
        });
    }
}
