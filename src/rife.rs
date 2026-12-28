//! The in-between motion of the AI parts from RIFE (Practical-RIFE, MIT; the
//! weights of 4.22 lite, exported with tools/rife/export.py to give the motion
//! field at the middle time instead of the picture). For each pair of
//! neighbouring frames it gives the motion that interp::Flow carries, finer and
//! truer than the block matching (which missed a head that changed as it moved,
//! and the playback then laid two faces over each other).
//!
//! The model is `rife/rife-flow.onnx` next to the exe; without it the block
//! matching stays. DirectML while the GPU is the app's own; while it is lent to
//! the AI tool (AniSora generating, or its worker kept warm) the CPU does it, so
//! nothing is added to the VRAM the 12 GB cards are short of.
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ccm_motion_ort::ort::{Api, Owned};
use ccm_motion_ort::Device;

/// The longest side the frames are given to RIFE at (the motion is kept on a
/// grid 4 times coarser, like the block matching's).
const SIDE: usize = 384;
const CELL: usize = 4;

static RUNTIME: Mutex<Option<PathBuf>> = Mutex::new(None);
static SESSION: Mutex<Option<Rife>> = Mutex::new(None);
static DEVICE: Mutex<Device> = Mutex::new(Device::Dml(0));

struct Rife {
    session: Owned,
    memory: Owned,
    _env: Owned,
    api: Api,
    device: Device,
}

// The session is used under the mutex only.
unsafe impl Send for Rife {}

/// Where the app's ONNX Runtime and DirectML are (app::run).
pub fn set_runtime(runtime: &Path) {
    *RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(runtime.to_path_buf());
}

/// The GPU chosen in the settings ("cpu" and a GPU that is not there: the CPU).
pub fn set_device(key: &str) {
    *DEVICE.lock().unwrap_or_else(|e| e.into_inner()) = crate::gpu::inference_adapter(key).map_or(Device::Cpu, |(index, _)| Device::Dml(index));
}

fn model() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.parent()?.join("rife").join("rife-flow.onnx");
    path.is_file().then_some(path)
}

pub fn installed() -> bool {
    model().is_some()
}

static LAST_ON_CPU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether the last part's RIFE ran on the CPU (the GPU lent, or no DirectML).
pub fn last_on_cpu() -> bool {
    LAST_ON_CPU.load(std::sync::atomic::Ordering::Relaxed)
}

use std::sync::atomic::{AtomicBool, Ordering};
/// A DirectML session is open (or opening): the GPU is not to be lent yet.
static ON_GPU: AtomicBool = AtomicBool::new(false);
/// When a lend last asked for the GPU (release_gpu): RIFE stays off it for 2 s,
/// until the lend has begun (crate::gpu::lent covers it from then on).
static HELD: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// Whether RIFE has to keep off the GPU now (lent, or a lend asking for it).
pub fn held() -> bool {
    crate::gpu::lent() || HELD.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(2))
}

/// Before the GPU is lent: asks RIFE off it, and whether it is off now (an idle
/// DirectML session goes at once; one in use goes after its pair, within tens of
/// milliseconds). Called again on the next tick until true, so the AI tool never
/// starts while RIFE still holds VRAM.
pub fn release_gpu() -> bool {
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    if let Ok(mut slot) = SESSION.try_lock() {
        if slot.as_ref().is_some_and(|r| r.device != Device::Cpu) {
            *slot = None;
        }
        if slot.is_none() || slot.as_ref().is_some_and(|r| r.device == Device::Cpu) {
            ON_GPU.store(false, Ordering::Relaxed);
        }
    }
    !ON_GPU.load(Ordering::Relaxed)
}

fn open(device: Device) -> Result<Rife, String> {
    let runtime = RUNTIME.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("no runtime")?;
    let model = model().ok_or("no model")?;
    #[cfg(windows)]
    if device != Device::Cpu {
        crate::engine::pin_directml(&runtime)?;
    }
    let api = Api::load(&runtime.join("onnxruntime.dll").to_string_lossy())?;
    let env = api.env()?;
    let memory = api.memory()?;
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 8)) as i32;
    let session = api.session_on(&env, &model, threads, true, device, false, &[])?;
    Ok(Rife { session, memory, _env: env, api, device })
}

/// BGRA (w x h) to planar RGB 0..1 at (tw x th), bilinear.
fn planar(bgra: &[u8], w: usize, h: usize, tw: usize, th: usize) -> Vec<f32> {
    let mut out = vec![0f32; 3 * tw * th];
    let (sx, sy) = (w as f32 / tw as f32, h as f32 / th as f32);
    for y in 0..th {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0., (h - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..tw {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0., (w - 1) as f32);
            let (x0, tx) = (fx as usize, fx.fract());
            let x1 = (x0 + 1).min(w - 1);
            for c in 0..3 {
                // BGRA: R is byte 2.
                let p = |xx: usize, yy: usize| f32::from(bgra[(yy * w + xx) * 4 + 2 - c]);
                let top = p(x0, y0) + tx * (p(x1, y0) - p(x0, y0));
                let bottom = p(x0, y1) + tx * (p(x1, y1) - p(x0, y1));
                out[c * tw * th + y * tw + x] = (top + ty * (bottom - top)) / 255.;
            }
        }
    }
    out
}

/// The motion fields of a looping part (frame i to i + 1, the last to the first),
/// as interp::flows gives them; None without the model or when RIFE fails.
/// `say`: a line for the log.
/// `stop`: looked at before each pair (the page turned: no more work for this part).
pub fn flows(frames: &[Vec<u8>], w: usize, h: usize, say: &dyn Fn(String), stop: &dyn Fn() -> bool) -> Option<Vec<crate::interp::Flow>> {
    let n = frames.len();
    if n < 2 || w < 32 || h < 32 || frames.iter().any(|f| f.len() != w * h * 4) || !installed() {
        return None;
    }
    let started = std::time::Instant::now();
    let mut chosen = *DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    let k = (SIDE as f32 / w.max(h) as f32).min(1.);
    // RIFE's smallest grid is 32 px.
    let up = |v: usize| (((v as f32 * k) / 32.).round() as usize * 32).max(64);
    let (tw, th) = (up(w), up(h));
    let inputs: Vec<Vec<f32>> = frames.iter().map(|f| planar(f, w, h, tw, th)).collect();
    let mut slot = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(n);
    let mut flow = vec![0f32; 4 * tw * th];
    let mut mask = vec![0f32; tw * th];
    let shape = [1i64, 3, th as i64, tw as i64];
    let (shape4, shape1) = ([1i64, 4, th as i64, tw as i64], [1i64, 1, th as i64, tw as i64]);
    for i in 0..n {
        if stop() {
            if slot.as_ref().is_some_and(|r| r.device != Device::Cpu) {
                *slot = None;
            }
            ON_GPU.store(false, Ordering::Relaxed);
            return None;
        }
        // The GPU lent meanwhile, or about to be: off DirectML before the next pair.
        let mut want = if held() { Device::Cpu } else { chosen };
        if slot.as_ref().is_none_or(|r| r.device != want) {
            *slot = None;
            ON_GPU.store(want != Device::Cpu, Ordering::Relaxed);
            // Asked off the GPU between the two lines above (release_gpu saw ON_GPU still false).
            if want != Device::Cpu && held() {
                want = Device::Cpu;
                ON_GPU.store(false, Ordering::Relaxed);
            }
            *slot = match open(want).or_else(|e| if want == Device::Cpu { Err(e) } else { open(Device::Cpu) }) {
                Ok(r) => {
                    ON_GPU.store(r.device != Device::Cpu, Ordering::Relaxed);
                    if want != Device::Cpu && r.device == Device::Cpu {
                        // DirectML cannot be opened: not tried again at every pair.
                        chosen = Device::Cpu;
                    }
                    Some(r)
                }
                Err(e) => {
                    ON_GPU.store(false, Ordering::Relaxed);
                    say(format!("AIループ: RIFEを使えません（{e}）。前の中割りにします"));
                    return None;
                }
            };
        }
        let r = slot.as_ref().unwrap();
        let ran = r.api.run(&r.session, &r.memory,
            &[(c"img0" as &CStr, &shape[..], &inputs[i][..]), (c"img1", &shape[..], &inputs[(i + 1) % n][..])],
            &mut [(c"flow", &shape4[..], &mut flow[..]), (c"mask", &shape1[..], &mut mask[..])]);
        if let Err(e) = ran {
            say(format!("AIループ: RIFEが失敗しました（{e}）。前の中割りにします"));
            *slot = None;
            ON_GPU.store(false, Ordering::Relaxed);
            return None;
        }
        // The whole move between the frames: (middle to the next) - (middle to this one),
        // averaged over cells of CELL x CELL, in the part's pixels.
        let (gw, gh) = (tw / CELL, th / CELL);
        let (fx, fy) = (w as f32 / tw as f32, h as f32 / th as f32);
        let plane = tw * th;
        let mut v = vec![[0f32; 2]; gw * gh];
        for gy in 0..gh {
            for gx in 0..gw {
                let (mut sx, mut sy) = (0f32, 0f32);
                for y in gy * CELL..(gy + 1) * CELL {
                    for x in gx * CELL..(gx + 1) * CELL {
                        let j = y * tw + x;
                        sx += flow[2 * plane + j] - flow[j];
                        sy += flow[3 * plane + j] - flow[plane + j];
                    }
                }
                let cells = (CELL * CELL) as f32;
                v[gy * gw + gx] = [sx / cells * fx, sy / cells * fy];
            }
        }
        out.push(crate::interp::Flow::grid(gw, gh, (w as f32 / gw as f32, h as f32 / gh as f32), v));
    }
    let device = slot.as_ref().map(|r| r.device);
    LAST_ON_CPU.store(device == Some(Device::Cpu), std::sync::atomic::Ordering::Relaxed);
    // A DirectML session is not kept for later: the VRAM is the AI tool's to take.
    if device != Some(Device::Cpu) {
        *slot = None;
    }
    ON_GPU.store(false, Ordering::Relaxed);
    say(format!("AIループ: RIFEの中割り {}組 {:.2}秒（{}、{}x{}）", n, started.elapsed().as_secs_f32(),
        if device == Some(Device::Cpu) { "CPU" } else { "DirectML" }, tw, th));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half of the saved frames of a real loop (RIFE_FRAMES: a folder of PNGs, an even
    /// number of them) hidden and made again from their neighbours, as the playback mixes
    /// them (window_motion::blend_ai): time and distance from the hidden frames, for the
    /// cross-fade, the block matching and RIFE. Needs rife/ next to the test exe and the
    /// app's runtime in RIFE_RUNTIME.
    #[test]
    #[ignore = "needs RIFE_FRAMES, RIFE_RUNTIME and rife/rife-flow.onnx next to the test"]
    fn hidden_frames_come_back() {
        let Some(dir) = std::env::var_os("RIFE_FRAMES").map(PathBuf::from) else { return };
        set_runtime(Path::new(&std::env::var_os("RIFE_RUNTIME").expect("RIFE_RUNTIME")));
        set_device(crate::gpu::AUTO);
        assert!(installed());
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png")).collect();
        files.sort();
        let (mut w, mut h) = (0, 0);
        let all: Vec<Vec<u8>> = files.iter().map(|p| {
            let i = image::open(p).unwrap().to_rgb8();
            (w, h) = (i.width() as usize, i.height() as usize);
            i.pixels().flat_map(|p| [p[2], p[1], p[0], 255]).collect()
        }).collect();
        let shown: Vec<Vec<u8>> = all.iter().step_by(2).cloned().collect();
        let say = |line: String| eprintln!("{line}");
        let away = |flows: Option<&[crate::interp::Flow]>| -> (f64, f64) {
            let (mut sum, mut worst) = (0f64, 0f64);
            for (i, a) in shown.iter().enumerate() {
                let (b, truth) = (&shown[(i + 1) % shown.len()], &all[2 * i + 1]);
                let mut square = 0f64;
                for y in 0..h {
                    for x in 0..w {
                        let v = flows.map_or([0., 0.], |f| f[i].at(x as f32 + 0.5, y as f32 + 0.5));
                        let at = |s: f32| {
                            let sx = ((x as f32 + s * v[0]).round().max(0.) as usize).min(w - 1);
                            let sy = ((y as f32 + s * v[1]).round().max(0.) as usize).min(h - 1);
                            (sy * w + sx) * 4
                        };
                        let (p, q, r) = (at(-0.5), at(0.5), (y * w + x) * 4);
                        for c in 0..3 {
                            let mixed = (f64::from(a[p + c]) + f64::from(b[q + c])) / 2.;
                            square += (mixed - f64::from(truth[r + c])).powi(2);
                        }
                    }
                }
                let mean = square / (w * h * 3) as f64;
                sum += mean;
                worst = worst.max(mean);
            }
            let db = |m: f64| 10. * (255. * 255. / m.max(1e-9)).log10();
            (db(sum / shown.len() as f64), db(worst))
        };
        let report = |name: &str, flows: Option<&[crate::interp::Flow]>| {
            let (mean, worst) = away(flows);
            eprintln!("{name}: {mean:.2} dB, worst frame {worst:.2} dB");
        };
        eprintln!("{} frames {w}x{h}, half of them hidden", all.len());
        report("cross-fade", None);
        let t = std::time::Instant::now();
        let blocks = crate::interp::flows(&shown, w, h);
        eprintln!("block matching: {:.2} s", t.elapsed().as_secs_f32());
        report("block matching", Some(&blocks));
        for _ in 0..2 {
            let flows = flows(&shown, w, h, &say, &|| false).unwrap();
            assert!(!last_on_cpu());
            report("RIFE, DirectML", Some(&flows));
        }
        let lease = crate::gpu::lend();
        let flows = flows(&shown, w, h, &say, &|| false).unwrap();
        assert!(last_on_cpu());
        report("RIFE, CPU", Some(&flows));
        drop(lease);
        // The frames' times from their motion (interp::retime): every hidden frame made
        // at its own time between its neighbours, along the motion between them.
        let motion = crate::interp::motion(&super::flows(&all, w, h, &say, &|| false).unwrap());
        eprintln!("motion of each step: {}", motion.iter().map(|m| format!("{m:.2}")).collect::<Vec<_>>().join(" "));
        let times = crate::interp::retime(&motion);
        assert_eq!(times.len(), all.len() + 1);
        let ways: Vec<f32> = (0..shown.len()).map(|i| (times[2 * i + 1] - times[2 * i]) / (times[2 * i + 2] - times[2 * i])).collect();
        eprintln!("hidden frames' ways: {}", ways.iter().map(|t| format!("{t:.2}")).collect::<Vec<_>>().join(" "));
        let timed = |flows: Option<&[crate::interp::Flow]>| {
            let mut sum = 0f64;
            for (i, a) in shown.iter().enumerate() {
                let (b, truth, t) = (&shown[(i + 1) % shown.len()], &all[2 * i + 1], ways[i]);
                let mut square = 0f64;
                for y in 0..h {
                    for x in 0..w {
                        let v = flows.map_or([0., 0.], |f| f[i].at(x as f32 + 0.5, y as f32 + 0.5));
                        let at = |s: f32| {
                            let sx = ((x as f32 + s * v[0]).round().max(0.) as usize).min(w - 1);
                            let sy = ((y as f32 + s * v[1]).round().max(0.) as usize).min(h - 1);
                            (sy * w + sx) * 4
                        };
                        let (p, q, r) = (at(-t), at(1. - t), (y * w + x) * 4);
                        for c in 0..3 {
                            let mixed = f64::from(a[p + c]) * f64::from(1. - t) + f64::from(b[q + c]) * f64::from(t);
                            square += (mixed - f64::from(truth[r + c])).powi(2);
                        }
                    }
                }
                sum += square / (w * h * 3) as f64;
            }
            10. * (255. * 255. / (sum / shown.len() as f64)).log10()
        };
        eprintln!("timed cross-fade: {:.2} dB, timed RIFE: {:.2} dB", timed(None), timed(Some(&flows)));
        // The page turned: stops before the first pair; a lend is asked for: off the GPU at once.
        assert!(super::flows(&all, w, h, &say, &|| true).is_none());
        assert!(release_gpu());
        // A lend asked for in the middle: RIFE leaves the GPU within a pair and goes on on the CPU.
        std::thread::scope(|s| {
            std::thread::sleep(std::time::Duration::from_millis(2100));
            let work = s.spawn(|| super::flows(&all, w, h, &|line| eprintln!("{line}"), &|| false).is_some());
            while !ON_GPU.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let t = std::time::Instant::now();
            while !release_gpu() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let lease = crate::gpu::lend();
            eprintln!("off the GPU {} ms after a lend asked", t.elapsed().as_millis());
            assert!(work.join().unwrap() && last_on_cpu());
            drop(lease);
        });
    }
}
