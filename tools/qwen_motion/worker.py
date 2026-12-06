"""Resident local GPU worker for ComiColorMate. stdout is reserved for IPC."""
import argparse
import numpy as np
import os
from pathlib import Path
import re
import sys
from time import monotonic


SCRIPT_DIR = Path(__file__).resolve().parent
HOME = Path(os.environ.get("COMICOLORMATE_MOTION_HOME", SCRIPT_DIR))
sys.path.insert(0, str(SCRIPT_DIR))  # Embedded Python runs with an isolated module path.
# On Windows, ONNX Runtime writes some native diagnostics as UTF-16 to stderr.
# Python diagnostics and all IPC messages below use explicit encodings.
sys.stderr.reconfigure(encoding="utf-8", errors="backslashreplace")


def configure_dlls():
    import importlib.util
    import ctypes
    runtime = Path(sys.executable).resolve().parent
    ort_spec = importlib.util.find_spec("onnxruntime")
    if not ort_spec or not ort_spec.submodule_search_locations:
        raise RuntimeError("The packaged ONNX Runtime is missing")
    capi = Path(next(iter(ort_spec.submodule_search_locations))) / "capi"
    handles = [os.add_dll_directory(str(folder)) for folder in (runtime, capi)]
    for dll in ("vcruntime140_1.dll", "msvcp140.dll", "msvcp140_atomic_wait.dll"):
        if (runtime / dll).exists():
            handles.append(ctypes.WinDLL(str(runtime / dll)))
    handles.append(ctypes.WinDLL(str(capi / "DirectML.dll")))
    return handles


def respond(line):
    sys.stdout.buffer.write(line.encode("utf-8", errors="replace") + b"\n")
    sys.stdout.buffer.flush()


def log(message):
    print(message, file=sys.stderr, flush=True)


def read_panel(stream):
    """PANEL w h + RGB asks the reader about one panel. PAGE w h + RGB caches
    the whole page for the breathing pass, and FACES x y w h (no pixels)
    selects one panel of that page."""
    header = stream.readline(96)
    if not header:
        return None
    match = re.fullmatch(rb"(FACES|FINAL) (\d{1,5}) (\d{1,5}) (\d{1,5}) (\d{1,5})\r?\n", header)
    if match:
        return (match.group(1).decode("ascii"), *map(int, match.groups()[1:]))
    if re.fullmatch(rb"LETTERS\r?\n", header):
        return ("LETTERS",)
    if re.fullmatch(rb"LETTERS\?\r?\n", header):
        return ("LETTERS?",)
    match = re.fullmatch(rb"(PANEL|PAGE|PROBE) (\d{1,5}) (\d{1,5})\r?\n", header)
    if not match:
        raise ValueError("Invalid PANEL header")
    mode = match.group(1).decode("ascii")
    width, height = map(int, match.groups()[1:])
    if min(width, height) == 0 or width * height > 64 * 1024 * 1024:
        raise ValueError("Invalid panel dimensions")
    length = width * height * 3
    payload = stream.read(length)
    if len(payload) != length:
        raise EOFError("Incomplete panel")
    return mode, width, height, payload


# The lettering child may commit this share of the physical memory (DirectML
# spills into system memory when VRAM runs out). A rebuilt graph once grew a
# child to 27 GB and took the whole PC down; beyond the limit only the child
# fails and the page goes on without lettering. The current graph peaks at
# about 8.9 GB, so it needs a PC with about 45 GB or more.
LAYOUT_MEMORY_PERCENT = 20


def physical_memory():
    """Installed physical memory in bytes (GlobalMemoryStatusEx)."""
    import ctypes

    class Status(ctypes.Structure):
        _fields_ = [("dwLength", ctypes.c_ulong), ("dwMemoryLoad", ctypes.c_ulong)] + [
            (name, ctypes.c_ulonglong) for name in ("ullTotalPhys", "ullAvailPhys", "ullTotalPageFile",
                                                     "ullAvailPageFile", "ullTotalVirtual", "ullAvailVirtual",
                                                     "ullAvailExtendedVirtual")]
    status = Status()
    status.dwLength = ctypes.sizeof(status)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        raise OSError("GlobalMemoryStatusEx failed")
    return status.ullTotalPhys


LAYOUT_MEMORY_LIMIT = physical_memory() * LAYOUT_MEMORY_PERCENT // 100


class MemoryJob:
    """A Windows job object that caps each assigned process's committed
    memory and kills it when the job handle closes."""

    def __init__(self, limit):
        import ctypes
        from ctypes import wintypes as wt

        class Basic(ctypes.Structure):
            _fields_ = [("PerProcessUserTimeLimit", ctypes.c_longlong), ("PerJobUserTimeLimit", ctypes.c_longlong),
                        ("LimitFlags", wt.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                        ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wt.DWORD),
                        ("Affinity", ctypes.c_size_t), ("PriorityClass", wt.DWORD), ("SchedulingClass", wt.DWORD)]

        class Extended(ctypes.Structure):
            _fields_ = [("BasicLimitInformation", Basic), ("IoInfo", ctypes.c_ulonglong * 6),
                        ("ProcessMemoryLimit", ctypes.c_size_t), ("JobMemoryLimit", ctypes.c_size_t),
                        ("PeakProcessMemoryUsed", ctypes.c_size_t), ("PeakJobMemoryUsed", ctypes.c_size_t)]
        self.ctypes, self.Extended = ctypes, Extended
        self.kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        self.kernel32.CreateJobObjectW.restype = wt.HANDLE
        self.kernel32.SetInformationJobObject.argtypes = (wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD)
        self.kernel32.QueryInformationJobObject.argtypes = (wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD,
                                                            ctypes.c_void_p)
        self.kernel32.AssignProcessToJobObject.argtypes = (wt.HANDLE, wt.HANDLE)
        self.kernel32.CloseHandle.argtypes = (wt.HANDLE,)
        self.handle = self.kernel32.CreateJobObjectW(None, None)
        if not self.handle:
            raise OSError(ctypes.get_last_error(), "CreateJobObject failed")
        info = Extended()
        # JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        info.BasicLimitInformation.LimitFlags = 0x100 | 0x2000
        info.ProcessMemoryLimit = limit
        if not self.kernel32.SetInformationJobObject(self.handle, 9, ctypes.byref(info), ctypes.sizeof(info)):
            self.close()
            raise OSError(ctypes.get_last_error(), "SetInformationJobObject failed")

    def assign(self, process):
        if not self.kernel32.AssignProcessToJobObject(self.handle, int(process._handle)):
            raise OSError(self.ctypes.get_last_error(), "AssignProcessToJobObject failed")

    def peak(self):
        info = self.Extended()
        ok = self.kernel32.QueryInformationJobObject(self.handle, 9, self.ctypes.byref(info),
                                                     self.ctypes.sizeof(info), None)
        return info.PeakProcessMemoryUsed if ok else 0

    def close(self):
        if self.handle:
            self.kernel32.CloseHandle(self.handle)
            self.handle = None


def layout_once(device_id):
    """Detects one page's lettering in layout_worker.py; see there."""
    def detect(image, check):
        import pickle
        import struct
        import subprocess
        import threading
        child = subprocess.Popen(
            [sys.executable, "-B", "-u", str(SCRIPT_DIR / "layout_worker.py"), str(device_id)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=str(HOME),
            creationflags=0x08000000)  # CREATE_NO_WINDOW; stderr is shared with this worker
        job = None
        try:
            # Assigned before the child loads its graphs (that takes about a second).
            job = MemoryJob(LAYOUT_MEMORY_LIMIT)
            job.assign(child)
        except OSError as error:
            child.kill()
            child.wait()
            if job:
                job.close()
            raise RuntimeError(f"lettering memory limit unavailable: {error}")
        box = {}

        def talk():
            try:
                child.stdin.write(f"{image.width} {image.height}\n".encode("ascii") + image.tobytes())
                child.stdin.close()
                size, = struct.unpack("<Q", child.stdout.read(8))
                box["found"] = pickle.loads(child.stdout.read(size))
            except Exception as error:
                box["error"] = error
        talker = threading.Thread(target=talk, daemon=True)
        talker.start()
        try:
            while talker.is_alive():
                talker.join(0.1)
                check()  # A page turn or a closed reader kills the child at once.
        except BaseException:
            child.kill()
            child.wait()
            job.close()
            raise
        child.wait()
        peak = job.peak()
        job.close()
        log(f"Letters child peak memory {peak >> 20} MB "
            f"(limit {LAYOUT_MEMORY_LIMIT >> 20} MB, {LAYOUT_MEMORY_PERCENT}% of physical memory)")
        if "error" in box:
            raise RuntimeError(f"lettering process failed (exit {child.returncode}): {box['error']}")
        return box["found"]
    return detect


class PageLetters:
    """Lettering detected on the GPU when the scan asks for it, after every
    panel has shown its characters. One foreground user of the GPU at a time
    keeps it fast; the detection runs in a child process (layout_once)."""

    def __init__(self, detect):
        self.detect = detect
        self.page_id, self.result, self.pending = 0, None, None

    def submit(self, page_id, image):
        self.page_id, self.result, self.pending = page_id, None, image

    def run(self, check):
        if self.pending is None:
            return
        image, self.pending = self.pending, None
        start = monotonic()
        try:
            self.result = self.detect(image, check)
        except InterruptedError:
            self.pending = image  # Asked again if the same page returns.
            raise
        except Exception as error:  # Lettering is optional; characters still move.
            log("Letters error: " + " ".join(str(error).split())[:300])
            self.result = {0: [], 1: [], 2: []}
        log(f"Letters page {self.page_id} {monotonic()-start:.2f}s "
            f"onomatopoeia={len(self.result[1])} bubbles={len(self.result[2])}")

    def ready(self, page_id):
        return self.result if page_id == self.page_id else None

    def wait(self, page_id, check):
        check()
        self.run(check)
        check()
        return self.ready(page_id)


class Letters:
    """Runs the slow lettering detector on the latest page in the background."""

    def __init__(self, detector):
        """`detector` is a LayoutDetector or a callable(image) -> found."""
        import threading
        self.detector = detector if callable(detector) else detector.detect
        self.changed = threading.Condition()
        self.pending = None
        self.current = 0
        self.result = None
        threading.Thread(target=self.loop, name="letters", daemon=True).start()

    def submit(self, page_id, image):
        with self.changed:
            self.pending = (page_id, image)
            self.current = page_id
            self.result = None
            self.changed.notify_all()

    def loop(self):
        while True:
            with self.changed:
                while self.pending is None:
                    self.changed.wait()
                page_id, image = self.pending
                self.pending = None
            start = monotonic()
            try:
                found = self.detector(image)
            except Exception as error:  # Lettering is optional; characters still move.
                log("Letters error: " + " ".join(str(error).split())[:300])
                found = {0: [], 1: [], 2: []}
            log(f"Letters page {page_id} {monotonic()-start:.2f}s "
                f"onomatopoeia={len(found[1])} bubbles={len(found[2])}")
            with self.changed:
                if page_id == self.current:
                    self.result = found
                    self.changed.notify_all()

    def run(self):
        pass  # Already running in the background.

    def ready(self, page_id):
        with self.changed:
            return self.result if page_id == self.current else None

    def wait(self, page_id, check):
        while True:
            with self.changed:
                if page_id != self.current:
                    return None
                if self.result is not None:
                    return self.result
                self.changed.wait(0.1)
            check()


# With the manga detector alone, faces below .35 were more often body parts
# than heads on adult pages (22 of 40 had no head around them).
FACE_SCORE = .35


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--luid", required=True, type=lambda n: int(n, 16))
    parser.add_argument("--cancel-event")
    args = parser.parse_args()
    dlls = configure_dlls()  # Keep the DLL search locations registered.
    from dxgi import CancelEvent, find_adapter
    from inference import HeadDetector, Reader, Grounder, LayoutDetector, PeopleDetector, Segmenter, Tagger
    from effects import sfx_cues
    import puppets
    from PIL import Image

    index, adapter_name = find_adapter(args.luid)
    cancel = CancelEvent(args.cancel_event)
    try:
        log(f"Qwen starting: GPU={adapter_name} LUID={args.luid:#x} DirectML device_id={index}")
        # Keep the expensive sessions alive after their first real request.
        # The initial character pass only needs the person and silhouette models.
        reader = None
        grounder = None
        def get_reader():
            nonlocal reader
            if reader is None:
                reader = Reader(HOME / "qwen", index)
            return reader
        # Expressions from a tagger trained on anime art (Qwen is the fallback),
        # loaded with the first page that has faces.
        tagger = None
        has_tagger = all((HOME / "wd-tagger" / f).is_file() for f in ("model.onnx", "selected_tags.csv"))
        # ToriiGate captions give characters the tagger left calm a mood
        # (torii.py); loaded with the first such panel.
        captioner = None
        has_captioner = (HOME / "torii" / "decoder_static_q4.onnx").is_file()

        def get_captioner():
            nonlocal captioner
            if captioner is None:
                from torii import Captioner
                captioner = Captioner(HOME / "torii", index)
            return captioner
        moods = {}

        def merged_faces(image, faces):
            """Head boxes stand in for faces: the rig turns the whole head. Faces
            the manga detector is sure of stay when no head covers them (tilted or
            cropped close-ups score low as heads)."""
            if not heads:
                return faces
            found_heads = heads.detect(image, cancel.check)

            def covered(f):
                # A quarter of the face inside a head box is the same person.
                area = max(1., (f[2] - f[0]) * (f[3] - f[1]))
                return any(max(0., min(f[2], h[2]) - max(f[0], h[0]))
                           * max(0., min(f[3], h[3]) - max(f[1], h[1])) >= .25 * area
                           for _, h in found_heads)
            return found_heads + [f for f in faces if f[0] >= FACE_SCORE and not covered(f[1])]
        def get_tagger():
            nonlocal tagger
            if tagger is None:
                tagger = Tagger(HOME / "wd-tagger", index)
            return tagger
        # Optional detectors for the first pass (panel scenes).
        folder = HOME / "koharu-layout"
        letters = None
        if (folder / "koharu-layout-highres-dml.onnx").is_file():
            # The worker waits for the child, so only one of them uses the GPU at
            # a time (sharing it concurrently slowed both to 15 s and more).
            letters = PageLetters(layout_once(index))
        elif (folder / "koharu-layout-highres.onnx").is_file():
            letters = Letters(LayoutDetector(folder))  # CPU, in the background
        people = None
        if (HOME / "rtdetr" / "model-dml.onnx").is_file():
            people = PeopleDetector(HOME / "rtdetr", index)  # graphs/rebuild_rtdetr.py
        elif (HOME / "rtdetr" / "model.onnx").is_file():
            people = PeopleDetector(HOME / "rtdetr")
        segmenter = Segmenter(HOME / "animeseg", index) if (HOME / "animeseg" / "isnetis.onnx").is_file() else None
        # Optional, local only (see HeadDetector): heads replace the manga
        # detector's faces when the graph is present.
        heads = HeadDetector(HOME / "anime-head" / "model.onnx", index) if (HOME / "anime-head" / "model.onnx").is_file() else None
        log(f"Scene detectors: lettering={'none' if letters is None else 'koharu-layout-highres ' + ('GPU' if isinstance(letters, PageLetters) else 'CPU background')} "
            f"people={'rtdetr' if people else 'none'} faces={'anime-head' if heads else 'rtdetr'} silhouette={'anime-seg' if segmenter else 'none'} "
            f"expressions={'wd-tagger' if has_tagger else 'qwen'}")
        emotion_prompt = ("What emotion does this manga character show? Answer with one word: "
                          "happy, angry, surprised, sad, or calm.")
        log(f"Qwen ready: PID={os.getpid()} GPU={adapter_name} LUID={args.luid:#x}")
        respond("READY")
        page, page_id, page_people, rigs_cache = None, 0, None, {}

        text_guards = []

        def panel_scene(panel, found, cached):
            """Rigs for the panel's characters and decals for its onomatopoeia."""
            px, py, width, height = panel
            sounds = []
            if found:
                sounds = puppets.outside_bubbles(found[LayoutDetector.SOUND], found[LayoutDetector.BUBBLE])
            decals = sfx_cues(sounds, panel, limit=10)
            rigs = []
            if cached:
                chars, kinds, silhouette = cached
                guard = text_guards
                if found:
                    guard = guard + found[LayoutDetector.TEXT] + found[LayoutDetector.BUBBLE] + found[LayoutDetector.SOUND]
                protect = puppets.protection(guard, panel, (width, height))
                for char, kind in zip(chars, kinds or ["calm"] * len(chars)):
                    fitted = puppets.rig(char, width, height, silhouette, protect)
                    if fitted:
                        rigs.append((kind, *fitted))
            return rigs, decals

        def tagged(image, chars, width, height):
            """Expressions of every visible face in one tagger batch."""
            seen = [c for c in chars if c["seen"]]
            scores = iter(get_tagger().scores([puppets.face_crop(image, c["face"], width, height) for c in seen],
                                              puppets.TAG_NAMES, cancel.check))
            return [puppets.expression(next(scores)) if c["seen"] else "calm" for c in chars]

        def emotions(image, chars, width, height):
            kinds = []
            for char in chars:
                kind = "calm"
                if char["seen"]:
                    fx0, fy0, fx1, fy1 = char["face"]
                    fw, fh = fx1 - fx0, fy1 - fy0
                    face = image.crop((max(0, int(fx0 - .4 * fw)), max(0, int(fy0 - .4 * fh)),
                                       min(width, int(fx1 + .4 * fw)), min(height, int(fy1 + .6 * fh))))
                    probs = get_reader().choose(face, emotion_prompt, puppets.EMOTIONS, cancel.check)
                    best = max(probs, key=probs.get)
                    kind = best if probs[best] >= .5 else "calm"
                kinds.append(kind)
            return kinds

        while (frame := read_panel(sys.stdin.buffer)) is not None:
            mode = frame[0]
            start = monotonic()
            try:
                cancel.check()
                if mode == "PROBE":
                    # Is this unknown program showing manga? Panels or a figure
                    # with a face; documents and editors show neither.
                    _, width, height, pixels = frame
                    found = (people.detect(Image.frombytes("RGB", (width, height), pixels), lambda: None, threshold=.5)
                             if people else None)
                    counts = (len(found["frame"]), len(found["face"]), len(found["body"])) if found else (0, 0, 0)
                    log(f"Probe {width}x{height} {monotonic()-start:.2f}s panels={counts[0]} faces={counts[1]} bodies={counts[2]}")
                    respond("PROBE {} {} {}".format(*counts))
                    continue
                if mode == "PAGE":
                    _, width, height, pixels = frame
                    page = Image.frombytes("RGB", (width, height), pixels)
                    page_id += 1
                    rigs_cache = {}
                    moods = {}
                    # The detectors were trained on whole pages. The lettering
                    # waits until the first row of panels has been answered.
                    page_people = people.detect(page, cancel.check, threshold=FACE_SCORE) if people else None
                    if page_people:
                        # Only faces use the lower threshold; the rest keep the default.
                        page_people = {name: boxes if name == "face" else [b for b in boxes if b[0] >= .35]
                                       for name, boxes in page_people.items()}
                        page_people["face"] = merged_faces(page, page_people["face"])
                    text_guards = []
                    if page_people:
                        for _, (x0, y0, x1, y1) in page_people["text"]:
                            w, h = round(x1 - x0), round(y1 - y0)
                            if w > 0 and h > 0:
                                text_guards.append((1, (round(x0), round(y0), w, h), np.broadcast_to(True, (h, w))))
                    if letters:
                        letters.submit(page_id, page)
                    panels = []
                    if page_people:
                        boxes = [tuple(round(v) for v in b) for _, b in page_people["frame"]]
                        ordered = puppets.reading_order(boxes, width, height)
                        # A big panel holding an inset panel is dropped as a container;
                        # figures left outside every panel get a box of their own.
                        loose = puppets.loose_figures(ordered, page_people["face"], page_people["body"], width, height)
                        if loose:
                            ordered = puppets.reading_order(ordered + loose, width, height)
                        for x0, y0, x1, y1 in ordered:
                            x0, y0, x1, y1 = max(0, x0), max(0, y0), min(width, x1), min(height, y1)
                            if x1 - x0 >= 24 and y1 - y0 >= 24:
                                panels.append(f"{x0} {y0} {x1 - x0} {y1 - y0}")

                    log(f"Page {width}x{height} {monotonic()-start:.2f}s panels={len(panels)}"
                        + (f" faces={len(page_people['face'])} bodies={len(page_people['body'])}"
                           if page_people else ""))
                    respond("PAGE " + "; ".join(panels) if panels else "PAGE")
                    continue
                if mode == "LETTERS?":
                    respond("LETTERS" if letters and letters.ready(page_id) is not None else "PENDING")
                    continue
                if mode == "LETTERS":
                    found = letters.wait(page_id, cancel.check) if letters else None
                    log(f"Letters {monotonic()-start:.2f}s waited"
                        + (f", onomatopoeia={len(found[LayoutDetector.SOUND])}" if found else ""))
                    respond("LETTERS")
                    continue
                if mode in ("FACES", "FINAL"):
                    _, px, py, width, height = frame
                    if page is None or px + width > page.width or py + height > page.height:
                        raise ValueError(f"{mode} without a matching PAGE")
                    image = page.crop((px, py, px + width, py + height))
                else:
                    _, width, height, pixels = frame
                    image = Image.frombytes("RGB", (width, height), pixels)
                # Suppress a uniform crop even if the decoder hallucinates.
                ranges = image.resize((32, 32), Image.Resampling.BOX).getextrema()
                if max(high - low for low, high in ranges) < 8:
                    respond("NONE")
                    continue
                if mode in ("FACES", "FINAL"):
                    # FACES answers at once with every character calm; FINAL, after the
                    # page's lettering, adds the expressions and the onomatopoeia.
                    panel = (px, py, width, height)
                    found = letters.ready(page_id) if letters else None
                    if mode == "FACES" or panel not in rigs_cache:
                        cached = None
                        if page_people and segmenter:
                            def local(boxes):
                                # Page detections centered in this panel, in panel pixels.
                                return [(s, (x0 - px, y0 - py, x1 - px, y1 - py)) for s, (x0, y0, x1, y1) in boxes
                                        if px <= (x0 + x1) / 2 < px + width and py <= (y0 + y1) / 2 < py + height]
                            chars = puppets.characters(local(page_people["face"]), local(page_people["body"]),
                                                       width, height, face_score=FACE_SCORE)
                            if not chars and people and width * height >= .05 * page.width * page.height:
                                # A close-up filling a large panel scores higher on its own
                                # than at page scale.
                                near = people.detect(image, cancel.check)
                                chars = puppets.characters(merged_faces(image, near["face"]),
                                                           [b for b in near["body"] if b[0] >= .35],
                                                           width, height, face_score=FACE_SCORE)
                            if chars:
                                silhouette = puppets.blur(segmenter.segment(image, cancel.check), 3)
                                kinds = tagged(image, chars, width, height) if has_tagger else None
                                cached = (chars, kinds, silhouette)
                        rigs_cache[panel] = cached
                    cached = rigs_cache[panel]
                    if mode == "FINAL":
                        # With the tagger, FACES already carried the expressions.
                        has_expressions = (cached is not None and cached[1] is None
                                           and any(c["seen"] for c in cached[0]))
                        if cached is not None and cached[1] is None:
                            cached = rigs_cache[panel] = (cached[0], emotions(image, cached[0], width, height),
                                                          cached[2])
                        if has_captioner and cached is not None and "calm" in cached[1] and panel not in moods:
                            text = get_captioner().caption(image, cancel.check)
                            moods[panel] = puppets.caption_mood(text)
                            log(f"Torii panel {width}x{height} {monotonic()-start:.2f}s {text[:160]!r} "
                                f"-> {moods[panel] or 'none'}")
                        mood = moods.get(panel)
                        if mood and cached is not None:
                            cached = rigs_cache[panel] = (cached[0], [mood if k == "calm" else k for k in cached[1]],
                                                          cached[2])
                        rigs, decals = panel_scene(panel, found, cached)
                        if not decals and not has_expressions and not mood and not (cached and found):
                            respond("NONE")  # Same as the first reply.
                            continue
                    else:
                        rigs, decals = panel_scene(panel, None, cached)
                    cancel.check()
                    reply = puppets.scene_line(rigs, decals) or "NONE"
                    log(f"Scene {mode} panel {width}x{height} {monotonic()-start:.2f}s -> "
                        + (", ".join([r[0] for r in rigs] + [d[0] for d in decals]) or "NONE")
                        + f" ({len(reply)} bytes)")
                    respond(reply)
                    continue
                answer, motion = get_reader().read(image, cancel.check)
                if motion and grounder is None:
                    grounder = Grounder(HOME / "ground", index)
                location = grounder.locate(image, motion, cancel.check) if motion else None
                cancel.check()
                if location is None:
                    reply = "NONE"
                else:
                    score, box = location
                    reply = f"CUE {motion.kind} " + " ".join(map(str, box))
                # Keep the ASCII framing independent of any text the model generates.
                log(f"Qwen panel {width}x{height} {monotonic()-start:.2f}s "
                    f"{answer[:180]!r} -> {reply}"
                    + (f" ({motion.noun}, {score:.2f})" if location else ""))
                respond(reply)
            except InterruptedError:
                respond("CANCELLED")
    finally:
        cancel.close()


if __name__ == "__main__":
    try:
        main()
    except (BrokenPipeError, EOFError):
        pass
    except Exception as error:
        message = " ".join(str(error).split())[:500] or type(error).__name__
        log("Qwen error: " + message)
        try:
            respond("ERROR " + message)
        except BrokenPipeError:
            pass
        raise SystemExit(1)
