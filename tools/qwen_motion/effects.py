"""Turn detected onomatopoeia lettering into renderer cues.

Nothing here touches a model; inputs are detections in page pixels.
"""
import math

import numpy as np

CELL = 4  # page pixels per transported mask cell


def _grow(mask, steps):
    grown = mask.copy()
    for _ in range(steps):
        step = grown.copy()
        step[1:] |= grown[:-1]
        step[:-1] |= grown[1:]
        step[:, 1:] |= grown[:, :-1]
        step[:, :-1] |= grown[:, 1:]
        grown = step
    return grown


def _union(boxes):
    x0 = min(b[0] for b in boxes)
    y0 = min(b[1] for b in boxes)
    x1 = max(b[0] + b[2] for b in boxes)
    y1 = max(b[1] + b[3] for b in boxes)
    return x0, y0, x1 - x0, y1 - y0


def _margin(kind, w, h):
    """Room around the lettering for the renderer's motion (see window_motion.rs)."""
    if kind == "pop":
        return math.ceil(0.1 * max(w, h)) + 2
    if kind == "hop":
        return math.ceil(min(max(0.12 * min(w, h), 3), 16)) + 3
    return math.ceil(min(max(0.05 * min(w, h), 2), 6)) + 3  # shake


def _room(box, kind, panel):
    px, py, pw, ph = panel
    m = _margin(kind, box[2], box[3])
    x0, y0 = max(px, box[0] - m), max(py, box[1] - m)
    x1, y1 = min(px + pw, box[0] + box[2] + m), min(py + ph, box[1] + box[3] + m)
    # Whole cells, so the transported grid covers the area exactly.
    w, h = (x1 - x0) // CELL * CELL, (y1 - y0) // CELL * CELL
    return x0, y0, w, h


def _overlaps(a, b):
    return a[0] < b[0] + b[2] and b[0] < a[0] + a[2] and a[1] < b[1] + b[3] and b[1] < a[1] + a[3]


def _hex(bits):
    flat = list(bits.ravel().astype(np.uint8))
    flat += [0] * (-len(flat) % 4)
    return "".join(f"{(a << 3) | (b << 2) | (c << 1) | d:x}"
                   for a, b, c, d in zip(*[iter(flat)] * 4))


def sfx_cues(instances, panel, limit=6):
    """Cues for onomatopoeia whose center lies in the panel.

    instances: (score, (x, y, w, h), mask) in page pixels, mask a bool array
    of the box size. panel: (x, y, w, h) in page pixels. Returns
    (kind, (x, y, w, h), cols, rows, hex) with the area relative to the panel.
    Lettering repeated three or more times trembles, large lettering pops,
    and the rest hops. Neighbors whose motion would collide move as one.
    """
    px, py, pw, ph = panel
    mine = [(s, b, m) for s, b, m in instances
            if px <= b[0] + b[2] / 2 < px + pw and py <= b[1] + b[3] / 2 < py + ph]
    if not mine:
        return []

    def kind_of(group):
        if len(mine) >= 3:
            return "shake"
        box = _union([mine[i][1] for i in group])
        return "pop" if box[2] * box[3] >= 0.04 * pw * ph else "hop"

    groups = [[i] for i in range(len(mine))]
    merged = True
    while merged:
        merged = False
        rooms = [_room(_union([mine[i][1] for i in g]), kind_of(g), panel) for g in groups]
        for a in range(len(groups)):
            for b in range(a + 1, len(groups)):
                if _overlaps(rooms[a], rooms[b]):
                    groups[a] += groups.pop(b)
                    merged = True
                    break
            if merged:
                break

    cues = []
    for group in sorted(groups, key=lambda g: -max(mine[i][0] for i in g))[:limit]:
        kind = kind_of(group)
        ax, ay, aw, ah = _room(_union([mine[i][1] for i in group]), kind, panel)
        if aw < 2 * CELL or ah < 2 * CELL:
            continue
        cover = np.zeros((ah, aw), bool)
        for i in group:
            _, (x, y, w, h), mask = mine[i]
            sx0, sy0 = max(0, ax - x), max(0, ay - y)
            sx1, sy1 = min(w, ax + aw - x), min(h, ay + ah - y)
            if sx1 <= sx0 or sy1 <= sy0:
                continue
            cover[y + sy0 - ay:y + sy1 - ay, x + sx0 - ax:x + sx1 - ax] |= mask[sy0:sy1, sx0:sx1]
        # Include the lettering's outline, then keep one bit per cell.
        cover = _grow(cover, 2)
        cells = cover.reshape(ah // CELL, CELL, aw // CELL, CELL).any(axis=(1, 3))
        if not cells.any():
            continue
        cues.append((kind, (ax - px, ay - py, aw, ah), aw // CELL, ah // CELL, _hex(cells)))
    return cues
