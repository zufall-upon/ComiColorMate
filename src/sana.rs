//! Native inference for masterofaudio2077/sana-manga-coloring-onnx-int8
//! (Apache-2.0, revision 4ce79a1). The five graphs implement one 20-step sampler.
use super::*;
use std::path::PathBuf;

pub const FIELDS: &[(&str, &[&str])] = &[
    (
        "雰囲気 / Mood",
        &[
            "おまかせ / Auto",
            "穏やか / Calm",
            "緊張 / Tense",
            "ホラー / Horror",
            "悲しみ / Sad",
            "アクション / Action",
            "コミカル / Comical",
            "ロマンチック / Romantic",
            "懐かしい / Nostalgic",
            "神秘的 / Mysterious",
            "明るい / Bright",
            "物憂い / Melancholic",
            "ドラマチック / Dramatic",
        ],
    ),
    ("時間帯 / Time of day", &["おまかせ / Auto", "朝 / Morning", "夜明け / Dawn", "昼 / Day", "夕方 / Evening", "夜 / Night"]),
    (
        "光 / Light",
        &[
            "おまかせ / Auto",
            "柔らかな光 / Soft light",
            "暖かな金色 / Warm gold",
            "中立 / Neutral",
            "強いコントラスト / High contrast",
            "灰青色 / Gray blue",
            "金橙色 / Golden orange",
            "黄橙色 / Yellow orange",
            "涼しい青 / Cool blue",
            "銀色 / Silver",
            "淡く硬い光 / Pale hard light",
            "マゼンタとシアン / Magenta and cyan",
        ],
    ),
    ("彩度 / Saturation", &["おまかせ / Auto", "控えめ / Muted", "標準 / Standard", "鮮やか / Vivid"]),
    (
        "配色 / Palette",
        &[
            "おまかせ / Auto",
            "青灰とくすんだ赤 / Blue gray and dull red",
            "琥珀と茶 / Amber and brown",
            "パステルピンクと青 / Pastel pink and blue",
            "淡いピンクと水色 / Pale pink and light blue",
            "深い青緑と橙 / Deep teal and orange",
            "緑と土色 / Green and earth",
            "緑と茶 / Green and brown",
            "紫と夜の青 / Purple and night blue",
            "紫と濃紺 / Purple and navy",
            "明るい原色 / Bright primaries",
            "鮮やかな赤・青・黄 / Vivid red, blue, yellow",
            "セピアとクリーム / Sepia and cream",
            "焦茶とクリーム / Dark brown and cream",
            "深紅と黒 / Crimson and black",
            "赤と黒 / Red and black",
            "春の緑と空色 / Spring green and sky blue",
            "淡い緑と水色 / Pale green and light blue",
        ],
    ),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options(pub [u8; 5]);
impl Default for Options {
    fn default() -> Self {
        Self([0, 0, 0, 3, 0])
    }
}
impl Options {
    pub fn key(self) -> String {
        self.0.map(|v| v.to_string()).join("-")
    }
    pub fn parse(value: &str) -> Option<Self> {
        let ids: Vec<_> = value
            .split('-')
            .map(str::parse::<u8>)
            .collect::<Result<_, _>>()
            .ok()?;
        let ids: [u8; 5] = ids.try_into().ok()?;
        ids.iter()
            .zip(FIELDS)
            .all(|(&v, (_, labels))| usize::from(v) < labels.len())
            .then_some(Self(ids))
    }
}
pub fn directory(runtime: &Path) -> PathBuf {
    runtime.with_file_name("models").join("sana-4ce79a1-dml")
}
pub fn installed(runtime: &Path) -> bool {
    let root = directory(runtime);
    [
        "encode.onnx",
        "encode.onnx.data",
        "decode.onnx",
        "decode.onnx.data",
        "head.onnx",
        "blocks.onnx",
        "out.onnx",
    ]
    .iter()
    .all(|n| root.join(n).is_file())
}
pub(super) struct Stages {
    pub(super) encode: Owned,
    pub(super) blocks: Owned,
    pub(super) out: Owned,
    pub(super) decode: Owned,
}
pub const CANCELLED: &str = "Sana: page changed";

impl Api {
    fn infer<const N: usize>(
        &self,
        session: &Owned,
        inputs: &[(&CStr, &Owned)],
        outputs: [&CStr; N],
    ) -> Result<[Owned; N], String> {
        let names: Vec<_> = inputs.iter().map(|(n, _)| n.as_ptr()).collect();
        let values: Vec<_> = inputs.iter().map(|(_, v)| v.0).collect();
        let output_names = outputs.map(CStr::as_ptr);
        let mut result = [ptr::null_mut(); N];
        unsafe {
            let status = ort!(self, 9, Run)(
                session.0,
                ptr::null_mut(),
                names.as_ptr(),
                values.as_ptr(),
                values.len(),
                output_names.as_ptr(),
                N,
                result.as_mut_ptr(),
            );
            let release = ort!(self, 96, Release);
            if let Err(e) = self.check(status) {
                for value in result.into_iter().filter(|v| !v.is_null()) {
                    release(value)
                }
                return Err(e);
            }
            Ok(result.map(|value| Owned(value, release)))
        }
    }
    // Run without I/O binding returns the requested outputs in CPU memory.
    fn floats<'a>(&self, value: &'a Owned) -> Result<(Vec<i64>, &'a [f32]), String> {
        unsafe {
            let mut info = ptr::null_mut();
            self.check(ort!(
                self,
                65,
                unsafe extern "system" fn(Handle, OutHandle) -> Status
            )(value.0, &mut info))?;
            let info = Owned(info, ort!(self, 99, Release));
            let mut ty = 0i32;
            self.check(ort!(
                self,
                60,
                unsafe extern "system" fn(Handle, *mut i32) -> Status
            )(info.0, &mut ty))?;
            if ty != 1 {
                return Err("Expected a float Sana tensor".into());
            }
            let mut rank = 0usize;
            self.check(ort!(
                self,
                61,
                unsafe extern "system" fn(Handle, *mut usize) -> Status
            )(info.0, &mut rank))?;
            if rank > 8 {
                return Err("Unexpected Sana tensor rank".into());
            }
            let mut shape = vec![0i64; rank];
            self.check(ort!(
                self,
                62,
                unsafe extern "system" fn(Handle, *mut i64, usize) -> Status
            )(info.0, shape.as_mut_ptr(), rank))?;
            let mut len = 0usize;
            self.check(ort!(
                self,
                64,
                unsafe extern "system" fn(Handle, *mut usize) -> Status
            )(info.0, &mut len))?;
            if len == 0 || len > 268_435_456 {
                return Err("Unexpected Sana tensor size".into());
            }
            let mut p = ptr::null_mut();
            self.check(ort!(
                self,
                51,
                unsafe extern "system" fn(Handle, OutHandle) -> Status
            )(value.0, &mut p))?;
            if p.is_null() {
                return Err("Empty Sana tensor".into());
            }
            Ok((shape, std::slice::from_raw_parts(p.cast(), len)))
        }
    }
}
fn check_cancel(cancel: &dyn Fn() -> bool) -> Result<(), String> {
    if cancel() {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}
impl Engine {
    pub fn sana_colorize(
        &self,
        frame: &Frame,
        options: Options,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Frame, String> {
        let (w, h) = validate_frame(frame)?;
        // Bound the long edge for unusually thin clipped browser images.
        let scale = (512. / w.min(h) as f64).min(1536. / w.max(h) as f64);
        let snap = |n| ((n as f64 * scale / 32.).round().max(1.) as usize) * 32;
        let (sw, sh) = (snap(w), snap(h));
        check_cancel(cancel)?;
        if self
            .sessions
            .borrow()
            .as_ref()
            .is_none_or(|s| s.gpu && s.sana_size != (sw, sh))
        {
            self.sessions.take();
            let load = |index| {
                Sessions::load(
                    &self.api,
                    &self.env,
                    &self.dir,
                    Model::Sana,
                    index,
                    (sw, sh),
                    self.v6,
                )
            };
            let sessions = match self.gpu_index {
                Some(i) => load(Some(i)).or_else(|why| {
                    self.fallback.replace(Some(why));
                    load(None)
                })?,
                None => load(None)?,
            };
            self.sessions.replace(Some(sessions));
        }
        let plane = sw * sh;
        let gray: Vec<u8> = frame
            .rgb
            .chunks_exact(3)
            .map(|p| {
                ((299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]) + 500)
                    / 1000) as u8
            })
            .collect();
        let gray = image::GrayImage::from_raw(frame.width, frame.height, gray)
            .ok_or("Invalid Sana image")?;
        let small = image::imageops::resize(
            &gray,
            sw as u32,
            sh as u32,
            image::imageops::FilterType::Triangle,
        );
        let channel: Vec<f32> = small.iter().map(|&p| f32::from(p) / 127.5 - 1.).collect();
        let bw = channel.repeat(3);
        let tensor = |data: &[f32], shape: &[i64]| {
            self.api
                .tensor(&self.memory, data.as_ptr().cast_mut(), data.len(), shape)
        };
        let image_tensor = tensor(&bw, &[1, 3, sh as i64, sw as i64])?;
        let lshape = [1, 32, sh as i64 / 32, sw as i64 / 32];
        let len = plane / 32;
        let mut seed = 0x7e91a45fc13d275bu64;
        let mut uniform = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            ((seed >> 40) as f64 + 0.5) / 16777216.
        };
        let mut noise = Vec::with_capacity(len);
        for _ in 0..len / 2 {
            let radius = (-2. * uniform().ln()).sqrt();
            let angle = std::f64::consts::TAU * uniform();
            noise.extend([(radius * angle.cos()) as f32, (radius * angle.sin()) as f32]);
        }
        let mut tags = [0i64; 10];
        for (i, v) in options.0.iter().enumerate() {
            tags[i] = i64::from(*v)
        }
        let tags_tensor = unsafe {
            let mut raw = ptr::null_mut();
            self.api.check(ort!(self.api, 49, MakeTensor)(
                self.memory.0,
                tags.as_mut_ptr().cast(),
                80,
                [2i64, 5].as_ptr(),
                2,
                7,
                &mut raw,
            ))?;
            Owned(raw, ort!(self.api, 96, Release))
        };
        let shifted = |s: f32| 3. * s / (1. + 2. * s);
        let mut sigmas = [0f32; 21];
        for (i, s) in sigmas[..20].iter_mut().enumerate() {
            *s = shifted(1. + (shifted(0.001) - 1.) * (i as f32 / 19.))
        }
        self.with_sessions(|sessions| {
            check_cancel(cancel)?;
            let s = sessions.sana.as_ref().ok_or("Sana model is not loaded")?;
            let [z_bw, feat] =
                self.api
                    .infer(&s.encode, &[(c"bw", &image_tensor)], [c"z_bw", c"feat"])?;
            let duplicate = |v: &Owned| -> Result<_, String> {
                let (mut shape, data) = self.api.floats(v)?;
                if shape.first() != Some(&1) {
                    return Err("Unexpected Sana batch".into());
                }
                shape[0] = 2;
                Ok((shape, data.repeat(2)))
            };
            let (zs, zdata) = duplicate(&z_bw)?;
            let (fs, fdata) = duplicate(&feat)?;
            let z_bw = tensor(&zdata, &zs)?;
            let feat = tensor(&fdata, &fs)?;
            let mut z = noise.clone();
            let mut batch_shape = lshape;
            batch_shape[0] = 2;
            for step in sigmas.windows(2) {
                check_cancel(cancel)?;
                let batch = z.repeat(2);
                let input = tensor(&batch, &batch_shape)?;
                let ts = [step[0] * 1000.; 2];
                let t = tensor(&ts, &[2])?;
                let [h0, enc, temb, emb_t] = self.api.infer(
                    &sessions.page,
                    &[
                        (c"z_t", &input),
                        (c"z_bw", &z_bw),
                        (c"feat", &feat),
                        (c"t", &t),
                        (c"tag_ids", &tags_tensor),
                    ],
                    [c"h0", c"enc", c"temb", c"emb_t"],
                )?;
                let [hn] = self.api.infer(
                    &s.blocks,
                    &[
                        (c"h0", &h0),
                        (c"feat", &feat),
                        (c"enc", &enc),
                        (c"temb", &temb),
                    ],
                    [c"hn"],
                )?;
                let [vel] = self.api.infer(
                    &s.out,
                    &[(c"hn", &hn), (c"emb_t", &emb_t), (c"feat", &feat)],
                    [c"velocity"],
                )?;
                let (_, v) = self.api.floats(&vel)?;
                if v.len() != 2 * len {
                    return Err("Unexpected Sana velocity".into());
                }
                let (cond, uncond) = v.split_at(len);
                for i in 0..len {
                    z[i] += (step[1] - step[0]) * (uncond[i] + 2. * (cond[i] - uncond[i]));
                }
            }
            check_cancel(cancel)?;
            let latent = tensor(&z, &lshape)?;
            let ink = tensor(&[1.], &[1])?;
            let [rgb] = self.api.infer(
                &s.decode,
                &[(c"z", &latent), (c"bw", &image_tensor), (c"ink", &ink)],
                [c"rgb"],
            )?;
            let (_, result) = self.api.floats(&rgb)?;
            if result.len() != 3 * plane || result.iter().any(|v| !v.is_finite()) {
                return Err("Invalid Sana output".into());
            }
            let xs = axis(sw, w);
            let ys = axis(sh, h);
            let mut rgb = Vec::with_capacity(frame.rgb.len());
            for (y, &sy) in ys.iter().enumerate() {
                for (x, &sx) in xs.iter().enumerate() {
                    let pix = |off| bilinear(sx, sy, |i, j| result[off + j * sw + i]) * 255.;
                    let (r, g, b) = (pix(0), pix(plane), pix(2 * plane));
                    let detail =
                        f32::from(gray.as_raw()[y * w + x]) - (r * 0.299 + g * 0.587 + b * 0.114);
                    rgb.extend([r, g, b].map(|v| (v + detail).round().clamp(0., 255.) as u8));
                }
            }
            Ok(Frame {
                width: frame.width,
                height: frame.height,
                rgb,
            })
        })
    }
}
