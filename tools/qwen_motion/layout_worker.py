"""Detects one page's lettering in a short-lived process.

The DirectML session of the rebuilt layout graph keeps several gigabytes of
memory after a run, and releasing it inside the long-lived worker crashed the
other sessions. A process per page returns that memory when it exits, and the
worker can kill it at once when the page is left.

stdin: "WIDTH HEIGHT\n" + RGB bytes. stdout: an 8-byte little-endian length
and a pickled {label: [(score, box, mask)]}.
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
    width, height = map(int, source.readline(64).split())
    pixels = source.read(width * height * 3)
    if len(pixels) != width * height * 3:
        return
    try:
        found = LayoutDetector(HOME / "koharu-layout", int(sys.argv[1])).detect(
            Image.frombytes("RGB", (width, height), pixels))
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
