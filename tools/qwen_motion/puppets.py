"""Assemble a panel scene: character rigs and lifted lettering.

Inputs are detections in panel pixels; the output is one SCENE line for
the renderer (src/panel_motion.rs, Scene::parse). No model runs here.
"""
import numpy as np
from PIL import Image, ImageFilter

CELL = 4

# Danbooru tags read by the expression tagger, grouped by the motion they start.
EXPRESSION_TAGS = {
    "angry": ("angry", "anger_vein", "annoyed"),
    "surprised": ("surprised", ":o", "scared"),
    "nervous": ("sweatdrop", "sweat", "nervous", "nervous_sweating", "flying_sweatdrops"),
    "happy": ("smile", ":d", "grin"),
    "laugh": ("laughing",),
    "twitch": ("twitching", "trembling", "shaking"),
    "shy": ("shy", "embarrassed", "flustered"),
    "sad": ("crying", "tears", "sad", "shaded_face"),
    # Rendered as quick, shallow breaths (Kind::Flushed).
    "flushed": ("blush", "full-face_blush", "heavy_breathing", "ahegao", "heart-shaped_pupils", "drooling",
                "saliva", "tongue_out"),
}
TAG_NAMES = tuple(t for group in EXPRESSION_TAGS.values() for t in group) + (
    "looking_to_the_side", "looking_down", "averting_eyes", "covering_face", "wince", "grimace",
)
# First match wins: a sweating smile is an awkward laugh, not plain joy.
# Lowered 2026-12-06: on three test spreads, smiles at .35-.39, open-mouthed
# surprise at .32-.34 and sadness at .40 were left calm (25 of 49 faces).
# A strong blush: 88 of 134 heads on adult pages, 3 of 180 on others.
EXPRESSION_ORDER = (("angry", .35), ("twitch", .32), ("laugh", .30), ("surprised", .3), ("shy", .30),
                    ("flushed", .5), ("nervous", .4), ("happy", .33), ("sad", .35))


def expression(scores):
    """The motion for one face from its tag probabilities; calm when unsure."""
    evidence = {kind: max(scores.get(tag, 0.) for tag in tags) for kind, tags in EXPRESSION_TAGS.items()}
    # A brief flinch needs a visible wince combined with a second sign of strain.
    # A single closed eye or highlights in the eye can also be a wink.
    if scores.get("wince", 0.) >= .30 and max(scores.get("tears", 0.), scores.get("grimace", 0.)) >= .4:
        evidence["twitch"] = 1.
    # A blush by itself is common in color artwork. Look for an averted gaze
    # or a covered face before selecting the slower, tucked-in pose.
    if scores.get("blush", 0.) >= .5 and max(scores.get(tag, 0.) for tag in
            ("looking_to_the_side", "looking_down", "averting_eyes", "covering_face")) >= .4:
        evidence["shy"] = 1.
    for kind, threshold in EXPRESSION_ORDER:
        if evidence[kind] >= threshold:
            return kind
    return "calm"


def face_crop(image, face, width, height):
    """The face with room for sweat and symbols beside it."""
    fx0, fy0, fx1, fy1 = face
    fw, fh = fx1 - fx0, fy1 - fy0
    return image.crop((max(0, int(fx0 - .8 * fw)), max(0, int(fy0 - .6 * fh)),
                       min(width, int(fx1 + .8 * fw)), min(height, int(fy1 + .8 * fh))))


def _shaft_coverage(image, segment, width):
    """Include both shaded faces of a bar when an interior crease supplied one edge."""
    lx, ly, tx, ty, radius = segment
    length = np.hypot(tx - lx, ty - ly)
    ux, uy = (tx - lx) / length, (ty - ly) / length
    vx, vy = -uy, ux
    limit = int(np.ceil(.45 * width))
    offsets = np.arange(-limit, limit + 1)
    colors = np.asarray(image, np.int16)
    bounds = []
    for t in np.linspace(.22, .78, 7):
        px = np.rint(lx + t * (tx - lx) + offsets * vx).astype(int).clip(0, image.width - 1)
        py = np.rint(ly + t * (ty - ly) + offsets * vy).astype(int).clip(0, image.height - 1)
        row = colors[py, px]
        similar = np.abs(row - row[limit]).max(axis=-1) <= 55
        # At this scale a highlight along a bevel is one or two pixels. Bridge it
        # when it has shaft-colored material on both sides.
        bridged = similar.copy()
        for gap in (1, 2):
            both = similar[:-(gap + 1)] & similar[gap + 1:]
            for offset in range(1, gap + 1):
                bridged[offset:offset + len(both)] |= both
        similar = bridged
        before = np.flatnonzero(~similar[:limit])
        after = np.flatnonzero(~similar[limit + 1:])
        if before.size and after.size:
            bounds.append((before[-1] - limit, after[0] + 1))
    if len(bounds) < 6:
        return segment
    lo, hi = np.median(bounds, axis=0)
    full_radius = (hi - lo) * .5
    if (full_radius < radius + 1.5 or full_radius > .23 * width or
            np.max(np.median(abs(np.array(bounds) - [lo, hi]), axis=0)) > 2):
        return segment
    shift = (hi + lo) * .5
    return lx + shift * vx, ly + shift * vy, tx + shift * vx, ty + shift * vy, full_radius


def mouth_stick(image, face, *, allow_wide=False, ice_bar=False, lips=True):
    """Locate a straight shaft ending at the lips after an independent mouth-prop tag.

    Return (lip x/y, outer tip x/y, radius) in panel pixels. Opposing edges must
    run alongside each other, stop in the mouth region and meet another ink mark.
    With `lips=False` the last check is skipped: closed lips around the shaft,
    or a shaft covering the mouth, leave no separate ink there.
    """
    prop = _locate_shaft(image, face, allow_wide, ice_bar, 100, lips=lips)
    if prop is None and ice_bar and max(face[2] - face[0], (face[3] - face[1]) / 1.15) > 100:
        # A one-pixel shift of the crop can erase an antialiased edge at one scale.
        prop = _locate_shaft(image, face, allow_wide, ice_bar, 110, lips=lips)
    return prop


def clipped_bar(image, face):
    """Visible part of a broad ice pop cut off by the panel. Caller checks food tags."""
    left, top, right, bottom = face
    fw, fh = right - left, bottom - top
    cx, cy = left + .5 * fw, top + .74 * fh
    if min(cx, cy, image.width - 1 - cx, image.height - 1 - cy) > 2 * max(fw, fh):
        return None  # Every panel edge is outside the shaft search window.
    for sample_width in (105, 150):
        prop = _locate_shaft(image, face, True, True, sample_width, clipped=True)
        if prop is None or 2 * prop[4] + .5 < .20 * fw:
            continue
        mx, my, tx, ty, radius = prop
        dx, dy = tx - mx, ty - my
        length = np.hypot(dx, dy)
        # t=1 at the end of the paired edges. Their centre can reach the
        # boundary slightly later because the bar crosses it at an angle.
        end = float("inf")
        for origin, delta, size in ((mx, dx, image.width), (my, dy, image.height)):
            if delta:
                border = size - 1 if delta > 0 else 0
                end = min(end, (border - origin) / delta)
        if not 0 <= mx < image.width or not 0 <= my < image.height:
            continue
        if end < 1 or (end - 1) * length > 1.5 * radius + 2:
            continue
        # The filling must continue into the last visible strip. Average
        # patches to compare screentones independently of individual dots.
        pad = max(1, round(.20 * radius))
        def filling(t):
            x, y = round(mx + t * dx), round(my + t * dy)
            box = (max(0, x - pad), max(0, y - pad),
                   min(image.width, x + pad + 1), min(image.height, y + pad + 1))
            return np.asarray(image.resize((1, 1), Image.Resampling.BOX, box=box), np.int16)

        reference = filling(.65)
        if all(abs(filling(t) - reference).max() <= 35 for t in (1., (1. + end) / 2, end)):
            return mx, my, round(mx + end * dx), round(my + end * dy), radius
    return None


def _lower_face(xs, ys, fx, fy, sfw, sfh, below=1.):
    """Where the lips can be on a tilted or turned face: the middle of the
    lower face. The mouth is not detected; an object's inner end marks it.
    Face boxes often stop at the chin; `below` > 1 reaches past it, where an
    outlined neck would also start."""
    return (np.abs(xs - (fx + .5 * sfw)) <= .35 * sfw) & (ys >= fy + .55 * sfh) & (ys <= fy + below * sfh)


def _grow(seed, allowed, limit):
    """Pixels of allowed within at most limit four-neighbour steps of seed."""
    grown = seed & allowed
    if limit <= 0 or not grown.any():
        return grown
    h, w = grown.shape
    # One integer for the whole grid. At least one zero bit between rows
    # keeps horizontal shifts from wrapping into the next scanline.
    row_bytes = w // 8 + 1
    stride = 8 * row_bytes

    def pack(mask):
        rows = np.packbits(mask, axis=1, bitorder="little")
        if rows.shape[1] < row_bytes:
            padded = np.zeros((h, row_bytes), np.uint8)
            padded[:, :-1] = rows
            rows = padded
        return int.from_bytes(rows.tobytes(), "little")

    mask = pack(np.broadcast_to(allowed, grown.shape))
    bits = pack(grown)
    for _ in range(limit):
        step = (bits | bits << 1 | bits >> 1 | bits << stride | bits >> stride) & mask
        if step == bits:
            break
        bits = step
    rows = np.frombuffer(bits.to_bytes(h * row_bytes, "little"), np.uint8).reshape(h, row_bytes)
    return np.unpackbits(rows, axis=1, count=w, bitorder="little").view(np.bool_)


def mouth_object(image, face, *, sample_width=96):
    """Anything held at the lips: an outlined region, of any fill, that starts
    at the mouth and reaches away from the face, such as a stick, a lollipop
    or a finger. Return (lip x/y, far end x/y, radius) in panel pixels."""
    left, top, right, bottom = face
    fw, fh = right - left, bottom - top
    if min(fw, fh) < 32:
        return None
    ox, oy = max(0, int(left - 1.2 * fw)), max(0, int(top + .2 * fh))
    ex, ey = min(image.width, int(right + 1.2 * fw)), min(image.height, int(bottom + 1.4 * fh))
    scale = min(1., sample_width / fw)
    small = image.crop((ox, oy, ex, ey)).convert("L").resize(
        (max(1, round((ex - ox) * scale)), max(1, round((ey - oy) * scale))), Image.Resampling.BOX)
    lum = np.asarray(small, np.float32)
    local = np.asarray(small.filter(ImageFilter.BoxBlur(3)), np.float32)
    # Outlines are darker than their surroundings; regions are what they enclose.
    free = (lum >= local - 18) & (lum >= 60)
    h, w = free.shape
    sfw, sfh = fw * scale, fh * scale
    fx, fy = (left - ox) * scale, (top - oy) * scale
    mx, my = fx + .5 * sfw, fy + .74 * sfh
    ys, xs = np.mgrid[0:h, 0:w]
    limit = 2 * (w + h)
    # The face's own skin, grown from the cheeks; the lips do not close it off.
    cheeks = (np.abs(xs - mx) < .25 * sfw) & (np.abs(ys - (fy + .45 * sfh)) < .08 * sfh)
    skin = _grow(cheeks, free, limit)
    near = _lower_face(xs, ys, fx, fy, sfw, sfh)
    open_ = free & ~skin
    left_over = near & open_
    cx, cy = fx + .5 * sfw, fy + .5 * sfh
    best, picked = 0., None
    for _ in range(8):
        if left_over.sum() < 2:
            break
        y0, x0 = np.argwhere(left_over)[0]
        seed = np.zeros_like(left_over)
        seed[y0, x0] = True
        region = _grow(seed, open_, limit)
        left_over &= ~region
        area = region.sum()
        if not .01 * sfw * sfh <= area <= 1.2 * sfw * sfh:
            continue
        rx, ry = xs[region], ys[region]
        # The two ends of its main axis; the one nearer the face is at the lips.
        px, py = rx - rx.mean(), ry - ry.mean()
        ux, uy = np.linalg.eigh(np.cov(np.stack([px, py])))[1][:, -1]
        proj = px * ux + py * uy
        span = proj.max() - proj.min()
        ends = [(rx[sel].mean(), ry[sel].mean()) for sel in
                (proj <= proj.min() + .05 * span, proj >= proj.max() - .05 * span)]
        (lx, ly), (tx, ty) = sorted(ends, key=lambda p: np.hypot(p[0] - cx, p[1] - cy))
        if not near[min(h - 1, round(ly)), min(w - 1, round(lx))]:
            continue
        length = np.hypot(tx - lx, ty - ly)
        if length < .25 * sfw:
            continue
        # It reaches away from the face rather than lying across it.
        if np.hypot(tx - cx, ty - cy) < np.hypot(lx - cx, ly - cy) + .20 * sfw:
            continue
        ux, uy = (tx - lx) / length, (ty - ly) / length
        along = (rx - lx) * ux + (ry - ly) * uy
        across = np.abs((rx - lx) * uy - (ry - ly) * ux)
        middle = (along > .2 * length) & (along < .8 * length)
        if not middle.any():
            continue
        radius = float(np.percentile(across[middle], 90))
        if not .02 * sfw <= radius <= .40 * sfw or length < 2.2 * radius:
            continue
        inside = ((along >= -radius) & (along <= length + radius) & (across <= 1.3 * radius)).mean()
        if inside < .75:
            continue
        score = inside * min(1., length / sfw)
        if score > best:
            best = score
            picked = lx, ly, tx, ty, radius
    if picked is None:
        return None
    lx, ly, tx, ty, radius = picked
    return (round(ox + lx / scale), round(oy + ly / scale), round(ox + tx / scale), round(oy + ty / scale),
            max(1, round(radius / scale)))


def mouth_direction(image, face, *, sample_width=96, min_strength=.20):
    """Axis of something held at the lips whose outline is not closed: the
    direction from the mouth with the strongest pair of parallel edges, as
    the two sides of a stick. Return (lip x/y, point along it x/y, radius) in
    panel pixels, or None without such a pair."""
    left, top, right, bottom = face
    fw, fh = right - left, bottom - top
    if min(fw, fh) < 32:
        return None
    ox, oy = max(0, int(left - 1.2 * fw)), max(0, int(top + .2 * fh))
    ex, ey = min(image.width, int(right + 1.2 * fw)), min(image.height, int(bottom + 1.4 * fh))
    scale = min(1., sample_width / fw)
    small = image.crop((ox, oy, ex, ey)).convert("L").resize(
        (max(1, round((ex - ox) * scale)), max(1, round((ey - oy) * scale))), Image.Resampling.BOX)
    gy, gx = np.gradient(np.asarray(small, np.float32))
    magnitude = np.hypot(gx, gy)
    y, x = np.where(magnitude > 20)
    if len(x) < 12:
        return None
    nx, ny = gx[y, x] / magnitude[y, x], gy[y, x] / magnitude[y, x]
    sfw, sfh = fw * scale, fh * scale
    mx, my = (left - ox) * scale + .5 * sfw, (top - oy) * scale + .74 * sfh
    reach = int(np.ceil(.5 * sfw))
    narrow, wide = max(2, round(.04 * sfw)), min(round(.8 * sfw), 2 * reach)
    best, picked = 0, None
    for angle in np.deg2rad(np.arange(0, 360, 2.5)):
        ux, uy = np.cos(angle), np.sin(angle)
        if uy < -.5:
            continue  # Up into the face.
        along = (x - mx) * ux + (y - my) * uy
        across = (x - mx) * uy - (y - my) * ux
        keep = ((along >= .10 * sfw) & (along <= .9 * sfw) & (np.abs(nx * ux + ny * uy) < .25)
                & (np.abs(across) < reach))
        lines = np.convolve(np.bincount(np.rint(across[keep]).astype(int) + reach, minlength=2 * reach + 1),
                            [1, 1, 1], "same")
        for gap in range(narrow, wide + 1):
            pair = np.minimum(lines[:-gap], lines[gap:])
            i = int(np.argmax(pair))
            if pair[i] > best:
                sides = keep & (np.minimum(np.abs(across - (i - reach)), np.abs(across - (i + gap - reach))) <= 1.5)
                best, picked = pair[i], (ux, uy, i + gap / 2 - reach, gap / 2, np.percentile(along[sides], 5))
    if picked is None or best < min_strength * sfw:
        return None
    ux, uy, offset, radius, start = picked
    # The lips sit between the two edges, where they begin: the mouth point is
    # only an estimate on a tilted or turned face.
    start = start if start > .15 * sfw else 0.
    lx, ly = mx + offset * uy + start * ux, my - offset * ux + start * uy
    to_panel = lambda px, py: (round(ox + px / scale), round(oy + py / scale))
    (plx, ply), (ptx, pty) = to_panel(lx, ly), to_panel(lx + .6 * sfw * ux, ly + .6 * sfw * uy)
    return plx, ply, ptx, pty, max(1, round(radius / scale))


def mouth_mass(image, face, **options):
    """`mouth_mass_detail` without the name of the reading that found it."""
    return mouth_mass_detail(image, face, **options)[0]


MASS_READINGS = ("tone", "two-tone", "mosaic")


def mouth_mass_detail(image, face, *, sample_width=160, readings=MASS_READINGS, strict=False, blocks=True,
                      strict_tone=False):
    """A filled region held at the lips and reaching away from the face, without
    an outline: a bar seen end-on in solid ink, a toned object with hatching
    or highlights on it, or a blur over one ("tone"); a base tone crossed by
    stripes or thick marker bands ("two-tone"); or a mosaic ("mosaic").
    Only the given `readings` run. `strict` asks for a longer, fuller bar.
    `strict_tone` applies that requirement only to the single-tone pass.
    `blocks=False` accepts a mosaic without checking its block edges.
    Return ((lip x/y, far end x/y, radius) in panel pixels, reading) or
    (None, None)."""
    left, top, right, bottom = face
    fw, fh = right - left, bottom - top
    if min(fw, fh) < 32:
        return None, None
    ox, oy = max(0, int(left - 1.5 * fw)), max(0, int(top))
    ex, ey = min(image.width, int(right + 1.5 * fw)), min(image.height, int(bottom + 2. * fh))
    scale = min(1., sample_width / fw)
    small = image.crop((ox, oy, ex, ey)).convert("L").resize(
        (max(1, round((ex - ox) * scale)), max(1, round((ey - oy) * scale))), Image.Resampling.BOX)
    # Thin lines, hatching and highlights drawn over the object go; its
    # overall tone stays.
    lum = np.asarray(small.filter(ImageFilter.MedianFilter(5)), np.float32)
    h, w = lum.shape
    sfw, sfh = fw * scale, fh * scale
    fx, fy = (left - ox) * scale, (top - oy) * scale
    cx, cy = fx + .5 * sfw, fy + .5 * sfh
    ys, xs = np.mgrid[0:h, 0:w]
    # A flat object over the mouth can start at the chin line; skin-toned
    # regions such as the neck are excluded below.
    near = _lower_face(xs, ys, fx, fy, sfw, sfh, below=1.1)
    cheeks = (np.abs(xs - cx) < .25 * sfw) & (np.abs(ys - (fy + .45 * sfh)) < .08 * sfh)
    skin = float(np.median(lum[cheeks])) if cheeks.any() else 255.
    # Only crop sides that coincide with the panel edge count as "off the panel".
    edge = np.zeros_like(near)
    if oy == 0: edge[0] = True
    if ey == image.height: edge[-1] = True
    if ox == 0: edge[:, 0] = True
    if ex == image.width: edge[:, -1] = True
    # Below the eyes, and only as far from the mouth as the shape is judged.
    below_eyes = (ys >= fy + .62 * sfh) & (np.hypot(xs - cx, ys - (fy + .8 * sfh)) <= 1.3 * sfw)
    limit = 2 * (w + h)

    def found(similar, seed, parts=(), *, require_strict=strict):
        grown = _close(_grow(seed, similar & below_eyes, limit), 2)
        prop = _held_shape(grown, seed, xs, ys, edge, cx, cy, sfw, strict=require_strict)
        if prop is None:
            return None
        lx, ly, tx, ty, radius = prop
        if parts:
            # Each tone covers a fair share of the bar itself.
            length = np.hypot(tx - lx, ty - ly)
            ux, uy = (tx - lx) / length, (ty - ly) / length
            along = (xs - lx) * ux + (ys - ly) * uy
            bar = grown & (along >= 0) & (along <= length) & (np.abs((xs - lx) * uy - (ys - ly) * ux) <= radius)
            if min((part & bar).sum() for part in parts) < .15 * max(1, bar.sum()):
                return None
        return (round(ox + lx / scale), round(oy + ly / scale), round(ox + tx / scale),
                round(oy + ty / scale), max(1, round(radius / scale)))

    gy, gx = np.gradient(lum)
    flat = np.hypot(gx, gy) < 6
    candidates = near & flat & (np.abs(lum - skin) > 25)
    tones = []
    if candidates.sum() >= .003 * sfw * sfh:
        # The commonest tones near the lips: hair or clothes can outnumber
        # the object there.
        bins = np.bincount((lum[candidates] // 16).astype(int), minlength=16)
        tones = [float(np.median(lum[candidates][(lum[candidates] // 16) == band]))
                 for band in np.argsort(bins)[::-1][:4] if bins[band] >= .003 * sfw * sfh]
    similar_to = lambda tone: lum < 70 if tone < 50 else np.abs(lum - tone) <= 20
    # One tone: solid ink, a flat tone, a blur.
    for tone in (tones if "tone" in readings else ()):
        similar = similar_to(tone)
        prop = found(similar, candidates & similar, require_strict=strict or strict_tone)
        if prop is not None:
            return prop, "tone"
    # Two tones: a base crossed by stripes or a few thick marker bands. The
    # second tone counts only right next to the base, so it cannot lead into
    # hair or clothes of the same tone.
    reach = max(2, round(.12 * sfw))
    for base in (tones if "two-tone" in readings else ()):
        body = similar_to(base)
        beside = _dilate(body, reach)
        for mark in tones:
            if abs(base - mark) < 40:
                continue
            bands = similar_to(mark) & beside
            prop = found(body | bands, candidates & (body | bands), (body, bands))
            if prop is not None:
                return prop, "two-tone"
    # A mosaic: blocks of many tones. Averaged over a few blocks it has about
    # one tone, unlike the skin around it. Only the mean counts: lines on a
    # neck vary as much as a mosaic does.
    windows = (.05, .10, .15, .20) if "mosaic" in readings else ()
    for k in (max(2 + i, round(share * sfw)) for i, share in enumerate(windows)):
        coarse = _box_mean(lum, k)
        rough = near & (np.abs(coarse - skin) > 25)
        if rough.sum() < .003 * sfw * sfh:
            continue
        bins = np.bincount((coarse[rough] // 16).astype(int), minlength=16)
        for band in np.argsort(bins)[::-1][:3]:
            if bins[band] < .003 * sfw * sfh:
                continue
            tone = float(np.median(coarse[rough][(coarse[rough] // 16) == band]))
            similar = np.abs(coarse - tone) <= 25
            prop = found(similar, rough & similar)
            # Averaging also turns a background beside the chin into a blotchy
            # tone; a real mosaic has the straight block edges to show for it.
            if prop is not None and (not blocks or _blocky(image, prop)):
                return prop, "mosaic"
    return None, None


def _capsule(prop, x0, y0, x1, y1, share=1.):
    """Pixels of the bar from the lips to its far end, within the box."""
    lx, ly, tx, ty, radius = prop
    ys, xs = np.mgrid[y0:y1, x0:x1]
    length = max(1e-6, np.hypot(tx - lx, ty - ly))
    ux, uy = (tx - lx) / length, (ty - ly) / length
    along = (xs - lx) * ux + (ys - ly) * uy
    return (along >= 0) & (along <= length) & (np.abs((xs - lx) * uy - (ys - ly) * ux) <= share * radius)


def _blocky(image, prop):
    """Whether the bar's inside has the straight, axis-aligned block edges of
    a mosaic, in panel pixels."""
    lx, ly, tx, ty, radius = prop
    x0, y0 = int(max(0, min(lx, tx) - radius)), int(max(0, min(ly, ty) - radius))
    x1, y1 = int(min(image.width, max(lx, tx) + radius + 1)), int(min(image.height, max(ly, ty) + radius + 1))
    if x1 - x0 < 3 or y1 - y0 < 3:
        return False
    gy, gx = np.gradient(np.asarray(image.crop((x0, y0, x1, y1)).convert("L"), np.float32))
    edges = _capsule(prop, x0, y0, x1, y1, .8) & (np.hypot(gx, gy) > 12)
    if edges.sum() < 8:
        return False
    straight = np.minimum(np.abs(gx), np.abs(gy)) <= .25 * np.maximum(np.abs(gx), np.abs(gy))
    return (edges & straight).sum() >= .7 * edges.sum()


def figure_share(silhouette, prop):
    """Share of the bar inside the characters' silhouette (panel pixels, 0..1)."""
    lx, ly, tx, ty, radius = prop
    h, w = silhouette.shape
    x0, y0 = int(max(0, min(lx, tx) - radius)), int(max(0, min(ly, ty) - radius))
    x1, y1 = int(min(w, max(lx, tx) + radius + 1)), int(min(h, max(ly, ty) + radius + 1))
    if x1 <= x0 or y1 <= y0:
        return 0.
    inside = _capsule(prop, x0, y0, x1, y1)
    return float(silhouette[y0:y1, x0:x1][inside].mean()) if inside.any() else 0.


def _box_mean(values, radius):
    """Mean over a (2 * radius + 1) square window, clamped at the borders."""
    padded = np.pad(values, radius + 1, mode="edge")
    total = padded.cumsum(0).cumsum(1)
    n = 2 * radius + 1
    h, w = values.shape
    window = (total[n:n + h, n:n + w] - total[:h, n:n + w] - total[n:n + h, :w] + total[:h, :w])
    return window / (n * n)


def _dilate(mask, steps):
    """Grow a mask by `steps` pixels (4-connected)."""
    out = mask
    for _ in range(steps):
        step = out.copy()
        step[1:] |= out[:-1]
        step[:-1] |= out[1:]
        step[:, 1:] |= out[:, :-1]
        step[:, :-1] |= out[:, 1:]
        out = step
    return out


def _close(mask, steps):
    """Morphological closing: fill gaps and holes up to 2 * steps pixels wide,
    such as lines left inside a region after smoothing."""
    return ~_dilate(~_dilate(mask, steps), steps) | mask


def _held_shape(grown, seed, xs, ys, edge, cx, cy, sfw, *, strict=False):
    """Bar-like part of `grown` near the lips, in sample pixels, or None.
    Only the part within 0.75 face widths counts, so whatever it joins farther
    away does not matter; it must continue past that or off the panel.
    `strict` asks for a longer bar that fills its axis more fully."""
    reach = np.hypot(xs[seed & grown] - cx, ys[seed & grown] - cy)
    if not reach.size:
        return None
    inner = reach <= np.percentile(reach, 20)
    lx, ly = xs[seed & grown][inner].mean(), ys[seed & grown][inner].mean()
    distance = np.hypot(xs - lx, ys - ly)
    window = grown & (distance <= .75 * sfw)
    exits = window & ((distance > .70 * sfw) | edge)
    if exits.sum() < .04 * sfw:
        return None
    tx, ty = xs[exits].mean(), ys[exits].mean()
    length = np.hypot(tx - lx, ty - ly)
    if length < (.40 if strict else .30) * sfw:
        return None
    # It reaches away from the face rather than lying across it.
    if np.hypot(tx - cx, ty - cy) < np.hypot(lx - cx, ly - cy) + .20 * sfw:
        return None
    ux, uy = (tx - lx) / length, (ty - ly) / length
    px, py = xs[window] - lx, ys[window] - ly
    along = px * ux + py * uy
    across = np.abs(px * uy - py * ux)
    middle = (along > .25 * length) & (along < .75 * length)
    if not middle.any():
        return None
    radius = float(np.percentile(across[middle], 90))
    if not .04 * sfw <= radius <= .45 * sfw:
        return None
    inside = (along >= -radius) & (along <= length + radius) & (across <= 1.3 * radius)
    # Most of it lies along one axis and fills it, unlike hair or clothes.
    if inside.mean() < (.85 if strict else .80) or inside.sum() < .55 * 2 * radius * (length + radius):
        return None
    return lx, ly, tx, ty, radius


def _locate_shaft(image, face, allow_wide, ice_bar, sample_width, *, clipped=False, lips=True):
    left, top, right, bottom = face
    fw, fh = right - left, bottom - top
    if min(fw, fh) < 32 or not .4 <= fw / fh <= 2.2:
        return None
    scale = min(1., sample_width / fw, (sample_width * 115 / 100) / fh)
    ox, oy = max(0, int(left - .95 * fw)), max(0, int(top + .15 * fh))
    ex, ey = min(image.width, int(right + .95 * fw)), min(image.height, int(bottom + 1.05 * fh))
    if min(ex - ox, ey - oy) * scale < 16:
        return None
    small = image.crop((ox, oy, ex, ey)).convert("RGB").resize(
        (round((ex - ox) * scale), round((ey - oy) * scale)), Image.Resampling.BILINEAR)
    gy, gx = np.gradient(np.asarray(small.convert("L"), np.float32))
    magnitude = np.hypot(gx, gy)
    y, x = np.where(magnitude > 17)
    if len(x) < 24:
        return None
    nx, ny = gx[y, x] / magnitude[y, x], gy[y, x] / magnitude[y, x]
    sx, sy = small.width / (ex - ox), small.height / (ey - oy)
    fw, fh = fw * sx, fh * sy
    mx, my = (left - ox) * sx + fw * .5, (top - oy) * sy + fh * .74
    hypotheses = []
    min_length = max(12, .16 * fw) if clipped else max(16, .43 * fw)
    min_radius = max(1.5, .015 * fw)
    max_radius = max(3., (.19 if allow_wide else .065) * fw)
    dx, dy = x - mx, y - my
    for angle in np.deg2rad(np.arange(0, 180, 1.5)):
        ux, uy = np.cos(angle), np.sin(angle)
        vx, vy = -uy, ux
        distance = dx * vx + dy * vy
        reach = int(np.ceil(abs(vx) * .37 * fw + abs(vy) * .19 * fh + max_radius + 1))
        alignment = nx * vx + ny * vy
        valid = (abs(distance) <= reach) & (abs(alignment) > .87)
        indices, = np.nonzero(valid)
        bins = np.rint(distance[indices]).astype(int) + reach
        positive = alignment[indices] > 0
        pos = np.bincount(bins[positive], minlength=2 * reach + 1)
        neg = np.bincount(bins[~positive], minlength=2 * reach + 1)
        # One pixel of tolerance absorbs antialiasing and angular quantization.
        p, n = np.convolve(pos, [1, 1, 1], "same"), np.convolve(neg, [1, 1, 1], "same")
        # Filter each axis before the Cartesian product. Keep the same row-major
        # order, including ties, as the full minimum(p, n) matrix.
        pa, = np.nonzero((p >= .74 * min_length) & (pos > 0))
        nb, = np.nonzero((n >= .74 * min_length) & (neg > 0))
        if not pa.size or not nb.size:
            continue
        gap = np.abs(nb[None, :] - pa[:, None])
        ia, ib = np.nonzero((gap >= 2 * min_radius) & (gap <= 2 * max_radius))
        if not ia.size:
            continue
        a, b = pa[ia], nb[ib]
        radius = abs(b - a) * .5
        rank = np.minimum(p[a], n[b]) + .5 * np.minimum(pos[a], neg[b])
        for i in np.argsort(rank)[-4:]:
            hypotheses.append((rank[i], ux, uy, vx, vy, (a[i] + b[i]) * .5 - reach,
                               radius[i], np.sign(b[i] - a[i])))

    best, picked = 0., None
    t = np.arange(-max(small.size) * 1.5, max(small.size) * 1.5, 1.)
    for _, ux, uy, vx, vy, offset, radius, sign in sorted(hypotheses, reverse=True)[:160 if clipped else 80]:
        tx, ty = mx + offset * vx + t * ux, my + offset * vy + t * uy
        pad_x = (radius + 1) * abs(vx) + .5 if clipped else radius + 2
        pad_y = (radius + 1) * abs(vy) + .5 if clipped else radius + 2
        valid = ((tx >= pad_x) & (tx < small.width - pad_x) &
                 (ty >= pad_y) & (ty < small.height - pad_y))
        if valid.sum() < min_length:
            continue
        xs, ys = tx[valid], ty[valid]
        supported = np.ones(len(xs), bool)
        center_delta = np.zeros(len(xs))
        for side in (-1, 1):
            d = side * radius + np.array([[-1.], [0.], [1.]])
            px = np.rint(xs + d * vx).astype(int)
            py = np.rint(ys + d * vy).astype(int)
            normal = gx[py, px] * vx + gy[py, px] * vy
            strength = np.maximum(0, -side * sign * normal)
            supported &= strength.max(axis=0) > 13
            center_delta += .5 * (strength[2] - strength[0]) / np.maximum(1., strength.sum(axis=0))
        indices, = np.where(supported)
        for group in np.split(indices, np.where(np.diff(indices) > 4)[0] + 1):
            if len(group) < .8 * min_length:
                continue
            a, b = group[0], group[-1]
            length = b - a
            if length < max(min_length, (1.3 if clipped else 4.8) * radius) or len(group) < .8 * length:
                continue
            quarter = max(2, len(group) // 4)
            if radius > .065 * fw and abs(center_delta[group[-quarter:]].mean() - center_delta[group[:quarter]].mean()) > .9:
                continue
            for start, end in ((a, b), (b, a)):
                lx, ly, tipx, tipy = xs[start], ys[start], xs[end], ys[end]
                error = ((lx - mx) / (.37 * fw)) ** 2 + ((ly - my) / (.19 * fh)) ** 2
                if error > 1:
                    continue
                tip_error = (((tipx - mx) / ((.35 if clipped else .46) * fw)) ** 2 +
                             ((tipy - my) / ((.20 if clipped else .32) * fh)) ** 2)
                if tip_error < 1:
                    continue
                # A slightly misaligned hypothesis can lose the edges halfway along
                # an otherwise intact shaft. Widen the search just behind that "end".
                direction = np.sign(end - start)
                behind = -direction * np.arange(7., 16.)
                continues = np.ones(behind.size, bool)
                for side in (-1, 1):
                    d = side * radius + np.arange(-3, 4)[:, None]
                    ix = np.rint(lx + behind * ux + d * vx).astype(int).clip(0, small.width - 1)
                    iy = np.rint(ly + behind * uy + d * vy).astype(int).clip(0, small.height - 1)
                    gradient = gx[iy, ix] * vx + gy[iy, ix] * vy
                    continues &= (-side * sign * gradient).max(axis=0) > 13
                if continues.sum() >= 4:
                    continue
                # Behind the inner end, require independent lip ink. A lone rule or
                # a stick lying in front of a blank cheek has no such junction.
                lip_along = ((x - lx) * ux + (y - ly) * uy) * direction
                lip_across = abs((x - lx) * vx + (y - ly) * vy)
                lip = (lip_along > -max(8., .09 * fw)) & (lip_along < 2.) & (lip_across < radius + max(4., .06 * fw))
                if lips and ((lip & (lip_across > radius + 1.5) & (abs(nx * ux + ny * uy) > .55)).sum() < 2 or
                             (lip & (lip_along < -3.5)).sum() < 3):
                    continue
                score = len(group) / length * min(1.2, length / fw) * (1 - .28 * error)
                if score > best:
                    best = score
                    picked = lx, ly, tipx, tipy, radius
    if picked is None:
        return None
    # On a screentoned bar the clearest two edges may enclose just its narrow bevel.
    if allow_wide and picked[4] >= (.035 if ice_bar else .055) * fw:
        picked = _shaft_coverage(small, picked, fw)
    lx, ly, tx, ty, radius = picked
    return (round(ox + lx / sx), round(oy + ly / sy), round(ox + tx / sx), round(oy + ty / sy),
            max(1, round((radius + 1.) / scale)))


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


def large_body(body, width, height):
    return (body[2] - body[0]) * (body[3] - body[1]) >= .45 * width * height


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
        body_conf = 0.
        if own:
            i, body = min(own, key=lambda ib: (ib[1][2] - ib[1][0]) * (ib[1][3] - ib[1][1]))
            used.add(i)
            body_conf = bodies[i][0]
        else:
            fw, fh = fx1 - fx0, fy1 - fy0
            body = (fx0 - fw, fy0, fx1 + fw, fy1 + 2.5 * fh)
        # The detector's confidence, for the settings' "auto" modes.
        chars.append({"face": face, "body": body, "seen": True, "score": score, "body_score": body_conf})
    for i, (score, body) in enumerate(bodies):
        if i in used or score < body_score:
            continue
        if any(c["body"] == body for c in chars):
            continue
        char = {"face": head_from_body(body), "body": body, "seen": False, "score": 0., "body_score": score}
        # A figure filling most of the reading area (a full-page illustration) is
        # judged as a whole: when its head is missing, only its lower part moves.
        char["lower"] = large_body(body, width, height)
        chars.append(char)
    chars.sort(key=lambda c: (round(c["face"][1] / max(1, .25 * height)), -c["face"][0]))
    return chars[:limit]


def _overlap(a, b):
    """Intersection area of two (x, y, w, h) boxes."""
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    return max(0, min(ax + aw, bx + bw) - max(ax, bx)) * max(0, min(ay + ah, by + bh) - max(ay, by))


def _straight_runs(mask):
    """Candidate centre lines from parallel sides. Scan both ways so no slope is special."""
    short = min(mask.shape)
    for transpose, rows in ((False, mask), (True, mask.T)):
        edges = np.diff(np.pad(rows.view(np.int8), ((0, 0), (1, 1))), axis=1)
        y, left = np.nonzero(edges == 1)
        right = np.nonzero(edges == -1)[1]
        width = right - left
        keep = (width >= max(4, .025 * short)) & (width <= .38 * short)
        y, left, width = y[keep], left[keep], width[keep]
        if not len(y):
            continue
        centre = left + (width - 1) * .5
        # Link consecutive cross sections only while the sides stay parallel.
        # Stop at the shoulder instead of averaging the base into the line fit.
        ids = np.cumsum(edges[:, :-1] == 1).reshape(rows.shape)
        ids[~rows] = 0
        index = np.full(len(keep) + 1, -1, int)
        index[np.flatnonzero(keep) + 1] = np.arange(len(y))
        prev = index[ids[y - 1, centre.astype(int)]]
        valid = ((y > 0) & (prev >= 0) & (abs(centre[prev] - centre) <= 2) &
                 (abs(width[prev] - width) <= np.maximum(2, .20 * width)))
        prev[~valid] = -1
        ends = np.ones(len(y), bool)
        ends[prev[valid]] = False
        for last in np.flatnonzero(ends & valid):
            chain = []
            i = last
            while i >= 0:
                chain.append(i)
                i = prev[i]
            if len(chain) < max(7, .055 * short):
                continue
            span = np.median(width[chain])
            # A flat cap viewed diagonally tapers in scanline coordinates.
            # Only fit the parallel run. The axial pass finds the actual cap.
            chain = np.asarray(chain)
            chain = chain[abs(width[chain] - span) <= max(1., .12 * span)]
            if len(chain) < max(6, .65 * span):
                continue
            v = y[chain] - y[chain].mean()
            u = centre[chain] - centre[chain].mean()
            slope = (u @ v) / (v @ v)
            if abs(slope) * len(chain) < 1.:
                slope = 0.  # Sub-pixel drift after downsampling an axis-aligned edge.
            if abs(slope) > 1.15 or np.mean(abs(u - v * slope)) > max(.8, .05 * span):
                continue
            norm = np.hypot(slope, 1.)
            radius = span / (2 * norm)
            if radius < 1.8 or np.mean(abs(width[chain] - span)) > .10 * span:
                continue
            mid = (centre[chain].mean(), y[chain].mean())
            direction = (slope / norm, 1. / norm)
            if transpose:
                mid, direction = mid[::-1], direction[::-1]
            yield mid, direction, radius


def _supported_axis(mask, mid, direction, radius, *, joined=False):
    """A wide base and either an open end or a second connected support."""
    h, w = mask.shape
    ux, uy = direction
    n = int(np.ceil(np.hypot(h, w)))
    t = np.arange(-n, n + 1)
    offsets = radius * np.array([-.65, 0., .65, -1.5, 1.5, -1.95, 1.95])[:, None]
    x = np.rint(mid[0] + ux * t - uy * offsets).astype(int)
    y = np.rint(mid[1] + uy * t + ux * offsets).astype(int)
    valid = (x >= 0) & (x < w) & (y >= 0) & (y < h)
    samples = valid & mask[y.clip(0, h - 1), x.clip(0, w - 1)]
    core = samples[:3].sum(axis=0) >= 2
    narrow = core & ~samples[3] & ~samples[4]
    if not narrow[n]:
        return None
    # Walk out from the fitted segment until it widens or ends. Isolated
    # pixels on an antialiased outline should not terminate a run.
    narrow[1:-1] |= narrow[:-2] & narrow[2:]
    a = np.flatnonzero(~narrow[:n])[-1] + 1
    b = n + np.flatnonzero(~narrow[n:])[0] - 1
    length = b - a
    if not max(.10 * min(h, w), 3.7 * radius) <= length <= 22 * radius:
        return None
    depth = max(3, round(1.3 * radius))
    for root, tip, sign in ((a, b, 1), (b, a, -1)):
        behind = root - sign * np.arange(1, 1 + depth)
        ahead = tip + sign * np.arange(1, 1 + depth)
        if min(behind.min(), ahead.min()) < 0 or max(behind.max(), ahead.max()) >= len(t):
            continue
        if core[behind].mean() < .90:
            continue
        front = core[ahead].mean()
        if (joined and front < .90) or (not joined and front > .25):
            continue
        # Both shoulders must extend past the sides of the bar, eliminating
        # isolated strips, box outlines and bars that merely graze an edge.
        shoulders = samples[3:, behind].mean(axis=1)
        if joined:
            shoulders = np.minimum(shoulders, samples[3:, ahead].mean(axis=1))
        if shoulders[:2].min() < .52 or shoulders[2:].min() < .25:
            continue
        start = np.array(mid) + t[root] * np.array(direction)
        end = np.array(mid) + t[tip] * np.array(direction)
        return length * radius * shoulders.mean(), start, end, radius
    return None


def _panel_links(image, sample_width):
    """Read the outline once per panel, even if several people share a box."""
    w, h = image.size
    scale = min(1., sample_width / max(w, h))
    size = (round(w * scale), round(h * scale))
    if min(size) < 12:
        return
    lum = np.asarray(image.resize(size, Image.Resampling.BOX).convert("L"), np.int16)
    background = int(np.bincount(lum.ravel()).argmax())
    outline = _close(abs(lum - background) > 20, 1)
    factors = np.array([w, h]) / size
    for candidate in _straight_runs(outline):
        fit = _supported_axis(outline, *candidate, joined=True)
        if fit is None:
            continue
        quality, start, end, _ = fit
        yield quality, (start + .5) * factors - .5, (end + .5) * factors - .5


def _contact_point(image, faces, bodies, *, sample_width=192, links=None):
    """Match one detected body to a link. A face only determines direction."""
    if not bodies or bodies[0][0] < .5:
        return None
    x0, y0, x1, y1 = bodies[0][1]
    if links is None:
        links = _panel_links(image, sample_width)
    best = None
    for quality, a, b in links:
        mid = (a + b) / 2
        if not (x0 <= mid[0] < x1 and y0 <= mid[1] < y1):
            continue
        length = np.linalg.norm(b - a)
        if length < 1:
            continue
        for score, (l, t, r, bottom) in faces:
            face = np.array([(l + r) / 2, (t + bottom) / 2])
            if score < .35 or not (x0 <= face[0] < x1 and y0 <= face[1] < y1):
                continue
            start, end = (a, b) if (face - mid) @ (b - a) >= 0 else (b, a)
            axis = (end - start) / length
            beyond = (face - end) @ axis
            extent = abs(axis) @ [(r - l) / 2, (bottom - t) / 2]
            distance = np.linalg.norm(face - end)
            if beyond < extent + length or beyond < .65 * distance:
                continue
            rank = (quality, -distance)
            if best is None or rank > best[0]:
                best = rank, (*map(int, np.rint(end)), tuple(-axis))
    return best[1] if best else None


def _joined_assembly(image, faces, bodies, silhouette, *, links=None, sample_width=192):
    contact = _contact_point(image, faces, bodies, links=links)
    if contact is None:
        return None
    return next(_assemblies(image, bodies[0][1], silhouette, sample_width, True, contact=contact), None)


def body_axis(image, body, silhouette, *, contours, colour, retry=False):
    """Use the same evidence for a detected body whether its face is visible or not."""
    if contours:
        assembly = lower_shaft(image, body, silhouette, with_support=True, retry=retry)
        if assembly:
            return assembly
    if colour:
        prop = colour_strip_axis(image, body, silhouette)
        if prop:
            return prop, None
    return None


def assign_joins(image, chars, faces, bodies, silhouette, check, *, allow_joins=True,
                 contours=False, colour=False, occupied=()):
    """Reuse face/body matches and segmentation. Never use an estimated body."""
    detected = {tuple(b): score for score, b in bodies if score >= .5}
    scores = {tuple(f): score for score, f in faces if score >= .35}
    groups = {}
    for char in chars:
        if not char.get("seen"):
            continue
        box, face = tuple(char["body"]), tuple(char["face"])
        if box in detected and face in scores:
            groups.setdefault(box, []).append(char)
    if not groups:
        return
    check()
    # A single shared scan. Give wide and tall panels more
    # samples along their long edge so adjacent figures remain distinguishable.
    size = 192
    if len(groups) > 1:
        size = min(512, max(256, int(192 * np.sqrt(max(image.size) / min(image.size)))))
    # Shaft-only mode keeps the open-ended contour search, never the
    # additional two-support motion enabled by the separate hip option.
    links = tuple(_panel_links(image, size)) if allow_joins else ()
    # Keep the mask grid budget bounded even in a crowd. No new model passes.
    grid = min(192, int(384 / np.sqrt(len(groups))))
    claimed = []
    unmatched = []
    # Lettering never masks these priority motions. Fit the compact grid
    # once for both FACES and FINAL and discard the full-size work arrays.
    no_guard = np.broadcast_to(np.float32(0), silhouette.shape)

    def place(char, motion, *, joined):
        axis, support = motion
        ax, ay, bx, by, radius = axis
        cx, cy = (ax + bx) / 2, (ay + by) / 2
        if any(np.hypot(cx - x, cy - y) <= max(radius, r) for x, y, r in claimed):
            return
        fit = _joined_body_rig if joined else lower_body_rig
        pair = fit(char["body"], *image.size, silhouette, no_guard, axis, support)
        if not pair:
            return
        if not joined and any(overlaps_motion((x, y, r-x, b-y), pair, axis) for x, y, r, b in scores):
            return
        char["joined" if joined else "independent"] = (pair, axis)
        claimed.append((cx, cy, radius))

    for body, group in groups.items():
        check()
        own = [(scores[tuple(c["face"])], c["face"]) for c in group]
        match = links and _joined_assembly(image, own, [(detected[body], body)], silhouette,
                                           links=links, sample_width=grid)
        if match:
            place(group[0], match, joined=True)
        elif contours or (colour and large_body(body, *image.size)):
            unmatched.append(group[0])

    # A face should not disable an independent motion that was available
    # before it entered the crop. Keep confirmed joins and existing props.
    for ax, ay, bx, by, radius in occupied:
        claimed.append(((ax + bx) / 2, (ay + by) / 2, radius))

    def area(char):
        x, y, r, b = char["body"]
        return (r - x) * (b - y)

    # Bound additional contour work in crowded panels. No unanchored sway
    # on a normal portrait when neither detector has found anything.
    for char in sorted(unmatched, key=area, reverse=True)[:2]:
        check()
        body = char["body"]
        large = large_body(body, *image.size)
        motion = body_axis(image, body, silhouette, contours=contours, colour=colour and large,
                           retry=not colour and not large and len(unmatched) == 1)
        if motion:
            place(char, motion, joined=False)


def _joined_body_rig(body, width, height, silhouette, protect, shaft, support):
    return _lower_body_rig(body, width, height, silhouette, protect, shaft, support, tip_fade=False)


def overlaps_motion(rect, fitted, axis):
    """Check face or final sticker bounds against the full moving area."""
    box, weights, _, _, scale = fitted
    if not _overlap(rect, box):
        return False
    x, y, w, h = rect
    left, top, width, height = box
    rows, cols = weights.shape
    # SceneRender interpolates the weights and softens them over twice the
    # travel distance. The destination can extend one more travel distance.
    pad = max(CELL, int(np.ceil(max(width / cols, height / rows))))
    if axis is not None:
        ax, ay, bx, by, radius = axis
        length = np.hypot(bx - ax, by - ay)
        travel = min(.24 * scale, .28 * length)
        pad += int(np.ceil(2 * travel))
        # Trace the destination back along the actual shift. Padding both
        # axes equally here would discard lettering off to the side.
        dx = round(travel * (bx - ax) / max(1., length))
        dy = round(travel * (by - ay) / max(1., length))
        # The renderer also covers the link itself, even over zero weights.
        margin = 2 * (radius + 2)
        if _overlap(rect, (min(ax, bx) - margin, min(ay, by) - margin,
                           abs(ax - bx) + 2 * margin, abs(ay - by) + 2 * margin)):
            return True
        x, y = x - max(0, dx), y - max(0, dy)
        w, h = w + abs(dx), h + abs(dy)
    # Detached objects may use a downsampled grid. Map the panel bounds
    # to actual cells, rounding fractional detector coordinates outwards.
    ys = slice(max(0, int((y - top - pad) * rows / height)), int(np.ceil((y + h - top + pad) * rows / height)))
    xs = slice(max(0, int((x - left - pad) * cols / width)), int(np.ceil((x + w - left + pad) * cols / width)))
    return bool(weights[ys, xs].any())


def lower_shaft(image, body, silhouette=None, *, sample_width=192, with_support=False, retry=False):
    """Return (joint x/y, tip x/y, radius), optionally paired with the attached mask."""
    result = next(_assemblies(image, body, silhouette, sample_width, with_support), None)
    if result is not None or not retry or silhouette is None:
        return result
    # A one-pixel crop shift can split otherwise continuous edges on the BOX
    # grid. Try a nearby grid first, then one finer grid for thin strokes.
    extent = max(body[2] - body[0], body[3] - body[1])
    if sample_width < 32 or extent <= sample_width:
        return None
    if extent > 4 * sample_width:
        # One finer check for large views. Never copy or filter another
        # full-size crop: sample a bounded grid from the existing buffers.
        return next(_assemblies(image, body, silhouette, min(240, sample_width * 5 // 4),
                                with_support, bounded=True), None)
    for size in (sample_width - 8, sample_width * 5 // 4):
        result = next(_assemblies(image, body, silhouette, size, with_support), None)
        if result is not None:
            return result
    return None


def secondary_region(bodies, chars, width, height):
    """One unassigned, panel-sized candidate for an independent evidence check.

    An oversized detection may contain a smaller, already paired character.
    Do not duplicate that character, or launch extra inference on empty panels.
    """
    if not chars or len(chars) >= 10 or any(c.get("lower") for c in chars):
        return None
    def visible(rect):
        l, t, r, b = rect
        return (max(0, l), max(0, t), max(0, min(width, r) - max(0, l)),
                max(0, min(height, b) - max(0, t)))
    for score, rect in sorted(bodies, key=lambda item: -item[0]):
        if not .35 <= score < .5:
            continue
        box = visible(rect)
        area = box[2] * box[3]
        if area < .45 * width * height:
            continue
        if any(_overlap(box, visible(c["body"])) >= .5 * area for c in chars):
            continue
        return rect
    return None


def colour_strip_axis(image, body, silhouette):
    """Compatibility cue for large colour panels with an indistinct outer contour.

    Only used if the directional detector missed. Keep the old centre strip,
    but process a bounded grid once and require support in the segmentation.
    """
    if silhouette is None:
        return None
    x0, y0, x1, y1 = body
    bw, bh = x1 - x0, y1 - y0
    left, right = max(0, int(x0 + .38 * bw)), min(image.width, int(x1 - .38 * bw))
    top = max(0, int(y0 + .76 * bh))
    bottom = image.height
    if min(right - left, bottom - top) < 24:
        return None
    prop = _strip_sample(image, left, right, top, silhouette)
    if prop is not None:
        return prop
    # If both vertical edges clip a page-filling box, its visible height is
    # a poor scale for estimating gaps. Try one width-based window (portrait
    # paper aspect), anchored to the same bottom. Use only visible pixels.
    margin = max(2, .025 * bottom)
    if (y0 > margin or y1 < bottom - margin or bw < .60 * image.width
            or bh < 96 or bw <= 0 or bw > 1.1 * image.width):
        return None
    ref_height = min(np.sqrt(2.) * bw, bh * 1.5)
    alt_top = max(0, int(y1 - .24 * ref_height))
    if top - alt_top < max(8, .1 * (bottom - top)):
        return None
    return _strip_sample(image, left, right, alt_top, silhouette)


def _strip_sample(image, left, right, top, silhouette):
    """Attached objects must have foreground support at the shaft and base."""
    prop = _strip_geometry(image, left, right, top)
    if prop is None or figure_share(silhouette, prop) < .5:
        return None
    cx, joint, _, _, radius = prop
    base = silhouette[max(0, joint - 3 * radius):joint, cx - radius:cx + radius]
    return prop if base.size and base.mean() >= .5 else None


def _strip_geometry(image, left, right, top):
    """Bottom-anchored colour cue only. The caller must verify the support."""
    rw, rh = right - left, image.height - top
    if min(rw, rh) < 24:
        return None
    w, h = min(120, rw), min(320, rh)
    small = image.resize((w, h), Image.Resampling.BOX, box=(left, top, right, image.height)).convert("RGB")
    r, g, b = np.asarray(small, np.int16).transpose(2, 0, 1)
    lum = np.asarray(small.convert("L"), np.float32)
    warm = (r > g + 6) & (g >= b - 30) & (lum > 80) & (lum < 235)
    ends = np.flatnonzero(warm[:, w // 3:2 * w // 3].mean(axis=1) > .5)
    if not ends.size:
        return None
    stop = int(ends[-1]) + 1
    if stop < 6 or stop * rh / h < 24 or warm[:stop].mean() < .05:
        return None
    gy, gx = np.gradient(lum[:stop])
    walls = (np.hypot(gx, gy) > 25) & (lum[:stop] < 170)
    # A row must cross the centre on its own. Broadcasting one row against
    # the complete edge map here used to rescan the entire image per row.
    strip = _close(warm[:stop], max(2, round(.10 * w))) & ~walls
    mid = w // 2
    half = max(2, round(.12 * w))
    centre = strip[:, mid - half:mid + half]
    ok = (centre.mean(axis=1) >= .7) & centre[:, :half].any(axis=1) & centre[:, half:].any(axis=1)
    rows = np.flatnonzero(ok)
    gap = max(3, round(.10 * stop))
    if not rows.size or stop - 1 - rows[-1] > gap:
        return None
    breaks = np.flatnonzero(np.diff(rows) > gap + 1)
    if breaks.size:
        rows = rows[breaks[-1] + 1:]
    if rows.size < max(4, .35 * stop):
        return None
    # A featureless colour field is not evidence for a direction.
    if not walls[rows].any() and warm[rows].mean() > .97:
        return None
    n = max(2, len(rows) // 8)
    start, end = rows[:n].mean(), rows[-n:].mean()
    if end - start < .30 * stop:
        return None
    cx = (left + right) // 2
    joint, tip = (top + round(float(v) * rh / h) for v in (start, end))
    radius = max(2, round(.12 * rw))
    return cx, joint, cx, tip, radius


def graphic_assemblies(image):
    """Find separate connected shapes without a person box or a panel crop."""
    w, h = image.size
    box = (0, 0, w, h)
    found = []
    for prop, support in _assemblies(image, box, None, 320, True):
        x, y, tx, ty, radius = prop
        # Avoid turning small glyphs or strokes in a page of text into objects.
        if np.hypot(tx - x, ty - y) < .18 * min(w, h) or radius < .018 * min(w, h):
            continue
        if any(np.hypot(x - p[0], y - p[1]) < 3 * max(radius, p[4]) for p, _ in found):
            continue
        found.append((prop, support))
        if len(found) == 8:
            break
    return sorted(found, key=lambda item: (round(item[0][1] / (.25 * h)), -item[0][0]))


def _assemblies(image, body, silhouette, sample_width, with_support, *, bounded=False, detached=False, contact=None):
    bx0, by0, bx1, by1 = body
    bw, bh = bx1 - bx0, by1 - by0
    if min(bw, bh) < 16:
        return None
    if detached:
        # The search window is already in panel pixels, not a detector box.
        ox, oy, ex, ey = body
    else:
        # Allow the tip to extend past the detector box in any direction.
        ox, oy = max(0, int(bx0 - .20 * bw)), max(0, int(by0 - .20 * bh))
        ex = min(image.width, int(np.ceil(bx1 + .20 * bw)))
        ey = min(image.height, int(np.ceil(by1 + .20 * bh)))
    rw, rh = ex - ox, ey - oy
    if min(rw, rh) < 16:
        return None
    scale = min(1., sample_width / max(rw, rh))
    size = (round(rw * scale), round(rh * scale))
    if min(size) < 12:
        return None
    factors = np.array((rw / size[0], rh / size[1]))

    # Four taps per output pixel, irrespective of the source resolution.
    # Both inputs use the same crop and sample locations.
    grid = (2 * size[0], 2 * size[1])
    figure = None
    if silhouette is not None:
        if bounded:
            xs = ox + ((np.arange(grid[0]) + .5) * rw / grid[0]).astype(int)
            ys = oy + ((np.arange(grid[1]) + .5) * rh / grid[1]).astype(int)
            patch = silhouette[np.ix_(ys, xs)]
        else:
            patch = silhouette[oy:ey, ox:ex]
        shape = Image.fromarray(np.asarray(patch, np.float32))
        figure = np.asarray(shape.resize(size, Image.Resampling.BOX)) >= .5
        if not figure.any():
            return None

    if contact is not None:
        if figure is None or not (ox <= contact[0] < ex and oy <= contact[1] < ey):
            return
        endpoint = (np.array(contact[:2]) - [ox, oy] + .5) / factors - .5

    def masks():
        if figure is not None:
            yield figure
        if contact is not None:
            return  # The segmentation must independently confirm the join.
        # Where segmentation joins the object to the rest of the drawing,
        # look for the outline against paper or dark ground, including greyscale.
        patch = (image.resize(grid, Image.Resampling.NEAREST, box=(ox, oy, ex, ey))
                 if bounded else image.crop((ox, oy, ex, ey)))
        small = patch.convert("RGB").resize(size, Image.Resampling.BOX)
        lum = np.asarray(small.convert("L"))
        paper = (lum >= 245).mean()
        dark = (lum < 18).mean()
        if paper > .12 or dark > .12:
            ink = lum < 235 if paper >= dark else lum > 30
            yield ink
            # A closed line drawing may have the same fill as the background.
            # Only fill interiors completely separated from the outside.
            if .005 < ink.mean() < .20:
                border = np.ones_like(ink)
                border[1:-1, 1:-1] = False
                filled = ~_grow(border, ~ink, sum(size))
                if (filled & ~ink).sum() > .01 * ink.size:
                    yield filled
        counts = np.bincount(lum.ravel(), minlength=256)
        bg = int(counts.argmax())
        if 18 <= bg < 245 and counts[bg] > .35 * lum.size:
            yield abs(lum.astype(np.int16) - bg) > 20
        if detached:
            return  # Colour alone cannot establish a separate object.
        r, g, b = np.asarray(small, np.int16).transpose(2, 0, 1)
        warm = (r > g + 6) & (g >= b - 30) & (lum > 80) & (lum < 235)
        if warm.mean() > .015:
            yield warm

    def panel_point(p):
        return tuple(map(int, np.rint((p + .5) * factors - .5) + [ox, oy]))

    for mask in masks():
        if mask.all() or not mask.any():
            continue
        if detached and np.count_nonzero(mask[:, 1:] != mask[:, :-1]) > .16 * mask.size:
            continue  # Bound work on screens of fine hatching or text.
        mask = _close(mask, 1)
        matches = []
        for candidate in _straight_runs(mask):
            fit = _supported_axis(mask, *candidate, joined=contact is not None)
            if fit is None:
                continue
            score, joint, tip, radius = fit
            if contact is not None:
                if (tip - joint) @ contact[2] > 0:
                    joint, tip = tip, joint
                if np.linalg.norm(tip - endpoint) > max(2., radius):
                    continue
                if (joint - tip) @ contact[2] < .90 * np.linalg.norm(joint - tip):
                    continue
            jx, jy = panel_point(joint)
            if not (bx0 <= jx < bx1 and by0 <= jy < by1):
                continue
            prop = (jx, jy, *panel_point(tip), max(2, round(radius * factors.mean())))
            if figure is not None and not figure.all():
                # Require support on the same detected object as the shaft.
                step = (tip - joint) / np.linalg.norm(tip - joint)
                points = np.linspace(joint - radius * step, tip, 17)
                x, y = np.rint(points).astype(int).T
                inside = figure[y.clip(0, size[1] - 1), x.clip(0, size[0] - 1)]
                if not inside[:2].any() or inside.mean() < .5:
                    continue
            matches.append((score, prop, joint, tip, radius))
        ranked = sorted(matches, key=lambda m: -m[0])
        for _, prop, joint, tip, radius in (ranked[:3] if detached else ranked):
            if not with_support:
                yield prop
                continue
            # Keep only the component connected to the shaft. Limit its reach
            # on the base side so a neighbouring shape cannot pull the panel.
            length = np.linalg.norm(tip - joint)
            ux, uy = (tip - joint) / length
            y, x = np.ogrid[:mask.shape[0], :mask.shape[1]]
            along = (x - joint[0]) * ux + (y - joint[1]) * uy
            across = abs((x - joint[0]) * uy - (y - joint[1]) * ux)
            reach = max(6 * radius, length)
            bounds = (along >= -1.4 * reach) & (along <= length + radius)
            bounds &= across <= np.where(along < radius, 1.5 * reach, 1.5 * radius)
            if contact is not None:
                bounds |= (along >= length) & (along < 2 * length) & (across < length)
            seed = (along >= 0) & (along <= length) & (across <= .55 * radius)
            connected = _grow(seed, bounds & mask, sum(mask.shape))
            if not connected.any():
                continue
            if detached:
                # A clipped part of a larger drawing is not a separate object.
                if (connected[[0, -1]].any() or connected[:, [0, -1]].any()
                        or (_dilate(connected, 2) & mask & ~connected).any()):
                    continue
            if contact is not None:
                # Move the second support less, blending out before the face.
                distance = np.hypot(np.maximum(0., along - length), across)
                response = _smooth(1 - np.maximum(0., distance - radius) / (length - radius))
                connected = np.where(along >= length, response, 1.) * connected
            support = Image.fromarray((connected * 255).astype(np.uint8))
            yield prop, ((ox, oy, ex, ey), support)
        if matches and not detached:
            break


def lower_body_rig(body, width, height, silhouette, protect, shaft=None, support=None):
    """A single moving assembly, or the original lower-region sway if no axis was found."""
    return _lower_body_rig(body, width, height, silhouette, protect, shaft, support)


def _lower_body_rig(body, width, height, silhouette, protect, shaft, support, *, tip_fade=True):
    bx0, by0, bx1, by1 = body
    bw, bh = bx1 - bx0, by1 - by0
    if bw < 4 * CELL or bh < 4 * CELL:
        return None
    width = min(width, silhouette.shape[1], protect.shape[1])
    height = min(height, silhouette.shape[0], protect.shape[0])
    scale = int(np.clip(max(bw, bh) / 240, .6, 4.) * 100)
    if shaft is None:
        x0 = int(max(0, bx0 - 10))
        y0 = int(max(0, round(by0 + .35 * bh)))
        x1 = int(min(width, bx1 + 10))
        y1 = int(min(height, by1 + 10))
    else:
        jx, jy, tx, ty, radius = shaft
        length = np.hypot(tx - jx, ty - jy)
        if length < 1 or radius < 1:
            return None
        reach = max(6 * radius, length)
        if support is not None:
            (ox, oy, ex, ey), component = support
            sx, sy = (ex - ox) / component.width, (ey - oy) / component.height
            l, t, r, b = component.getbbox()
            left, top, right, bottom = ox + l * sx, oy + t * sy, ox + r * sx, oy + b * sy
        else:
            left, top, right, bottom = jx - 2 * reach, jy - 2 * reach, jx + 2 * reach, jy + 2 * reach
        # Leave space for peak displacement, the 8px edge fade and CELL rounding.
        pad = int(np.ceil(min(.24 * scale, .28 * length))) + 8 + CELL
        x0 = max(0, int(min(left, jx - radius, tx - radius)) - pad)
        y0 = max(0, int(min(top, jy - radius, ty - radius)) - pad)
        x1 = min(width, int(np.ceil(max(right, jx + radius, tx + radius))) + pad)
        y1 = min(height, int(np.ceil(max(bottom, jy + radius, ty + radius))) + pad)
    w, h = (x1 - x0) // CELL * CELL, (y1 - y0) // CELL * CELL
    if w < 4 * CELL or h < 4 * CELL:
        return None
    xs = np.arange(x0, x0 + w, dtype=np.float32)[None, :]
    ys = np.arange(y0, y0 + h, dtype=np.float32)[:, None]
    edge = np.minimum(np.minimum(xs, width - 1 - xs), np.minimum(ys, height - 1 - ys))
    keep = (1 - protect[y0:y0 + h, x0:x0 + w]) * _smooth(edge / 14)
    shape = silhouette[y0:y0 + h, x0:x0 + w]
    if shaft is None:
        weight = _smooth((ys - (by0 + .30 * bh)) / (.25 * bh + 1))
        pivot = (round(.5 * (x0 + x1) - x0), round(by0 + .35 * bh - y0))
    else:
        if not (x0 <= jx < x0 + w and y0 <= jy < y0 + h):
            return None
        pivot = (jx - x0, jy - y0)
        if support is not None:
            # Map the small connected component back into panel coordinates.
            local = component.transform((w, h), Image.Transform.AFFINE,
                (1 / sx, 0, (x0 - ox) / sx, 0, 1 / sy, (y0 - oy) / sy), Image.Resampling.BILINEAR)
            shape = np.minimum(shape, np.asarray(local, np.float32) / 255.)
        # The joint, base and tip have the same weight. Only the far edge
        # of a large support blends out, measured in local axis coordinates.
        ux, uy = (tx - jx) / length, (ty - jy) / length
        along = (xs - jx) * ux + (ys - jy) * uy
        across = abs((xs - jx) * uy - (ys - jy) * ux)
        weight = _smooth((along / reach + 1.4) / .4) * _smooth((1.5 - across / reach) / .35)
        if tip_fade:
            weight *= _smooth((length + 2 * radius - along) / radius)
    head = _smooth(shape * weight * keep)
    if head.max() < .2:
        return None  # Lettering or the panel border covers the figure.
    pool = lambda a: np.round(a.reshape(h // CELL, CELL, w // CELL, CELL).mean(axis=(1, 3)) * 255).astype(np.uint8)
    pooled = pool(head)
    return (x0, y0, w, h), pooled, np.zeros_like(pooled), pivot, scale


def separate_panel_axis(image, chars, silhouette, *, retry_bodies=()):
    """One independent, base-mounted object in a panel with a detected face.

    Use the panel once, even if several faces share the same detection box.
    The character segment is an exclusion mask here. Never transfer a face's
    motion to an object or move part of a character as a separate object.
    """
    faces = [c["face"] for c in chars if c.get("seen")]
    if not faces:
        return None
    w, h = image.size
    result = _detached_rig(image, faces, silhouette, (0, 0, w, h))
    if result is not None or not retry_bodies or any(c.get("lower") for c in chars):
        return result
    # Keep the detected faces and the original segmentation. Only retry one
    # genuine page-sized box, never a synthetic body inferred from face size.
    paired = [c["body"] for c in chars if c.get("seen")]
    cut = h // 4
    for score, body in sorted(retry_bodies, key=lambda item: -item[0]):
        if score < .5 or body not in paired:
            continue
        l, t, r, b = body
        area = _overlap((l, t, r-l, b-t), (0, 0, w, h))
        if area < .45 * w * h or t > cut or b < .975 * h:
            continue
        return _cropped_object(image, faces, silhouette, body, cut)
    return None


def _cropped_object(image, faces, silhouette, body, cut):
    """Recheck the lower three quarters without copying the panel or rerunning a model."""
    w, h = image.size
    l, _, r, b = body
    left, right = max(0, int(l + .38 * (r-l))), min(w, int(r - .38 * (r-l)))
    hint = _strip_geometry(image, left, right, int(cut + .76 * (b-cut)))
    if hint is None:
        return None
    x, y, _, ty, _ = hint
    # Foreground is evidence for an attached object, but cannot establish
    # an independent one. Reject early before doing another contour search.
    if np.max(silhouette[y:ty+1, x]) >= .5:
        return None
    return _detached_rig(image, faces, silhouette, (0, cut, w, h), hint)


def _detached_rig(image, faces, silhouette, box, hint=None):
    w, h = image.size
    for prop, support in _assemblies(image, box, None, 240, True, bounded=True, detached=True):
        x, y, tx, ty, radius = prop
        length = np.hypot(tx - x, ty - y)
        if length < max(20, .14 * min(w, h)) or radius < max(3, .015 * min(w, h)):
            continue
        if hint is not None:
            # The retry must corroborate the cue, not select a distant shape.
            dx, dy = hint[0] - x, (hint[1] + hint[3]) * .5 - y
            if (not 0 <= dx * (tx-x) + dy * (ty-y) <= length**2
                    or abs(dx * (ty-y) - dy * (tx-x)) > radius * length):
                continue
        # Guard the full path, not just the position at rest.
        (ox, oy, ex, ey), component = support
        l, t, r, b = component.getbbox()
        sx, sy = (ex-ox) / component.width, (ey-oy) / component.height
        pad = int(np.ceil(min(96., .28 * length))) + 8 + CELL
        left, top = max(0, ox + int(l * sx) - pad), max(0, oy + int(t * sy) - pad)
        right = min(w, ox + int(np.ceil(r * sx)) + pad)
        bottom = min(h, oy + int(np.ceil(b * sy)) + pad)
        rw, rh = right - left, bottom - top
        rect = left, top, rw, rh
        if any(_overlap(rect, (a, b, c - a, d - b)) for a, b, c, d in faces):
            continue
        if np.max(silhouette[top:bottom, left:right]) >= .5:
            continue
        # SceneRender interpolates a grid over the original rectangle. Project
        # the isolated component directly onto it, even for large displays.
        cols, rows = min(240, rw // CELL), min(240, rh // CELL)
        weights = component.transform((cols, rows), Image.Transform.AFFINE,
            (rw / cols / sx, 0, (left-ox) / sx, 0, rh / rows / sy, (top-oy) / sy), Image.Resampling.BILINEAR)
        head = np.asarray(weights)
        if not head.any() or not (left <= x < right and top <= y < bottom):
            continue
        scale = int(np.clip(max(w, h) / 240, .6, 4.) * 100)
        return ("ice_bar", rect, head, np.zeros_like(head), (x - left, y - top), scale, prop)
    return None


def axis_area_clear(axis, rigs, protect):
    """Check again after lettering arrives. The renderer can extend motion
    across the entire object rect, including pixels outside its source mask."""
    x, y, w, h = axis[1]
    if protect[y:y+h, x:x+w].max() >= .2:
        return False
    for rig in rigs:
        _, (l, t, rw, rh), head, body, _, _, *extra = rig
        a, b = max(x, l), max(y, t)
        c, d = min(x + w, l + rw), min(y + h, t + rh)
        if a >= c or b >= d:
            continue
        # A face can have a panel-sized body box even though its own prop
        # moves only near the head. Check the path, not just the boxes.
        if extra and extra[0] is not None and overlaps_motion(axis[1], rig[1:6], extra[0]):
            return False
        rows = slice(max(0, (b - t) // CELL - 1), (d - t + CELL - 1) // CELL + 1)
        cols = slice(max(0, (a - l) // CELL - 1), (c - l + CELL - 1) // CELL + 1)
        if head[rows, cols].any() or body[rows, cols].any():
            return False
    return True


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


def scene_panels(frames, faces, bodies, width, height):
    """Assign inset panels first, then reserve uncovered space for orphaned faces."""
    panels = reading_order(frames, width, height)
    loose = loose_figures(panels, faces, bodies, width, height)
    if not loose:
        return panels, set()
    ordered = reading_order(panels + loose, width, height)
    recovered = []
    for score, face in sorted(faces, reverse=True):
        if score < .35:
            continue
        cx, cy = (face[0] + face[2]) / 2, (face[1] + face[3]) / 2

        def covers(box):
            return box[0] <= cx < box[2] and box[1] <= cy < box[3]

        occupied = ordered + recovered
        if any(covers(p) for p in occupied):
            continue
        # A character's body may enclose an inset, just like the discarded
        # parent frame. Keep the part containing its face outside every other
        # scene, so neither the inset's motion nor its pixels are used twice.
        region = next((box for box in loose if covers(box)), None)
        if region is None:
            continue
        for a, b, c, d in occupied:
            x, y, r, s = region
            if r <= a or c <= x or s <= b or d <= y:
                continue
            parts = [(x, y, a, s), (c, y, r, s), (x, y, r, b), (x, d, r, s)]
            def rank(part):
                l, t, right, bottom = part
                fw = max(0, min(right, face[2]) - max(l, face[0]))
                fh = max(0, min(bottom, face[3]) - max(t, face[1]))
                return fw * fh, (right - l) * (bottom - t)
            region = max(filter(covers, parts), key=rank)
        w, h = region[2] - region[0], region[3] - region[1]
        if min(w, h) >= 24 and w * h >= .01 * width * height:
            recovered.append(region)
    if recovered:
        ordered = reading_order(ordered + recovered, width, height)
    return ordered, set(recovered)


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
    out = None
    for _, (x, y, w, h), mask in instances:
        ax0, ay0 = max(x, px), max(y, py)
        ax1, ay1 = min(x + w, px + width), min(y + h, py + height)
        if ax1 <= ax0 or ay1 <= ay0:
            continue
        if out is None:
            out = np.zeros((height, width), np.float32)
        sub = mask[ay0 - y:ay1 - y, ax0 - x:ax1 - x]
        region = out[ay0 - py:ay1 - py, ax0 - px:ax1 - px]
        np.maximum(region, sub, out=region)
    if out is None:
        return np.zeros((height, width), np.float32)
    return np.clip(blur(out, 4) * 3, 0, 1)


def scene_line(rigs, decals):
    """Character rigs and optional mouth-prop endpoints are in panel pixels."""
    rects = [r[1] for r in rigs] + [d[1] for d in decals]
    if not rects:
        return None
    ux0 = min(r[0] for r in rects)
    uy0 = min(r[1] for r in rects)
    ux1 = max(r[0] + r[2] for r in rects)
    uy1 = max(r[1] + r[3] for r in rects)
    parts = [f"SCENE {ux0} {uy0} {ux1 - ux0} {uy1 - uy0}"]
    for i, (kind, (x, y, w, h), head, body, (pvx, pvy), scale, *extra) in enumerate(rigs):
        rows, cols = head.shape
        geometry = ""
        if extra and extra[0] is not None:
            mx, my, tx, ty, radius = extra[0]
            geometry = f" {mx - x} {my - y} {tx - x} {ty - y} {radius}"
        parts.append(f"P {kind} {x - ux0} {y - uy0} {w} {h} {cols} {rows} "
                     f"{head.tobytes().hex()} {body.tobytes().hex()} {pvx} {pvy} {scale} {i * 250}{geometry}")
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

    # Mutually covering detections are duplicates, not two parent frames.
    # Resolve the tie before suppressing true parents, independent of input order.
    unique = []
    for b in sorted(boxes, key=lambda r: (-(r[2] - r[0]) * (r[3] - r[1]), r)):
        if not any(inside(o, b) and inside(b, o) for o in unique):
            unique.append(b)
    unique = [b for b in unique if not any(o != b and inside(o, b) for o in unique)]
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
    for sound in sounds:
        x, y, w, h = sound[1]
        cx, cy = round(x + w / 2), round(y + h / 2)
        inside = False
        for _, (bx, by, bw, bh), bmask in bubbles:
            if bx <= cx < bx + bw and by <= cy < by + bh and bmask[cy - by, cx - bx]:
                inside = True
                break
        if not inside:
            kept.append(sound)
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
