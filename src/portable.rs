use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

#[cfg(windows)]
fn resource(id: u16) -> Result<&'static [u8], String> {
    use std::{ffi::c_void, ptr};
    #[link(name = "kernel32")]
    extern "system" {
        fn FindResourceW(module: isize, name: *const u16, kind: *const u16) -> isize;
        fn LoadResource(module: isize, resource: isize) -> isize;
        fn LockResource(data: isize) -> *const c_void;
        fn SizeofResource(module: isize, resource: isize) -> u32;
    }
    unsafe {
        let info = FindResourceW(0, id as usize as *const u16, 10usize as *const u16);
        if info == 0 {
            return Err(crate::i18n::trf("同梱リソース {} が見つかりません", &[&id]));
        }
        let len = SizeofResource(0, info) as usize;
        let address = LockResource(LoadResource(0, info)).cast::<u8>();
        if address == ptr::null() {
            return Err(crate::i18n::trf("同梱リソース {} を読み出せません", &[&id]));
        }
        Ok(std::slice::from_raw_parts(address, len))
    }
}
#[cfg(not(windows))]
fn resource(_id: u16) -> Result<&'static [u8], String> {
    Err("Native UI requires Windows".into())
}

// Verify each extracted file against the copy in the executable, including runtime DLLs.
fn matches(path: &Path, expected: &[u8]) -> io::Result<bool> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if f.metadata()?.len() != expected.len() as u64 {
        return Ok(false);
    }
    let mut buffer = [0u8; 64 * 1024];
    for chunk in expected.chunks(buffer.len()) {
        f.read_exact(&mut buffer[..chunk.len()])?;
        if &buffer[..chunk.len()] != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn prepare(data: &Path) -> Result<PathBuf, String> {
    let directory = data.join("runtime-0.1");
    if !ASSETS
        .iter()
        .any(|(name, _)| *name == "models/colorizer-ref-fp16.onnx")
    {
        return Err(crate::i18n::tr("着色モデルが組み込まれていません。ソース版は tools/models.ps1 を実行して再ビルドしてください。").into());
    }
    for &(name, id) in ASSETS {
        let bytes = resource(id)?;
        let path = directory.join(name);
        let write = || -> io::Result<()> {
            if matches(&path, bytes)? {
                return Ok(());
            }
            fs::create_dir_all(path.parent().unwrap())?;
            let mut tmp_name = OsString::from(path.file_name().unwrap());
            tmp_name.push(format!(".{}.part", std::process::id()));
            let tmp = path.with_file_name(tmp_name);
            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            let result = fs::rename(&tmp, &path);
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            result
        };
        write().map_err(|e| crate::i18n::trf("{} を準備できません: {}", &[&path.display(), &e]))?;
    }
    Ok(directory)
}
