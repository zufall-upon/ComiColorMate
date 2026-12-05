//! Add portable dependencies as standard Win32 RCDATA resources. Streaming them
//! to the linker avoids treating 150+ MB of model weights as Rust constants.
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        if p.is_dir() {
            collect(&p, files)?;
        } else {
            files.push(p);
        }
    }
    Ok(())
}
fn add_record(output: &mut impl Write, id: u16, p: &Path) -> io::Result<()> {
    let mut f = fs::File::open(p)?;
    let n = u32::try_from(f.metadata()?.len()).expect("resource exceeds Windows size limit");
    output.write_all(&n.to_le_bytes())?;
    output.write_all(&32u32.to_le_bytes())?;
    for word in [0xffff, 10u16, 0xffff, id] {
        output.write_all(&word.to_le_bytes())?;
    }
    output.write_all(&0u32.to_le_bytes())?; // data version
    output.write_all(&0x30u16.to_le_bytes())?; // moveable, pure
    output.write_all(&0u16.to_le_bytes())?; // language neutral
    output.write_all(&[0u8; 8])?; // version, characteristics
    io::copy(&mut f, output)?;
    output.write_all(&[0; 3][..((4 - n % 4) % 4) as usize])
}
fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=app-assets/app.res");
    println!("cargo:rerun-if-changed=portable-assets");
    let win = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let root = Path::new("portable-assets");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut index = fs::File::create(out.join("assets.rs"))?;
    writeln!(index, "const ASSETS: &[(&str,u16)] = &[")?;
    if win {
        for name in [
            "models/colorizer-ref-fp16.onnx",
            "models/ref-encoder-fp16.onnx",
            "models/null-tokens.bin",
            "onnxruntime.dll",
            "DirectML.dll",
        ] {
            assert!(
                root.join(name).is_file(),
                "Run tools/models.ps1 before building: missing {name}"
            );
        }
        let dest = out.join("ComiColorMate.res");
        let mut res = io::BufWriter::new(fs::File::create(&dest)?);
        io::copy(&mut fs::File::open("app-assets/app.res")?, &mut res)?;
        let mut files = Vec::new();
        collect(root, &mut files)?;
        files.sort();
        for (n, p) in files.iter().enumerate() {
            let name = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let id = u16::try_from(n + 200).unwrap();
            add_record(&mut res, id, p)?;
            writeln!(index, "({name:?},{id}),")?;
        }
        // Keep the IPC scripts in step with this executable when reusing an older model pack.
        let scripts = Path::new("tools/qwen_motion");
        println!("cargo:rerun-if-changed={}", scripts.display());
        let mut workers = Vec::new();
        for entry in fs::read_dir(scripts)? {
            let p = entry?.path();
            if p.extension().and_then(|s| s.to_str()) == Some("py") {
                workers.push(p);
            }
        }
        workers.sort();
        for (n, p) in workers.iter().enumerate() {
            let name = format!("motion-worker/{}", p.file_name().unwrap().to_string_lossy());
            let id = u16::try_from(200 + files.len() + n).unwrap();
            add_record(&mut res, id, p)?;
            writeln!(index, "({name:?},{id}),")?;
        }
        res.flush()?;
        println!("cargo:rustc-link-arg={}", dest.display());
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg=/MANIFEST:NO");
        }
    }
    writeln!(index, "];")
}
