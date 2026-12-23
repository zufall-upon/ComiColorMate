//! Pages in rar and 7z books, read with the tar that comes with Windows (it knows
//! both from Windows 11 23H2 on). It turns the book into a tar stream on its
//! output, which is read here: nothing is unpacked to the disk, and the names in
//! the book are only compared, never used as paths. Where that tar is missing or
//! does not know the format, the book is simply not read ahead.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

pub const CANCELLED: &str = "書庫の読み取りを中止しました";
/// A name longer than this is no page.
const MAX_HEADER: u64 = 1024 * 1024;

/// rar and 7z books, by their extension.
pub fn reads(archive: &Path) -> bool {
    archive
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["rar", "cbr", "7z", "cb7"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// tar in the Windows folder itself: a "tar.exe" elsewhere on the PATH is not used.
fn tar() -> Option<PathBuf> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, len: u32) -> u32;
    }
    let mut buffer = [0u16; 512];
    // SAFETY: the length is the buffer's.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    let path = PathBuf::from(String::from_utf16(buffer.get(..n).filter(|b| !b.is_empty())?).ok()?).join("tar.exe");
    path.is_file().then_some(path)
}

/// tar's output, read on a thread of its own so that a page turn or the time
/// limit ends a read that hangs. Dropping it ends tar.
struct Output<'a> {
    child: Child,
    chunks: Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
    until: Instant,
    wanted: &'a dyn Fn() -> bool,
}

impl<'a> Output<'a> {
    fn start(args: &[std::ffi::OsString], limit: Duration, wanted: &'a dyn Fn() -> bool) -> Result<Self, String> {
        use std::os::windows::process::CommandExt;
        let mut child = Command::new(tar().ok_or("Windowsのtarがないため、この書庫は先読みしません")?)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000 | 0x4000) // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut pipe = child.stdout.take().ok_or("tar output")?;
        let (tx, chunks) = sync_channel(4);
        std::thread::spawn(move || loop {
            let mut chunk = vec![0u8; 256 * 1024];
            match pipe.read(&mut chunk) {
                Ok(n) if n > 0 => {
                    chunk.truncate(n);
                    if tx.send(chunk).is_err() {
                        return;
                    }
                }
                _ => return,
            }
        });
        Ok(Self { child, chunks, chunk: Vec::new(), at: 0, until: Instant::now() + limit, wanted })
    }
}

impl Read for Output<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.chunk.len() {
            if !(self.wanted)() || Instant::now() >= self.until {
                return Err(std::io::Error::other(CANCELLED));
            }
            match self.chunks.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => (self.chunk, self.at) = (chunk, 0),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.chunk.len() - self.at);
        out[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Drop for Output<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The value of `key` in a pax header: "LENGTH key=value\n" records.
fn pax_value(mut records: &[u8], key: &str) -> Option<String> {
    while let Some(space) = records.iter().position(|&b| b == b' ') {
        let len: usize = std::str::from_utf8(&records[..space]).ok()?.parse().ok()?;
        let record = records.get(space + 1..len)?.strip_suffix(b"\n")?;
        if let Some(value) = record.strip_prefix(key.as_bytes()).and_then(|r| r.strip_prefix(b"=")) {
            return String::from_utf8(value.to_vec()).ok();
        }
        records = &records[len..];
    }
    None
}

/// Calls `visit` with the entry number (folders and links count too), name, size and
/// bytes of every file of a tar stream until it returns false. What it leaves unread
/// is skipped.
fn members(
    stream: &mut dyn Read,
    visit: &mut dyn FnMut(usize, &str, u64, &mut dyn Read) -> Result<bool, String>,
) -> Result<(), String> {
    let text = |field: &[u8]| {
        let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
        String::from_utf8_lossy(&field[..end]).into_owned()
    };
    let mut pax: Option<Vec<u8>> = None;
    let mut entries = 0;
    loop {
        let mut head = [0u8; 512];
        stream.read_exact(&mut head).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof { "書庫を読めません".to_owned() } else { e.to_string() }
        })?;
        if head.iter().all(|&b| b == 0) {
            return Ok(()); // the end mark
        }
        let kind = head[156];
        let field = text(&head[124..136]);
        let mut size = u64::from_str_radix(field.trim(), 8).map_err(|_| "書庫を読めません")?;
        if kind == b'x' {
            if size > MAX_HEADER {
                return Err("書庫を読めません".into());
            }
            let mut records = vec![0u8; size as usize];
            stream.read_exact(&mut records).map_err(|e| e.to_string())?;
            skip(stream, size.wrapping_neg() % 512)?;
            pax = Some(records);
            continue;
        }
        let at = entries;
        entries += 1;
        let long = pax.take().unwrap_or_default();
        if let Some(real) = pax_value(&long, "size") {
            size = real.parse().map_err(|_| "書庫を読めません")?;
        }
        let mut data = (&mut *stream).take(size);
        let mut go_on = true;
        if kind == b'0' || kind == 0 {
            let name = pax_value(&long, "path").unwrap_or_else(|| {
                let (dir, name) = (text(&head[345..500]), text(&head[..100]));
                if dir.is_empty() { name } else { format!("{dir}/{name}") }
            });
            go_on = visit(at, &name, size, &mut data)?;
        }
        if !go_on {
            return Ok(());
        }
        let left = data.limit();
        skip(stream, left + size.wrapping_neg() % 512)?;
    }
}

fn skip(stream: &mut dyn Read, bytes: u64) -> Result<(), String> {
    let n = std::io::copy(&mut stream.take(bytes), &mut std::io::sink()).map_err(|e| e.to_string())?;
    if n == bytes { Ok(()) } else { Err("書庫を読めません".into()) }
}

/// Every file of a rar or 7z book in the order it is stored, as in `members`. A
/// solid book is unpacked from its start each time, about 30 MB a second for 7z.
pub fn each(
    archive: &Path,
    limit: Duration,
    wanted: &dyn Fn() -> bool,
    visit: &mut dyn FnMut(usize, &str, u64, &mut dyn Read) -> Result<bool, String>,
) -> Result<(), String> {
    let mut source = std::ffi::OsString::from("@");
    source.push(archive);
    let args = ["-cf".into(), "-".into(), "--format=pax".into(), source];
    members(&mut Output::start(&args, limit, wanted)?, visit)
}

/// The names in the book in stored order, from its headers only (quick), with their
/// entry numbers as in `each`. They are in the system code page, so they are good for
/// sorting, not for paths. A folder of a rar book looks like a file here.
pub fn listing(archive: &Path, limit: Duration, wanted: &dyn Fn() -> bool) -> Result<Vec<(usize, Vec<u8>)>, String> {
    let args = ["-tf".into(), archive.as_os_str().to_owned()];
    let mut text = Vec::new();
    Output::start(&args, limit, wanted)?.take(8 * MAX_HEADER).read_to_end(&mut text).map_err(|e| e.to_string())?;
    Ok(text
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty())
        .enumerate()
        .filter(|(_, line)| !line.ends_with(b"/"))
        .map(|(at, line)| (at, line.to_vec()))
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A solid 7z of these files made with the same tar; None where it cannot.
    pub fn make_7z(name: &str, files: &[(&str, &[u8])]) -> Option<(PathBuf, PathBuf)> {
        let dir = std::env::temp_dir().join(format!("ccm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, bytes) in files {
            let path = dir.join("src").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let book = dir.join("本 [1] あ.7z");
        let made = Command::new(tar()?).arg("-cf").arg(&book).arg("--format=7zip").arg("-C").arg(dir.join("src")).arg(".").status();
        if made.is_ok_and(|s| s.success()) && each(&book, Duration::from_secs(20), &|| true, &mut |_, _, _, _| Ok(true)).is_ok() {
            return Some((dir, book));
        }
        eprintln!("this Windows's tar makes no 7z: not tested");
        let _ = std::fs::remove_dir_all(dir);
        None
    }

    #[test]
    fn only_rar_and_7z_books_go_through_tar() {
        for (name, yes) in [("a.rar", true), ("a.CBR", true), ("a.7z", true), ("a.cb7", true), ("a.zip", false), ("rar", false), ("a.tar", false)] {
            assert_eq!(reads(Path::new(name)), yes, "{name}");
        }
    }

    #[test]
    fn a_tar_stream_is_read_with_long_names_and_broken_ones_end() {
        let entry = |kind: u8, name: &str, body: &[u8]| {
            let mut head = [0u8; 512];
            head[..name.len()].copy_from_slice(name.as_bytes());
            head[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
            head[156] = kind;
            let mut out = head.to_vec();
            out.extend(body);
            out.resize(out.len().next_multiple_of(512), 0);
            out
        };
        let record = "23 path=../一/頁.jpg\n";
        assert_eq!(record.len(), 23);
        let mut stream = [entry(b'5', "dir/", b""), entry(b'x', "p", record.as_bytes()), entry(b'0', "short", &[7; 700]), entry(b'0', "b.png", b"xy")].concat();
        let read = |bytes: &[u8]| {
            let mut seen = Vec::new();
            let end = members(&mut &bytes[..], &mut |_, name, size, data| {
                let mut body = Vec::new();
                if name == "b.png" { data.read_to_end(&mut body).unwrap(); }
                seen.push((name.to_owned(), size, body.len()));
                Ok(true)
            });
            (seen, end.is_ok())
        };
        assert!(!read(&stream).1, "without its end mark the stream was cut off");
        stream.resize(stream.len() + 1024, 0);
        let (seen, whole) = read(&stream);
        assert_eq!(seen, [("../一/頁.jpg".to_owned(), 700, 0), ("b.png".to_owned(), 2, 2)]);
        assert!(whole);
        assert!(!read(&stream[..1700]).1);
        let mut bad = stream.clone();
        bad[124] = b'z';
        assert!(!read(&bad).1);
    }

    #[test]
    fn a_book_is_read_by_name_and_stops_when_unwanted() {
        let Some((dir, book)) = make_7z("tar-book", &[("第1話 [a]/頁1.jpg", b"one"), ("第1話 [a]/한글😀.jpg", b"two"), ("z.txt", b"three")]) else { return };
        let mut seen = std::collections::BTreeMap::new();
        each(&book, Duration::from_secs(20), &|| true, &mut |_, name, _, data| {
            let mut body = String::new();
            data.read_to_string(&mut body).unwrap();
            seen.insert(name.trim_start_matches("./").to_owned(), body);
            Ok(true)
        }).unwrap();
        assert_eq!(seen.get("第1話 [a]/한글😀.jpg").map(String::as_str), Some("two"));
        assert_eq!(seen.len(), 3);
        assert_eq!(listing(&book, Duration::from_secs(20), &|| true).unwrap().len(), 3);
        let stopped = each(&book, Duration::from_secs(20), &|| false, &mut |_, _, _, _| Ok(true));
        assert_eq!(stopped.unwrap_err(), CANCELLED);
        std::fs::write(&book, b"7z\xbc\xaf\x27\x1c no book").unwrap();
        assert!(each(&book, Duration::from_secs(20), &|| true, &mut |_, _, _, _| Ok(true)).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
