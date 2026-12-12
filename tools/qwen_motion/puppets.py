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
    """Pixels of `allowed` 4-connected to `seed`."""
    grown = seed & allowed
    for _ in range(limit):
        step = grown.copy()
        step[1:] |= grown[:-1]
        step[:-1] |= grown[1:]
        step[:, 1:] |= grown[:, :-1]
        step[:, :-1] |= grown[:, 1:]
        step &= allowed
        if (step == grown).all():
            break
        grown = step
    return grown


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


def mouth_mass_detail(image, face, *, sample_width=160, readings=MASS_READINGS, strict=False, blocks=True):
    """A filled region held at the lips and reaching away from the face, without
    an outline: a bar seen end-on in solid ink, a toned object with hatching
    or highlights on it, or a blur over one ("tone"); a base tone crossed by
    stripes or thick marker bands ("two-tone"); or a mosaic ("mosaic").
    Only the given `readings` run. `strict` asks for a longer, fuller bar.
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

    def found(similar, seed, parts=()):
        grown = _close(_grow(seed, similar & below_eyes, limit), 2)
        prop = _held_shape(grown, seed, xs, ys, edge, cx, cy, sfw, strict=strict)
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
        prop = found(similar, candidates & similar)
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
    for angle in np.deg2rad(np.arange(0, 180, 1.5)):
        ux, uy = np.cos(angle), np.sin(angle)
        vx, vy = -uy, ux
        distance = (x - mx) * vx + (y - my) * vy
        reach = int(np.ceil(abs(vx) * .37 * fw + abs(vy) * .19 * fh + max_radius + 1))
        alignment = nx * vx + ny * vy
        valid = (abs(distance) <= reach) & (abs(alignment) > .87)
        bins = np.rint(distance[valid]).astype(int) + reach
        pos = np.bincount(bins[alignment[valid] > 0], minlength=2 * reach + 1)
        neg = np.bincount(bins[alignment[valid] < 0], minlength=2 * reach + 1)
        # One pixel of tolerance absorbs antialiasing and angular quantization.
        p, n = np.convolve(pos, [1, 1, 1], "same"), np.convolve(neg, [1, 1, 1], "same")
        a, b = np.where(np.minimum(p[:, None], n[None, :]) >= .74 * min_length)
        radius = abs(b - a) * .5
        keep = (radius >= min_radius) & (radius <= max_radius) & (pos[a] > 0) & (neg[b] > 0)
        a, b, radius = a[keep], b[keep], radius[keep]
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
        char = {"face": head_from_body(body), "body": body, "seen": False}
        # A figure filling most of the reading area (a full-page illustration) is
        # judged as a whole: when its head is missing, only its lower part moves.
        char["lower"] = (body[2] - body[0]) * (body[3] - body[1]) >= .45 * width * height
        chars.append(char)
    chars.sort(key=lambda c: (round(c["face"][1] / max(1, .25 * height)), -c["face"][0]))
    return chars[:limit]


def _overlap(a, b):
    """Intersection area of two (x, y, w, h) boxes."""
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    return max(0, min(ax + aw, bx + bw) - max(ax, bx)) * max(0, min(ay + ah, by + bh) - max(ay, by))


def lower_shaft(image, body, silhouette=None, *, sample_width=120):
    """The shaft at the bottom of a faceless figure (an ice bar seen between the
    buttocks in adult art): flesh that narrows to a strip running down the middle
    of the hips and ends with the figure. Return (base x/y, tip x/y, radius) in
    panel pixels, or None. The motion follows this axis rather than side to side."""
    bx0, by0, bx1, by1 = body
    bw, bh = bx1 - bx0, by1 - by0
    # The shaft lies between the buttocks; its outline runs down their facing
    # curves, so the search strip stays narrow around the body's centre.
    ox, oy = int(max(0, bx0 + .38 * bw)), int(max(0, by0 + .76 * bh))
    ex = int(min(image.width, bx1 - .38 * bw))
    # Where the shaft ends: the last row with flesh across the middle of the strip
    # (the figure can reach past the body box, so look down to the image's edge).
    srgb = np.asarray(image.crop((ox, oy, ex, image.height)), np.float32)
    slum = .299 * srgb[..., 0] + .587 * srgb[..., 1] + .114 * srgb[..., 2]
    sflesh = (srgb[..., 0] > srgb[..., 1] + 6) & (slum > 80)
    ends = np.flatnonzero(sflesh[:, sflesh.shape[1] // 3:2 * sflesh.shape[1] // 3].mean(axis=1) > .5)
    if not ends.size:
        return None
    ey = oy + int(ends[-1]) + 1
    rw, rh = ex - ox, ey - oy
    if min(rw, rh) < 24:
        return None
    # Sample at the panel's own scale when it is small enough to read directly;
    # a big image shrinks only enough to keep its width readable (a tall strip has
    # few columns and many rows).
    scale = min(1., sample_width / rw)
    small = image.crop((ox, oy, ex, ey)).convert("RGB").resize(
        (max(1, round(rw * scale)), max(1, round(rh * scale))), Image.Resampling.BOX)
    rgb = np.asarray(small, np.float32)
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    lum = .299 * r + .587 * g + .114 * b
    # Paper (a sheet or the page's background) is nearly white and unsaturated;
    # everything else that is warm and bright enough is flesh.
    paper = (lum >= 235) & (np.abs(r - g) < 12) & (np.abs(g - b) < 12)
    skin = (r > g + 6) & (g >= b - 30) & (lum > 80) & ~paper
    if skin.sum() < .05 * small.width * small.height:
        return None
    h, w = skin.shape
    # Lettering drawn over the scene (white marks) cuts across the shaft; pixels
    # it turns nearly white are not part of its flesh. Thin gaps left by a mark
    # crossing the shaft are bridged; wide bands of paper stay gaps.
    skin = _close(skin & (lum < 235), max(2, round(.10 * w)))
    gy, gx = np.gradient(lum)
    # An ink line is a short dark ridge; flesh shading changes gradually. Only
    # the dark ridges cut the shaft's outline, so a wall must sit on dark pixels.
    walls = (np.hypot(gx, gy) > 25) & (lum < 170)
    def middle_run(row):
        """The longest run of flesh covering the middle third of the row."""
        row = np.flatnonzero(np.asarray(row))
        if not row.size:
            return None
        # A gap in the row splits it into runs; a gap narrower than about a third
        # of the strip is lettering over the shaft, not its outline.
        edges = np.flatnonzero(np.diff(row) > max(2, round(.30 * w)))
        spans = []
        start = 0
        for e in list(edges) + [len(row) - 1]:
            spans.append((int(row[start]), int(row[e])))
            start = e + 1
        runs = spans
        for a, c in runs:
            # The strip crossing the middle of the search area (the shaft lies there).
            lo, hi = .38 * w, .62 * w
            if a <= lo and c >= hi:
                return (max(a, lo) + min(c, hi)) / 2, min(c, hi) - max(a, lo)
        return None

    # From the bottom upward: keep every row whose flesh crosses the middle. The
    # shaft is drawn over by lettering, so rows it turns white are skipped; only a
    # long stretch with no shaft at all ends the run.
    skip = max(3, round(.10 * h))
    strip, missing = [], 0
    for y in range(h - 1, -1, -1):
        found = middle_run(skin[y] & ~walls)
        if found is not None:
            strip.append((y, *found))
            missing = 0
        else:
            missing += 1
            if missing > skip:
                break
    strip.reverse()
    if len(strip) < .35 * h:
        return None
    ys_ = np.array([s[0] for s in strip], np.float64)
    cx_ = np.array([s[1] for s in strip])
    wid = np.array([s[2] for s in strip])
    # Narrow compared with the search area, and not widening towards the end.
    if wid.mean() > .45 * w or float(wid[-max(2, len(wid) // 6):].mean()) > 1.25 * float(wid[:max(2, len(wid) // 6)].mean()):
        return None
    # The strip runs down the middle: it must not lean over one buttock.
    if abs(cx_.mean() - .5 * w) > .20 * w or (cx_.max() - cx_.min()) > .35 * w:
        return None
    # Average the ends over a few rows so one ragged row cannot move them.
    n = max(2, len(strip) // 8)
    lx, ly = float(cx_[:n].mean()), float(ys_[:n].mean())
    tx, ty = float(cx_[-n:].mean()), float(ys_[-n:].mean())
    length = np.hypot(tx - lx, ty - ly)
    if length < .30 * h:
        return None
    base, tip = (round(ox + lx / scale), round(oy + ly / scale)), (round(ox + tx / scale), round(oy + ty / scale))
    radius = max(2, round(.5 * float(np.median(wid)) / scale))
    prop = (*base, *tip, radius)
    if silhouette is not None and figure_share(silhouette, prop) < .5:
        return None
    return prop


def lower_body_rig(body, width, height, silhouette, protect, shaft=None):
    """A rig for the lower half of a figure whose head was not detected (a full-page
    illustration showing torso and hips only), played as "ice_bar" without a shaft.
    The weights follow the silhouette, so lettering and the page's edge stay still;
    motion is strongest near the bottom."""
    bx0, by0, bx1, by1 = body
    bw, bh = bx1 - bx0, by1 - by0
    if bw < 4 * CELL or bh < 4 * CELL:
        return None
    x0 = int(max(0, bx0 - 10))
    y0 = int(max(0, round(by0 + .35 * bh)))
    x1 = int(min(width, bx1 + 10))
    # The rig must hold the whole shaft: when one was found its box reaches past
    # the tip (the window may run to the bottom of the image); otherwise the page's
    # bottom band stays still.
    y1 = int(min(height, by1 + 10)) if shaft is None else max(height, shaft[3] + max(12, shaft[4]))
    # Padding can extend past the last row. Keep the grid and both mask slices
    # the same size so one clipped region cannot abort the rest of the page.
    y1 = min(y1, silhouette.shape[0], protect.shape[0])
    if shaft is not None:
        # The window reaches from the hips that drive the motion down past the tip.
        y0 = min(y0, int(max(0, by0 + .35 * bh)))
    w, h = (x1 - x0) // CELL * CELL, (y1 - y0) // CELL * CELL
    if w < 4 * CELL or h < 4 * CELL:
        return None
    xs = np.arange(x0, x0 + w, dtype=np.float32)[None, :]
    ys = np.arange(y0, y0 + h, dtype=np.float32)[:, None]
    edge = np.minimum(np.minimum(xs, width - 1 - xs), np.minimum(ys, height - 1 - ys))
    keep = (1 - protect[y0:y0 + h, x0:x0 + w]) * _smooth(edge / 14)
    shape = silhouette[y0:y0 + h, x0:x0 + w]
    # The hips carry the motion: flesh around them and above stays still, what
    # hangs below rides along. With a shaft the fade starts at the hips (not just
    # under the shaft's base), so the root moves too, like the hips drive it.
    anchor = by0 + .30 * bh if shaft is None else min(float(shaft[1]), by0 + .55 * bh)
    weight = _smooth((ys - anchor) / (.25 * bh + 1))
    head = _smooth(shape * weight * keep)
    if head.max() < .2:
        return None  # Lettering or the panel border covers the figure.
    pool = lambda a: np.round(a.reshape(h // CELL, CELL, w // CELL, CELL).mean(axis=(1, 3)) * 255).astype(np.uint8)
    pivot = (round(.5 * (x0 + x1) - x0), round(by0 + .35 * bh - y0))
    scale = int(np.clip(max(bw, bh) / 240, .6, 4.) * 100)
    return (x0, y0, w, h), pool(head), pool(np.zeros_like(head)), pivot, scale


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
