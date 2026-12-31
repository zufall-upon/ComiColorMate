//! Stage 2: RT-DETRv4-X Manga109-s, static INT8 (1280 px like the GPU pack,
//! or 640 px for speed; about 90 MB each), on the CPU.
//! The same pre/post-processing lives in ccm-motion-core::rtdetr; this crate
//! only owns the ONNX Runtime session, so Windows can swap in DirectML and
//! Android NNAPI/XNNPACK without touching the motion logic.
pub mod ort;

use ccm_motion_core::expression::{self, Scores, Tagger};
use ccm_motion_core::img::{Filter, Mask, Plane, Rgb};
use ccm_motion_core::sfx::{self, LetterDetector, Letters};
use ccm_motion_core::{frame::Luma, rtdetr, Detections, PeopleDetector};
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
pub use ort::Device;


/// One model's session. A DirectML session that cannot be created, or that
/// fails while running, is opened again on the CPU and the reason is kept
/// in `fallback` for the log.
/// Marks an error from a GPU that was reset or removed (driver timeout, sleep,
/// driver update), as opposed to a model DirectML can't run.
pub const DEVICE_LOST: &str = "GPU lost: ";

/// DXGI_ERROR_DEVICE_REMOVED / HUNG / RESET / DRIVER_INTERNAL_ERROR.
pub fn device_lost(error: &str) -> bool {
    let e = error.to_ascii_uppercase();
    e.starts_with(DEVICE_LOST.to_ascii_uppercase().as_str())
        || ["887A0005", "887A0006", "887A0007", "887A0020", "DEVICE_REMOVED", "DEVICEREMOVED", "DEVICE_HUNG", "DEVICE_RESET"]
            .iter()
            .any(|code| e.contains(code))
}

struct Net {
    // Fields drop in this order: the session before the environment, and the
    // library (api) last, so no release call runs into an unloaded DLL.
    session: ort::Owned,
    memory: ort::Owned,
    _env: ort::Owned,
    api: ort::Api,
    model: PathBuf,
    threads: i32,
    lean: bool,
    device: Device,
    _dims: Vec<(CString, i64)>,
    fallback: Option<String>,
}

impl Net {
    fn open(library: &str, model: &Path, threads: i32, lean: bool, device: Device, disable_fusion: bool,
            dims: &[(&CStr, i64)]) -> Result<Self, String> {
        let api = ort::Api::load(library)?;
        let env = api.env()?;
        let memory = api.memory()?;
        let mut fallback = None;
        let mut used = device;
        let session = match api.session_on(&env, model, threads, lean, device, disable_fusion, dims) {
            Ok(session) => session,
            Err(e) if device != Device::Cpu && !device_lost(&e) => {
                fallback = Some(e);
                used = Device::Cpu;
                api.session_on(&env, model, threads, lean, Device::Cpu, false, &[])?
            }
            Err(e) => return Err(e),
        };
        Ok(Self {
            session,
            memory,
            _env: env,
            api,
            model: model.to_owned(),
            threads,
            lean,
            device: used,
            _dims: dims.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect(),
            fallback,
        })
    }
    fn run(&mut self, mut call: impl FnMut(&ort::Api, &ort::Owned, &ort::Owned) -> Result<(), String>) -> Result<(), String> {
        match call(&self.api, &self.session, &self.memory) {
            // A lost GPU is not a model DirectML can't run: the CPU would carry
            // the full-size models for the rest of the session. Stop instead;
            // the caller drops this session and the next page opens a new one.
            Err(e) if self.device != Device::Cpu && device_lost(&e) => Err(format!("{DEVICE_LOST}{e}")),
            Err(e) if self.device != Device::Cpu => {
                self.session = self.api.session_on(&self._env, &self.model, self.threads, self.lean, Device::Cpu, false, &[])?;
                self.device = Device::Cpu;
                self.fallback = Some(e);
                call(&self.api, &self.session, &self.memory)
            }
            other => other,
        }
    }
}

/// What each model ended up on, and why a DirectML model moved to the CPU.
pub trait Placement {
    fn device(&self) -> Device;
    fn take_fallback(&mut self) -> Option<String>;
}
macro_rules! placement {
    ($t:ty) => {
        impl Placement for $t {
            fn device(&self) -> Device {
                self.net.device
            }
            fn take_fallback(&mut self) -> Option<String> {
                self.net.fallback.take()
            }
        }
    };
}

/// RT-DETRv4-X Manga109-s: the INT8 graph on the CPU, or the GPU pack's
/// FP32 graph (model-dml.onnx) on DirectML. Same inputs and outputs.
pub struct RtDetr {
    net: Net,
    size: usize,
    pub threshold: f32,
    name: &'static str,
}

impl RtDetr {
    pub fn open(library: &str, model: &Path, size: usize, threads: i32, lean: bool) -> Result<Self, String> {
        Self::open_on(library, model, size, threads, lean, Device::Cpu)
    }
    pub fn open_on(library: &str, model: &Path, size: usize, threads: i32, lean: bool, device: Device) -> Result<Self, String> {
        let net = Net::open(library, model, threads, lean, device, false, &[(c"N", 1)])?;
        let name = if model.to_string_lossy().contains("int8") { "rtdetr-int8" } else { "rtdetr" };
        Ok(Self { net, size, threshold: 0.35, name })
    }
}
placement!(RtDetr);

impl RtDetr {
    /// One run of the model on `page` as it is.
    fn look(&mut self, page: &Luma) -> Result<Detections, String> {
        const Q: usize = 300;
        let images = rtdetr::input(page, self.size);
        let sizes = rtdetr::target_size(page).to_vec();
        let (mut labels, mut boxes, mut scores) = (vec![0i64; Q], vec![0f32; Q * 4], vec![0f32; Q]);
        let s = self.size as i64;
        self.net.run(|api, session, memory| {
            let (mut images, mut sizes) = (images.clone(), sizes.clone());
            api.run_typed(
                session,
                memory,
                &mut [(c"images", &[1, 3, s, s], ort::Data::F32(&mut images)), (c"orig_target_sizes", &[1, 2], ort::Data::I64(&mut sizes))],
                &mut [
                    (c"labels", &[1, Q as i64], ort::Data::I64(&mut labels)),
                    (c"boxes", &[1, Q as i64, 4], ort::Data::F32(&mut boxes)),
                    (c"scores", &[1, Q as i64], ort::Data::F32(&mut scores)),
                ],
            )
        })?;
        Ok(rtdetr::decode(&labels, &boxes, &scores, self.threshold))
    }
}

impl PeopleDetector for RtDetr {
    fn name(&self) -> &str {
        self.name
    }
    fn finds_layout(&self) -> bool {
        true
    }
    fn detect(&mut self, page: &Luma) -> Result<Detections, String> {
        let mut found = match rtdetr::doubled(page) {
            None => self.look(page)?,
            Some((pair, width)) => {
                let mut found = rtdetr::single(self.look(&pair)?, width);
                if rtdetr::unsure(&found) {
                    let (parts, below) = rtdetr::halves(page);
                    rtdetr::surer(&mut found, &self.look(&parts)?, width, below);
                }
                found
            }
        };
        if self.size == 640 {
            rtdetr::grown(&mut found, page);
        }
        Ok(found)
    }
}

/// SmilingWolf wd-swinv2-tagger-v3 (Apache-2.0): dynamic INT8 on the CPU,
/// or the GPU pack's FP32 graph on DirectML. The expression of each seen
/// face, batched per panel like the GPU worker.
pub struct WdTagger {
    net: Net,
    tags: std::collections::HashMap<String, usize>,
    classes: usize,
    /// Largest batch per run (memory grows with it).
    pub batch: usize,
}

impl WdTagger {
    pub const SIZE: usize = 448;

    pub fn open(library: &str, model: &Path, tags_csv: &Path, threads: i32, lean: bool) -> Result<Self, String> {
        Self::open_on(library, model, tags_csv, threads, lean, Device::Cpu)
    }
    pub fn open_on(library: &str, model: &Path, tags_csv: &Path, threads: i32, lean: bool, device: Device) -> Result<Self, String> {
        let text = std::fs::read_to_string(tags_csv).map_err(|e| format!("{}: {e}", tags_csv.display()))?;
        let mut tags = std::collections::HashMap::new();
        let mut header: Option<usize> = None;
        let mut classes = 0;
        for line in text.lines() {
            let cols: Vec<&str> = line.split(',').collect();
            match header {
                None => header = Some(cols.iter().position(|c| *c == "name").ok_or("selected_tags.csv: no name column")?),
                Some(n) => {
                    if let Some(name) = cols.get(n) {
                        tags.entry(name.to_string()).or_insert(classes);
                    }
                    classes += 1;
                }
            }
        }
        let net = Net::open(library, model, threads, lean, device, false, &[])?;
        Ok(Self { net, tags, classes, batch: 4 })
    }
    /// How many tags the model knows: one probability each.
    pub fn classes(&self) -> usize {
        self.classes
    }
    /// The probabilities of `names` out of one face's.
    pub fn pick(&self, all: &[f32], names: &[&str]) -> Scores {
        Scores(names.iter().filter_map(|n| Some((n.to_string(), *all.get(*self.tags.get(*n)?)?))).collect())
    }
}
placement!(WdTagger);

impl Tagger for WdTagger {
    fn scores(&mut self, crops: &[Rgb], names: &[&str]) -> Result<Vec<Scores>, String> {
        let s = Self::SIZE;
        let wanted: Vec<(&str, usize)> = names.iter().filter_map(|n| self.tags.get(*n).map(|i| (*n, *i))).collect();
        let mut out = Vec::with_capacity(crops.len());
        for chunk in crops.chunks(self.batch.max(1)) {
            let n = chunk.len();
            let mut input = Vec::with_capacity(n * s * s * 3);
            for c in chunk {
                expression::tagger_input(c, s, &mut input);
            }
            let mut probs = vec![0f32; n * self.classes];
            let classes = self.classes as i64;
            self.net.run(|api, session, memory| {
                let mut input = input.clone();
                api.run_typed(
                    session,
                    memory,
                    &mut [(c"input", &[n as i64, s as i64, s as i64, 3], ort::Data::F32(&mut input))],
                    &mut [(c"output", &[n as i64, classes], ort::Data::F32(&mut probs))],
                )
            })?;
            for row in probs.chunks(self.classes) {
                out.push(Scores(wanted.iter().map(|(name, i)| (name.to_string(), row[*i])).collect()));
            }
        }
        Ok(out)
    }
}

/// Koharu layout (RF-DETR, Apache-2.0): text, onomatopoeia and balloons.
/// The bundled graph is the 768 px INT8 detector, whose glyph masks come
/// from the ink; the GPU pack's 1296 px graph runs with its mask head, as
/// the Python worker did.
pub struct Koharu {
    net: Net,
    head: Option<Net>,
    pub size: usize,
    pub threshold: f32,
    name: &'static str,
}

impl Koharu {
    pub fn open(library: &str, model: &Path, threads: i32, lean: bool) -> Result<Self, String> {
        let net = Net::open(library, model, threads, lean, Device::Cpu, false, &[])?;
        Ok(Self { net, head: None, size: 768, threshold: 0.35, name: "koharu-layout-768-int8" })
    }
    /// koharu-layout-highres-dml.onnx (1296 px) and its mask head.
    pub fn open_highres(library: &str, model: &Path, head: &Path, threads: i32, device: Device) -> Result<Self, String> {
        // Fused, the DirectML partition keeps every attention chunk alive at once.
        let net = Net::open(library, model, threads, false, device, true, &[])?;
        let head = Net::open(library, head, threads, false, device, false, &[])?;
        Ok(Self { net, head: Some(head), size: 1296, threshold: 0.35, name: "koharu-layout-highres" })
    }
    pub fn head_fallback(&mut self) -> Option<String> {
        self.head.as_mut().and_then(|h| h.fallback.take())
    }
}
placement!(Koharu);

impl LetterDetector for Koharu {
    fn name(&self) -> &str {
        self.name
    }
    fn detect(&mut self, page: &Rgb) -> Result<Letters, String> {
        const Q: usize = 300;
        const C: usize = 5;
        let s = self.size as i64;
        let input = sfx::koharu_input(page, self.size);
        let (mut dets, mut labels) = (vec![0f32; Q * 4], vec![0f32; Q * C]);
        let Some(head) = self.head.as_mut() else {
            self.net.run(|api, session, memory| {
                let mut input = input.clone();
                api.run_typed(
                    session,
                    memory,
                    &mut [(c"input", &[1, 3, s, s], ort::Data::F32(&mut input))],
                    &mut [(c"dets", &[1, Q as i64, 4], ort::Data::F32(&mut dets)), (c"labels", &[1, Q as i64, C as i64], ort::Data::F32(&mut labels))],
                )
            })?;
            return Ok(sfx::koharu_decode(page, &dets, &labels, C, self.threshold));
        };
        // The highres graph: 108x108 features (1296 / 12), 256 channels.
        let g = (self.size / 12) as i64;
        let mut spatial = vec![0f32; (256 * g * g) as usize];
        let mut query = vec![0f32; Q * 256];
        self.net.run(|api, session, memory| {
            let mut input = input.clone();
            api.run_typed(
                session,
                memory,
                &mut [(c"pixel_values", &[1, 3, s, s], ort::Data::F32(&mut input))],
                &mut [
                    (c"pred_logits", &[1, Q as i64, C as i64], ort::Data::F32(&mut labels)),
                    (c"pred_boxes", &[1, Q as i64, 4], ort::Data::F32(&mut dets)),
                    (c"spatial_features", &[1, 256, g, g], ort::Data::F32(&mut spatial)),
                    (c"query_features", &[1, Q as i64, 256], ort::Data::F32(&mut query)),
                ],
            )
        })?;
        let traced = sfx::koharu_traced(&dets, &labels, C, self.threshold);
        if traced.is_empty() {
            return Ok(sfx::koharu_decode(page, &dets, &labels, C, self.threshold));
        }
        // DirectML prepares the head again for each query count; padding to a
        // power of two keeps it to a few shapes.
        let mut bucket = 8;
        while bucket < traced.len() {
            bucket *= 2;
        }
        let mut queries = vec![0f32; bucket * 256];
        for (k, &i) in traced.iter().enumerate() {
            queries[k * 256..(k + 1) * 256].copy_from_slice(&query[i * 256..(i + 1) * 256]);
        }
        let side = (g * 3) as usize;
        let mut masks = vec![0f32; bucket * side * side];
        head.run(|api, session, memory| {
            let (mut spatial, mut queries) = (spatial.clone(), queries.clone());
            api.run_typed(
                session,
                memory,
                &mut [
                    (c"spatial_features", &[1, 256, g, g], ort::Data::F32(&mut spatial)),
                    (c"query_features", &[1, bucket as i64, 256], ort::Data::F32(&mut queries)),
                ],
                &mut [(c"mask_logits", &[1, bucket as i64, side as i64, side as i64], ort::Data::F32(&mut masks))],
            )
        })?;
        let (width, height) = (page.w, page.h);
        Ok(sfx::koharu_decode_with(page, &dets, &labels, C, self.threshold, &mut |i, (x0, y0, bw, bh)| {
            let k = traced.iter().position(|&t| t == i)?;
            let grid = &masks[k * side * side..(k + 1) * side * side];
            Some(grid_mask(grid, side, width, height, (x0 as usize, y0 as usize, bw as usize, bh as usize)))
        }))
    }
}

/// inference.LayoutDetector: the page-wide mask grid cut to the box.
fn grid_mask(grid: &[f32], side: usize, width: usize, height: usize, (x0, y0, bw, bh): (usize, usize, usize, usize)) -> Mask {
    let (x1, y1) = (x0 + bw, y0 + bh);
    let gx0 = x0 * side / width;
    let gy0 = y0 * side / height;
    let gx1 = (gx0 + 1).max((x1 * side).div_ceil(width)).min(side);
    let gy1 = (gy0 + 1).max((y1 * side).div_ceil(height)).min(side);
    let (cw, ch) = (gx1.saturating_sub(gx0).max(1), gy1.saturating_sub(gy0).max(1));
    let mut cells = Plane::new(cw, ch, 0.);
    for y in 0..ch {
        for x in 0..cw {
            let (gx, gy) = ((gx0 + x).min(side - 1), (gy0 + y).min(side - 1));
            cells.v[y * cw + x] = if grid[gy * side + gx] > 0. { 255. } else { 0. };
        }
    }
    let fw = ((cw as f64) * width as f64 / side as f64).round().max(1.) as usize;
    let fh = ((ch as f64) * height as f64 / side as f64).round().max(1.) as usize;
    let full = cells.resize(fw, fh, Filter::Bilinear, None, true);
    let ox = (x0 as f64 - gx0 as f64 * width as f64 / side as f64).round() as i64;
    let oy = (y0 as f64 - gy0 as f64 * height as f64 / side as f64).round() as i64;
    Mask::from_fn(bw, bh, |x, y| {
        let (fx, fy) = (ox + x as i64, oy + y as i64);
        fx >= 0 && fy >= 0 && (fx as usize) < full.w && (fy as usize) < full.h && full.at(fx as usize, fy as usize) > 127.
    })
}

/// skytnt/anime-seg ISNet (Apache-2.0), from the GPU pack: soft character
/// silhouettes, as the Python worker made them.
pub struct IsNet {
    net: Net,
}

impl IsNet {
    pub const SIZE: usize = 1024;
    pub fn open(library: &str, model: &Path, threads: i32, device: Device) -> Result<Self, String> {
        Ok(Self { net: Net::open(library, model, threads, false, device, false, &[])? })
    }
}
placement!(IsNet);

impl ccm_motion_core::silhouette::Segmenter for IsNet {
    fn segment(&mut self, image: &Rgb) -> Result<Vec<f32>, String> {
        let s = Self::SIZE;
        let (w, h) = (image.w, image.h);
        if w == 0 || h == 0 {
            return Ok(Vec::new());
        }
        let scale = s as f64 / w.max(h) as f64;
        let nw = ((w as f64 * scale).round() as usize).clamp(1, s);
        let nh = ((h as f64 * scale).round() as usize).clamp(1, s);
        let small = image.resize(nw, nh, Filter::Bilinear, None);
        let mut input = vec![0f32; 3 * s * s];
        for y in 0..nh {
            for x in 0..nw {
                let p = &small.px[3 * (y * nw + x)..][..3];
                for c in 0..3 {
                    input[c * s * s + y * s + x] = p[c] as f32 / 255.;
                }
            }
        }
        let mut mask = vec![0f32; s * s];
        self.net.run(|api, session, memory| {
            let mut input = input.clone();
            api.run_typed(
                session,
                memory,
                &mut [(c"img", &[1, 3, s as i64, s as i64], ort::Data::F32(&mut input))],
                &mut [(c"mask", &[1, 1, s as i64, s as i64], ort::Data::F32(&mut mask))],
            )
        })?;
        let mut cut = Plane::new(nw, nh, 0.);
        for y in 0..nh {
            for x in 0..nw {
                cut.v[y * nw + x] = (mask[y * s + x].clamp(0., 1.) * 255.).trunc();
            }
        }
        let full = cut.resize(w, h, Filter::Bilinear, None, true);
        Ok(full.v.iter().map(|v| v / 255.).collect())
    }
}

#[cfg(test)]
mod device_tests {
    #[test]
    fn device_lost_is_told_apart_from_unsupported_models() {
        assert!(super::device_lost("ExecutionProvider.cpp(946) Exception(4) tid(1) 887A0005 The GPU device instance has been suspended."));
        assert!(super::device_lost("DmlFusedNode_0_0 ... 887a0006"));
        assert!(!super::device_lost("Non-zero status code returned while running Resize node. NOT_IMPLEMENTED"));
    }
}
