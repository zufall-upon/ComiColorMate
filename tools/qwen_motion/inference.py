"""Local Qwen3-VL-2B Q4 and Grounding DINO Tiny inference on DirectML."""
import math

import numpy as np
import onnxruntime as ort
from PIL import Image



# Measured on monochrome manga panels: real faces scored .45-.78, speech
# bubbles and limbs mistaken for faces .37-.58 but outside any person box.
FACE_SCORE = .45
PERSON_SCORE = .38


def _iou(a, b):
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    inter = max(0, min(ax + aw, bx + bw) - max(ax, bx)) * max(0, min(ay + ah, by + bh) - max(ay, by))
    return inter / max(1, aw * ah + bw * bh - inter)


def create_session(path, device_id, *, disable_fusion=False, dims=None):
    if "DmlExecutionProvider" not in ort.get_available_providers():
        raise RuntimeError("DirectML is unavailable")
    options = ort.SessionOptions()
    options.enable_mem_pattern = False
    options.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
    options.intra_op_num_threads = 2
    options.log_severity_level = 3
    if disable_fusion:
        options.add_session_config_entry("ep.dml.disable_graph_fusion", "1")
    for name, value in (dims or {}).items():
        # Fixed shapes let DirectML compile the whole graph instead of
        # dispatching each small operator separately.
        options.add_free_dimension_override_by_name(name, value)
    providers = [("DmlExecutionProvider", {"device_id": str(device_id)})]
    session = ort.InferenceSession(str(path), options, providers=providers)
    session.disable_fallback()
    if session.get_providers()[0] != "DmlExecutionProvider":
        raise RuntimeError(f"DirectML could not load {path.name} on the selected GPU")
    return session


class Tagger:
    """SmilingWolf wd-swinv2-tagger-v3 (Apache-2.0): Danbooru tags for anime
    art, here for a character's expression and sweat. About 60 ms per face
    on the GPU, batched per panel."""
    SIZE = 448

    def __init__(self, folder, device_id):
        import csv
        self.session = create_session(folder / "model.onnx", device_id)
        self.name = self.session.get_inputs()[0].name
        with open(folder / "selected_tags.csv", encoding="utf-8") as f:
            self.tags = {row["name"]: i for i, row in enumerate(csv.DictReader(f))}

    def _prepare(self, image):
        width, height = image.size
        side = max(width, height)
        canvas = Image.new("RGB", (side, side), (255, 255, 255))
        canvas.paste(image, ((side - width) // 2, (side - height) // 2))
        pixels = np.asarray(canvas.resize((self.SIZE, self.SIZE), Image.Resampling.BICUBIC), np.float32)
        return pixels[:, :, ::-1]  # BGR, 0-255

    def scores(self, images, names, check):
        """[{tag: probability}] for the given tag names, one dict per image."""
        if not images:
            return []
        batch = np.ascontiguousarray(np.stack([self._prepare(i) for i in images]))
        check()
        probs = self.session.run(None, {self.name: batch})[0]
        check()
        wanted = [(n, self.tags[n]) for n in names if n in self.tags]
        return [{n: float(row[i]) for n, i in wanted} for row in probs]


class HeadDetector:
    """deepghs anime_head_detection head_detect_v2.0_s_yv11: heads in anime
    art, including back views, beasts and adult scenes, where the manga
    detector misses faces or fires on bodies. The model card says MIT but the
    ONNX metadata names AGPL-3.0 (Ultralytics YOLO11), so it is a local option
    and not part of the release. About 0.2 s per spread."""
    SIZE = 1024

    def __init__(self, path, device_id):
        self.session = create_session(path, device_id)

    def _run(self, image, check, threshold):
        width, height = image.size
        scale = self.SIZE / max(width, height)
        canvas = Image.new("RGB", (self.SIZE, self.SIZE), (114, 114, 114))
        canvas.paste(image.resize((round(width * scale), round(height * scale)), Image.Resampling.BILINEAR))
        pixels = np.asarray(canvas, np.float32).transpose(2, 0, 1)[None] / 255
        check()
        out, = self.session.run(None, {"images": np.ascontiguousarray(pixels)})
        check()
        cx, cy, w, h, score = out[0][:, out[0][4] >= threshold]
        found = []
        for i in np.argsort(-score):
            box = ((cx[i] - w[i] / 2) / scale, (cy[i] - h[i] / 2) / scale, w[i] / scale, h[i] / scale)
            if np.isfinite(box).all() and all(_iou(box, other) < .5 for _, other in found):
                found.append((float(score[i]), tuple(float(v) for v in box)))
        return found

    def detect(self, image, check, threshold=.35):
        """[(score, (x0, y0, x1, y1))]; a spread is read one page at a time."""
        width, height = image.size
        halves = [(0, width)]
        if width > 1.25 * height:
            halves = [(0, width // 2 + width // 20), (width // 2 - width // 20, width)]
        found = []
        for x0, x1 in halves:
            for score, (x, y, w, h) in self._run(image.crop((x0, 0, x1, height)), check, threshold):
                box = (x + x0, y, w, h)
                if all(_iou(box, other) < .5 for _, other in found):
                    found.append((score, box))
        return [(s, (x, y, x + w, y + h)) for s, (x, y, w, h) in found]


class LayoutDetector:
    """Koharu Layout HighRes (RF-DETR Seg 2XL, Apache-2.0; LICENSE and NOTICE
    are next to the graphs): text, onomatopoeia, bubble and panel, with masks.

    With `device_id`, runs koharu-layout-highres-dml.onnx (exported at 1296
    pixels by graphs/export_layout.py, attention rebuilt by
    graphs/rebuild_layout.py, then graphs/downgrade_opset.py so no node falls
    back to the CPU; the upstream FP16 attention is invalid on DirectML) in
    its own process: about 0.7 s and 3.8 GB per page, against 9.2 s and
    9.1 GB at the trained 1920 pixels (opset 23, CPU fallbacks), finding 97%
    of the text, 84% of the onomatopoeia and 95% of the balloons. The
    all-GPU graph at 1920 pixels once grew to 27 GB; at 1296 it stays small. Otherwise the upstream graph
    runs on half of the CPU cores, about 12-15 s per page. The input size is
    read from the graph.
    """
    SIZE = 1920
    TEXT, SOUND, BUBBLE, PANEL = range(4)
    MEAN = np.array([.485, .456, .406], np.float32)
    STD = np.array([.229, .224, .225], np.float32)

    def __init__(self, folder, device_id=None):
        import os
        if device_id is not None:
            # Fused, the partition keeps every attention chunk alive at once.
            # Created once: releasing a DirectML session while others stay
            # alive crashed the mask head and the worker's other sessions.
            self.net = create_session(folder / "koharu-layout-highres-dml.onnx", device_id, disable_fusion=True)
            self.head = create_session(folder / "koharu-layout-highres-mask-head.onnx", device_id)
            self.SIZE = int(self.net.get_inputs()[0].shape[-1])
            return
        options = ort.SessionOptions()
        options.log_severity_level = 3
        options.intra_op_num_threads = max(2, (os.cpu_count() or 4) // 2)
        cpu = ["CPUExecutionProvider"]
        self.net = ort.InferenceSession(str(folder / "koharu-layout-highres.onnx"), options, providers=cpu)
        self.head = ort.InferenceSession(str(folder / "koharu-layout-highres-mask-head.onnx"), options,
                                         providers=cpu)
        self.SIZE = int(self.net.get_inputs()[0].shape[-1])

    def detect(self, image, threshold=.35):
        """{TEXT|SOUND|BUBBLE: [(score, (x, y, w, h), mask)]} in image pixels.
        Only onomatopoeia get a traced mask (their glyphs are lifted); text
        and balloons only need to stay still, so their masks fill the box."""
        width, height = image.size
        pixels = np.asarray(image.resize((self.SIZE, self.SIZE), Image.Resampling.BILINEAR), np.float32) / 255
        pixels = ((pixels - self.MEAN) / self.STD).transpose(2, 0, 1)[None]
        net, head = self.net, self.head
        logits, boxes, spatial, query = net.run(None, {"pixel_values": np.ascontiguousarray(pixels)})
        probs = 1 / (1 + np.exp(-np.clip(logits[0, :, :4], -45, 45)))
        labels, scores = probs.argmax(axis=1), probs.max(axis=1)
        keep = [i for i in np.argsort(-scores)
                if scores[i] >= threshold and labels[i] != self.PANEL and np.isfinite(boxes[0, i]).all()]
        found = {self.TEXT: [], self.SOUND: [], self.BUBBLE: []}
        traced = [i for i in keep if labels[i] == self.SOUND]
        masks = None
        if traced:
            # DirectML prepares the head again for every new query count; padding
            # to a power of two keeps a kept lettering process to a few shapes.
            queries = query[:, traced]
            bucket = 8
            while bucket < len(traced):
                bucket *= 2
            if bucket > len(traced):
                queries = np.concatenate([queries, np.zeros((1, bucket - len(traced), queries.shape[2]),
                                                            queries.dtype)], axis=1)
            masks = head.run(None, {"spatial_features": spatial,
                                    "query_features": np.ascontiguousarray(queries)})[0][0][:len(traced)]
        side = 480 if masks is None else masks.shape[-1]
        for i in keep:
            cx, cy, bw, bh = boxes[0, i]
            x0, y0 = max(0, round((cx - bw / 2) * width)), max(0, round((cy - bh / 2) * height))
            x1, y1 = min(width, round((cx + bw / 2) * width)), min(height, round((cy + bh / 2) * height))
            box = (x0, y0, x1 - x0, y1 - y0)
            if box[2] < 4 or box[3] < 4:
                continue
            label = int(labels[i])
            if any(_iou(box, other) > .7 for _, other, _ in found[label]):
                continue
            if label != self.SOUND:
                found[label].append((float(scores[i]), box, np.broadcast_to(True, (box[3], box[2]))))
                continue
            k = traced.index(i)
            # The mask grid spans the whole page.
            gx0, gy0 = int(x0 * side / width), int(y0 * side / height)
            gx1, gy1 = max(gx0 + 1, -(-x1 * side // width)), max(gy0 + 1, -(-y1 * side // height))
            cells = Image.fromarray(((masks[k, gy0:gy1, gx0:gx1] > 0) * 255).astype(np.uint8))
            full = cells.resize((round((gx1 - gx0) * width / side), round((gy1 - gy0) * height / side)),
                                Image.Resampling.BILINEAR)
            ox, oy = round(x0 - gx0 * width / side), round(y0 - gy0 * height / side)
            mask = np.asarray(full.crop((ox, oy, ox + box[2], oy + box[3]))) > 127
            found[label].append((float(scores[i]), box, mask))
        return found


class PeopleDetector:
    """RT-DETRv4-X Manga109-s v2 (Apache-2.0): body, text, frame, face.

    The upstream graph gives wrong scores on DirectML (MatMul with a vector
    operand); graphs/rebuild_rtdetr.py writes model-dml.onnx, which matches
    the CPU and takes about 0.1 s per page instead of 1.5 s.
    """
    SIZE = 1280
    BODY, TEXT, FRAME, FACE = range(4)

    def __init__(self, folder, device_id=None):
        if device_id is not None:
            self.session = create_session(folder / "model-dml.onnx", device_id)
            return
        options = ort.SessionOptions()
        options.log_severity_level = 3
        self.session = ort.InferenceSession(str(folder / "model.onnx"), options,
                                            providers=["CPUExecutionProvider"])

    def _run(self, image, check, threshold):
        width, height = image.size
        resized = image.resize((self.SIZE, self.SIZE), Image.Resampling.BILINEAR)
        pixels = np.asarray(resized.convert("RGB"), np.float32) / 255
        check()
        labels, boxes, scores = self.session.run(None, {
            "images": np.ascontiguousarray(pixels.transpose(2, 0, 1)[None]),
            "orig_target_sizes": np.array([[width, height]], np.int64)})
        check()
        out = {self.BODY: [], self.TEXT: [], self.FRAME: [], self.FACE: []}
        for label, box, score in zip(labels[0], boxes[0], scores[0]):
            if score >= threshold and int(label) in out and np.isfinite(box).all():
                out[int(label)].append((float(score), tuple(float(v) for v in box)))
        return out

    def detect(self, image, check, threshold=.35):
        """Detect manga layout on luminance. Keep the caller's color image for
        expression tagging, silhouettes and display. A wide color illustration
        should only be scanned once, including faces crossing its center."""
        width, height = image.size
        halves = [(0, width)]
        if width > 1.25 * height and self._looks_like_spread(image):
            halves = [(0, width // 2 + width // 20), (width // 2 - width // 20, width)]
        gray = image.convert("L")
        found = {"face": [], "body": [], "text": [], "frame": []}
        for x0, x1 in halves:
            crop = gray if len(halves) == 1 else gray.crop((x0, 0, x1, height))
            part = self._run(crop, check, threshold)
            for label, name in ((self.FACE, "face"), (self.BODY, "body"), (self.TEXT, "text"),
                                (self.FRAME, "frame")):
                for score, (a, b, c, d) in part[label]:
                    box = (a + x0, b, c + x0, d)
                    xywh = (box[0], box[1], box[2] - box[0], box[3] - box[1])
                    if any(_iou(xywh, (o[0], o[1], o[2] - o[0], o[3] - o[1])) > .5
                           for _, o in found[name]):
                        continue  # Seen on both overlapping halves.
                    found[name].append((score, box))
        return found

    @staticmethod
    def _looks_like_spread(image):
        # Preserve the two higher-resolution passes for monochrome manga and
        # color spreads separated by a narrow, mostly uniform page margin.
        if image.mode == "L":
            return True
        thumb = np.asarray(image.resize((96, 72), Image.Resampling.BOX).convert("RGB"))
        if np.mean(np.ptp(thumb, axis=2) > 20) < .12:
            return True
        middle = thumb[4:-4, 45:51].astype(np.int16)
        column_color = np.median(middle, axis=0)
        flat = np.max(np.abs(middle - column_color), axis=2) < 14
        return bool(np.any(flat.mean(axis=0) >= .9))


class Segmenter:
    """skytnt/anime-seg ISNet (Apache-2.0): soft character silhouettes."""
    SIZE = 1024

    def __init__(self, folder, device_id):
        self.session = create_session(folder / "isnetis.onnx", device_id)

    def segment(self, image, check):
        width, height = image.size
        scale = self.SIZE / max(width, height)
        nw, nh = max(1, round(width * scale)), max(1, round(height * scale))
        canvas = np.zeros((self.SIZE, self.SIZE, 3), np.float32)
        canvas[:nh, :nw] = np.asarray(image.resize((nw, nh), Image.Resampling.BILINEAR), np.float32) / 255
        check()
        mask = self.session.run(None, {"img": np.ascontiguousarray(canvas.transpose(2, 0, 1)[None])})[0]
        check()
        mask = mask.reshape(self.SIZE, self.SIZE)[:nh, :nw]
        scaled = Image.fromarray((np.clip(mask, 0, 1) * 255).astype(np.uint8)).resize(
            (width, height), Image.Resampling.BILINEAR)
        return np.asarray(scaled, np.float32) / 255
