//! Simple portable preset interchange; no publisher or page metadata.
use crate::ai_window::Tuning;
use std::{io::Read, path::PathBuf};

const CAP: usize = 256;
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
    use std::os::windows::ffi::OsStringExt;
    let filter: Vec<u16> = "ComiColorMate preset (*.ccmpreset)\0*.ccmpreset\0\0".encode_utf16().collect();
    let ext: Vec<u16> = SUFFIX.encode_utf16().chain(Some(0)).collect();
    let mut file = vec![0u16; 32_768];
    if save {
        for (cell, c) in file.iter_mut().zip("comicolormate.ccmpreset".encode_utf16()) { *cell = c; }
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
