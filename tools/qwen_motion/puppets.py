"""Assemble a panel scene: character rigs and lifted lettering.

Inputs are detections in panel pixels; the output is one SCENE line for
the renderer (src/panel_motion.rs, Scene::parse). No model runs here.
"""
import re

import numpy as np
from PIL import Image, ImageFilter

CELL = 4
EMOTIONS = ("happy", "angry", "surprised", "sad", "calm")

# Danbooru tags read by the expression tagger, grouped by the motion they start.
EXPRESSION_TAGS = {
    "angry": ("angry", "anger_vein", "annoyed"),
    "surprised": ("surprised", ":o", "scared"),
    "nervous": ("sweatdrop", "sweat", "nervous", "nervous_sweating", "flying_sweatdrops"),
    "happy": ("smile", ":d", "laughing", "grin"),
    "sad": ("crying", "tears", "sad", "shaded_face"),
    # Rendered as quick, shallow breaths (Kind::Flushed).
    "flushed": ("blush", "full-face_blush", "heavy_breathing", "ahegao", "heart-shaped_pupils", "drooling",
                "saliva", "tongue_out"),
}
TAG_NAMES = tuple(t for group in EXPRESSION_TAGS.values() for t in group)
# First match wins: a sweating smile is an awkward laugh, not plain joy.
# Lowered 2026-12-06: on three test spreads, smiles at .35-.39, open-mouthed
# surprise at .32-.34 and sadness at .40 were left calm (25 of 49 faces).
# A strong blush: 88 of 134 heads on adult pages, 3 of 180 on others.
EXPRESSION_ORDER = (("angry", .35), ("surprised", .3), ("flushed", .5), ("nervous", .4), ("happy", .33),
                    ("sad", .35))


# Mood words in a ToriiGate caption (torii.py), for characters the tagger left calm.
MOOD_WORDS = {
    "angry": r"angry|angrily|anger|furious|enraged|rage|glar(?:e|es|ing)|annoyed|irritated|scowl(?:s|ing)?",
    "sad": (r"sad|sadly|sadness|cr(?:y|ies|ying)|tears?|tearful|weep(?:s|ing)?|sob(?:s|bing)?|distress(?:ed)?"
            r"|downcast|upset|gloomy|depressed"),
    "surprised": r"surprised?|shock(?:ed)?|startled|astonished|stunned|wide-eyed|gasp(?:s|ing)?",
    "nervous": r"nervous(?:ly)?|worried|anxious(?:ly)?|sweat(?:s|ing|y)?|embarrassed|flustered|uneasy|panick(?:ed|ing)",
    "happy": r"smil(?:e|es|ed|ing)|laugh(?:s|ed|ing)?|grin(?:s|ning)?|cheerful(?:ly)?|happ(?:y|ily)|joyful(?:ly)?|giggl(?:e|es|ed|ing)",
}
MOOD_PATTERNS = {kind: re.compile(r"\b(?:" + words + r")\b") for kind, words in MOOD_WORDS.items()}
NEGATED = re.compile(r"(?:\bno|\bnot|\bwithout|\bnever|n't)\W+(?:\w+\W+)?$")


def caption_mood(text):
    """The one mood a caption gives a panel's characters, or None when it
    names none or several (one character crying while another smiles)."""
    text = text.lower().replace("’", "'")
    found = set()
    for kind, pattern in MOOD_PATTERNS.items():
        for match in pattern.finditer(text):
            if not NEGATED.search(text[max(0, match.start() - 30):match.start()]):
                found.add(kind)
    return found.pop() if len(found) == 1 else None


def expression(scores):
    """The motion for one face from its tag probabilities; calm when unsure."""
    for kind, threshold in EXPRESSION_ORDER:
        if max((scores.get(t, 0.) for t in EXPRESSION_TAGS[kind]), default=0.) >= threshold:
            return kind
    return "calm"


def face_crop(image, face, width, height):
    """The face with room for sweat and symbols beside it."""
    fx0, fy0, fx1, fy1 = face
    fw, fh = fx1 - fx0, fy1 - fy0
    return image.crop((max(0, int(fx0 - .8 * fw)), max(0, int(fy0 - .6 * fh)),
                       min(width, int(fx1 + .8 * fw)), min(height, int(fy1 + .8 * fh))))


def _smooth(x):
    x = np.clip(x, 0, 1)
    return x * x * (3 - 2 * x)


def blur(a, radius):
    image = Image.fromarray((np.clip(a, 0, 1) * 255).astype(np.uint8))
    return np.asarray(image.filter(ImageFilter.GaussianBlur(radius)), np.float32) / 255


def head_from_body(body):
    """A head estimate for a figure whose face was not found (back views,
    small or turned figures): the top of the body box."""
    x0, y0, x1, y1 = body
    w, h = x1 - x0, y1 - y0
    side = max(8, min(0.45 * w, 0.28 * h))
    cx = (x0 + x1) / 2
    return cx - side / 2, y0, cx + side / 2, y0 + side


def characters(faces, bodies, width, height, face_score=.35, body_score=.5, limit=10):
    """Pair faces with bodies; bodies without a face get an estimated head.
    Boxes are (x0, y0, x1, y1) in panel pixels. Returns reading-ordered
    dicts with face, body and whether the face was detected."""
    chars = []
    used = set()
    for score, face in sorted(faces, key=lambda f: -f[0]):
        if score < face_score:
            continue
        fx0, fy0, fx1, fy1 = face
        if fx1 - fx0 < 6 or fy1 - fy0 < 6:
            continue
        cx, cy = (fx0 + fx1) / 2, (fy0 + fy1) / 2
        own = [(i, b) for i, (_, b) in enumerate(bodies)
               if b[0] <= cx <= b[2] and b[1] <= cy <= b[3]]
        if own:
            i, body = min(own, key=lambda ib: (ib[1][2] - ib[1][0]) * (ib[1][3] - ib[1][1]))
            used.add(i)
        else:
            fw, fh = fx1 - fx0, fy1 - fy0
            body = (fx0 - fw, fy0, fx1 + fw, fy1 + 2.5 * fh)
        chars.append({"face": face, "body": body, "seen": True})
    for i, (score, body) in enumerate(bodies):
        if i in used or score < body_score:
            continue
        if any(c["body"] == body for c in chars):
            continue
        chars.append({"face": head_from_body(body), "body": body, "seen": False})
    chars.sort(key=lambda c: (round(c["face"][1] / max(1, .25 * height)), -c["face"][0]))
    return chars[:limit]


def _overlap(a, b):
    """Intersection area of two (x, y, w, h) boxes."""
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    return max(0, min(ax + aw, bx + bw) - max(ax, bx)) * max(0, min(ay + ah, by + bh) - max(ay, by))


def loose_figures(panels, faces, bodies, width, height, min_area=.01):
    """Boxes for figures outside every detected panel, so they get a scene of
    their own. Borderless close-ups and panels that bleed off the page are
    often missed by the panel detector while their heads score .85 and more.
    panels, faces and bodies are (x0, y0, x1, y1); faces and bodies scored."""
    def inside(box, area):
        cx, cy = (box[0] + box[2]) / 2, (box[1] + box[3]) / 2
        return area[0] <= cx < area[2] and area[1] <= cy < area[3]
    loose = [f for s, f in faces if s >= .35 and not any(inside(f, p) for p in panels)]
    boxes = []
    for score, body in sorted(bodies, key=lambda b: -b[0]):
        if score < .5 or any(inside(body, p) for p in panels):
            continue
        box = list(body)
        for f in loose:
            if inside(f, body):  # The head often sticks out above the body box.
                box = [min(box[0], f[0]), min(box[1], f[1]), max(box[2], f[2]), max(box[3], f[3])]
        boxes.append(box)
    for f in loose:
        if not any(inside(f, b) for b in boxes):
            fw, fh = f[2] - f[0], f[3] - f[1]
            boxes.append([f[0] - .5 * fw, f[1] - .2 * fh, f[2] + .5 * fw, f[3] + 1.5 * fh])
    out = []
    for b in boxes:
        b = (max(0, round(b[0])), max(0, round(b[1])), min(width, round(b[2])), min(height, round(b[3])))
        area = (b[2] - b[0]) * (b[3] - b[1])
        if b[2] <= b[0] or b[3] <= b[1] or area < min_area * width * height:
            continue
        if any(_overlap((b[0], b[1], b[2] - b[0], b[3] - b[1]), (o[0], o[1], o[2] - o[0], o[3] - o[1])) > .5 * area
               for o in out):
            continue
        out.append(b)
    return out


def rig(char, width, height, silhouette, protect):
    """Head and body weights for one character, in a window of whole cells.
    Returns ((x, y, w, h), head, body, pivot, scale) in panel pixels, or None."""
    fx0, fy0, fx1, fy1 = char["face"]
    bx0, by0, bx1, by1 = char["body"]
    fw, fh = fx1 - fx0, fy1 - fy0
    cx, cy = (fx0 + fx1) / 2, (fy0 + fy1) / 2
    x0 = int(max(0, min(bx0, cx - 1.3 * fw) - 10))
    y0 = int(max(0, min(by0, fy0 - .6 * fh) - 10))
    x1 = int(min(width, max(bx1, cx + 1.3 * fw) + 10))
    y1 = int(min(height, by1 + 10))
    w, h = (x1 - x0) // CELL * CELL, (y1 - y0) // CELL * CELL
    if w < 4 * CELL or h < 4 * CELL:
        return None
    xs = np.arange(x0, x0 + w, dtype=np.float32)[None, :]
    ys = np.arange(y0, y0 + h, dtype=np.float32)[:, None]
    edge = np.minimum(np.minimum(xs, width - 1 - xs), np.minimum(ys, height - 1 - ys))
    keep = (1 - protect[y0:y0 + h, x0:x0 + w]) * _smooth(edge / 14)
    shape = silhouette[y0:y0 + h, x0:x0 + w]
    d = ((xs - cx) / (.95 * fw)) ** 2 + ((ys - (cy - .1 * fh)) / (.95 * fh)) ** 2
    core = ((xs >= fx0) & (xs < fx1) & (ys >= fy0) & (ys < fy1)).astype(np.float32)
    head = _smooth((1.25 - d) / .6) * np.maximum(shape, core) * keep
    bw = max(1., bx1 - bx0)
    body = (_smooth((xs - bx0) / (.15 * bw + 1)) * _smooth((bx1 - xs) / (.15 * bw + 1))
            * _smooth((ys - (fy1 - .2 * fh)) / (.3 * fh))
            * _smooth((by0 + .85 * (by1 - by0) - ys) / (.25 * (by1 - by0) + 1)))
    body = np.maximum(body * shape * keep, head)
    if head.max() < .2 and body.max() < .2:
        return None  # Lettering or the panel border covers the figure.
    pool = lambda a: np.round(a.reshape(h // CELL, CELL, w // CELL, CELL).mean(axis=(1, 3)) * 255).astype(np.uint8)
    pivot = (round(cx - x0), round(fy1 + .15 * fh - y0))
    # Motion grows with the face; close-ups need up to 4x (the renderer's limit)
    # or a face filling the panel moves a few pixels only.
    scale = int(np.clip(fh / 70, .6, 4.) * 100)
    return (x0, y0, w, h), pool(head), pool(body), pivot, scale


def protection(instances, panel, size):
    """Soft mask of lettering and balloons over the panel, from page-level
    (score, (x, y, w, h), mask) instances."""
    px, py = panel[:2]
    width, height = size
    out = np.zeros((height, width), np.float32)
    for _, (x, y, w, h), mask in instances:
        ax0, ay0 = max(x, px), max(y, py)
        ax1, ay1 = min(x + w, px + width), min(y + h, py + height)
        if ax1 <= ax0 or ay1 <= ay0:
            continue
        sub = mask[ay0 - y:ay1 - y, ax0 - x:ax1 - x]
        region = out[ay0 - py:ay1 - py, ax0 - px:ax1 - px]
        np.maximum(region, sub, out=region)
    return np.clip(blur(out, 4) * 3, 0, 1)


def scene_line(rigs, decals):
    """rigs: [(kind, rect, head, body, pivot, scale)]; decals: effects.sfx_cues
    output. Rectangles in panel pixels. Returns the SCENE reply or None."""
    rects = [r[1] for r in rigs] + [d[1] for d in decals]
    if not rects:
        return None
    ux0 = min(r[0] for r in rects)
    uy0 = min(r[1] for r in rects)
    ux1 = max(r[0] + r[2] for r in rects)
    uy1 = max(r[1] + r[3] for r in rects)
    parts = [f"SCENE {ux0} {uy0} {ux1 - ux0} {uy1 - uy0}"]
    for i, (kind, (x, y, w, h), head, body, (pvx, pvy), scale) in enumerate(rigs):
        rows, cols = head.shape
        parts.append(f"P {kind} {x - ux0} {y - uy0} {w} {h} {cols} {rows} "
                     f"{head.tobytes().hex()} {body.tobytes().hex()} {pvx} {pvy} {scale} {i * 250}")
    for j, (kind, (x, y, w, h), cols, rows, bits) in enumerate(decals):
        parts.append(f"S {kind} {x - ux0} {y - uy0} {w} {h} {cols} {rows} {bits} {150 + j * 200}")
    return " | ".join(parts)


def reading_order(boxes, width, height, smallest=.01):
    """Panels (x0, y0, x1, y1) in manga reading order: the right page of a
    spread first, rows from the top, right to left within a row. Tiny boxes
    and boxes that contain another panel are dropped."""
    page = width * height
    boxes = [b for b in boxes if (b[2] - b[0]) * (b[3] - b[1]) >= smallest * page]

    def inside(a, b):  # a mostly inside b
        ix = max(0, min(a[2], b[2]) - max(a[0], b[0]))
        iy = max(0, min(a[3], b[3]) - max(a[1], b[1]))
        return ix * iy >= .9 * (a[2] - a[0]) * (a[3] - a[1])

    boxes = [b for b in boxes if not any(o is not b and inside(o, b) and o != b for o in boxes)]
    unique = []
    for b in boxes:
        if b not in unique:
            unique.append(b)
    spread = width > 1.25 * height
    out = []
    for side in (0, 1):
        group = sorted((b for b in unique
                        if (0 if not spread or (b[0] + b[2]) / 2 >= width / 2 else 1) == side),
                       key=lambda b: b[1])
        rows = []
        for b in group:
            for row in rows:
                ref = row[0]
                overlap = min(b[3], ref[3]) - max(b[1], ref[1])
                if overlap > .5 * min(b[3] - b[1], ref[3] - ref[1]):
                    row.append(b)
                    break
            else:
                rows.append([b])
        for row in rows:
            out += sorted(row, key=lambda b: -b[2])
    return out


def outside_bubbles(sounds, bubbles):
    """Onomatopoeia whose center is not inside a speech balloon; '!' and
    lettering inside balloons belong to the dialogue."""
    kept = []
    for score, (x, y, w, h), mask in sounds:
        cx, cy = round(x + w / 2), round(y + h / 2)
        inside = False
        for _, (bx, by, bw, bh), bmask in bubbles:
            if bx <= cx < bx + bw and by <= cy < by + bh and bmask[cy - by, cx - bx]:
                inside = True
                break
        if not inside:
            kept.append((score, (x, y, w, h), mask))
    return kept


def first_row(ordered, width, height):
    """How many panels, in reading order, share the first panel's row on its
    page. At least one."""
    if not ordered:
        return 1
    spread = width > 1.25 * height
    side = lambda b: 0 if not spread or (b[0] + b[2]) / 2 >= width / 2 else 1
    first = ordered[0]
    count = 0
    for b in ordered:
        overlap = min(b[3], first[3]) - max(b[1], first[1])
        if side(b) != side(first) or overlap <= .5 * min(b[3] - b[1], first[3] - first[1]):
            break
        count += 1
    return max(1, count)
