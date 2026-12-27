//! The fast AniSora path for an installed anisora-pack-1, made on this PC from the
//! pack's own weights: the FFN weights repacked for the Vulkan FFN (ccm-ffn.dll, two
//! files of 1.59 GB) and its stage graphs (shipped in tools/anisora-fast). The pack's
//! own files are not changed; the result is the pack's "hybrid" folder.
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

/// The 4-bit weights of anisora-pack-1 (one file shared by all its graphs).
const WEIGHTS: &str = "stack_w_bs32_lx.bin";
const WEIGHTS_LEN: u64 = 9_095_102_464;
const BLOCK_DATA: &str = "block.onnx.data";
/// (file, rows N, columns K, offset of the 4-bit values, offset of the fp16 scales, SHA-256).
const FFN: [(&str, usize, usize, u64, u64, &str); 2] = [
    ("ffn-up.q4", 13824, 5120, 5_908_529_152, 7_324_106_752, "f89aa2db7888d630acce44a811979f7f9b2da2feff9522f7bcc2dd3f01148f1d"),
    ("ffn-down.q4", 5120, 13824, 7_502_168_064, 8_917_745_664, "1c0188d5ed2814ba5b62dac27db71212ebf26f1b2ae35e6531cf34b8a1b7aaa2"),
];
const LAYERS: usize = 40;
const FFN_LEN: u64 = 1_592_524_800;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// No AniSora pack installed.
    NoPack,
    Off,
    /// Being made (per mille).
    Making(u16),
    On,
    Failed(String),
}

pub fn pack_dir(data: &Path) -> PathBuf {
    data.join(crate::ai_loop::Model::AniSora.directory())
}

fn assets() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("tools").join("anisora-fast"))
}

/// The fast files are in place (the worker uses them on a card with 16 GB or more, or 12).
pub fn ready(data: &Path) -> bool {
    let h = pack_dir(data).join("hybrid");
    let len = |name: &str| std::fs::metadata(h.join(name)).map_or(0, |m| m.len());
    FFN.iter().all(|f| len(f.0) == FFN_LEN) && len(WEIGHTS) == WEIGHTS_LEN && h.join("stack_960_prefix.onnx").is_file()
}

pub fn status(data: &Path) -> Status {
    let pack = pack_dir(data);
    if !pack.join("manifest.txt").is_file() || std::fs::metadata(pack.join(WEIGHTS)).map_or(0, |m| m.len()) != WEIGHTS_LEN {
        Status::NoPack
    } else if ready(data) {
        Status::On
    } else {
        Status::Off
    }
}

pub struct Task {
    pub progress: Arc<AtomicU16>,
    pub done: std::sync::mpsc::Receiver<Result<(), String>>,
}

pub fn start(data: &Path) -> Task {
    let (progress, (tx, done)) = (Arc::new(AtomicU16::new(0)), std::sync::mpsc::channel());
    let (pack, shown) = (pack_dir(data), Arc::clone(&progress));
    let data = data.to_path_buf();
    std::thread::spawn(move || {
        clean(&data);
        let tmp = pack.join(format!("hybrid-make-{}", std::process::id()));
        let result = assets().ok_or_else(|| "tools folder".to_owned()).and_then(|a| make(&pack, &tmp, &a, &shown));
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        let _ = tx.send(result);
    });
    Task { progress, done }
}

/// Removes what an app that was closed or killed in the middle left behind
/// ("hybrid-make-PID", "hybrid-delete-PID", up to 3.2 GB each). The pack's own files in
/// there are hard links: the pack keeps them.
pub fn clean(data: &Path) {
    let Ok(list) = std::fs::read_dir(pack_dir(data)) else { return };
    for entry in list.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(leftover) else { continue };
        // Another copy of the app may be making one right now.
        if pid != std::process::id() && !running(pid) && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The process a leftover folder was named after.
fn leftover(name: &str) -> Option<u32> {
    name.strip_prefix("hybrid-make-").or_else(|| name.strip_prefix("hybrid-delete-"))?.parse().ok()
}

fn running(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    // SAFETY: the handle is only waited on and closed.
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
                let _ = CloseHandle(h);
                alive
            }
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

/// The stage graphs shipped with the app, checked against their list: (name, contents).
fn graphs(assets: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let list = std::fs::read_to_string(assets.join("files.sha256")).map_err(|e| format!("tools/anisora-fast: {e}"))?;
    list.lines().filter(|l| !l.trim().is_empty()).map(|line| {
        let (hash, name) = line.split_once("  ").ok_or("tools/anisora-fast/files.sha256")?;
        let bytes = std::fs::read(assets.join(name)).map_err(|e| format!("{name}: {e}"))?;
        if hex(&sha256(&bytes)) != hash.trim() {
            return Err(format!("{name}: damaged"));
        }
        Ok((name.to_owned(), bytes))
    }).collect()
}

/// Gives fast files made by an earlier version the graphs that came since (0.5 MB; the
/// weights stay as they are). What cannot be written now is tried at the next start: the
/// worker runs with the older graphs too.
pub fn refresh(data: &Path) -> Result<(), String> {
    if !ready(data) {
        return Ok(());
    }
    add_graphs(&pack_dir(data).join("hybrid"), &graphs(&assets().ok_or("tools folder")?)?)
}

fn add_graphs(hybrid: &Path, graphs: &[(String, Vec<u8>)]) -> Result<(), String> {
    for (name, bytes) in graphs {
        let file = hybrid.join(name);
        if std::fs::read(&file).is_ok_and(|old| old == *bytes) {
            continue;
        }
        // Whole or not at all: the worker may start at any moment.
        let new = hybrid.join(format!("{name}.{}.new", std::process::id()));
        let written = std::fs::write(&new, bytes).and_then(|_| std::fs::rename(&new, &file));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&new);
            return Err(format!("{name}: {e}"));
        }
    }
    Ok(())
}

fn make(pack: &Path, tmp: &Path, assets: &Path, progress: &AtomicU16) -> Result<(), String> {
    // The two weight files, and room to go on with.
    let need = 2 * FFN_LEN + 400_000_000;
    if crate::ai_cache::free_bytes(pack).is_some_and(|free| free < need) {
        return Err(crate::i18n::tr("ディスクの空きが足りません（約3.6GB必要です）").to_string());
    }
    let graphs = graphs(assets)?;
    let _ = std::fs::remove_dir_all(tmp);
    std::fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    // The graphs read the weights beside them: the pack's own files, linked (no copy).
    for name in [WEIGHTS, BLOCK_DATA] {
        std::fs::hard_link(pack.join(name), tmp.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    for (name, bytes) in &graphs {
        std::fs::write(tmp.join(name), bytes).map_err(|e| format!("{name}: {e}"))?;
    }
    let mut weights = std::fs::File::open(pack.join(WEIGHTS)).map_err(|e| format!("{WEIGHTS}: {e}"))?;
    for (done, &(name, n, k, values, scales, want)) in FFN.iter().enumerate() {
        let file = std::fs::File::create(tmp.join(name)).map_err(|e| format!("{name}: {e}"))?;
        let mut out = std::io::BufWriter::with_capacity(1 << 22, file);
        let mut hash = Sha256::new();
        let blocks = n * k / 32;
        let (mut q, mut s, mut blk) = (vec![0u8; blocks * 16], vec![0u8; blocks * 2], vec![0u8; blocks * 18]);
        for layer in 0..LAYERS {
            let mut read = |at: u64, buf: &mut [u8]| {
                weights.seek(SeekFrom::Start(at)).and_then(|_| weights.read_exact(buf)).map_err(|e| format!("{WEIGHTS}: {e}"))
            };
            read(values + (layer * blocks * 16) as u64, &mut q)?;
            read(scales + (layer * blocks * 2) as u64, &mut s)?;
            repack(&q, &s, &mut blk);
            hash.update(&blk);
            out.write_all(&blk).map_err(|e| format!("{name}: {e}"))?;
            progress.store(((done * LAYERS + layer + 1) * 1000 / (FFN.len() * LAYERS)) as u16, Ordering::Relaxed);
        }
        out.flush().map_err(|e| format!("{name}: {e}"))?;
        if hex(&hash.finish()) != want {
            return Err(format!("{name}: the pack's weights differ from anisora-pack-1"));
        }
    }
    drop(weights);
    let dest = pack.join("hybrid");
    if dest.exists() {
        remove(&dest)?;
    }
    std::fs::rename(tmp, &dest).map_err(|e| format!("hybrid: {e}"))
}

/// One layer: the pack's 4-bit values (16 bytes a block of 32) and fp16 scales into
/// ggml Q4_0 blocks (scale, then 16 bytes with values j and j + 16 sharing a byte).
fn repack(q: &[u8], s: &[u8], blk: &mut [u8]) {
    for (b, out) in blk.chunks_exact_mut(18).enumerate() {
        out[..2].copy_from_slice(&s[b * 2..b * 2 + 2]);
        let v = &q[b * 16..b * 16 + 16];
        for j in 0..8 {
            let (lo, hi) = (v[j], v[j + 8]);
            out[2 + 2 * j] = (lo & 15) | ((hi & 15) << 4);
            out[3 + 2 * j] = (lo >> 4) | (hi & 0xf0);
        }
    }
}

/// Moved aside first: a worker still holding a file keeps it, and nothing is half deleted.
fn remove(dir: &Path) -> Result<(), String> {
    let trash = dir.with_file_name(format!("hybrid-delete-{}", std::process::id()));
    std::fs::rename(dir, &trash).map_err(|e| format!("hybrid: {e}"))?;
    let _ = std::fs::remove_dir_all(&trash);
    Ok(())
}

/// Back to the usual path: the made folder goes (the pack itself stays).
pub fn undo(data: &Path) -> Result<(), String> {
    let dir = pack_dir(data).join("hybrid");
    if dir.exists() { remove(&dir) } else { Ok(()) }
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finish()
}

pub(crate) struct Sha256 {
    state: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    pub(crate) fn new() -> Self {
        Self {
            state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            buf: Vec::with_capacity(64),
            len: 0,
        }
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.buf.is_empty() {
            let take = (64 - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == 64 {
                let block: [u8; 64] = self.buf[..].try_into().unwrap();
                self.block(&block);
                self.buf.clear();
            }
        }
        let mut chunks = data.chunks_exact(64);
        for c in &mut chunks {
            self.block(c.try_into().unwrap());
        }
        self.buf.extend_from_slice(chunks.remainder());
    }

    fn block(&mut self, c: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(c[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = self.state;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(Self::K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (s, x) in self.state.iter_mut().zip(v) {
            *s = s.wrapping_add(x);
        }
    }

    pub(crate) fn finish(mut self) -> [u8; 32] {
        let bits = self.len * 8;
        let mut tail = vec![0x80u8];
        while (self.buf.len() + tail.len()) % 64 != 56 {
            tail.push(0);
        }
        tail.extend_from_slice(&bits.to_be_bytes());
        let len = self.len;
        self.update(&tail);
        self.len = len;
        let mut out = [0u8; 32];
        for (i, s) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&s.to_be_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_values() {
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        let long = vec![b'a'; 1000];
        let mut h = Sha256::new();
        for c in long.chunks(7) {
            h.update(c);
        }
        assert_eq!(h.finish(), sha256(&long));
    }

    /// CCM_FAST_PACK=<a copy of an anisora-pack-1 folder, made of hard links> cargo test -- --ignored
    #[test]
    #[ignore]
    fn makes_the_fast_files_from_a_real_pack() {
        let Some(pack) = std::env::var_os("CCM_FAST_PACK").map(PathBuf::from) else { return };
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools").join("anisora-fast");
        let tmp = pack.join("hybrid-make-test");
        make(&pack, &tmp, &assets, &AtomicU16::new(0)).unwrap();
        assert!(pack.join("hybrid").join("ffn-up.q4").is_file());
    }

    #[test]
    fn cleans_up_only_what_a_gone_app_left() {
        let data = std::env::temp_dir().join(format!("ccm-fast-clean-{}", std::process::id()));
        let pack = pack_dir(&data);
        let (gone, own) = (4_000_000_000u32, std::process::id());
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join(WEIGHTS), b"weights").unwrap();
        let folders = [format!("hybrid-make-{gone}"), format!("hybrid-delete-{gone}"), format!("hybrid-make-{own}"),
            "hybrid".to_owned(), "hybrid-make-test".to_owned()];
        for f in &folders {
            std::fs::create_dir_all(pack.join(f)).unwrap();
            std::fs::hard_link(pack.join(WEIGHTS), pack.join(f).join(WEIGHTS)).unwrap();
        }
        clean(&data);
        let left: Vec<bool> = folders.iter().map(|f| pack.join(f).exists()).collect();
        let weights = std::fs::read(pack.join(WEIGHTS)).unwrap();
        std::fs::remove_dir_all(&data).unwrap();
        assert_eq!(left, [false, false, true, true, true]);
        assert_eq!(weights, b"weights");
    }

    #[test]
    fn the_shipped_graphs_match_their_list() {
        let list = graphs(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tools").join("anisora-fast")).unwrap();
        let has = |n: &str| list.iter().any(|(name, _)| name == n);
        assert!(has("keys_text.onnx") && has("keys_image.onnx"));
        for l in [960, 1568, 2888, 3168] {
            assert!(["prefix", "prefix-kv", "middle", "suffix"].iter().all(|s| has(&format!("stack_{l}_{s}.onnx"))), "{l}");
        }
    }

    #[test]
    fn new_graphs_join_older_fast_files() {
        let dir = std::env::temp_dir().join(format!("ccm-fast-graphs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [("same.onnx", "same"), ("old.onnx", "old"), ("ffn-up.q4", "weights")] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let graphs = [("same.onnx", "same"), ("old.onnx", "newer"), ("added.onnx", "added")].map(|(n, b)| (n.to_owned(), b.as_bytes().to_vec()));
        add_graphs(&dir, &graphs).unwrap();
        let mut now: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten()
            .map(|e| (e.file_name().into_string().unwrap(), std::fs::read_to_string(e.path()).unwrap())).collect();
        now.sort();
        std::fs::remove_dir_all(&dir).unwrap();
        let want = [("added.onnx", "added"), ("ffn-up.q4", "weights"), ("old.onnx", "newer"), ("same.onnx", "same")];
        assert_eq!(now, want.map(|(n, b)| (n.to_owned(), b.to_owned())));
    }

    #[test]
    fn repack_pairs_value_j_with_value_j_plus_16() {
        let q: Vec<u8> = (0..16).map(|i| (i as u8) | ((15 - i as u8) << 4)).collect();
        let mut blk = vec![0u8; 18];
        repack(&q, &[0x34, 0x12], &mut blk);
        assert_eq!(&blk[..2], &[0x34, 0x12]);
        // byte 2: low nibble of value 0 (q[0] & 15 = 0) and of value 8 (q[8] & 15 = 8).
        assert_eq!(blk[2], 0x80);
        // byte 3: high nibble of q[0] (15) low, high nibble of q[8] (7) high.
        assert_eq!(blk[3], 0x7f);
    }
}