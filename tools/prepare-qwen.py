"""Build the optional Windows GPU motion pack from verified release inputs.

Run 'prepare OLD_SCENES_ZIP MODEL_DIRECTORY STAGING' before package-portable.ps1,
then 'package PORTABLE_ZIP STAGING OUTPUT_ZIP'. STAGING must be a fresh directory.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
from zipfile import ZipFile, ZIP_DEFLATED

TOOLS = Path(__file__).resolve().parent
SOURCE = TOOLS / "qwen_motion"
PREFIX = "ComiColorMate-data/qwen-motion/"
OLD_SCENES_SHA = "8acf0e59f28c4d00a28035d1e80e3660203125256329d08fe8180fc1ced4e98c"
SCRIPTS = ("worker.py", "layout_worker.py", "inference.py", "puppets.py", "motions.py", "dxgi.py", "effects.py")
MODELS = {
    "koharu-layout/koharu-layout-highres-dml.onnx": "9c3c714d0a0419c2854bffdec3c72ded7ea9e27ed3c93c8a171588b8fa24877a",
    "koharu-layout/koharu-layout-highres-mask-head.onnx": "5a409979dbe1167f58a178f3bae77f9fac195c64b956938409161a59fd2b63ea",
    "wd-tagger/model.onnx": "e6774bff34d43bd49f75a47db4ef217dce701c9847b546523eb85ff6dbba1db1",
    "wd-tagger/selected_tags.csv": "298633d94d0031d2081c0893f29c82eab7f0df00b08483ba8f29d1e979441217",
}
BASE_FILES = {"rtdetr/model-dml.onnx", "animeseg/isnetis.onnx", "Apache-2.0.txt", "koharu-layout/LICENSE", "koharu-layout/NOTICE"}

def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

def prepare(old, models, stage, tag):
    if digest(old) != OLD_SCENES_SHA:
        raise ValueError("Expected the original v0.3.0 scenes release")
    stage.mkdir(parents=True, exist_ok=False)
    with ZipFile(old) as z:
        for info in z.infolist():
            if not info.filename.startswith(PREFIX) or info.is_dir():
                continue
            name = info.filename[len(PREFIX):]
            if name not in BASE_FILES and not name.startswith("runtime/"):
                continue
            path = stage / name
            path.parent.mkdir(parents=True, exist_ok=True)
            with z.open(info) as source, path.open("xb") as out:
                shutil.copyfileobj(source, out, 1024 * 1024)
    for name, expected in MODELS.items():
        out = stage / name
        out.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(models / name, out)
        if digest(out) != expected:
            raise ValueError(f"Unexpected model: {name}")
    for name in (*BASE_FILES, "runtime/python.exe"):
        if not (stage / name).is_file():
            raise ValueError(f"Missing base file: {name}")
    for name in (*SCRIPTS, "NOTICE.txt"):
        shutil.copyfile(SOURCE / name, stage / name)
    for folder in ("koharu-layout", "wd-tagger"):
        shutil.copyfile(SOURCE / (folder + "-source.txt"), stage / folder / "SOURCE.txt")
    (stage / "installed-motion.txt").write_bytes((tag + "\n").encode())
    files = sorted(p for p in stage.rglob("*") if p.is_file())
    # The application ZIP and the standalone ZIP carry the same trusted manifest digest.
    manifest = stage / "files.sha256"
    manifest.write_bytes("".join(f"{digest(p)}  {p.relative_to(stage).as_posix()}\n" for p in files).encode())
    catalog = {"tag": tag, "name": f"ComiColorMate-{tag}-windows-x64-motion.zip",
               "manifest_sha256": digest(manifest), "payload_bytes": sum(p.stat().st_size for p in files)}
    (TOOLS / "motion-release.json").write_bytes((json.dumps(catalog, indent=2) + "\n").encode())
    print(catalog, len(files), "files")

def package(portable, stage, output):
    release = json.loads((TOOLS / "motion-release.json").read_bytes())
    manifest = stage / "files.sha256"
    if digest(manifest) != release["manifest_sha256"] or output.name != release["name"]:
        raise ValueError("Mismatched staged release")
    # Start with the exact portable ZIP, including the exe and offline guide.
    with ZipFile(portable) as base:
        if base.read("tools/motion-release.json") != (TOOLS / "motion-release.json").read_bytes():
            raise ValueError("Build the portable ZIP after preparing the matching motion assets")
    part = output.with_suffix(".zip.part")
    shutil.copyfile(portable, part)
    try:
        with ZipFile(part, "a", compression=ZIP_DEFLATED, compresslevel=1) as z:
            z.write(manifest, PREFIX + manifest.name)
            for line in manifest.read_text("utf-8").splitlines():
                expected, name = line.split("  ", 1)
                path = stage / name
                if digest(path) != expected:
                    raise ValueError(f"Staged file changed: {name}")
                z.write(path, PREFIX + name)
        part.replace(output)
    finally:
        part.unlink(missing_ok=True)

if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest="command", required=True)
    stage_parser = sub.add_parser("prepare")
    for name in ("old", "models", "stage"):
        stage_parser.add_argument(name, type=Path)
    stage_parser.add_argument("--tag", required=True)
    pack_parser = sub.add_parser("package")
    for name in ("portable", "stage", "output"):
        pack_parser.add_argument(name, type=Path)
    args = vars(cli.parse_args())
    command = args.pop("command")
    (prepare if command == "prepare" else package)(**args)
