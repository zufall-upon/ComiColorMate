"""Assemble the optional, offline Qwen motion directory on Windows x64."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from urllib.request import Request, urlopen
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


HERE = Path(__file__).resolve().parent
SOURCE = HERE / "qwen_motion"
VC_FILES = ("msvcp140.dll", "msvcp140_1.dll", "msvcp140_atomic_wait.dll",
            "vcruntime140.dll", "vcruntime140_1.dll")
SCRIPTS = ("worker.py", "dxgi.py", "inference.py", "motions.py", "puppets.py", "effects.py", "layout_worker.py", "torii.py")


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def acquire(entry, cache):
    path = cache / entry["file"]
    if path.is_file() and digest(path) == entry["sha256"]:
        return path
    path.parent.mkdir(parents=True, exist_ok=True)
    req = Request(entry["url"], headers={"User-Agent": "ComiColorMate-model-setup"})
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
        part = Path(out.name)
    try:
        with urlopen(req, timeout=120) as remote, part.open("wb") as out:
            shutil.copyfileobj(remote, out, 1024 * 1024)
        if digest(part) != entry["sha256"]:
            raise ValueError(f"Checksum mismatch: {entry['file']}")
        part.replace(path)
        return path
    finally:
        part.unlink(missing_ok=True)


def install_detectors(staging, cache, prepared):
    for entry in json.loads((SOURCE / "scene-assets.json").read_text("utf-8")):
        name = entry.get("output", entry["file"])
        target = staging / name
        target.parent.mkdir(parents=True, exist_ok=True)
        if prepared:
            shutil.copyfile(prepared / name, target)
        else:
            file = acquire(entry, cache)
            if "rebuild" in entry:
                subprocess.run([sys.executable, str(SOURCE / "graphs" / entry["rebuild"]),
                                str(file), str(target)], check=True)
            else:
                shutil.copyfile(file, target)
        if digest(target) != entry.get("output_sha256", entry["sha256"]):
            raise ValueError(f"Incorrect prepared detector: {name}")
    shutil.copyfile(SOURCE / "Koharu-NOTICE.txt", staging / "koharu-layout" / "NOTICE")
    shutil.copyfile(staging / "Apache-2.0.txt", staging / "koharu-layout" / "LICENSE")


def package(staging, output, version):
    """Archive only files from this fresh, hash-verified staging tree."""
    output.mkdir(parents=True, exist_ok=True)
    files = sorted(f for f in staging.rglob("*") if f.is_file())
    def write(part):
        target = output / f"ComiColorMate-v{version}-motion-{part}.zip"
        with tempfile.NamedTemporaryFile(dir=output, delete=False) as tmp:
            temporary = Path(tmp.name)
        try:
            with ZipFile(temporary, "w", compression=ZIP_DEFLATED, compresslevel=1) as archive:
                for f in files:
                    rel = f.relative_to(staging)
                    if (rel.parts[0] == "qwen") != (part == "qwen"):
                        continue
                    info = ZipInfo("ComiColorMate-data/qwen-motion/" + rel.as_posix(), (2026, 1, 1, 0, 0, 0))
                    info.compress_type = ZIP_DEFLATED
                    info._compresslevel = 1
                    info.file_size = f.stat().st_size
                    with f.open("rb") as src, archive.open(info, "w") as dst:
                        shutil.copyfileobj(src, dst, 1024 * 1024)
            if temporary.stat().st_size >= 2 ** 31:
                raise ValueError(f"{part} exceeds the GitHub release asset limit")
            temporary.replace(target)
        finally:
            temporary.unlink(missing_ok=True)
        print(f"{digest(target)}  {target.name}  ({target.stat().st_size} bytes)", flush=True)
    with ThreadPoolExecutor(max_workers=2) as pool:
        list(pool.map(write, ("scenes", "qwen")))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--destination", type=Path, default=HERE.parent / "ComiColorMate-data" / "qwen-motion")
    parser.add_argument("--cache", type=Path)
    parser.add_argument("--vc-runtime", type=Path)
    parser.add_argument("--prepared-detectors", type=Path,
                        help="Copy only the pinned detector outputs from an existing prepared installation. "
                             "Without this option the two DirectML graphs are rebuilt with numpy and onnx.")
    parser.add_argument("--pack", type=Path, metavar="OUTPUT_DIR", help="Also build two offline motion ZIPs")
    parser.add_argument("--version", default="0.3.0", help="Version in the offline ZIP filenames")
    args = parser.parse_args()
    if not args.prepared_detectors and any(importlib.util.find_spec(name) is None for name in ("numpy", "onnx")):
        parser.error("Rebuilding detector graphs needs numpy and onnx in this Python. "
                     "For the published Windows build, run Install-Motion.cmd instead.")
    dest = args.destination.resolve()
    if dest.exists():
        raise SystemExit(f"Choose a new output directory: {dest}")
    vc = args.vc_runtime or next((p for p in (dest.parent / "runtime-0.1", HERE.parent / "portable-assets")
                                  if all((p / n).is_file() for n in VC_FILES)), None)
    if vc is None:
        raise SystemExit("Start ComiColorMate once or specify --vc-runtime with its runtime-0.1 directory.")
    dest.parent.mkdir(parents=True, exist_ok=True)
    entries = json.loads((SOURCE / "assets.json").read_text("utf-8"))
    with tempfile.TemporaryDirectory(dir=dest.parent) as temp:
        staging = Path(temp) / "qwen-motion"
        cache = args.cache or Path(temp) / "downloads"
        runtime = staging / "runtime"
        runtime.mkdir(parents=True)
        with ThreadPoolExecutor(max_workers=3) as pool:
            files = list(pool.map(lambda e: acquire(e, cache), entries))
        for entry, file in zip(entries, files):
            if entry["mode"] in ("wheel", "runtime"):
                where = runtime if entry["mode"] == "runtime" else runtime / "site-packages"
                with ZipFile(file) as z:
                    z.extractall(where, (n for n in z.namelist()
                                         if "__pycache__" not in Path(n).parts and not n.endswith(".whl")))
            else:
                target = staging / entry["file"]
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(file, target)
        (runtime / "python310._pth").write_text("python310.zip\n.\nsite-packages\n..\n", "ascii")
        for name in VC_FILES:
            shutil.copyfile(vc / name, runtime / name)
        for graph in (SOURCE / "graphs").glob("*.onnx"):
            shutil.copyfile(graph, staging / "qwen" / "onnx" / graph.name)
        for script in SCRIPTS:
            shutil.copyfile(SOURCE / script, staging / script)
        shutil.copyfile(SOURCE / "NOTICE.txt", staging / "NOTICE.txt")
        shutil.copyfile(vc / "licenses" / "Apache-2.0.txt", staging / "Apache-2.0.txt")
        # Both separately downloadable archives carry the notices for their contents.
        for name in ("Apache-2.0.txt", "NOTICE.txt"):
            shutil.copyfile(staging / name, staging / "qwen" / name)
        runtime_notices = runtime / "licenses"
        runtime_notices.mkdir()
        for name in ("VC-Runtime-en.rtf", "VC-Runtime-ja.rtf", "DirectML-LICENSE.txt", "DirectML-ThirdPartyNotices.txt"):
            shutil.copyfile(vc / "licenses" / name, runtime_notices / name)
        install_detectors(staging, cache, args.prepared_detectors)
        if args.pack:
            package(staging, args.pack.resolve(), args.version)
        staging.rename(dest)
    print(dest)


if __name__ == "__main__":
    main()
