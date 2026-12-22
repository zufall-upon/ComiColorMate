//! AniSora's VAE in half precision, its 3x3x3 convolutions done as 3x3 ones: about four times as
//! fast as the pack's own graphs and 3 GB of VRAM less (RX 6950 XT, 2026-12-22). The graphs are
//! built in (../vae, made by make.py there); the weights are read from the pack's files and
//! converted in memory, so nothing is downloaded or written.
use crate::ort::{Api, Handle, Owned, F16, F32};
use crate::pack::{f16_to_f32, f32_to_f16};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Half precision was not enough on this machine: the pack's own graphs from now on.
static FULL_ONLY: AtomicBool = AtomicBool::new(false);

/// CCM_VAE_FULL=1 asks for the pack's own graphs, to compare with.
pub fn wanted() -> bool {
    !FULL_ONLY.load(Ordering::Relaxed) && std::env::var_os("CCM_VAE_FULL").is_none()
}

/// The graph for the first frame and the one for the frames after it.
pub struct Pair {
    pub first: Owned,
    pub next: Owned,
    /// They take and give half precision.
    pub half: bool,
}

const GRAPHS: [(&str, &[u8]); 4] = [
    ("venc_e0a.onnx", include_bytes!("../vae/venc_e0a.onnx")),
    ("venc_e2.onnx", include_bytes!("../vae/venc_e2.onnx")),
    ("vdec_g0a.onnx", include_bytes!("../vae/vdec_g0a.onnx")),
    ("vdec_g2.onnx", include_bytes!("../vae/vdec_g2.onnx")),
];
/// "graph weight" lines.
const WEIGHTS: &str = include_str!("../vae/weights.txt");
/// A weight with this ending is the pack's (out, in, 3, 3, 3) as (out, 3 in, 3, 3).
const FLAT: &str = "_c2";

/// The fast version of one of the pack's VAE files, as an ONNX model in memory.
pub fn model(pack: &Path, name: &str) -> Result<Vec<u8>, String> {
    let graph = GRAPHS.iter().find(|g| g.0 == name).ok_or("no such VAE graph")?.1;
    let stem = name.trim_end_matches(".onnx");
    let wanted: Vec<&str> = WEIGHTS.lines().filter_map(|l| l.split_once(' ')).filter(|l| l.0 == stem).map(|l| l.1.trim()).collect();
    let file = std::fs::read(pack.join(name)).map_err(|e| format!("{name}: {e}"))?;
    with_weights(graph, &file, &wanted).map_err(|e| format!("{name}: {e}"))
}

pub fn load(api: &Api, env: &Owned, pack: &Path, first: &str, next: &str, dml: Option<i32>, stop: impl Fn() -> Result<(), String>) -> Result<Pair, String> {
    let open = |name| api.session_of(env, name, &model(pack, name)?, dml, false, 4);
    let first = open(first)?;
    stop()?;
    Ok(Pair { first, next: open(next)?, half: true })
}

// ---- just enough protobuf: a model is ModelProto { graph = 7 }, GraphProto { initializer = 5 },
// TensorProto { dims = 1, data_type = 2, name = 8, raw_data = 9 }

fn varint(b: &mut &[u8]) -> Result<u64, String> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let (&x, rest) = b.split_first().ok_or("cut short")?;
        *b = rest;
        v |= ((x & 0x7f) as u64) << shift;
        if x & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("bad number".into())
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// A field's number, its value when it is a number, its bytes when it has them.
type Field<'a> = (u64, u64, &'a [u8]);

fn field<'a>(b: &mut &'a [u8]) -> Result<Option<Field<'a>>, String> {
    if b.is_empty() {
        return Ok(None);
    }
    let key = varint(b)?;
    let len = match key & 7 {
        0 => return Ok(Some((key >> 3, varint(b)?, &[]))),
        1 => 8,
        2 => usize::try_from(varint(b)?).map_err(|_| "bad length")?,
        5 => 4,
        _ => return Err("not an ONNX file".into()),
    };
    if len > b.len() {
        return Err("cut short".into());
    }
    let (value, rest) = b.split_at(len);
    *b = rest;
    Ok(Some((key >> 3, 0, value)))
}

struct Tensor<'a> {
    name: &'a [u8],
    dims: Vec<usize>,
    /// Little-endian f32.
    data: &'a [u8],
}

/// The f32 tensors stored in a model.
fn tensors(mut model: &[u8]) -> Result<Vec<Tensor<'_>>, String> {
    let mut out = Vec::new();
    while let Some((n, _, mut graph)) = field(&mut model)? {
        if n != 7 {
            continue;
        }
        while let Some((n, _, mut t)) = field(&mut graph)? {
            if n != 5 {
                continue;
            }
            let (mut tensor, mut kind) = (Tensor { name: &[], dims: Vec::new(), data: &[] }, 0);
            while let Some((n, v, mut b)) = field(&mut t)? {
                match n {
                    1 if b.is_empty() => tensor.dims.push(v as usize),
                    1 => while !b.is_empty() { tensor.dims.push(varint(&mut b)? as usize) },
                    2 => kind = v,
                    8 => tensor.name = b,
                    9 => tensor.data = b,
                    _ => {}
                }
            }
            if kind == F32 as u64 {
                out.push(tensor);
            }
        }
    }
    Ok(out)
}

/// `graph` with these weights of the pack's file `source` put in, in half precision.
fn with_weights(graph: &[u8], source: &[u8], wanted: &[&str]) -> Result<Vec<u8>, String> {
    let own = tensors(source)?;
    // Heads of the new tensors, and which of the pack's each is.
    let mut parts = Vec::with_capacity(wanted.len());
    let mut total = 0;
    for name in wanted {
        let flat = name.strip_suffix(FLAT);
        let t = own.iter().find(|t| t.name == flat.unwrap_or(name).as_bytes()).ok_or_else(|| format!("{name} is missing"))?;
        let count = t.dims.iter().try_fold(1usize, |a, &d| a.checked_mul(d)).filter(|&n| n > 0 && n.checked_mul(4) == Some(t.data.len()));
        let count = count.ok_or_else(|| format!("{name}: unexpected size"))?;
        let dims = match (flat, &t.dims[..]) {
            (None, d) => d.to_vec(),
            (Some(_), &[o, i, 3, 3, 3]) => vec![o, 3 * i, 3, 3],
            _ => return Err(format!("{name}: unexpected shape")),
        };
        let mut head = Vec::new();
        for d in dims {
            head.push(1 << 3);
            put_varint(&mut head, d as u64);
        }
        head.extend([2 << 3, F16 as u8, 8 << 3 | 2]);
        put_varint(&mut head, name.len() as u64);
        head.extend(name.as_bytes());
        head.push(9 << 3 | 2);
        put_varint(&mut head, 2 * count as u64);
        let mut start = vec![5 << 3 | 2];
        put_varint(&mut start, (head.len() + 2 * count) as u64);
        start.extend(head);
        total += start.len() + 2 * count;
        parts.push((start, t, count, flat.is_some()));
    }
    // A message in two pieces is the two put together: the graph, then one with only weights.
    let mut out = Vec::with_capacity(graph.len() + 11 + total);
    out.extend(graph);
    out.push(7 << 3 | 2);
    put_varint(&mut out, total as u64);
    let base = out.len();
    out.resize(base + total, 0);
    let mut room = &mut out[base..];
    std::thread::scope(|s| {
        for (start, t, count, flat) in parts {
            let (head, rest) = room.split_at_mut(start.len());
            head.copy_from_slice(&start);
            let (data, rest) = rest.split_at_mut(2 * count);
            room = rest;
            let (rows, inputs) = (t.dims.first().copied().unwrap_or(1), t.dims.get(1).copied().unwrap_or(1));
            // Large ones by a few threads, small ones right here.
            let each = if to_threads(count) { rows.div_ceil(4) } else { rows } * (count / rows);
            for (to, from) in data.chunks_mut(2 * each).zip(t.data.chunks(4 * each)) {
                let mut work = move || if flat { flatten(to, from, inputs) } else { halve(to, from) };
                if to_threads(count) { s.spawn(work); } else { work() }
            }
        }
    });
    Ok(out)
}

fn to_threads(count: usize) -> bool {
    count > 200_000
}

fn halve(to: &mut [u8], from: &[u8]) {
    for (y, x) in to.chunks_exact_mut(2).zip(from.chunks_exact(4)) {
        y.copy_from_slice(&f32_to_f16(f32::from_le_bytes([x[0], x[1], x[2], x[3]])).to_le_bytes());
    }
}

/// (out, in, 3, 3, 3) to (out, 3 x in, 3, 3): the three frames one after the other.
fn flatten(to: &mut [u8], from: &[u8], inputs: usize) {
    for (to, from) in to.chunks_exact_mut(2 * inputs * 27).zip(from.chunks_exact(4 * inputs * 27)) {
        for frame in 0..3 {
            for i in 0..inputs {
                halve(&mut to[2 * 9 * (frame * inputs + i)..][..2 * 9], &from[4 * 9 * (3 * i + frame)..][..4 * 9]);
            }
        }
    }
}

/// Numbers handed to a VAE or filled by it, in the precision it uses.
pub enum Host {
    Full(Vec<f32>),
    Half(Vec<u16>),
}

impl Host {
    pub fn new(v: Vec<f32>, half: bool) -> Self {
        if half { Self::Half(v.into_iter().map(f32_to_f16).collect()) } else { Self::Full(v) }
    }
    pub fn empty(n: usize, half: bool) -> Self {
        if half { Self::Half(vec![0; n]) } else { Self::Full(vec![0.; n]) }
    }
    /// A tensor over these numbers, for reading only.
    pub fn input(&self, api: &Api, cpu: &Owned, shape: &[i64]) -> Result<Owned, String> {
        match self {
            Self::Full(v) => api.tensor(cpu, v.as_ptr().cast(), v.len() * 4, shape, F32),
            Self::Half(v) => api.tensor(cpu, v.as_ptr().cast(), v.len() * 2, shape, F16),
        }
    }
    /// A tensor over these numbers, to be filled.
    pub fn output(&mut self, api: &Api, cpu: &Owned, shape: &[i64]) -> Result<Owned, String> {
        match self {
            Self::Full(v) => api.tensor(cpu, v.as_mut_ptr() as Handle, v.len() * 4, shape, F32),
            Self::Half(v) => api.tensor(cpu, v.as_mut_ptr() as Handle, v.len() * 2, shape, F16),
        }
    }
    /// The numbers; an error when half precision was not enough for them.
    pub fn read(&self) -> Result<std::borrow::Cow<'_, [f32]>, String> {
        match self {
            Self::Full(v) => Ok(v.as_slice().into()),
            Self::Half(v) if v.iter().any(|h| h & 0x7c00 == 0x7c00) => {
                FULL_ONLY.store(true, Ordering::Relaxed);
                Err("the fast VAE gave no valid number; the next run uses the pack's own".into())
            }
            Self::Half(v) => Ok(v.iter().map(|&h| f16_to_f32(h)).collect::<Vec<_>>().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(field: u8, body: &[u8]) -> Vec<u8> {
        let mut m = vec![field << 3 | 2];
        put_varint(&mut m, body.len() as u64);
        m.extend(body);
        m
    }
    fn weight(name: &str, dims: &[usize], v: &[f32]) -> Vec<u8> {
        let mut t = Vec::new();
        for &d in dims {
            t.push(8);
            put_varint(&mut t, d as u64);
        }
        t.extend([16, 1]);
        t.extend(message(8, name.as_bytes()));
        t.extend(message(9, &v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()));
        message(5, &t)
    }
    /// The tensors of a finished model: name, dims, values.
    fn read(mut m: &[u8]) -> Vec<(String, Vec<usize>, Vec<f32>)> {
        let mut out = Vec::new();
        while let Some((n, _, mut g)) = field(&mut m).unwrap() {
            while let Some((k, _, mut t)) = field(&mut g).unwrap() {
                assert_eq!((n, k), (7, 5));
                let mut x = (String::new(), Vec::new(), Vec::new());
                while let Some((k, v, b)) = field(&mut t).unwrap() {
                    match k {
                        1 => x.1.push(v as usize),
                        2 => assert_eq!(v, F16 as u64),
                        8 => x.0 = String::from_utf8(b.to_vec()).unwrap(),
                        9 => x.2 = b.chunks_exact(2).map(|h| f16_to_f32(u16::from_le_bytes([h[0], h[1]]))).collect(),
                        _ => panic!("field {k}"),
                    }
                }
                out.push(x);
            }
        }
        out
    }

    #[test]
    fn weights_go_in_by_name_and_flattened() {
        let (o, i) = (5, 2);
        let conv: Vec<f32> = (0..o * i * 27).map(|v| v as f32).collect();
        let source = message(7, &[weight("bias", &[3], &[0.5, -2., 1.]), weight("w", &[o, i, 3, 3, 3], &conv)].concat());
        let made = read(&with_weights(&[], &source, &["w_c2", "bias"]).unwrap());
        assert_eq!(made[1], ("bias".into(), vec![3], vec![0.5, -2., 1.]));
        assert_eq!((made[0].0.as_str(), &made[0].1[..]), ("w_c2", &[o, 3 * i, 3, 3][..]));
        for a in 0..o {
            for f in 0..3 {
                for b in 0..i {
                    for k in 0..9 {
                        assert_eq!(made[0].2[((a * 3 + f) * i + b) * 9 + k], conv[((a * i + b) * 3 + f) * 9 + k]);
                    }
                }
            }
        }
    }

    #[test]
    fn a_large_weight_is_whole_across_threads() {
        let v: Vec<f32> = (0..300 * 1001).map(|v| (v % 2000) as f32 - 1000.).collect();
        let source = message(7, &weight("m", &[1001, 300], &v));
        assert!(to_threads(v.len()));
        assert_eq!(read(&with_weights(&[], &source, &["m"]).unwrap())[0].2, v);
    }

    #[test]
    fn another_pack_or_a_broken_file_is_an_error() {
        let w = weight("w", &[2, 3], &[0.; 6]);
        let good = message(7, &w);
        assert!(with_weights(&[], &good, &["w"]).is_ok());
        for (source, name) in [
            (good.clone(), "x"),                                   // not there
            (good.clone(), "w_c2"),                                // not a 3x3x3 convolution
            (message(7, &weight("w", &[2, 4], &[0.; 6])), "w"),    // the size does not fit
            (message(7, &weight("w", &[0, 4], &[])), "w"),
            (good[..good.len() - 3].to_vec(), "w"),
            (b"version https://git-lfs".to_vec(), "w"),
        ] {
            assert!(with_weights(&[], &source, &[name]).is_err(), "{name}");
        }
    }

    #[test]
    fn every_graph_lists_its_weights() {
        for (name, graph) in GRAPHS {
            let stem = name.trim_end_matches(".onnx");
            let listed = WEIGHTS.lines().filter(|l| l.split(' ').next() == Some(stem)).count();
            assert!(listed > 50 && !graph.is_empty(), "{name}: {listed}");
        }
    }

    #[test]
    fn what_half_precision_cannot_hold_is_an_error() {
        assert_eq!(Host::new(vec![0.5, -1.], true).read().unwrap()[..], [0.5, -1.]);
        for bad in [f32::NAN, f32::INFINITY, 1e6] {
            assert!(Host::new(vec![0., bad], true).read().is_err());
        }
    }

    /// With the installed pack: the fast graphs answer as the pack's own do, on the CPU.
    /// CCM_ANISORA_PACK and CCM_ORT_DIR (the folder of onnxruntime.dll) say where they are.
    #[test]
    #[ignore = "needs the AniSora pack and ONNX Runtime"]
    fn fast_graphs_answer_as_the_pack_does() {
        let dir = |v: &str| std::path::PathBuf::from(std::env::var(v).unwrap());
        let (pack, api) = (dir("CCM_ANISORA_PACK"), Api::load(&dir("CCM_ORT_DIR")).unwrap());
        let (env, cpu) = (api.env().unwrap(), api.cpu_memory().unwrap());
        let (h, w) = (64, 48);
        for (first, next, x, y, sizes, caches) in [
            ("venc_e0a.onnx", "venc_e2.onnx", c"x", c"z", [[3, 1, h, w], [16, 1, h / 8, w / 8], [3, 4, h, w], [16, 1, h / 8, w / 8]], 24),
            ("vdec_g0a.onnx", "vdec_g2.onnx", c"z", c"video", [[16, 1, h / 8, w / 8], [3, 1, h, w], [16, 1, h / 8, w / 8], [3, 4, h, w]], 32),
        ] {
            let started = std::time::Instant::now();
            model(&pack, first).and(model(&pack, next)).unwrap();
            println!("{first}: both made in {:.2} s", started.elapsed().as_secs_f64());
            let started = std::time::Instant::now();
            let fast = load(&api, &env, &pack, first, next, None, || Ok(())).unwrap();
            println!("{first}: loaded in {:.2} s", started.elapsed().as_secs_f64());
            let slow = Pair { first: api.session(&env, &pack.join(first), None, true, 4).unwrap(), next: api.session(&env, &pack.join(next), None, true, 4).unwrap(), half: false };
            let names = |p: &str| (0..caches).map(|k| std::ffi::CString::new(format!("{p}{k}")).unwrap()).collect::<Vec<_>>();
            let (cin, cout) = (names("c"), names("o"));
            let answers = [&slow, &fast].map(|pair| {
                let mut carried: Vec<Owned> = Vec::new();
                let mut all = Vec::new();
                for step in 0..2 {
                    let session = if step == 0 { &pair.first } else { &pair.next };
                    let (from, to) = (sizes[2 * step], sizes[2 * step + 1]);
                    let shape = |s: [usize; 4]| [1, s[0] as i64, s[1] as i64, s[2] as i64, s[3] as i64];
                    let count = |s: [usize; 4]| s.iter().product::<usize>();
                    let given = Host::new((0..count(from)).map(|v| ((v * 37 % 200) as f32 / 100. - 1.) * 0.8).collect(), pair.half);
                    let mut got = Host::empty(count(to), pair.half);
                    let b = api.binding(session).unwrap();
                    let (gt, yt) = (given.input(&api, &cpu, &shape(from)).unwrap(), got.output(&api, &cpu, &shape(to)).unwrap());
                    api.bind_input(&b, x, &gt).unwrap();
                    for (n, v) in cin.iter().zip(&carried) {
                        api.bind_input(&b, n, v).unwrap();
                    }
                    api.bind_output(&b, y, &yt).unwrap();
                    for n in &cout {
                        api.bind_output_device(&b, n, &cpu).unwrap();
                    }
                    api.run_binding(session, &b).unwrap();
                    carried = api.bound_outputs(&b).unwrap().into_iter().skip(1).collect();
                    all.extend(got.read().unwrap().iter().copied());
                }
                all
            });
            let worst = answers[0].iter().zip(&answers[1]).map(|(a, b)| (a - b).abs()).fold(0., f32::max);
            println!("{first}: largest difference {worst}");
            assert!(worst < 0.1, "{first}: {worst}");
        }
    }
}
