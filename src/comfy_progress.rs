//! How far ComfyUI is with the parts sent to it, from the notices on its WebSocket.
//!
//! One connection serves the whole app, however many bridges have parts there: every
//! connection takes a port of this PC for minutes. It is opened with the first batch and
//! closed soon after the last, for an open one counts as someone using ComfyUI. The
//! notices are for the display only: without them the parts are made just the same.
use crate::comfy::Json;
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Between two tries to connect.
const AGAIN: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 2000 });
/// Kept open so long after the last batch: the next one is often close behind.
const LINGER: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 5000 });
/// Asked for a sign of life this often; gone without one for three times as long.
const PING: Duration = Duration::from_secs(20);

/// The app's name at ComfyUI while it runs: it is told of its own prompts only.
pub fn client() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let part = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        format!("{:016x}{:016x}", part(), part())
    })
}

/// A node whose start says how far the prompt is.
#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
    node: String,
    /// Of the whole, when it starts.
    from: f32,
    /// Seconds it takes until measured (a 7900 XTX, 464 x 336, 49 frames, models loaded).
    usual: f64,
}

/// The stages of a workflow by what its nodes are; the samplers share theirs in the order
/// they feed each other.
pub(crate) fn plan(workflow: &Json) -> Vec<Stage> {
    let Json::Map(nodes) = workflow else { return Vec::new() };
    fn depth(workflow: &Json, node: &Json, left: u8) -> usize {
        let Some(Json::Map(inputs)) = node.get("inputs").filter(|_| left > 0) else { return 0 };
        inputs.iter().filter_map(|(_, v)| workflow.get(v.list()?.first()?.text()?)).map(|n| 1 + depth(workflow, n, left - 1)).max().unwrap_or(0)
    }
    let class = |n: &Json| n.get("class_type").and_then(Json::text).unwrap_or_default().to_owned();
    let mut samplers: Vec<_> = nodes.iter().filter(|(_, n)| class(n).contains("KSampler") || class(n).starts_with("SamplerCustom")).map(|(id, n)| (depth(workflow, n, 24), id)).collect();
    samplers.sort();
    let mut out: Vec<Stage> = nodes.iter().filter_map(|(id, n)| {
        let (from, usual) = match class(n).as_str() {
            "CLIPTextEncode" => (0., 0.85),
            "CCMKeys" => (0.06, 1.8),
            "VAEDecode" | "VAEDecodeTiled" => (0.75, 3.),
            "PreviewImage" | "SaveImage" => (0.95, 0.75),
            _ => return None,
        };
        Some(Stage { node: id.clone(), from, usual })
    }).collect();
    let count = samplers.len() as f32;
    out.extend(samplers.iter().enumerate().map(|(i, (_, id))| Stage { node: (*id).clone(), from: 0.18 + 0.57 * i as f32 / count, usual: 4.3 }));
    out.sort_by(|a, b| a.from.total_cmp(&b.from));
    out
}

/// For the bridge's line to the app.
pub fn plan_text(plan: &[Stage]) -> String {
    plan.iter().map(|s| format!("{}:{:.3}:{}", s.node, s.from, s.usual)).collect::<Vec<_>>().join(",")
}

pub fn parse_plan(text: &str) -> Vec<Stage> {
    text.split(',').filter_map(|s| {
        let mut f = s.rsplitn(3, ':');
        let (usual, from, node) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?.to_owned());
        Some(Stage { node, from, usual })
    }).collect()
}

/// What was heard of one prompt.
#[derive(Default)]
struct Heard {
    plan: Vec<Stage>,
    /// The nodes begun, and when.
    begun: Vec<(String, Instant)>,
    /// Steps of the node begun last, where it has more than one.
    steps: Option<(f32, f32)>,
    done: bool,
    /// The most shown: a run begun anew, or a node used again, does not go back.
    most: f32,
}

impl Heard {
    /// How far it is at `now`. `took`: the seconds a stage took last, by its start.
    fn part(&mut self, now: Instant, took: &mut HashMap<u16, f64>) -> Option<f32> {
        if self.done {
            return Some(1.);
        }
        let key = |s: &Stage| (s.from * 1000.) as u16;
        let stage = |node: &str| self.plan.iter().find(|s| s.node == node);
        let known: Vec<(&Stage, Instant)> = self.begun.iter().filter_map(|(n, t)| Some((stage(n)?, *t))).collect();
        for pair in known.windows(2) {
            if pair[1].0.from > pair[0].0.from {
                took.insert(key(pair[0].0), pair[1].1.duration_since(pair[0].1).as_secs_f64());
            }
        }
        let (stage, since) = *known.last()?;
        let next = self.plan.iter().map(|s| s.from).find(|f| *f > stage.from).unwrap_or(1.);
        let along = match self.steps {
            Some((value, max)) => (value / max).clamp(0., 1.),
            None => (now.duration_since(since).as_secs_f64() / took.get(&key(stage)).copied().unwrap_or(stage.usual).max(0.05)) as f32,
        };
        self.most = self.most.max(stage.from + (next - stage.from) * along.min(0.95));
        Some(self.most)
    }
}

#[derive(Default)]
struct Hub {
    address: String,
    /// Batches under way.
    users: usize,
    /// When the last one ended.
    left: Option<Instant>,
    running: bool,
    connected: bool,
    /// Notices of the kind asked for have come from this address.
    told: bool,
    heard: HashMap<String, Heard>,
    took: HashMap<u16, f64>,
}

fn hub() -> MutexGuard<'static, Hub> {
    static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();
    HUB.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    /// One text message. Those of prompts not told of yet are kept: ComfyUI can be faster
    /// than the bridge's word of having sent it.
    fn hear(&mut self, text: &str, now: Instant) {
        let Some(message) = Json::parse(text) else { return };
        let (Some(kind), Some(data)) = (message.get("type").and_then(Json::text), message.get("data")) else { return };
        let Some(id) = data.get("prompt_id").and_then(Json::text) else { return };
        if !matches!(kind, "executing" | "progress" | "execution_success") {
            return;
        }
        if !self.heard.contains_key(id) && self.heard.len() >= 256 {
            self.heard.retain(|_, h| !h.plan.is_empty());
        }
        let node = data.get("node").and_then(Json::text);
        match (kind, node) {
            ("executing", Some(node)) => {
                let heard = self.heard.entry(id.to_owned()).or_default();
                heard.begun.push((node.to_owned(), now));
                heard.steps = None;
                self.told = true;
            }
            ("progress", Some(node)) => if let Some(heard) = self.heard.get_mut(id).filter(|h| h.begun.last().is_some_and(|b| b.0 == node)) {
                let number = |key: &str| match data.get(key) {
                    Some(Json::Number(n)) => n.parse::<f32>().ok(),
                    _ => None,
                };
                // A single step says nothing between its start and its end.
                heard.steps = number("value").zip(number("max")).filter(|s| s.1 > 1.);
            },
            ("execution_success", _) => self.heard.entry(id.to_owned()).or_default().done = true,
            _ => {}
        }
    }
}

/// A batch's parts at ComfyUI; the connection is there while one of these is.
pub struct Watch {
    ids: Vec<Option<String>>,
}

impl Watch {
    /// `count` parts are about to be sent. Waits a moment for the connection, so that the
    /// first notice is not missed.
    pub fn open(address: &str, count: usize) -> Self {
        let mut hub = self::hub();
        hub.users += 1;
        if hub.address != address {
            hub.address = address.to_owned();
            hub.connected = false;
            hub.told = false;
        }
        if !hub.running {
            hub.running = true;
            std::thread::spawn(listen);
        }
        drop(hub);
        let started = Instant::now();
        while !self::hub().connected && started.elapsed() < Duration::from_millis(1500) {
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { ids: vec![None; count] }
    }

    /// The bridge has sent part `i`.
    pub fn sent(&mut self, i: usize, id: &str, plan: Vec<Stage>) {
        if let Some(slot) = self.ids.get_mut(i) {
            hub().heard.entry(id.to_owned()).or_default().plan = plan;
            *slot = Some(id.to_owned());
        }
    }

    /// How far part `i` is; None before ComfyUI has told of its first stage.
    pub fn part(&self, i: usize) -> Option<f32> {
        let id = self.ids.get(i)?.as_ref()?;
        let hub = &mut *hub();
        hub.heard.get_mut(id)?.part(Instant::now(), &mut hub.took)
    }

    pub fn connected(&self) -> bool {
        hub().connected
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut hub = hub();
        for id in self.ids.iter().flatten() {
            hub.heard.remove(id);
        }
        hub.users -= 1;
        hub.left = Some(Instant::now());
    }
}

/// How far a batch in ComfyUI is: by its notices, else about, by the time the last part took.
pub struct Notices {
    watch: Watch,
    done: Vec<bool>,
    /// The bridge's estimate (`comfy::DOING`), and since when it gives one.
    about: Option<(f32, Instant)>,
}

impl Notices {
    pub fn new(address: Option<&str>, count: usize) -> Option<Self> {
        Some(Self { watch: Watch::open(address?, count), done: vec![false; count], about: None })
    }

    pub fn line(&mut self, line: &str) {
        if let Some(sent) = line.strip_prefix(crate::comfy::SENT) {
            let mut f = sent.splitn(3, ' ');
            if let (Some(i), Some(id)) = (f.next().and_then(|i| i.parse().ok()), f.next()) {
                self.watch.sent(i, id, parse_plan(f.next().unwrap_or("")));
            }
        } else if let Some(f) = line.strip_prefix(crate::comfy::DOING).and_then(|f| f.parse::<f32>().ok()) {
            let since = self.about.map_or_else(Instant::now, |a| a.1);
            self.about = Some((f.clamp(0., 1.), since));
        } else if let Some(done) = line.strip_prefix("PART ").and_then(|p| p.split(' ').next()?.parse().ok()).and_then(|i: usize| self.done.get_mut(i)) {
            *done = true;
        }
    }

    /// None while ComfyUI has not begun: it is behind others there, or not sent yet.
    pub fn fraction(&self) -> Option<f32> {
        // ComfyUI is at work, says the bridge, and yet no notice came: where they have come
        // before, a card may still be loading its models.
        let silent = Duration::from_secs(if hub().told { 20 } else { 4 });
        let parts: Vec<Option<f32>> = self.done.iter().enumerate().map(|(i, done)| if *done { Some(1.) } else { self.watch.part(i) }).collect();
        let told = parts.iter().flatten().sum::<f32>() / parts.len().max(1) as f32;
        let making = parts.iter().zip(&self.done).any(|(p, done)| p.is_some() && !done);
        let about = self.about.filter(|(_, since)| !making && (!self.watch.connected() || since.elapsed() >= silent)).map(|a| a.0.max(told));
        about.or_else(|| parts.iter().any(Option::is_some).then_some(told))
    }
}

/// Whether the connection to `address` is still wanted. The thread ends on false, which
/// is settled under the lock: a batch beginning now starts another.
fn wanted(address: Option<&str>) -> bool {
    let mut hub = hub();
    if hub.users > 0 || hub.left.is_some_and(|t| t.elapsed() < LINGER) {
        return address.is_none_or(|a| a == hub.address);
    }
    if address.is_none() {
        hub.running = false;
        hub.heard.clear();
    }
    false
}

fn listen() {
    while wanted(None) {
        let address = hub().address.clone();
        if let Ok(stream) = join(&address) {
            hub().connected = true;
            let _ = hear_all(stream, &address);
            hub().connected = false;
        }
        let since = Instant::now();
        while since.elapsed() < AGAIN && wanted(Some(&address)) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The WebSocket's opening. What the server answers the key with is not checked: there is
/// nothing between that would answer in its place.
fn join(address: &str) -> std::io::Result<TcpStream> {
    let mut stream = crate::comfy::connect(address, Duration::from_secs(5))?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let id = client();
    // 16 bytes in base64: any 21 letters, one that leaves no bits over, and the filling.
    write!(stream, "GET /ws?clientId={id} HTTP/1.1\r\nHost: {address}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}A==\r\nSec-WebSocket-Version: 13\r\n\r\n", &id[..21])?;
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 || stream.read(&mut byte)? == 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        head.push(byte[0]);
    }
    if head.split(|b| *b == b' ').nth(1) != Some(b"101") {
        return Err(ErrorKind::ConnectionRefused.into());
    }
    Ok(stream)
}

fn hear_all(mut stream: TcpStream, address: &str) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    let (mut frames, mut buffer) = (Frames::default(), vec![0; 65536]);
    let (mut heard, mut asked) = (Instant::now(), Instant::now());
    while wanted(Some(address)) {
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                heard = Instant::now();
                frames.bytes.extend_from_slice(&buffer[..n]);
                while let Some(frame) = frames.next()? {
                    match frame {
                        Frame::Text(text) => hub().hear(&text, Instant::now()),
                        Frame::Ping(body) => stream.write_all(&own_frame(10, &body))?,
                        Frame::Close => return Ok(()),
                        Frame::Other => {}
                    }
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
        if heard.elapsed() > PING * 3 {
            return Err(ErrorKind::TimedOut.into());
        }
        if asked.elapsed() > PING {
            asked = Instant::now();
            stream.write_all(&own_frame(9, &[]))?;
        }
    }
    // 1000: no longer needed.
    stream.write_all(&own_frame(8, &1000u16.to_be_bytes()))
}

#[derive(Debug, PartialEq)]
enum Frame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    /// A picture on its way, an answer to a ping, or a message's first pieces.
    Other,
}

/// The server's frames out of what has come so far.
#[derive(Default)]
struct Frames {
    bytes: Vec<u8>,
    /// A text message in pieces.
    text: Option<Vec<u8>>,
}

impl Frames {
    fn next(&mut self) -> std::io::Result<Option<Frame>> {
        let b = &self.bytes;
        if b.len() < 2 {
            return Ok(None);
        }
        let (last, kind, short) = (b[0] & 0x80 != 0, b[0] & 15, usize::from(b[1] & 127));
        let head = match short { 126 => 4, 127 => 10, _ => 2 };
        // A server never masks.
        if b[1] & 0x80 != 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        if b.len() < head {
            return Ok(None);
        }
        let size = if head == 2 { short } else { b[2..head].iter().try_fold(0usize, |n, v| n.checked_mul(256)?.checked_add(usize::from(*v))).unwrap_or(usize::MAX) };
        if size > 64 << 20 {
            return Err(ErrorKind::InvalidData.into());
        }
        if b.len() < head + size {
            return Ok(None);
        }
        let body = self.bytes[head..head + size].to_vec();
        self.bytes.drain(..head + size);
        let done = |bytes: Vec<u8>| Frame::Text(String::from_utf8_lossy(&bytes).into_owned());
        Ok(Some(match kind {
            1 if last => done(body),
            1 => {
                self.text = Some(body);
                Frame::Other
            }
            0 => match self.text.take() {
                Some(mut text) => {
                    text.extend(body);
                    if last { done(text) } else {
                        self.text = Some(text);
                        Frame::Other
                    }
                }
                None => Frame::Other,
            },
            8 => Frame::Close,
            9 => Frame::Ping(body),
            _ => Frame::Other,
        }))
    }
}

/// A short frame of the app's (a client's are masked).
fn own_frame(kind: u8, body: &[u8]) -> Vec<u8> {
    let body = &body[..body.len().min(125)];
    let mask = Instant::now().elapsed().subsec_nanos().wrapping_add(0x5bd1_e995).to_be_bytes();
    let mut out = vec![0x80 | kind, 0x80 | body.len() as u8];
    out.extend(mask);
    out.extend(body.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

#[cfg(test)]
#[path = "comfy_progress_tests.rs"]
mod tests;
