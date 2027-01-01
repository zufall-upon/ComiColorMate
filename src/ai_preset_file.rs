//! Simple portable preset interchange; no publisher or page metadata.
use crate::ai_window::Tuning;
use std::{io::Read, path::PathBuf};

const CAP: usize = 256;
const PROMPT_BYTES: usize = 16 * 1024;
const PROMPT_CHARS: usize = 4096;
const CAP_WITH_PROMPT: usize = CAP + PROMPT_BYTES;
const SUFFIX: &str = "ccmpreset";

pub fn encode(value: Tuning) -> String {
    format!("ComiColorMate preset 1\nblend={}\nexpression={}\n", value.blend, value.expression)
}

pub fn decode(text: &str) -> Option<Tuning> {
    if text.len() > CAP { return None; }
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines();
    if lines.next()? != "ComiColorMate preset 1" { return None; }
    let blend = lines.next()?.strip_prefix("blend=")?;
    let expression = lines.next()?.strip_prefix("expression=")?;
    if lines.next().is_some() { return None; }
    Tuning::decode(&format!("{blend},{expression}"))
}

fn valid_prompt(prompt: &str) -> bool {
    prompt.len() <= PROMPT_BYTES
        && !prompt.trim_start_matches('\u{feff}').trim().is_empty()
        && prompt.chars().count() <= PROMPT_CHARS
        && !prompt.contains('\0')
}

pub fn encode_with_prompt(value: Tuning, prompt: &str) -> Option<String> {
    valid_prompt(prompt).then(|| format!(
        "ComiColorMate preset 2\nblend={}\nexpression={}\nprompt-bytes={}\n{}",
        value.blend, value.expression, prompt.len(), prompt
    ))
}

pub fn decode_with_prompt(text: &str) -> Option<(Tuning, Option<String>)> {
    if text.len() > CAP_WITH_PROMPT { return None; }
    if let Some(value) = decode(text) { return Some((value, None)); }
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).splitn(5, '\n');
    fn line(s: &str) -> &str { s.strip_suffix('\r').unwrap_or(s) }
    if line(lines.next()?) != "ComiColorMate preset 2" { return None; }
    let blend = line(lines.next()?).strip_prefix("blend=")?;
    let expression = line(lines.next()?).strip_prefix("expression=")?;
    let length = line(lines.next()?).strip_prefix("prompt-bytes=")?;
    if length.is_empty() || length.len() > 5 || !length.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let size = length.parse::<usize>().ok()?;
    let prompt = lines.next()?;
    if size != prompt.len() || !valid_prompt(prompt) { return None; }
    let value = Tuning::decode(&format!("{blend},{expression}"))?;
    Some((value, Some(prompt.to_owned())))
}


#[repr(C)]
struct FileDialog {
    size: u32,
    owner: isize,
    instance: isize,
    filter: *const u16,
    custom_filter: *mut u16,
    custom_filter_len: u32,
    filter_index: u32,
    file: *mut u16,
    file_len: u32,
    file_title: *mut u16,
    file_title_len: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    offset: u16,
    extension_offset: u16,
    default_extension: *const u16,
    custom_data: isize,
    hook: usize,
    template: *const u16,
    reserved: *mut std::ffi::c_void,
    reserved_size: u32,
    extended_flags: u32,
}

#[link(name = "comdlg32")]
unsafe extern "system" {
    fn GetOpenFileNameW(config: *mut FileDialog) -> i32;
    fn GetSaveFileNameW(config: *mut FileDialog) -> i32;
}

fn dialog(owner: isize, save: bool) -> Option<PathBuf> {
    file_dialog(owner, save, "ComiColorMate preset", SUFFIX, "comicolormate")
}

/// A ComfyUI workflow to use, or where to write one named `name`.
pub fn workflow_dialog(owner: isize, save: bool, name: &str) -> Option<PathBuf> {
    file_dialog(owner, save, "ComfyUI workflow", "json", name)
}

fn file_dialog(owner: isize, save: bool, kind: &str, suffix: &str, name: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let filter: Vec<u16> = format!("{kind} (*.{suffix})\0*.{suffix}\0\0").encode_utf16().collect();
    let ext: Vec<u16> = suffix.encode_utf16().chain(Some(0)).collect();
    let mut file = vec![0u16; 32_768];
    if save {
        for (cell, c) in file.iter_mut().zip(format!("{name}.{suffix}").encode_utf16()) { *cell = c; }
    }
    // OFN_DONTADDTORECENT | EXPLORER | NOCHANGEDIR | PATHMUSTEXIST,
    // plus OVERWRITEPROMPT for export, FILEMUSTEXIST for import.
    let mut init: FileDialog = unsafe { std::mem::zeroed() };
    init.size = std::mem::size_of::<FileDialog>() as u32;
    init.owner = owner;
    init.filter = filter.as_ptr();
    init.filter_index = 1;
    init.file = file.as_mut_ptr();
    init.file_len = file.len() as u32;
    init.default_extension = ext.as_ptr();
    init.flags = 0x0200_0000 | 0x0008_0000 | 0x0000_0800 | 0x0000_0008 | if save { 2 } else { 0x1000 };
    let ok = unsafe { if save { GetSaveFileNameW(&mut init) } else { GetOpenFileNameW(&mut init) } };
    let path = PathBuf::from(std::ffi::OsString::from_wide(&file[..file.iter().position(|&c| c == 0)?]));
    (ok != 0 && path.is_absolute()).then_some(path)
}

/// The book to export: a zip or cbz, the picker opened at `folder`.
pub fn pick_book(owner: isize, folder: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let filter: Vec<u16> = "zip, cbz, rar, cbr, 7z, cb7\0*.zip;*.cbz;*.rar;*.cbr;*.7z;*.cb7\0\0".encode_utf16().collect();
    let start: Vec<u16> = folder.encode_utf16().chain(Some(0)).collect();
    let mut file = vec![0u16; 32_768];
    let mut init: FileDialog = unsafe { std::mem::zeroed() };
    init.size = std::mem::size_of::<FileDialog>() as u32;
    init.owner = owner;
    init.filter = filter.as_ptr();
    init.filter_index = 1;
    init.file = file.as_mut_ptr();
    init.file_len = file.len() as u32;
    if !folder.is_empty() {
        init.initial_dir = start.as_ptr();
    }
    // DONTADDTORECENT | EXPLORER | FILEMUSTEXIST | PATHMUSTEXIST | NOCHANGEDIR
    init.flags = 0x0200_0000 | 0x0008_0000 | 0x1000 | 0x0800 | 0x0008;
    if unsafe { GetOpenFileNameW(&mut init) } == 0 {
        return None;
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&file[..file.iter().position(|&c| c == 0)?]));
    path.is_absolute().then_some(path)
}

pub fn import(owner: isize) -> Option<Result<Tuning, ()>> {
    let path = dialog(owner, false)?;
    Some((|| {
        let mut bytes = Vec::new();
        std::fs::File::open(path).map_err(|_| ())?.take((CAP + 1) as u64)
            .read_to_end(&mut bytes).map_err(|_| ())?;
        decode(std::str::from_utf8(&bytes).map_err(|_| ())?).ok_or(())
    })())
}

pub fn export(owner: isize, value: Tuning) -> Option<Result<(), ()>> {
    let path = dialog(owner, true)?;
    Some(std::fs::write(path, encode(value)).map_err(|_| ()))
}

/// Parsing returns data only. The caller decides whether to accept or apply text.
pub fn import_with_prompt(owner: isize) -> Option<Result<(Tuning, Option<String>), ()>> {
    let path = dialog(owner, false)?;
    Some((|| {
        let mut bytes = Vec::new();
        std::fs::File::open(path).map_err(|_| ())?.take((CAP_WITH_PROMPT + 1) as u64)
            .read_to_end(&mut bytes).map_err(|_| ())?;
        decode_with_prompt(std::str::from_utf8(&bytes).map_err(|_| ())?).ok_or(())
    })())
}

/// Export raw prompt text only with an explicit choice at the call site.
pub fn export_with_prompt(owner: isize, value: Tuning, prompt: &str) -> Option<Result<(), ()>> {
    let Some(text) = encode_with_prompt(value, prompt) else { return Some(Err(())); };
    let path = dialog(owner, true)?;
    Some(std::fs::write(path, text).map_err(|_| ()))
}


#[test]
fn portable_preset_round_trips_only_two_values() {
    let v = Tuning { blend: 85, expression: 20 };
    let txt = encode(v);
    assert_eq!(txt, "ComiColorMate preset 1\nblend=85\nexpression=20\n");
    assert_eq!(decode(&txt.replace('\n', "\r\n")), Some(v));
    assert_eq!(decode(&(txt.clone() + "file=private.cbz\n")), None);
    assert_eq!(decode(&txt.replace("preset 1", "preset 2")), None);
    assert_eq!(decode(&txt.replace("85", "101")), None);
}

#[test]
fn explicit_prompt_preserves_multiline_utf8_and_existing_presets() {
    let v = Tuning { blend: 85, expression: 20 };
    let prompt = "まばたき\r\nexpression=30\n末尾\n";
    let preset = encode_with_prompt(v, prompt).unwrap();
    assert_eq!(decode_with_prompt(&preset), Some((v, Some(prompt.to_owned()))));
    assert_eq!(decode_with_prompt(&encode(v)), Some((v, None)));
    assert_eq!(decode(&preset), None);
    assert_eq!(decode_with_prompt(&format!("\u{feff}{preset}")), Some((v, Some(prompt.to_owned()))));
    let mut header_and_prompt = preset.splitn(5, '\n');
    let header = header_and_prompt.by_ref().take(4).collect::<Vec<_>>().join("\r\n");
    assert_eq!(decode_with_prompt(&format!("{header}\r\n{prompt}")), Some((v, Some(prompt.to_owned()))));
}

#[test]
fn explicit_prompt_rejects_out_of_bounds_and_malformed_data() {
    let v = Tuning::default();
    let prompt = "😀".repeat(PROMPT_CHARS);
    let (parsed, data) = decode_with_prompt(&encode_with_prompt(v, &prompt).unwrap()).unwrap();
    assert_eq!((parsed, data.as_deref()), (v, Some(prompt.as_str())));
    assert!(encode_with_prompt(v, &("a".repeat(PROMPT_CHARS) + "a")).is_none());
    assert!(encode_with_prompt(v, " \r\n").is_none());
    assert!(encode_with_prompt(v, "a\0b").is_none());
    let good = encode_with_prompt(v, "abc").unwrap();
    assert!(decode_with_prompt(&(good.clone() + "\n")).is_none());
    assert!(decode_with_prompt(&good.replace("prompt-bytes=3", "prompt-bytes=99999")).is_none());
    assert!(decode_with_prompt(&good.replace("prompt-bytes=3", "prompt-bytes=+3")).is_none());
    assert!(decode_with_prompt(&good.replace("prompt-bytes=3", "file=3")).is_none());
    assert!(decode_with_prompt(&good.replace("prompt-bytes=3", "prompt-bytes=3\nfile=private.cbz")).is_none());
}