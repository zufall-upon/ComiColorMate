"""Detects lettering for the worker in a separate process.

The DirectML session of the rebuilt layout graph keeps gigabytes of memory,
and releasing it inside the long-lived worker crashed the other sessions. In
its own process it is released when the process exits. The worker keeps this
process for consecutive pages (loading the graphs takes most of a page's
time) and ends it when idle or after a failure; see worker.LayoutChild.

stdin, repeated: "WIDTH HEIGHT\n" + RGB bytes. stdout, one per request: an
8-byte little-endian length and a pickled {label: [(score, box, mask)]}.
The process exits at the end of its input.
"""
from pathlib import Path
import pickle
import struct
import sys

# The embedded runtime's ._pth file leaves the script directory off sys.path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from worker import HOME, configure_dlls, log  # noqa: E402


def main():
    dlls = configure_dlls()  # Keep the DLL search locations registered.
    from inference import LayoutDetector
    from PIL import Image
    source, out = sys.stdin.buffer, sys.stdout.buffer
    detector = None
    try:
        # Loaded at once: the worker starts this process when a page arrives.
        detector = LayoutDetector(HOME / "koharu-layout", int(sys.argv[1]))
    except Exception as error:
        log("Layout error: " + " ".join(str(error).split())[:300])
    while True:
        header = source.readline(64)
        if not header:
            return
        width, height = map(int, header.split())
        pixels = source.read(width * height * 3)
        if len(pixels) != width * height * 3:
            return
        try:
            if detector is None:
                detector = LayoutDetector(HOME / "koharu-layout", int(sys.argv[1]))
            found = detector.detect(Image.frombytes("RGB", (width, height), pixels))
        except Exception as error:
            log("Layout error: " + " ".join(str(error).split())[:300])
            found = {0: [], 1: [], 2: []}
        payload = pickle.dumps(found, protocol=pickle.HIGHEST_PROTOCOL)
        out.write(struct.pack("<Q", len(payload)) + payload)
        out.flush()


if __name__ == "__main__":
    try:
        main()
    except (BrokenPipeError, EOFError):
        pass
