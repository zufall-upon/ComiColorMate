"""Resident local GPU worker for ComiColorMate. stdout is reserved for IPC."""
import argparse
import numpy as np
import os
from pathlib import Path
import re
import sys
from time import monotonic


CODE_DIR = Path(__file__).resolve().parent
HOME = Path(os.environ.get("COMICOLORMATE_MOTION_DATA", CODE_DIR)).resolve()
sys.path.insert(0, str(CODE_DIR))  # Embedded Python runs with an isolated module path.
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
    the whole page (PAGE_SHAFT opts into contour checks for this page only).
    FACES x y w h (no pixels)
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
    match = re.fullmatch(rb"(PANEL|PAGE|PAGE_SHAFT|PROBE) (\d{1,5}) (\d{1,5})\r?\n", header)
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


# A lettering process with nothing to do for this long ends and frees its memory.
LAYOUT_IDLE_SECONDS = 120
# A cold load alone can take several seconds. Allow it and the in-flight
# DirectML run to finish without overlapping or repeatedly killing cold loads.
LAYOUT_CANCEL_GRACE_SECONDS = 10


class LayoutChild:
    """layout_worker.py kept running between pages: loading its graphs took
    about 2.7 s of the 3.4 s a page took with one process per page. A page
    turn drains the current run (normally under a second), or kills a
    stalled child before the next GPU request starts. It ends after
    LAYOUT_IDLE_SECONDS without requests, and a failed process is replaced
    on the next page. Its memory is capped by a MemoryJob."""

    def __init__(self, device_id):
        import threading
        self.device_id = device_id
        self.child = self.job = None
        self.talker = None  # Reads the answer to the last request.
        self.lock = threading.Lock()
        self.last_used = monotonic()
        self.timer = None

    def _start(self):
        import subprocess
        child = subprocess.Popen(
            [sys.executable, "-B", "-u", str(CODE_DIR / "layout_worker.py"), str(self.device_id)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=str(HOME),
            creationflags=0x08000000)  # CREATE_NO_WINDOW; stderr is shared with this worker
        try:
            # The child loads its graphs only after we send the first request.
            job = MemoryJob(LAYOUT_MEMORY_LIMIT)
            try:
                job.assign(child)
            except OSError:
                job.close()
                raise
        except OSError as error:
            child.kill()
            child.wait()
            raise RuntimeError(f"lettering memory limit unavailable: {error}")
        self.child, self.job = child, job

    def _close(self, force=False):
        if self.child is not None:
            # A pipe write may be holding stdin's buffer lock. Terminate before
            # closing the pipe when interrupting a child that stopped reading.
            if force and self.child.poll() is None:
                self.child.kill()
            try:
                self.child.stdin.close()
            except OSError:
                pass
            try:
                self.child.wait(2)
            except Exception:
                self.child.kill()
                self.child.wait()
            if self.talker is not None:
                self.talker.join()
            self.child.stdout.close()
            log(f"Letters process ended, peak memory {self.job.peak() >> 20} MB")
            self.job.close()
        self.child = self.job = self.talker = None

    def _close_if_idle(self):
        with self.lock:
            if self.talker is None and monotonic() - self.last_used >= LAYOUT_IDLE_SECONDS - 1:
                self._close()

    def detect(self, image, check):
        import pickle
        import struct
        import threading
        check()
        with self.lock:
            if self.timer is not None:
                self.timer.cancel()
            if self.child is not None and self.child.poll() is not None:
                self._close()
            if self.child is None:
                self._start()
            child, job, box = self.child, self.job, {}

            def talk():
                try:
                    child.stdin.write(f"{image.width} {image.height}\n".encode("ascii"))
                    child.stdin.write(image.tobytes())
                    child.stdin.flush()
                    size, = struct.unpack("<Q", child.stdout.read(8))
                    box["found"] = pickle.loads(child.stdout.read(size))
                except Exception as error:
                    box["error"] = error
            talker = self.talker = threading.Thread(target=talk, daemon=True)
            talker.start()
        try:
            while talker.is_alive():
                talker.join(0.1)
                check()
        finally:
            with self.lock:
                if talker.is_alive():
                    talker.join(LAYOUT_CANCEL_GRACE_SECONDS)
                if talker.is_alive():
                    log("Cancelled lettering did not finish in time; stopping the child")
                    self._close(force=True)
                elif "error" in box:
                    self._close()
                else:
                    self.talker = None
                    self.last_used = monotonic()
                    self.timer = threading.Timer(LAYOUT_IDLE_SECONDS, self._close_if_idle)
                    self.timer.daemon = True
                    self.timer.start()
        if "error" in box:
            raise RuntimeError(f"lettering process failed (exit {child.poll()}): {box['error']}")
        log(f"Letters process peak memory {job.peak() >> 20} MB "
            f"(limit {LAYOUT_MEMORY_LIMIT >> 20} MB, {LAYOUT_MEMORY_PERCENT}% of physical memory)")
        return box["found"]


def layout_once(device_id):
    """Lettering detection in a kept child process; see LayoutChild."""
    return LayoutChild(device_id).detect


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


# These probabilities come from the existing face-crop expression pass.
MOUTH_PROP_TAGS = ("drinking_straw_in_mouth", "pocky_in_mouth", "stalk_in_mouth",
                  "popsicle_in_mouth", "drinking_straw", "pocky", "mouth_hold",
                  "popsicle", "holding_popsicle", "chocolate_bar", "drinking", "food", "food_in_mouth",
                  "biting", "eating")


def ice_detail_crop(image, prop, face_width):
    """Include the visible bar and its ends, without the rest of the character."""
    mx, my, tx, ty, radius = prop
    pad = radius + .20 * face_width
    return image.crop((max(0, round(min(mx, tx) - pad)), max(0, round(min(my, ty) - pad)),
                       min(image.width, round(max(mx, tx) + pad)), min(image.height, round(max(my, ty) + pad))))


# Anything held at or in the mouth, fingers and hands included. Unlike the
# tags above, these do not tell which motion fits; the head moves along it.
MOUTH_OBJECT_TAGS = ("mouth_hold", "food_in_mouth", "biting", "licking", "lollipop", "cigarette", "candy",
                     "candy_cane", "stick", "chopsticks", "finger_in_own_mouth", "finger_to_mouth",
                     "hand_to_own_mouth", "licking_finger", "hair_tie_in_mouth", "clothes_in_mouth",
                     "holding_lollipop", "holding_cigarette", "holding_candy")
# Enough to move the head along the edges found when no outline is closed.
HELD_SCORE = .25
# Some sign of something at the mouth. Below it only the readings that rarely
# take clothes or hair for a held object run, and they ask for a clearer bar.
HINT_SCORE = .10
# Without such a sign, a clear expression is the safer reading.
CLEAR_EXPRESSION = .60
# How the last slide_bar was found, for the log.
slide_source = None
# Share of a page in colour above which it is colour artwork. Colour pages
# take slide_bar first: their held objects are rarely screentone or hatching.
COLOUR_SHARE = .05
# A held object is drawn with the character; a bar found mostly outside the
# characters' silhouette is the background beside a chin or neck.
FIGURE_SHARE = .35
# Tray "head_slide_aggressive mode": the readier v30 reading, without the two checks
# above against backgrounds (silhouette and mosaic block edges).
HEAD_BOB_AGGRESSIVE = False


def colourful(page):
    """Whether a page is colour artwork rather than a monochrome or tinted scan."""
    small = page.convert("RGB")
    small.thumbnail((256, 256))
    rgb = np.asarray(small, np.float32)
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    lum = .299 * r + .587 * g + .114 * b
    keep = (lum > 40) & (lum < 245)
    if not keep.any():
        return False
    # Opponent colours relative to brightness, minus the paper's tint: a
    # yellowed or sepia scan keeps one hue at every ink density.
    a, yb = (r - g) / (lum + 20), (b - (r + g) / 2) / (lum + 20)
    da, db = a - np.median(a[keep]), yb - np.median(yb[keep])
    return float(((np.hypot(da, db) > .15) & keep).sum() / keep.sum()) >= COLOUR_SHARE


def clear_expression(scores):
    import puppets
    kind = puppets.expression(scores)
    # A blush or sweat often comes with a held object; they do not count.
    if kind in ("calm", "flushed", "nervous"):
        return False
    return max(scores.get(tag, 0.) for tag in puppets.EXPRESSION_TAGS.get(kind, ())) >= CLEAR_EXPRESSION


def with_expression(action, scores):
    """A slide_bar keeps the face's expression on top: "slide_bar+flushed"."""
    import puppets
    kind, prop = action
    if kind == "slide_bar":
        expression = puppets.expression(scores)
        if expression != "calm":
            return f"slide_bar+{expression}", prop
    return action


def face_action(image, face, scores, score_ice_detail=None, colour=False, silhouette=None, aggressive=None):
    import puppets
    contact = max(scores.get(tag, 0.) for tag in ("mouth_hold", "biting", "food_in_mouth", "eating"))
    ice_hint = max(scores.get("popsicle", 0.), scores.get("holding_popsicle", 0.))
    ice_bar = (scores.get("popsicle_in_mouth", 0.) >= .25 or
               (ice_hint >= .4 and contact >= .25))
    # Tight crops can hide the handle. Strong evidence of food at this mouth
    # justifies checking for a bar, but cannot identify an ice pop by itself.
    eating_bar = (scores.get("food_in_mouth", 0.) >= .55 and scores.get("eating", 0.) >= .30)
    chocolate = scores.get("chocolate_bar", 0.) >= .4 and contact >= .25
    thin = (max(scores.get(tag, 0.) for tag in ("drinking_straw_in_mouth", "pocky_in_mouth", "stalk_in_mouth")) >= .25 or
            (scores.get("drinking_straw", 0.) >= .4 and max(scores.get("mouth_hold", 0.), scores.get("drinking", 0.)) >= .25) or
            (scores.get("pocky", 0.) >= .4 and contact >= .25))
    wide = ice_bar or chocolate or (eating_bar and not thin)
    stick = None
    if wide or thin:
        prop = stick = puppets.mouth_stick(image, face, allow_wide=wide, ice_bar=ice_bar)
        if prop is not None:
            # A visible ice-bar body reaches at least a fifth of the face width.
            # An exposed wooden handle gets the smaller motion used for straws.
            face_width = face[2] - face[0]
            if 2 * prop[4] + .5 >= .20 * face_width:
                if ice_bar or (eating_bar and ice_hint >= .18 and not (thin or chocolate)):
                    return "ice_bar", prop
                if eating_bar and not (thin or chocolate) and score_ice_detail is not None:
                    if score_ice_detail(ice_detail_crop(image, prop, face_width)) >= .20:
                        return "ice_bar", prop
            if ice_bar or thin or chocolate:
                return "sip", prop
    # Anything else held at the lips moves the head along it (slide_bar),
    # whatever it is. The tagger rarely names these, so a shape alone is
    # enough. On colour pages every reading counts and slide_bar comes first.
    # On monochrome pages, without some sign of something at the mouth from
    # the tagger, only a bar cut by the panel, a filled region of one tone
    # (solid ink, a flat tone, a blur; it must be a clearer bar) and a mosaic
    # count; two tones and outlined regions take screentone, hatched clothes
    # or hair for a bar there, and a clear expression wins. With a stronger
    # sign but no closed outline, use the shaft found above, a shaft without
    # visible lips (closed around it or covered), or the direction its edges
    # run from the mouth. Straws and chocolate bars keep their own motion above.
    global slide_source
    slide_source = None
    if image is not None and not (thin or chocolate):
        held = max(scores.get(tag, 0.) for tag in MOUTH_OBJECT_TAGS)
        hint = colour or held >= HINT_SCORE
        # This expression already wins over every shape-only result.
        if not hint and clear_expression(scores):
            return puppets.expression(scores), None
        if aggressive is None:
            aggressive = HEAD_BOB_AGGRESSIVE
        loose = {"blocks": False} if aggressive else {}

        def drawn(found):
            """A region-based bar only if it lies on the character."""
            if (found is None or aggressive or silhouette is None
                    or puppets.figure_share(silhouette, found) >= FIGURE_SHARE):
                return found
            return None

        source, prop = "clipped_bar", puppets.clipped_bar(image, face)
        if prop is None and hint:
            prop, how = puppets.mouth_mass_detail(image, face, **loose)
            prop, source = drawn(prop), f"mouth_mass/{how}"
        elif prop is None:
            # Share the crop, median filter and grid across both readings.
            candidate, how = puppets.mouth_mass_detail(
                image, face, readings=("tone", "mosaic"), strict_tone=True, **loose)
            prop = drawn(candidate)
            if candidate is not None and how == "tone" and prop is None:
                # Silhouette vetoed the first result. The second reading
                # must still get its original chance with the looser rule.
                prop, how = puppets.mouth_mass_detail(image, face, readings=("mosaic",), **loose)
                prop = drawn(prop)
            source = f"mouth_mass/{how}"
        if prop is None and hint:
            source, prop = "mouth_object", drawn(puppets.mouth_object(image, face))
        if prop is None and held >= HELD_SCORE:
            source, prop = "stick", stick
            if prop is None:
                source, prop = "stick without lips", puppets.mouth_stick(image, face, allow_wide=True, lips=False)
            if prop is None:
                source, prop = "edge direction", puppets.mouth_direction(image, face)
        if prop is not None:
            slide_source = f"{source}, mouth tag {held:.2f}" + (", colour page" if colour else "")
            return "slide_bar", prop
    return puppets.expression(scores), None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--luid", required=True, type=lambda n: int(n, 16))
    parser.add_argument("--cancel-event")
    parser.add_argument("--head-bob-aggressive", action="store_true")
    parser.add_argument("--hip-bob-aggressive", action="store_true")
    # Settings "auto": a mode runs only for people the detector is sure of,
    # with the same score limit as the bundled light analysis.
    parser.add_argument("--head-auto", action="store_true")
    parser.add_argument("--shaft-auto", action="store_true")
    parser.add_argument("--hip-auto", action="store_true")
    parser.add_argument("--auto-score", type=float, default=.6)
    args = parser.parse_args()
    sure_face = lambda char: not args.head_auto or char.get("score", 0.) >= args.auto_score
    sure_body = lambda char: char.get("body_score", 0.) >= args.auto_score
    global HEAD_BOB_AGGRESSIVE
    HEAD_BOB_AGGRESSIVE = args.head_bob_aggressive
    dlls = configure_dlls()  # Keep the DLL search locations registered.
    from dxgi import CancelEvent, find_adapter
    from inference import HeadDetector, LayoutDetector, PeopleDetector, Segmenter, Tagger
    from effects import sfx_cues
    import puppets
    from PIL import Image

    index, adapter_name = find_adapter(args.luid)
    cancel = CancelEvent(args.cancel_event)
    try:
        log(f"Qwen starting: GPU={adapter_name} LUID={args.luid:#x} DirectML device_id={index}"
            + (" head_bob=aggressive" if HEAD_BOB_AGGRESSIVE else ""))
        # Expressions from a tagger trained on anime art, loaded with the first
        # page that has faces. Without it every character is calm.
        tagger = None
        has_tagger = (HOME / "wd-tagger" / "model.onnx").is_file()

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
            layout = LayoutChild(index)
            letters = PageLetters(layout.detect)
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
            f"expressions={'wd-tagger' if has_tagger else 'none (calm)'}")
        log(f"Qwen ready: PID={os.getpid()} GPU={adapter_name} LUID={args.luid:#x}")
        respond("READY")
        page, page_id, page_people, rigs_cache = None, 0, None, {}
        page_colour = False
        shaft_bob_aggressive = False
        log(f"接続部の動き: {'オン' if args.hip_bob_aggressive else 'オフ'}"
            f" auto: head={int(args.head_auto)} shaft={int(args.shaft_auto)} hip={int(args.hip_auto)} score={args.auto_score}")

        text_guards = []

        def panel_scene(panel, found, cached):
            """Rigs for the panel's characters and decals for its onomatopoeia."""
            px, py, width, height = panel
            sounds = []
            lettering = []
            guard = text_guards
            if found:
                lettering = found[LayoutDetector.SOUND]
                guard = guard + found[LayoutDetector.TEXT] + found[LayoutDetector.BUBBLE]
                for sound in puppets.outside_bubbles(lettering, found[LayoutDetector.BUBBLE]):
                    x, y, w, h = sound[1]
                    if px <= x + w / 2 < px + width and py <= y + h / 2 < py + height:
                        sounds.append(sound)
            rigs = []
            priority = []
            joins = independent = detached = 0
            if cached:
                chars, actions, silhouette, separate = cached
                protect = puppets.protection(guard + lettering, panel, (width, height))
                no_guard = np.broadcast_to(np.float32(0), protect.shape)
                for char, (kind, prop) in zip(chars, actions):
                    if char.get("lower"):
                        # A confirmed axis has its own priority, even on a
                        # standalone graphic or a secondary detection.
                        is_body = not char.get("standalone") and not char.get("secondary")
                        prefer_body = args.hip_bob_aggressive and is_body
                        prefer_axis = shaft_bob_aggressive and prop is not None
                        mask = no_guard if prefer_body or prefer_axis else protect
                        fitted = puppets.lower_body_rig(char["body"], width, height,
                                                       silhouette, mask, prop, char.get("support"))
                        if fitted is None and prop and is_body:
                            mask = no_guard if prefer_body else protect
                            fitted = puppets.lower_body_rig(char["body"], width, height, silhouette, mask)
                            prop = None
                            prefer_axis = False
                        if fitted:
                            rigs.append(("ice_bar", *fitted, prop))
                            if prefer_body or prefer_axis:
                                priority.append((fitted, prop))
                        continue
                    # Reuse the initial fit for FACES. FINAL must honour the
                    # updated lettering mask, so it always computes its own.
                    fitted = char.pop("_preview_fit", None) if found is None else None
                    if fitted is None:
                        fitted = puppets.rig(char, width, height, silhouette, protect)
                    if fitted:
                        if prop is not None:
                            x, y, w, h = fitted[0]
                            if not (x <= prop[0] < x + w and y <= prop[1] < y + h):
                                # A clipped face can still have a valid body rig.
                                kind, prop = "calm", None
                        rigs.append((kind, *fitted, prop))
                    motion = char.get("joined") or char.get("independent")
                    if motion:
                        pair, axis = motion
                        rigs.append(("ice_bar", *pair, axis))
                        joins += int("joined" in char)
                        independent += int("independent" in char)
                        priority.append(motion)
                if separate is not None:
                    # Only shaft mode produces this separate object. It must
                    # still clear other movement, but lettering cannot veto it.
                    if puppets.axis_area_clear(separate, rigs, no_guard):
                        rigs.append(separate)
                        priority.append((separate[1:6], separate[6]))
                        detached += 1
                        log("Axis: separate object with facial motion")
                    else:
                        log("Axis: separate object blocked by motion")
            decals = sfx_cues(sounds, panel, limit=10)
            if priority:
                # The last drawing pass can both erase and repaint lettering.
                # Remove conflicting stickers after grouping and sizing, once.
                before = len(decals)
                decals = [d for d in decals if not any(
                    puppets.overlaps_motion(d[1], fitted, axis) for fitted, axis in priority)]
                log(f"Priority: hip={int(args.hip_bob_aggressive)} shaft={int(shaft_bob_aggressive)} "
                    f"joined={joins} independent={independent} detached={detached} "
                    f"other={len(priority)-joins-independent-detached} "
                    f"sounds_kept={len(decals)} sounds_skipped={before-len(decals)}")
            return rigs, decals

        def tagged(image, chars, width, height, silhouette=None):
            """Expressions of every visible face in one tagger batch."""
            seen = [c for c in chars if c["seen"]]
            scores = iter(get_tagger().scores([puppets.face_crop(image, c["face"], width, height) for c in seen],
                                              puppets.TAG_NAMES + MOUTH_PROP_TAGS + MOUTH_OBJECT_TAGS, cancel.check)
                          if has_tagger and seen else ())
            def score_ice_detail(crop):
                tags = get_tagger().scores([crop], ("popsicle", "popsicle_in_mouth"), cancel.check)[0]
                return max(tags.values(), default=0.)

            actions = []
            retry_available = not page_colour
            for char in chars:
                cancel.check()
                if not char["seen"]:
                    retry = retry_available and not char.get("lower")
                    # Standard mode keeps the ordinary colour cue and sway.
                    assembly = puppets.body_axis(image, char["body"], silhouette,
                                                 contours=shaft_bob_aggressive and (not args.shaft_auto or sure_body(char)),
                                                 colour=page_colour and char.get("lower"), retry=retry)
                    if retry:
                        retry_available = False
                    if assembly:
                        prop, char["support"] = assembly
                        char["lower"] = True
                        log("Axis: connected support" if char["support"] is not None else "Axis: colour strip")
                        actions.append(("ice_bar", prop))
                    elif char.get("lower"):
                        log("Axis: no connected support, using full-height sway")
                        actions.append(("ice_bar", None))
                    else:
                        actions.append(("calm", None))
                elif has_tagger and char["seen"]:
                    face_scores = next(scores)
                    actions.append(with_expression(face_action(image, char["face"], face_scores, score_ice_detail,
                                                               page_colour, silhouette,
                                                               aggressive=HEAD_BOB_AGGRESSIVE and sure_face(char)),
                                                   face_scores))
                else:
                    actions.append(("calm", None))
                if actions[-1][0].startswith("slide_bar") and slide_source:
                    log(f"slide_bar via {slide_source}")
            return actions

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
                if mode in ("PAGE", "PAGE_SHAFT"):
                    shaft_bob_aggressive = mode == "PAGE_SHAFT"
                    _, width, height, pixels = frame
                    page = Image.frombytes("RGB", (width, height), pixels)
                    page_colour = colourful(page)
                    page_id += 1
                    rigs_cache = {}
                    preview_pending = os.environ.get("COMICOLORMATE_PREVIEW") == "1"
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
                    face_only_panels = set()
                    if page_people:
                        boxes = [tuple(round(v) for v in b) for _, b in page_people["frame"]]
                        ordered, recovered = puppets.scene_panels(boxes, page_people["face"], page_people["body"], width, height)
                        face_only_panels = {(x, y, r - x, s - y) for x, y, r, s in recovered}
                        for x0, y0, x1, y1 in ordered:
                            x0, y0, x1, y1 = max(0, x0), max(0, y0), min(width, x1), min(height, y1)
                            if x1 - x0 >= 24 and y1 - y0 >= 24:
                                panels.append(f"{x0} {y0} {x1 - x0} {y1 - y0}")

                    # A page detector can split a drawing across panel boxes,
                    # or detect no people at all. Search the uncut drawing once.
                    if (shaft_bob_aggressive and not args.shaft_auto
                            and page_people and not page_people["face"] and not page_people["body"]):
                        cancel.check()
                        standalone = puppets.graphic_assemblies(page)
                        if standalone:
                            panel = (0, 0, width, height)
                            chars = [{"body": panel, "lower": True, "standalone": True, "support": support}
                                     for _, support in standalone]
                            actions = [("ice_bar", prop) for prop, _ in standalone]
                            rigs_cache[panel] = (chars, actions, np.broadcast_to(np.float32(1), (height, width)), None)
                            panels = [f"0 0 {width} {height}"]
                            log(f"Axis: full-page geometric matches={len(standalone)}")
                    log(f"Page {width}x{height} {monotonic()-start:.2f}s panels={len(panels)} colour={int(page_colour)}"
                        + f" shaft_bob_aggressive={int(shaft_bob_aggressive)}"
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
                    # FACES includes expressions. A transient, unpersisted preview
                    # lets one confirmed face breathe while the tagger is running.
                    panel = (px, py, width, height)
                    found = letters.ready(page_id) if letters else None
                    if panel not in rigs_cache:
                        cached = None
                        if page_people and segmenter:
                            def local(boxes):
                                # Page detections centered in this panel, in panel pixels.
                                return [(s, (x0 - px, y0 - py, x1 - px, y1 - py)) for s, (x0, y0, x1, y1) in boxes
                                        if px <= (x0 + x1) / 2 < px + width and py <= (y0 + y1) / 2 < py + height]
                            # A rescued region belongs to detected faces. An unrelated
                            # partial body must not create a second, estimated head there.
                            body_score = float("inf") if panel in face_only_panels else .5
                            bodies = local(page_people["body"])
                            faces = local(page_people["face"])
                            chars = puppets.characters(faces, bodies,
                                                       width, height, face_score=FACE_SCORE, body_score=body_score)
                            if not chars and people and width * height >= .05 * page.width * page.height:
                                # A close-up filling a large panel scores higher on its own
                                # than at page scale.
                                near = people.detect(image, cancel.check)
                                bodies = [b for b in near["body"] if b[0] >= .35]
                                faces = merged_faces(image, near["face"])
                                chars = puppets.characters(faces, bodies,
                                                           width, height, face_score=FACE_SCORE, body_score=body_score)
                            if chars:
                                silhouette = puppets.blur(segmenter.segment(image, cancel.check), 3)
                                if preview_pending and mode == "FACES" and has_tagger:
                                    first = next((c for c in chars if c.get("seen") and not c.get("lower")), None)
                                    if first is not None:
                                        cancel.check()
                                        mask = puppets.protection(text_guards, panel, (width, height))
                                        fit = puppets.rig(first, width, height, silhouette, mask)
                                        del mask
                                        if fit is not None:
                                            first["_preview_fit"] = fit
                                            line = puppets.scene_line([("calm", *fit, None)], [])
                                            cancel.check()
                                            respond("PREVIEW " + line)
                                            preview_pending = False
                                            del line, fit
                                actions = tagged(image, chars, width, height, silhouette)
                                if (args.hip_bob_aggressive or shaft_bob_aggressive) and panel not in face_only_panels:
                                    puppets.assign_joins(image, chars, faces, bodies, silhouette, cancel.check,
                                                         allow_joins=args.hip_bob_aggressive,
                                                         contours=shaft_bob_aggressive, colour=page_colour,
                                                         occupied=[prop for _, prop in actions if prop is not None])
                                    strict = ((args.hip_auto or not args.hip_bob_aggressive)
                                              and (args.shaft_auto or not shaft_bob_aggressive))
                                    if strict:
                                        for char in chars:
                                            if not sure_body(char):
                                                dropped = [char.pop(k, None) for k in ("joined", "independent")]
                                                if any(dropped):
                                                    log("Auto: join skipped (unsure body)")
                                # Only test secondary boxes on panels already segmented.
                                # Weak detections without independent support stay inactive.
                                if (shaft_bob_aggressive and not args.shaft_auto
                                        and page_colour and panel not in face_only_panels):
                                    candidate = puppets.secondary_region(bodies, chars, width, height)
                                    if candidate is not None:
                                        cancel.check()
                                        prop = puppets.colour_strip_axis(image, candidate, silhouette)
                                        if prop is not None:
                                            chars.append({"body": candidate, "lower": True, "secondary": True})
                                            actions.append(("ice_bar", prop))
                                            log("Axis: secondary region confirmed")
                                cancel.check()
                                separate = None
                                if shaft_bob_aggressive and not args.shaft_auto:
                                    retry_bodies = bodies if page_colour and panel not in face_only_panels else ()
                                    separate = puppets.separate_panel_axis(image, chars, silhouette,
                                                                          retry_bodies=retry_bodies)
                                cached = (chars, actions, silhouette, separate)
                        rigs_cache[panel] = cached
                    cached = rigs_cache[panel]
                    if mode == "FINAL":
                        # FACES already carried the expressions.
                        rigs, decals = panel_scene(panel, found, cached)
                        if not decals and not (cached and found):
                            respond("NONE")  # Same as the first reply.
                            continue
                    else:
                        rigs, decals = panel_scene(panel, None, cached)
                    cancel.check()
                    reply = puppets.scene_line(rigs, decals) or "NONE"
                    if mode == "FACES" and rigs:
                        preview_pending = False
                    log(f"Scene {mode} panel {width}x{height} {monotonic()-start:.2f}s -> "
                        + (", ".join([r[0] for r in rigs] + [d[0] for d in decals]) or "NONE")
                        + f" ({len(reply)} bytes)")
                    respond(reply)
                    continue
                # PANEL asked the Qwen panel reader, which was removed: it found a
                # motion in 3 of 56 answers (the app no longer asks; READ_PANELS).
                respond("NONE")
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
