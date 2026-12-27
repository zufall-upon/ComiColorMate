//! ComiColorMate-AiLoop: a ComiColorMate GIF (+ its original image) -> AI-finished seamless loop GIF.
//! Wan 1.3B and AniSora use the same batched ONNX Runtime DirectML pipeline.
//! The standalone default is Kandinsky 6.0 Lite distill + TAEHV.
//! No Python: every model piece comes from an ai-pack directory (see temp/wan22-dml/scripts/k6_pack.py).
//! Usage: drop a GIF (and optionally its original image), or one image alone, onto the exe.
mod anisora;
#[path = "../../src/animeface.rs"]
mod animeface;
mod face_finish;
mod liquid_receiver;
mod clip;
mod gif;
mod model;
mod ort;
mod pace;
mod pack;
mod vae;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ort::{Owned, F16, F32, I64};
use model::Model;
use pack::{f16_to_f32, f32_to_f16, Pack};

#[derive(Clone)]
struct Args {
    files: Vec<PathBuf>,
    /// Resident for the app: jobs from stdin, the weights kept between them.
    serve: bool,
    start: Option<usize>,
    seed: u64,
    preset: String,
    small: bool,
    util: f64,
    fps: f64,
    xfade: usize,
    out: Option<PathBuf>,
    pack: Option<PathBuf>,
    runtime: Option<PathBuf>,
    adapter: Option<i32>,
    ffmpeg: Option<PathBuf>,
    dump: Option<PathBuf>,
    clip_raw: Option<PathBuf>,
    wait: Option<bool>,
    core_fusion: bool,
    reuse: Option<(usize, usize)>,
    reuse_set: bool,
    raw: bool,
    /// The GIF is the artwork edge to edge (the app's drafts): no search for it.
    whole: bool,
    /// None keeps the standalone Kandinsky default.
    engine: Option<Model>,
    /// AniSora: the denoise state saved after each step, resumed from when it matches.
    ckpt: Option<PathBuf>,
    /// AniSora: stop before the next GPU call once this file exists (the app wants the GPU).
    stop_file: Option<PathBuf>,
    /// AniSora: the inputs are face crops, made on the pack's "face" grid.
    face: bool,
    fast17: bool,
    ani_device_acts: bool,
    ani_expression: u8,
    /// Draft frames shown to AniSora (None: the pack's own five).
    ani_keys: Option<usize>,
    /// Test only: these draft frames, as given (checked against the pack's frame count).
    ani_key_list: Option<Vec<usize>>,
    ani_custom_text: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        files: Vec::new(), serve: false, start: None, seed: 0, preset: "motion".into(), small: false, util: 0.95, fps: 12.0, xfade: 4,
        out: None, pack: None, runtime: None, adapter: None, ffmpeg: None, dump: None, clip_raw: None, wait: None, core_fusion: false, reuse: None, reuse_set: false, raw: false, whole: false, engine: None, ckpt: None, stop_file: None, face: false, fast17: false, ani_device_acts: false, ani_expression: 0, ani_keys: None, ani_key_list: None, ani_custom_text: None,
    };
    let mut it = std::env::args_os().skip(1);
    while let Some(x) = it.next() {
        let s = x.to_string_lossy().to_string();
        let mut val = || it.next().map(|v| v.to_string_lossy().to_string()).ok_or(format!("{s} needs a value"));
        match s.as_str() {
            "--start" => a.start = Some(val()?.parse().map_err(|_| "--start N")?),
            "--seed" => a.seed = val()?.parse().map_err(|_| "--seed N")?,
            "--preset" => a.preset = val()?,
            "--small" => a.small = true,
            "--serve" => a.serve = true,
            "--util" => a.util = val()?.parse().map_err(|_| "--util F")?,
            "--fps" => a.fps = val()?.parse().map_err(|_| "--fps F")?,
            "--xfade" => a.xfade = val()?.parse().map_err(|_| "--xfade N")?,
            "--out" => a.out = Some(val()?.into()),
            "--pack" => a.pack = Some(val()?.into()),
            "--runtime" => a.runtime = Some(val()?.into()),
            "--adapter" => a.adapter = Some(val()?.parse().map_err(|_| "--adapter N")?),
            "--ffmpeg" => a.ffmpeg = Some(val()?.into()),
            "--dump" => a.dump = Some(val()?.into()),
            "--clip-raw" => a.clip_raw = Some(val()?.into()),
            "--core-fusion" => a.core_fusion = true,
            "--raw" => a.raw = true,
            "--whole" => a.whole = true,
            "--engine" => {
                let name = val()?;
                a.engine = if name == "kandinsky" {
                    None
                } else {
                    Some([Model::AniSora, Model::Wan13B].into_iter().find(|m| m.id() == name)
                        .ok_or_else(|| format!("unknown engine: {name}"))?)
                };
            }
            "--ckpt" => a.ckpt = Some(val()?.into()),
            "--stop-file" => a.stop_file = Some(val()?.into()),
            "--face" => a.face = true,
            "--fast17" => a.fast17 = true,
            "--ani-device-acts" => a.ani_device_acts = true,
            "--ani-custom-text" => a.ani_custom_text = Some(PathBuf::from(val()?)),
            "--ani-expression" => {
                a.ani_expression = val()?.parse::<u8>().ok().filter(|n| *n <= 100)
                    .ok_or("--ani-expression expects 0..100")?;
            }
            "--ani-keys" => {
                a.ani_keys = Some(val()?.parse().ok().filter(|n| (3..=29).contains(n)).ok_or("--ani-keys expects 3..29")?);
            }
            "--ani-key-list" => {
                let v = val()?;
                a.ani_key_list = Some(v.split(',').map(|k| k.trim().parse::<usize>())
                    .collect::<Result<Vec<_>, _>>().map_err(|_| "--ani-key-list expects frame numbers like 0,3,6,28")?);
            }
            "--reuse-parts" => {
                // after the first step, skip core parts A..=B and add their first-step residual ("none" = off)
                let v = val()?;
                a.reuse_set = true;
                if v == "none" {
                    continue;
                }
                let (x, y) = v.split_once('-').ok_or("--reuse-parts A-B")?;
                a.reuse = Some((x.parse().map_err(|_| "--reuse-parts A-B")?, y.parse().map_err(|_| "--reuse-parts A-B")?));
            }
            "--wait" => a.wait = Some(true),
            "--no-wait" => a.wait = Some(false),
            _ if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => a.files.push(PathBuf::from(x)),
        }
    }
    if !(0.3..=1.0).contains(&a.util) {
        return Err("--util must be in 0.3..1.0".into());
    }
    Ok(a)
}

/// First existing `rel` in the exe directory or its parents.
fn find_up(rel: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut d = exe.parent()?.to_path_buf();
    loop {
        let p = d.join(rel);
        if p.exists() {
            return Some(p);
        }
        d = d.parent()?.to_path_buf();
    }
}

// ---------------- GPU: adapter choice, VRAM guard ----------------
mod gpu {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::*;

    pub struct Gpu {
        pub index: i32,
        pub name: String,
        adapter: IDXGIAdapter3,
        pub peak_local: f64,
        pub peak_shared: f64,
    }

    /// The non-software adapter with the most dedicated VRAM (the dGPU; never the iGPU), or `force`.
    pub fn pick(force: Option<i32>) -> Result<Gpu, String> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|e| format!("DXGI: {e}"))?;
        let mut best: Option<(u64, Gpu)> = None;
        for i in 0..16u32 {
            let Ok(a) = (unsafe { factory.EnumAdapters1(i) }) else { break };
            let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            if force.is_some_and(|f| f != i as i32) {
                continue;
            }
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let Ok(a3) = a.cast::<IDXGIAdapter3>() else { continue };
            let g = Gpu { index: i as i32, name: String::from_utf16_lossy(&d.Description[..end]), adapter: a3, peak_local: 0.0, peak_shared: 0.0 };
            let vram = d.DedicatedVideoMemory as u64;
            if best.as_ref().map_or(true, |b| vram > b.0) {
                best = Some((vram, g));
            }
        }
        best.map(|b| b.1).ok_or_else(|| "no DirectX 12 GPU found".into())
    }

    impl Gpu {
        /// this process's (local, non-local) GPU memory in GB; updates the peaks
        pub fn usage(&mut self) -> (f64, f64) {
            let q = |g: DXGI_MEMORY_SEGMENT_GROUP| {
                let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                unsafe { self.adapter.QueryVideoMemoryInfo(0, g, &mut i) }.map(|_| i.CurrentUsage as f64 / 1e9).unwrap_or(0.0)
            };
            let (l, s) = (q(DXGI_MEMORY_SEGMENT_GROUP_LOCAL), q(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL));
            self.peak_local = self.peak_local.max(l);
            self.peak_shared = self.peak_shared.max(s);
            (l, s)
        }

        /// Dedicated VRAM in GB: (the card's, used by the other processes). The DXGI
        /// budget ignores the other processes (16.3 GB with 1.5 GB in use elsewhere):
        /// the adapter's use comes from the "GPU Adapter Memory" performance counter.
        pub fn vram(&self) -> Option<(f64, f64)> {
            let d = unsafe { self.adapter.GetDesc1() }.ok()?;
            let tag = format!("luid_0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart);
            let adapter = super::pdh::adapter_dedicated(&tag)?;
            let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            unsafe { self.adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut i) }.ok()?;
            let card = d.DedicatedVideoMemory as f64 / 1e9;
            // For tests on a larger card: a smaller one of this size. A test program must hold the
            // rest of the memory; it does not count among the others.
            let held = std::env::var("CCM_VRAM_GB").ok().and_then(|v| v.parse().ok()).map_or(0., |size: f64| (card - size).max(0.));
            Some((card - held, ((adapter - i.CurrentUsage as f64) / 1e9 - held).max(0.)))
        }
    }
}

// ---------------- "GPU Adapter Memory" counter (pdh.dll, no extra crate) ----------------
mod pdh {
    #[repr(C)]
    struct Item {
        name: *const u16,
        status: u32,
        value: f64,
    }
    #[link(name = "pdh")]
    extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut isize) -> u32;
        fn PdhAddEnglishCounterW(query: isize, path: *const u16, user: usize, counter: *mut isize) -> u32;
        fn PdhCollectQueryData(query: isize) -> u32;
        fn PdhGetFormattedCounterArrayW(counter: isize, format: u32, bytes: *mut u32, count: *mut u32, items: *mut Item) -> u32;
        fn PdhCloseQuery(query: isize) -> u32;
    }
    const PDH_FMT_DOUBLE: u32 = 0x200;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;

    /// Bytes of dedicated VRAM in use on the adapter whose instance starts with `tag` (all processes).
    pub fn adapter_dedicated(tag: &str) -> Option<f64> {
        let path: Vec<u16> = "\\GPU Adapter Memory(*)\\Dedicated Usage".encode_utf16().chain([0]).collect();
        let mut q = 0isize;
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut q) } != 0 {
            return None;
        }
        let r = (|| {
            let mut c = 0isize;
            if unsafe { PdhAddEnglishCounterW(q, path.as_ptr(), 0, &mut c) } != 0 || unsafe { PdhCollectQueryData(q) } != 0 {
                return None;
            }
            let (mut bytes, mut count) = (0u32, 0u32);
            if unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut bytes, &mut count, std::ptr::null_mut()) } != PDH_MORE_DATA {
                return None;
            }
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut Item;
            if unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut bytes, &mut count, items) } != 0 {
                return None;
            }
            let mut total = None;
            for k in 0..count as usize {
                let it = unsafe { &*items.add(k) };
                let mut n = 0;
                while unsafe { *it.name.add(n) } != 0 {
                    n += 1;
                }
                let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(it.name, n) }).to_ascii_lowercase();
                if it.status <= 1 && name.starts_with(tag) {
                    total = Some(total.unwrap_or(0.0) + it.value);
                }
            }
            total
        })();
        unsafe { PdhCloseQuery(q) };
        r
    }
}

const VRAM_LIMIT_GB: f64 = 12.5;
const SHARED_LIMIT_GB: f64 = 1.5;

struct Duty {
    util: f64,
    unpaced: bool,
    /// This process's dedicated VRAM limit (GB): VRAM_LIMIT_GB, or less on a smaller / busier card (AniSora).
    vram_limit: f64,
    calls: Vec<f64>,
    pause: f64,
    /// A stack loading on another thread (AniSora), and the seconds waited for its uploads.
    loading: Option<Loading>,
    upload_wait: f64,
}
/// Uploads pass through shared memory. While they do, our own calls wait instead of the guard ending the run.
struct Loading {
    busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop_file: Option<PathBuf>,
}
/// What the memory guard does after a GPU call.
#[derive(Debug, PartialEq)]
enum Guard {
    Go,
    Wait,
    End,
}
fn guard(local: f64, shared: f64, limit: f64, loading: bool) -> Guard {
    if local > limit {
        Guard::End
    } else if shared <= SHARED_LIMIT_GB {
        Guard::Go
    } else if loading {
        Guard::Wait
    } else {
        Guard::End
    }
}
impl Duty {
    /// time one GPU call, check the VRAM guard, then rest so the GPU stays near `util` busy
    fn call<T>(&mut self, g: &mut gpu::Gpu, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let t = Instant::now();
        let r = f()?;
        let d = t.elapsed().as_secs_f64();
        self.calls.push(d);
        let (l, s) = loop {
            // Asked before the memory is read: once it is over, the limits hold as ever.
            let loading = self.loading.as_ref().is_some_and(|x| x.busy.load(std::sync::atomic::Ordering::SeqCst));
            let (l, s) = g.usage();
            if guard(l, s, self.vram_limit, loading) != Guard::Wait {
                break (l, s);
            }
            if self.loading.as_ref().and_then(|x| x.stop_file.as_ref()).is_some_and(|f| f.exists()) {
                return Err("stopped (GPU wanted)".into());
            }
            let waiting = Instant::now();
            std::thread::sleep(Duration::from_millis(30));
            self.upload_wait += waiting.elapsed().as_secs_f64();
        };
        if guard(l, s, self.vram_limit, false) == Guard::End {
            eprintln!("SAFETY: GPU memory {l:.2} GB dedicated / {s:.2} GB shared over the limit ({:.2} / {SHARED_LIMIT_GB})", self.vram_limit);
            std::process::exit(91);
        }
        // Unpaced jobs still pass through all GPU memory checks above.
        if self.unpaced {
            return Ok(r);
        }
        let p = (d * (1.0 / self.util - 1.0)).max(0.05);
        self.pause += p;
        std::thread::sleep(Duration::from_secs_f64(p));
        Ok(r)
    }
}

fn free_ram_gb() -> f64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) }.map(|_| m.ullAvailPhys as f64 / 1e9).unwrap_or(0.0)
}

fn own_console() -> bool {
    let mut ids = [0u32; 4];
    unsafe { windows::Win32::System::Console::GetConsoleProcessList(&mut ids) == 1 }
}

fn dump_bytes(dir: &Option<PathBuf>, name: &str, bytes: &[u8]) {
    if let Some(d) = dir {
        let _ = std::fs::create_dir_all(d);
        let _ = std::fs::write(d.join(name), bytes);
    }
}
fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|f| f.is_file()))
}

struct Loaded {
    core: Owned,
    weights: Vec<Vec<Owned>>,
    embed: Owned,
    outg: Owned,
    calls: Vec<f64>,
    pause: f64,
    secs: f64,
}

/// Core session + resident per-part weights (upload graph, outputs bound to the DML device) + CPU host graphs.
/// Part files are read one ahead on a reader thread while the previous part uploads.
#[allow(clippy::too_many_arguments)]
/// `kept`: weights already on the GPU (a resident tool's); only the sessions are made.
fn load_core(api: &ort::Api, env: &Owned, cpu: &Owned, dml: &Owned, pk: &Pack, grid: &str, dev: i32, fusion: bool, util: f64, kept: Option<Vec<Vec<Owned>>>) -> Result<Loaded, String> {
    let t0 = Instant::now();
    if let Some(weights) = kept {
        let core = api.session(env, &pk.path(&format!("core/core_{grid}.onnx")), Some(dev), fusion, 6)?;
        let embed = api.session(env, &pk.path(&format!("embed/{grid}.onnx")), None, true, 6)?;
        let outg = api.session(env, &pk.path(&format!("out/{grid}.onnx")), None, true, 6)?;
        return Ok(Loaded { core, weights, embed, outg, calls: Vec::new(), pause: 0.0, secs: t0.elapsed().as_secs_f64() });
    }
    let total: usize = pk.weights.iter().map(|w| w.offset as usize + w.bytes).max().unwrap_or(0);
    std::thread::scope(|sc| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Vec<u8>, String>>(1);
        sc.spawn(move || {
            for i in 0..pk.n_parts {
                if tx.send(pk.read(&format!("core/part{i}.bin"), 0, total)).is_err() {
                    break;
                }
            }
        });
        let core = api.session(env, &pk.path(&format!("core/core_{grid}.onnx")), Some(dev), fusion, 6)?;
        let upload = api.session(env, &pk.path("core/upload.onnx"), Some(dev), false, 6)?;
        let (mut calls, mut pause) = (Vec::new(), 0.0);
        let mut weights = Vec::new();
        for i in 0..pk.n_parts {
            let blob = rx.recv().map_err(|_| "weight reader stopped".to_string())??;
            let b = api.binding(&upload)?;
            let mut keep = Vec::new();
            for w in &pk.weights {
                let v = api.tensor(cpu, blob[w.offset as usize..].as_ptr().cast(), w.bytes, &w.shape, w.ty)?;
                api.bind_input(&b, &w.src, &v)?;
                api.bind_output_device(&b, &w.name, dml)?;
                keep.push(v);
            }
            let tc = Instant::now();
            api.run_binding(&upload, &b)?;
            let d = tc.elapsed().as_secs_f64();
            calls.push(d);
            let p = (d * (1.0 / util - 1.0)).max(0.05);
            pause += p;
            std::thread::sleep(Duration::from_secs_f64(p));
            let vals = api.bound_outputs(&b)?;
            if i == 0 {
                let loc = api.location(&vals[0])?;
                if loc != "DML" {
                    return Err(format!("weights landed on {loc}, not the GPU"));
                }
            }
            weights.push(vals);
        }
        drop(upload);
        let embed = api.session(env, &pk.path(&format!("embed/{grid}.onnx")), None, true, 6)?;
        let outg = api.session(env, &pk.path(&format!("out/{grid}.onnx")), None, true, 6)?;
        Ok(Loaded { core, weights, embed, outg, calls, pause, secs: t0.elapsed().as_secs_f64() })
    })
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    if args.serve {
        std::process::exit(serve(&args));
    }
    let wait = args.wait.unwrap_or_else(own_console);
    let r = if args.engine.is_some() { anisora::run(&args) } else { run(&args, &mut None) };
    let code = match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    };
    if wait {
        eprintln!("Press Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    std::process::exit(code);
}

/// What a resident tool keeps between jobs: the lock, ORT, the GPU and the
/// core loaded for one grid. Fields drop in order: the GPU memory first.
struct Ctx {
    /// The core weights on the GPU (the same for every grid).
    held: Option<Vec<Vec<Owned>>>,
    dml: Owned,
    cpu: Owned,
    env: Owned,
    api: ort::Api,
    gp: gpu::Gpu,
    _lock: std::fs::File,
}

/// The app's resident mode (--serve): one job per stdin line
/// "GIF<TAB>PNG<TAB>OUT" with the options given; "JOB ok" or "JOB error ..."
/// on stdout after each. The core weights stay on the GPU while the jobs keep
/// the same grid; stdin closed ends it (the app closes it after a page).
fn serve(a: &Args) -> i32 {
    use std::io::{BufRead, Write};
    let mut ctx = None;
    // AniSora face stack kept between batches (see anisora::run_batch_warm)
    let mut warm = None;
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    while let Some(Ok(line)) = lines.next() {
        let f: Vec<&str> = line.trim_end().split('\t').collect();
        // "GIF<TAB>PNG<TAB>OUT", AniSora also "<TAB>CKPT".
        // AniSora "BATCH<TAB>n" and n such lines with CKPT: the models load once for
        // all of them; "PART i ok" / "PART i error ..." as each is done, then the JOB line.
        let r = if a.engine.is_some() && f[0] == "BATCH" {
            let n: usize = f.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            let mut jobs = Vec::new();
            let mut bad = None;
            for _ in 0..n {
                let Some(Ok(l)) = lines.next() else {
                    bad = Some("batch cut short".to_string());
                    break;
                };
                let g: Vec<&str> = l.trim_end().split('\t').collect();
                if g.len() == 4 {
                    jobs.push(anisora::Job { gif: g[0].into(), png: Some(g[1].into()), out: Some(g[2].into()), ckpt: Some(g[3].into()) });
                } else {
                    bad = Some(format!("bad job line: {l}"));
                }
            }
            match bad {
                Some(e) => Err(e),
                None => anisora::run_batch_warm(a, &jobs, &mut warm, &mut |i, r| {
                    match r {
                        Ok(()) => println!("PART {i} ok"),
                        Err(e) => println!("PART {i} error {}", e.replace('\n', " ")),
                    }
                    let _ = std::io::stdout().flush();
                }),
            }
        } else if f.len() == 3 || (f.len() == 4 && a.engine.is_some()) {
            warm = None;
            ort::clear_ffn_cache();
            let mut job = a.clone();
            job.files = vec![f[0].into(), f[1].into()];
            job.out = Some(f[2].into());
            if a.engine.is_some() {
                job.ckpt = f.get(3).map(|c| c.into());
                anisora::run(&job)
            } else {
                run(&job, &mut ctx)
            }
        } else {
            Err(format!("bad job line: {line}"))
        };
        match r {
            Ok(()) => println!("JOB ok"),
            Err(e) => {
                // Start clean after a failure (GPU memory released).
                ctx = None;
                warm = None;
                ort::clear_ffn_cache();
                println!("JOB error {}", e.replace('\n', " "));
            }
        }
        let _ = std::io::stdout().flush();
    }
    0
}

fn run(a: &Args, ctx: &mut Option<Ctx>) -> Result<(), String> {
    let t_all = Instant::now();
    let is_gif = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
    let gifs: Vec<&PathBuf> = a.files.iter().filter(|p| is_gif(p)).collect();
    let imgs: Vec<&PathBuf> = a.files.iter().filter(|p| !is_gif(p)).collect();
    if gifs.len() > 1 || imgs.len() > 1 || a.files.is_empty() {
        return Err("drop one GIF (and optionally its original image), or one image alone".into());
    }
    let gif_path = gifs.first().copied();
    let ref_path = imgs.first().copied();
    let image_only = gif_path.is_none();
    let start = a.start.unwrap_or(if image_only { 0 } else { 8 }); // 2 steps: ~same look as 3, 6 s faster at 384
    if start > 9 {
        return Err("--start must be 0..9".into());
    }
    let pack_dir = a.pack.clone().or_else(|| find_up("ComiColorMate-data/ai-pack")).or_else(|| find_up("temp/wan22-dml/ai-pack")).ok_or("ai-pack not found (use --pack DIR)")?;
    let runtime = a.runtime.clone().or_else(|| find_up("ComiColorMate-data/runtime-0.1")).ok_or("ONNX Runtime directory not found (use --runtime DIR)")?;
    let pk = Pack::open(&pack_dir)?;
    if !pk.presets.contains_key(&a.preset) {
        return Err(format!("preset '{}' not in the pack (have: {:?})", a.preset, pk.presets.keys().collect::<Vec<_>>()));
    }

    // single instance (GPU safety: one generation at a time)
    // (held by a resident tool for its life)
    if ctx.is_none() {
        let lock_path = std::env::temp_dir().join("comicolormate-ai-loop.lock");
        let lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).custom_flags(0x0400_0000) // FILE_FLAG_DELETE_ON_CLOSE
                .open(&lock_path)
                .map_err(|_| "another AI loop is running".to_string())?
        };
        let free = free_ram_gb();
        if free < 6.0 {
            eprintln!("SAFETY: free RAM {free:.1} GB < 6 GB");
            std::process::exit(90);
        }
        // ORT first: the core weights load on a second thread while the clip and the encode run
        let api = ort::Api::load(&runtime)?;
        let env = api.env()?;
        let cpu = api.cpu_memory()?;
        let gp = gpu::pick(a.adapter)?;
        let dml = api.dml_memory(gp.index)?;
        *ctx = Some(Ctx { held: None, dml, cpu, env, api, gp, _lock: lock });
    } else {
        let free = free_ram_gb();
        if free < 6.0 {
            eprintln!("SAFETY: free RAM {free:.1} GB < 6 GB");
            std::process::exit(90);
        }
    }
    let c = ctx.as_mut().unwrap();
    let (api, env, cpu, dml) = (&c.api, &c.env, &c.cpu, &c.dml);
    let gp = &mut c.gp;
    let held = &mut c.held;
    gp.peak_local = 0.0;
    gp.peak_shared = 0.0;

    // inputs
    let anim = match gif_path {
        Some(p) => Some(gif::read(&std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?)?),
        None => None,
    };
    let refimg = match ref_path {
        Some(p) => Some(image::open(p).map_err(|e| format!("{}: {e}", p.display()))?.to_rgb8()),
        None => None,
    };
    let aspect = match (&refimg, &anim) {
        (Some(r), _) => r.width() as f64 / r.height() as f64,
        (None, Some(g)) => {
            let f0 = image::RgbImage::from_raw(g.width as u32, g.height as u32, g.frames[0].clone()).unwrap();
            let (y0, y1, x0, x1) = clip::content_box(&f0)?;
            (x1 - x0) as f64 / (y1 - y0) as f64
        }
        _ => unreachable!(),
    };
    // --small: ~400 tokens a frame in the same three aspects (24x17 / 17x24
    // from scripts/k6_add_grid.py; a pack without them uses the full shapes).
    let full = if aspect < 0.85 { "28x20" } else if aspect > 1.18 { "20x28" } else { "24x24" };
    let small = if aspect < 0.85 { "24x17" } else if aspect > 1.18 { "17x24" } else { "20x20" };
    let grid_name = if a.small && pk.grid(small).is_ok() { small } else { full };
    let g = pk.grid(grid_name)?;
    let (t, d, nf) = (pk.t, pk.d, pk.frames);
    let (lh, lw) = (g.gh * 2, g.gw * 2);
    let (ih, iw) = (g.height, g.width);
    let base = a.out.clone().unwrap_or_else(|| {
        let src = gif_path.or(ref_path).unwrap();
        let stem = src.file_stem().unwrap_or_default().to_string_lossy();
        src.with_file_name(format!("{stem}-ai-loop"))
    });
    let mut rec: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| rec.push((k.to_string(), v));
    put("stage", json_str("ccm_ai_loop_rs"));
    put("grid", json_str(grid_name));
    put("start", start.to_string());
    put("seed", a.seed.to_string());
    put("preset", json_str(&a.preset));
    put("image_only", image_only.to_string());

    put("gpu", json_str(&gp.name));
    put("ort", json_str(&api.version));
    put("core_fusion", a.core_fusion.to_string());
    let mut duty = Duty { util: a.util, unpaced: false, vram_limit: VRAM_LIMIT_GB, calls: Vec::new(), pause: 0.0, loading: None, upload_wait: 0.0 };
    let tpad = (t - 1) * 4;
    let plane = ih * iw;
    let lat_plane = lh * lw;
    let ch = pk.latent_ch;
    let gpu_index = gp.index;

    // A resident tool keeps the core weights on the GPU (only them: with the
    // sessions kept as well the decode peaked at 11.1 GB instead of 6.7).
    let kept = held.take();
    put("core_kept", kept.is_some().to_string());
    let pkr = &pk;
    let (loaded, x0) = std::thread::scope(|sc| -> Result<(Loaded, Vec<f32>), String> {
        let loader = sc.spawn(move || load_core(api, env, cpu, dml, pkr, grid_name, gpu_index, a.core_fusion, a.util, kept));
        let main_part = (|| -> Result<Vec<f32>, String> {
            println!("1/4 draft clip ({iw}x{ih}, {nf} frames)");
            let t0 = Instant::now();
            let frames_u8: Vec<u8> = if let Some(raw) = &a.clip_raw {
                let b = std::fs::read(raw).map_err(|e| format!("{}: {e}", raw.display()))?;
                if b.len() != nf * ih * iw * 3 {
                    return Err("--clip-raw size mismatch".into());
                }
                b
            } else {
                let c = match &anim {
                    Some(an) => clip::make_clip(an, refimg.as_ref(), (iw as u32, ih as u32), nf, a.fps, a.whole)?,
                    None => clip::still_clip(refimg.as_ref().unwrap(), (iw as u32, ih as u32), nf),
                };
                put("box", format!("{:?}", c.boxed));
                if let Some(m) = c.match_mad {
                    put("match_mad", format!("{m:.2}"));
                }
                put("gif_frames", c.gif_frames.to_string());
                put("gif_s", format!("{:.2}", c.gif_s));
                c.frames.iter().flat_map(|f| f.as_raw().iter().copied()).collect()
            };
            dump_bytes(&a.dump, "clip.u8", &frames_u8);
            put("clip_s", format!("{:.1}", t0.elapsed().as_secs_f64()));

            println!("2/4 encode");
            let t0 = Instant::now();
            let mut xt = vec![0u16; tpad * 3 * plane];
            for f in 0..tpad {
                let src = &frames_u8[f.min(nf - 1) * plane * 3..][..plane * 3];
                for c in 0..3 {
                    let dst = &mut xt[(f * 3 + c) * plane..][..plane];
                    for (i, v) in dst.iter_mut().enumerate() {
                        *v = f32_to_f16(src[i * 3 + c] as f32 / 255.0);
                    }
                }
            }
            let mut z = vec![0u16; (t - 1) * 16 * lat_plane];
            {
                let s = api.session(&env, &pk.path(&format!("taehv/{lh}x{lw}/enc.onnx")), Some(gpu_index), true, 6)?;
                let ti = api.tensor(&cpu, xt.as_ptr().cast(), xt.len() * 2, &[tpad as i64, 3, ih as i64, iw as i64], F16)?;
                let to = api.tensor(&cpu, z.as_mut_ptr().cast(), z.len() * 2, &[(t - 1) as i64, 16, lh as i64, lw as i64], F16)?;
                duty.call(gp, || api.run(&s, &[(c"x", &ti)], &[(c"z", &to)]))?;
            }
            // x0 (T-1, h, w, 16) channel-last
            let mut x0 = vec![0f32; (t - 1) * lat_plane * ch];
            for f in 0..t - 1 {
                for c in 0..ch {
                    for p in 0..lat_plane {
                        x0[(f * lat_plane + p) * ch + c] = f16_to_f32(z[(f * ch + c) * lat_plane + p]);
                    }
                }
            }
            dump_bytes(&a.dump, "x0.f32", &f32_bytes(&x0));
            put("encode_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
            Ok(x0)
        })();
        let t_wait = Instant::now();
        let loaded = loader.join().map_err(|_| "weight loader panicked".to_string())??;
        put("load_wait_s", format!("{:.1}", t_wait.elapsed().as_secs_f64()));
        Ok((loaded, main_part?))
    })?;
    let Loaded { core, weights, embed, outg, calls: load_calls, pause: load_pause, secs: load_secs } = loaded;
    duty.calls.extend(load_calls);
    duty.pause += load_pause;
    put("load_s", format!("{load_secs:.1}"));
    println!("3/4 AI finishing ({} steps, preset {})", 10 - start, a.preset);
    let rope = pk.rope(g)?;
    let tbias = pk.tbias(&a.preset)?;
    let (vl, vs) = gp.usage();
    put("vram_after_load", format!("[{vl:.3}, {vs:.3}]"));

    let t0 = Instant::now();
    let sigma = pk.sigmas[start];
    let noise = pack::gauss(a.seed, x0.len());
    let tok = lat_plane * ch; // one latent frame
    let mut lat = vec![0f32; t * tok];
    for i in 0..x0.len() {
        lat[i] = (1.0 - sigma) * x0[i] + sigma * noise[i];
    }
    let first: Vec<f32> = x0[..tok].to_vec();
    let l = g.l;
    let types: Vec<i64> = (0..t).map(|f| (f == t - 1) as i64).collect();
    let mut x33 = vec![0f32; t * lat_plane * 33];
    let mut vis = vec![0u16; l * d];
    let mut vis2 = vec![0u16; l * d];
    let mut model_out = vec![0f32; t * lat_plane * pk.n_grid * ch];
    let per = pk.blocks_per_part;
    let rope_t = api.tensor(&cpu, rope.as_ptr().cast(), rope.len() * 4, &[2, l as i64, 1, 64], F32)?;
    let tbias_t = api.tensor(&cpu, tbias.as_ptr().cast(), tbias.len(), &[1, 1, 1, pk.s_max as i64], F16)?;
    let mut tm_host = [0f64; 4]; // embed (incl. x33 build), out, piflow, preset read
    let mut core_calls: Vec<f64> = Vec::new();
    // Default for 2 steps: reuse parts 2..=5 (16.9 -> 13.8 s at 384, PSNR 32.1 dB vs full; NOTES.md 2026-12-17)
    let reuse = if a.reuse_set { a.reuse } else if start == 8 { Some((2, 5)) } else { None };
    if let Some((x, y)) = reuse {
        if x > y || y >= pk.n_parts {
            return Err("--reuse-parts out of range".into());
        }
        put("reuse_parts", format!("[{x}, {y}]"));
    }
    let mut reuse_in: Vec<f32> = Vec::new();
    let mut resid: Option<Vec<f32>> = None;
    for k in start..10 {
        let th = Instant::now();
        lat[(t - 1) * tok..].copy_from_slice(&first);
        for p in 0..t * lat_plane {
            let f = p / lat_plane;
            x33[p * 33..p * 33 + 16].copy_from_slice(&lat[p * 16..p * 16 + 16]);
            x33[p * 33 + 16..p * 33 + 32].fill(0.0);
            x33[p * 33 + 32] = (f == t - 1) as i32 as f32;
        }
        {
            let ti = api.tensor(&cpu, x33.as_ptr().cast(), x33.len() * 4, &[1, t as i64, lh as i64, lw as i64, 33], F32)?;
            let tt = api.tensor(&cpu, types.as_ptr().cast(), types.len() * 8, &[1, t as i64], I64)?;
            let to = api.tensor(&cpu, vis.as_mut_ptr().cast(), vis.len() * 2, &[1, l as i64, d as i64], F16)?;
            api.run(&embed, &[(c"x33", &ti), (c"types", &tt)], &[(c"vis", &to)])?;
        }
        tm_host[0] += th.elapsed().as_secs_f64();
        let th = Instant::now();
        let (text, mods, temb) = pk.preset_step(&a.preset, k)?;
        tm_host[3] += th.elapsed().as_secs_f64();
        let text_t = api.tensor(&cpu, text.as_ptr().cast(), text.len(), &[1, pk.s_max as i64, d as i64], F16)?;
        for i in 0..pk.n_parts {
            if let (Some((x, y)), Some(r)) = (reuse, resid.as_ref()) {
                if i == x {
                    for (v, dv) in vis.iter_mut().zip(r) {
                        *v = f32_to_f16(f16_to_f32(*v) + dv);
                    }
                }
                if (x..=y).contains(&i) {
                    continue;
                }
            }
            if reuse.is_some_and(|(x, _)| x == i) && resid.is_none() {
                reuse_in = vis.iter().map(|&h| f16_to_f32(h)).collect();
            }
            let m = &mods[i * per * 9 * d..(i + 1) * per * 9 * d];
            let b = api.binding(&core)?;
            let tv = api.tensor(&cpu, vis.as_ptr().cast(), vis.len() * 2, &[1, l as i64, d as i64], F16)?;
            let tm = api.tensor(&cpu, m.as_ptr().cast(), m.len() * 4, &[per as i64, 9 * d as i64], F32)?;
            let to = api.tensor(&cpu, vis2.as_mut_ptr().cast(), vis2.len() * 2, &[1, l as i64, d as i64], F16)?;
            for (name, v) in [(c"vis", &tv), (c"text", &text_t), (c"mods", &tm), (c"rope", &rope_t), (c"tbias", &tbias_t)] {
                api.bind_input(&b, name, v)?;
            }
            for (w, v) in pk.weights.iter().zip(&weights[i]) {
                api.bind_input(&b, &w.name, v)?;
            }
            api.bind_output(&b, c"out", &to)?;
            duty.call(gp, || {
                api.run_binding(&core, &b)?;
                api.sync_outputs(&b)
            })?;
            core_calls.push(*duty.calls.last().unwrap());
            drop(to);
            drop(tv);
            std::mem::swap(&mut vis, &mut vis2);
            if reuse.is_some_and(|(_, y)| y == i) && resid.is_none() {
                resid = Some(vis.iter().zip(&reuse_in).map(|(&h, &b)| f16_to_f32(h) - b).collect());
            }
        }
        let th = Instant::now();
        {
            let tv = api.tensor(&cpu, vis.as_ptr().cast(), vis.len() * 2, &[1, l as i64, d as i64], F16)?;
            let te = api.tensor(&cpu, temb.as_ptr().cast(), temb.len() * 4, &[1, pk.time_dim as i64], F32)?;
            let to = api.tensor(&cpu, model_out.as_mut_ptr().cast(), model_out.len() * 4, &[1, t as i64, lh as i64, lw as i64, (pk.n_grid * ch) as i64], F32)?;
            api.run(&outg, &[(c"vis", &tv), (c"temb", &te)], &[(c"out", &to)])?;
        }
        tm_host[1] += th.elapsed().as_secs_f64();
        let th = Instant::now();
        pk.piflow_step(&model_out, &mut lat, k);
        tm_host[2] += th.elapsed().as_secs_f64();
        dump_bytes(&a.dump, &format!("lat_k{k}.f32"), &f32_bytes(&lat));
        println!("   step {}/10", k + 1);
    }
    drop(core);
    drop(embed);
    drop(outg);
    if a.serve {
        *held = Some(weights);
    } else {
        drop(weights);
    }
    put("denoise_s", format!("{:.1}", t0.elapsed().as_secs_f64()));
    put("core_call_s", format!("[{:.2}, {:.2}, {:.2}]", core_calls.iter().sum::<f64>(), core_calls.iter().cloned().fold(f64::MAX, f64::min), core_calls.iter().cloned().fold(0.0, f64::max)));
    put("host_s", format!("{{\"embed\": {:.2}, \"out\": {:.2}, \"piflow\": {:.2}, \"preset\": {:.2}}}", tm_host[0], tm_host[1], tm_host[2], tm_host[3]));

    println!("4/4 decode");
    let t0 = Instant::now();
    let mut zin = vec![0u16; (t - 1) * ch * lat_plane];
    for f in 0..t - 1 {
        for c in 0..ch {
            for p in 0..lat_plane {
                zin[(f * ch + c) * lat_plane + p] = f32_to_f16(lat[(f * lat_plane + p) * ch + c]);
            }
        }
    }
    let mut video = vec![0u16; tpad * 3 * plane];
    {
        let s = api.session(&env, &pk.path(&format!("taehv/{lh}x{lw}/dec.onnx")), Some(gp.index), true, 6)?;
        let ti = api.tensor(&cpu, zin.as_ptr().cast(), zin.len() * 2, &[(t - 1) as i64, 16, lh as i64, lw as i64], F16)?;
        let to = api.tensor(&cpu, video.as_mut_ptr().cast(), video.len() * 2, &[tpad as i64, 3, ih as i64, iw as i64], F16)?;
        duty.call(gp, || api.run(&s, &[(c"z", &ti)], &[(c"video", &to)]))?;
    }
    put("decode_s", format!("{:.1}", t0.elapsed().as_secs_f64()));

    // frames 3.. (TAEHV warm-up), clamp, loop cross-fade of the last K frames into the start
    let skip = tpad - nf;
    let px = |f: usize, i: usize, c: usize| f16_to_f32(video[((skip + f) * 3 + c) * plane + i]).clamp(0.0, 1.0) * 255.0;
    let k = a.xfade.min(nf / 2);
    let mut out_frames: Vec<Vec<u8>> = Vec::new();
    let order: Vec<(usize, Option<(usize, f32)>)> = (0..k)
        .map(|j| (nf - k + j, Some((j, (j + 1) as f32 / (k + 1) as f32))))
        .chain((k..nf - k).map(|f| (f, None)))
        .collect();
    for (f, mix) in order {
        let mut fr = vec![0u8; plane * 3];
        for i in 0..plane {
            for c in 0..3 {
                let v = match mix {
                    Some((j, w)) => (1.0 - w) * px(f, i, c) + w * px(j, i, c),
                    None => px(f, i, c),
                };
                fr[i * 3 + c] = v.round() as u8;
            }
        }
        out_frames.push(fr);
    }
    if a.dump.is_some() {
        dump_bytes(&a.dump, "frames.u8", &out_frames.concat());
    }
    let frame_ms = (1000.0 / a.fps).round() as u32;
    let gif_out = if a.raw {
        // For the app: "CCMAL001", width, height, frame count, frame ms (u32 LE), then RGB frames.
        let raw_out = base.with_extension("rgb");
        let mut bytes = b"CCMAL001".to_vec();
        for v in [iw as u32, ih as u32, out_frames.len() as u32, frame_ms] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        for f in &out_frames {
            bytes.extend_from_slice(f);
        }
        std::fs::write(&raw_out, bytes).map_err(|e| format!("{}: {e}", raw_out.display()))?;
        raw_out
    } else {
        let gif_out = base.with_extension("gif");
        gif::write(&gif_out, iw, ih, &out_frames, (100.0 / a.fps).round() as u16)?;
        gif_out
    };
    let ff = if a.raw { None } else { a.ffmpeg.clone().or_else(|| which("ffmpeg.exe")) };
    if let Some(ff) = ff {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mp4 = base.with_extension("mp4");
        let child = Command::new(&ff)
            .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{iw}x{ih}"), "-r", &a.fps.to_string(), "-i", "-", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "16"])
            .arg(&mp4)
            .stdin(Stdio::piped())
            .spawn();
        if let Ok(mut c) = child {
            if let Some(si) = c.stdin.as_mut() {
                let _ = si.write_all(&out_frames.concat());
            }
            drop(c.stdin.take());
            let _ = c.wait();
        }
    }
    let loop_s = out_frames.len() as f64 / a.fps;
    put("loop_frames", out_frames.len().to_string());
    put("loop_s", format!("{loop_s:.2}"));
    put("total_s", format!("{:.1}", t_all.elapsed().as_secs_f64()));
    put("pause_total_s", format!("{:.1}", duty.pause));
    put("calls", duty.calls.len().to_string());
    put("call_max_s", format!("{:.2}", duty.calls.iter().cloned().fold(0.0, f64::max)));
    put("vram_gb", format!("{:.3}", gp.peak_local));
    put("shared_gb", format!("{:.3}", gp.peak_shared));
    put("out", json_str(&gif_out.to_string_lossy()));
    let line = format!("{{{}}}", rec.iter().map(|(k, v)| format!("{}: {v}", json_str(k))).collect::<Vec<_>>().join(", "));
    println!("{line}");
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("ai-loop-log.jsonl")) {
            let _ = writeln!(f, "{line}");
        }
    }
    println!("done: {} ({loop_s:.2} s loop) in {:.1} s", gif_out.display(), t_all.elapsed().as_secs_f64());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_uploads_of_a_running_load_are_waited_for() {
        assert_eq!(guard(5.6, 1.4, 13.5, false), Guard::Go);
        assert_eq!(guard(5.63, 2.11, 13.5, true), Guard::Wait);
        // Loaded, and still over: the run ends. So does one over its own VRAM limit at any time.
        assert_eq!(guard(5.63, 2.11, 13.5, false), Guard::End);
        assert_eq!(guard(13.6, 0.5, 13.5, true), Guard::End);
        assert_eq!(guard(13.6, 2.0, 13.5, true), Guard::End);
    }
}
