"""Translate an explicit motion in Qwen's own answer into a renderer operation.

Nothing in this module is sent to Qwen. A noun without a matching predicate,
a possible motion, or a pose alone cannot start an animation.
"""
from dataclasses import dataclass
import re


@dataclass(frozen=True)
class Motion:
    kind: str
    noun: str
    side: str
    group: bool


# Only verbs for which the renderer has a corresponding visible motion.
VERBS = {
    "swim": r"swim(?:s|ming)?",
    "sway": (r"sway(?:s|ing)?|flutter(?:s|ing)?|flap(?:s|ping)?|wag(?:s|ging)?|wav(?:e|es|ing)"
             r"|float(?:s|ing)?|drift(?:s|ing)?|swing(?:s|ing)?|billow(?:s|ing)?"),
    "bob": (r"bob(?:s|bing)?|bounc(?:e|es|ing)|hop(?:s|ping)?|jump(?:s|ing)?"
            r"|run(?:s|ning)?|walk(?:s|ing)?|charg(?:e|es|ing)|dash(?:es|ing)?"
            r"|leap(?:s|ing)?|march(?:es|ing)?|rush(?:es|ing)?"),
    "shake": r"shak(?:e|es|ing)|trembl(?:e|es|ing)|shiver(?:s|ing)?|quiver(?:s|ing)?|vibrat(?:e|es|ing)",
    "ripple": r"rippl(?:e|es|ing)",
    "glint": r"glint(?:s|ing)?|sparkl(?:e|es|ing)|gleam(?:s|ing)?|twinkl(?:e|es|ing)|shimmer(?:s|ing)?",
    "nod": r"nod(?:s|ding)?",
    "lift": r"ris(?:e|es|ing)",
}
DETERMINER = r"(?:(?:a|an|the|his|her|their|its|two|both|several|one|some)\s+)?"
LOCATION = r"(?:\s+(?:on|at|to) the (?:far )?(left|right))?"
BRIDGE = r"\s+(?:(?:is|are|gently|slowly|quickly|slightly|rapidly|softly|visibly)\s+){0,3}"
NOUN = r"([a-z][a-z'-]*(?:\s+[a-z][a-z'-]*){0,2}?)"
PREDICATES = {
    kind: re.compile(r"^" + DETERMINER + NOUN + LOCATION + BRIDGE + r"(?:" + verb + r")\b")
    for kind, verb in VERBS.items()
}
UNCERTAIN = re.compile(
    r"\b(?:no|not|never|without|still|stationary|motionless|could|perhaps|might|may|possibly|"
    r"seems?|appears?|imagines?|suggests?|would|if|likely|doesn't|isn't|aren't|don't)\b"
)
UNLOCATABLE = {
    "it", "they", "this", "that", "something", "someone", "scene", "drawing", "picture",
    "panel", "background", "text", "image", "motion", "movement", "thing", "objects",
    "line", "lines", "word", "words", "caption", "letter", "letters", "nothing", "everything",
}
INVALID_SUBJECT_WORDS = {
    "as", "by", "with", "like", "through", "see", "shows", "showing", "from", "under",
    "being", "held", "while", "who", "on", "in", "to", "of", "at", "and", "or", "but",
    "there", "seen", "had", "has", "have", "is", "are", "was", "were", "will", "does",
}
LIMBS = {"hand", "hands", "arm", "arms", "leg", "legs", "foot", "feet", "paw", "paws", "wing", "wings"}
PEOPLE = {"person", "people", "character", "characters", "man", "woman", "girl", "boy", "knight", "child"}
OBJECT_ACTION = re.compile(
    r"^" + DETERMINER + NOUN + LOCATION + BRIDGE
    + r"(rais(?:e|es|ing)|lift(?:s|ing)?|wav(?:e|es|ing))\s+"
    + r"(?:(?:a|an|his|her|its|their|both|one|two)\s+)?(?:(?:left|right)\s+)?"
    + r"(hands?|arms?|legs?|foot|feet|paws?|wings?)\b"
)


def _overlap(a, b):
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    return max(0, min(ax + aw, bx + bw) - max(ax, bx)) * max(0, min(ay + ah, by + bh) - max(ay, by))


SURE_FACE = .62
# Upright people the detector is sure of, when their faces were not found.
# Measured false person boxes (fish, text, bubbles) scored .31-.39.
SURE_PERSON = .55


def _avoid(box, obstacles):
    """Shrink box away from overlapping obstacles; None when too little is left."""
    left, top, w, h = box
    right, bottom = left + w, top + h
    for ox, oy, ow, oh in obstacles:
        if not _overlap((left, top, right - left, bottom - top), (ox, oy, ow, oh)):
            continue
        # Cut the side that loses the least area.
        cuts = [
            (max(0, min(right, ox + ow) - left) * (bottom - top), "left", ox + ow),
            (max(0, right - max(left, ox)) * (bottom - top), "right", ox),
            (max(0, min(bottom, oy + oh) - top) * (right - left), "top", oy + oh),
            (max(0, bottom - max(top, oy)) * (right - left), "bottom", oy),
        ]
        _, side, edge = min(cuts)
        if side == "left":
            left = max(left, edge)
        elif side == "right":
            right = min(right, edge)
        elif side == "top":
            top = max(top, edge)
        else:
            bottom = min(bottom, edge)
        if right - left < 8 or bottom - top < 8:
            return None
    return (left, top, right - left, bottom - top)


def breathe_regions(faces, persons, width, height, texts=(), limit=4,
                    sure_face=None, sure_person=None, strict=True):
    """Chest areas below clearly visible faces, in panel pixels.

    A face counts only near the top of a detected person, which rejects speech
    bubbles and limbs that the detector mistakes for faces. A figure stays
    still when its body is cut off by the panel border or the face is too
    small to matter. `strict=False` relaxes the border rules for a
    manga-trained detector whose boxes are reliable. The area spans head to chest: the renderer lifts the head
    and shoulders as one piece and stretches only the chest below them.
    """
    sure_face = SURE_FACE if sure_face is None else sure_face
    sure_person = SURE_PERSON if sure_person is None else sure_person
    lettering = [box for _, box in texts]
    regions = []
    smallest = max(20, 0.05 * min(width, height))
    for score, (x, y, w, h) in sorted(faces, key=lambda f: -f[1][2] * f[1][3]):
        if w < smallest or h < smallest or w * h > width * height * 0.25:
            continue
        if not 0.6 <= w / h <= 1.6:
            continue
        cx, cy = x + w / 2, y + h / 2
        owner = next((b for _, b in persons
                      if b[0] <= cx <= b[0] + b[2] and b[1] <= cy <= b[1] + 0.45 * b[3]
                      and b[3] >= 1.3 * h), None)
        if owner is None:
            # The person detector often misses busts and close-ups. A face this
            # confident was never a speech bubble in measurements (max .58).
            if score < sure_face:
                continue
            owner = (0, 0, width, height)
        left, right = max(0, round(cx - 1.3 * w)), min(width, round(cx + 1.3 * w))
        if right - left < 2.2 * w and (strict or owner[2:] == (width, height)):
            continue  # Shoulders run into the panel border.
        left, right = max(left, owner[0]), min(right, owner[0] + owner[2])
        chest = y + h + round(0.15 * h)
        bottom = min(height, owner[1] + owner[3], y + h + round(2.2 * h))
        if bottom - chest < (0.6 if strict else 0.3) * h or right - left < 1.5 * w:
            continue  # Only a head is visible.
        # Head and shoulders rise together; the margin above the head absorbs it.
        top = max(0, y - round(0.35 * h))
        # Neighbors standing shoulder to shoulder share the gap between faces.
        for rx, ry, rw, rh in regions:
            if _overlap((left, top, right - left, bottom - top), (rx, ry, rw, rh)):
                if cx < rx + rw / 2:
                    right = min(right, rx)
                else:
                    left = max(left, rx + rw)
        box = _avoid((left, top, right - left, bottom - top), lettering)
        if box is None or box[2] < (1.5 if strict else 1.2) * w or box[3] < h or any(_overlap(box, r) for r in regions):
            continue  # Lettering covers the head or chest.
        regions.append(box)
        if len(regions) == limit:
            return regions
    for score, (x, y, w, h) in persons:
        if score < sure_person or h < 1.1 * w or h < 2 * smallest:
            continue  # Lying or tiny figures do not read as breathing.
        if w * h > width * height * 0.6:
            continue  # A box filling the panel is not one figure.
        if strict and (x <= 2 or x + w >= width - 2):
            continue  # Cut off by the panel's side border.
        # The body's core; raised arms and lettering beside the figure stay put.
        box = (x + round(0.2 * w), y, round(0.6 * w), min(height, y + round(0.65 * h)) - y)
        box = _avoid(box, lettering)
        if box is None or box[3] < 0.35 * h or any(_overlap(box, r) for r in regions):
            continue
        regions.append(box)
        if len(regions) == limit:
            break
    return regions


def parse_motion(answer, ended):
    # A generation cap can split a word or a clause. Only consume a completed
    # clause at a delimiter or the actual end-of-sequence token.
    # Keep the delimiter to avoid treating "Fish swim?" as an assertion.
    clauses = re.finditer(r"([^,;.!?:\n]+)([,;.!?:\n]|$)", answer.lower().replace("’", "'"))
    for segment in clauses:
        clause, delimiter = segment.groups()
        if delimiter in {"?", ":"} or not delimiter and not ended:
            continue
        clause = clause.strip(" *-\t")
        if not clause or UNCERTAIN.search(clause):
            continue
        side_match = re.search(r"\b(?:on|at) the (?:far )?(left|right)\b", clause)
        side = side_match.group(1) if side_match else ""
        limb = OBJECT_ACTION.match(clause)
        if limb and not INVALID_SUBJECT_WORDS.intersection(limb[1].split()):
            return Motion("sway" if limb[3].startswith("wav") else "lift", limb[4], side, False)
        for kind, pattern in PREDICATES.items():
            match = pattern.match(clause)
            if not match:
                continue
            noun = match[1]
            words = noun.split()
            last = words[-1]
            if last in UNLOCATABLE or INVALID_SUBJECT_WORDS.intersection(words):
                continue
            if kind == "sway" and last in PEOPLE:
                continue  # "A man waves" gives no hand location or side.
            if kind == "lift" and last not in LIMBS:
                continue
            if kind == "nod" and last in PEOPLE:
                noun = "head"
            if kind == "ripple" and last in {"water", "lake", "pond", "surface"}:
                noun = "water ripple"
            if kind == "swim" and re.search(r"\b(?:caught|hooked|pulled|reeling)\b", clause):
                continue
            plural = last.endswith("s") or last in {"fish", "feet", "people"}
            return Motion(kind, noun, side, plural and not clause.startswith(("a ", "an ", "one ")))
    return None
