"""Local Qwen3-VL-2B Q4 and Grounding DINO Tiny inference on DirectML."""
import math

import numpy as np
import onnxruntime as ort
from PIL import Image
from tokenizers import Tokenizer

from motions import parse_motion


# Measured on monochrome manga panels: real faces scored .45-.78, speech
# bubbles and limbs mistaken for faces .37-.58 but outside any person box.
FACE_SCORE = .45
PERSON_SCORE = .38
PROMPT = "In at most six words, say what visibly moves, where, and how. If nothing moves, say still."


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


def image_patches(image, budget=256):
    """`budget` caps the number of visual tokens (one per 32x32 pixels)."""
    width, height = image.size
    scale = min(736 / max(width, height), math.sqrt(budget * 32**2 / (width * height)))
    width, height = (max(32, round(side * scale / 32) * 32) for side in (width, height))
    resized = image.resize((width, height), Image.Resampling.BICUBIC)
    pixels = (np.asarray(resized, dtype=np.float32) / 127.5 - 1).transpose(2, 0, 1)
    rows, cols = height // 16, width // 16
    # The export represents a single image as two identical temporal patches.
    frames = np.stack([pixels, pixels]).reshape(1, 2, 3, rows // 2, 2, 16, cols // 2, 2, 16)
    flat = frames.transpose(0, 3, 6, 4, 7, 2, 1, 5, 8).reshape(rows * cols, 1536)
    return np.ascontiguousarray(flat), np.array([[1, rows, cols]], dtype=np.int64)


class SfxDetector:
    """Comic-page instance segmentation (frame, dialogue, balloon,
    onomatopoeia); only onomatopoeia lettering is returned.

    Optional and local only: ComiColorMate-data/qwen-motion/koharu/ holds
    koharu-yolo26s (license "other": Manga109/MangaSeg/COO terms, exported
    with AGPL Ultralytics). Do not bundle or redistribute it.
    """
    SIZE, STRIDE, ONOMATOPOEIA = 1280, 32, 3

    def __init__(self, folder, device_id):
        self.session = create_session(folder / "koharu-yolo26s.onnx", device_id)

    def detect(self, image, check, threshold=.15):
        """Onomatopoeia only; see detect_all."""
        return self.detect_all(image, check, threshold)[self.ONOMATOPOEIA]

    def detect_all(self, image, check, threshold=.15):
        """{class: [(score, (x, y, w, h), mask)]} in image pixels; mask is a
        bool array of the box size."""
        width, height = image.size
        scale = self.SIZE / max(width, height)
        new_w, new_h = round(width * scale), round(height * scale)
        out_w = -(-new_w // self.STRIDE) * self.STRIDE
        out_h = -(-new_h // self.STRIDE) * self.STRIDE
        canvas = np.full((out_h, out_w, 3), 114, np.uint8)
        px, py = (out_w - new_w) // 2, (out_h - new_h) // 2
        canvas[py:py + new_h, px:px + new_w] = np.asarray(
            image.resize((new_w, new_h), Image.Resampling.BILINEAR))
        batch = np.ascontiguousarray(canvas.astype(np.float32).transpose(2, 0, 1)[None] / 255)
        check()
        rows, protos = self.session.run(None, {"images": batch})
        check()
        rows, protos = rows[0], protos[0]
        ph, pw = protos.shape[1:]
        found = {label: [] for label in range(4)}
        for row in rows[np.argsort(-rows[:, 4])]:
            score = float(row[4])
            if not math.isfinite(score) or score < threshold:
                break
            label = int(row[5])
            if label not in found:
                continue
            x0, y0 = round(max(0, (row[0] - px) / scale)), round(max(0, (row[1] - py) / scale))
            x1, y1 = round(min(width, (row[2] - px) / scale)), round(min(height, (row[3] - py) / scale))
            box = (x0, y0, x1 - x0, y1 - y0)
            if box[2] < 4 or box[3] < 4:
                continue
            if any(_iou(box, other) > .7 for _, other, _ in found[label]):
                continue  # The end-to-end head repeats some instances.
            # Prototypes are at a quarter of the input resolution.
            cx0, cy0 = max(0, int(row[0] // 4)), max(0, int(row[1] // 4))
            cx1, cy1 = min(pw, int(-(-row[2] // 4))), min(ph, int(-(-row[3] // 4)))
            if cx1 <= cx0 or cy1 <= cy0:
                continue
            logits = np.tensordot(row[6:38], protos[:, cy0:cy1, cx0:cx1], axes=1)
            cells = Image.fromarray(((logits > 0) * 255).astype(np.uint8))
            left, top = (cx0 * 4 - px) / scale, (cy0 * 4 - py) / scale
            right, bottom = (cx1 * 4 - px) / scale, (cy1 * 4 - py) / scale
            cells = cells.resize((max(1, round(right - left)), max(1, round(bottom - top))),
                                 Image.Resampling.BILINEAR)
            ox, oy = round(x0 - left), round(y0 - top)
            mask = np.asarray(cells.crop((ox, oy, ox + box[2], oy + box[3]))) > 127
            found[label].append((score, box, mask))
        return found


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
        pixels = np.asarray(image.resize((self.SIZE, self.SIZE), Image.Resampling.BILINEAR), np.float32) / 255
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
        """{"face"|"body"|"text"|"frame": [(score, (x0, y0, x1, y1))]}. A two-page spread is
        read one page at a time, as the model was trained, so that small
        figures keep enough resolution."""
        width, height = image.size
        halves = [(0, width)]
        if width > 1.25 * height:
            halves = [(0, width // 2 + width // 20), (width // 2 - width // 20, width)]
        found = {"face": [], "body": [], "text": [], "frame": []}
        for x0, x1 in halves:
            part = self._run(image.crop((x0, 0, x1, height)), check, threshold)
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


STEP_CACHE = 512  # cache length of the fixed-shape decoding graph


class Reader:
    def __init__(self, folder, device_id):
        self.tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
        graphs = folder / "onnx"
        self.vision = create_session(graphs / "vision_encoder_q4_dml.onnx", device_id)
        self.embed = create_session(graphs / "embed_tokens_q4.onnx", device_id)
        self.decoder = create_session(graphs / "decoder_model_merged_q4_dml.onnx", device_id)
        self.past = [value.name for value in self.decoder.get_inputs()
                     if value.name.startswith("past_key_values.")]
        present = [value.name for value in self.decoder.get_outputs()[1:]]
        if [name.partition(".")[2] for name in self.past] != [name.partition(".")[2] for name in present]:
            raise ValueError("Unexpected Qwen decoder cache format")
        self.image_id = self.tokenizer.token_to_id("<|image_pad|>")
        self.stop_ids = {self.tokenizer.token_to_id(t) for t in ("<|im_end|>", "<|endoftext|>")}
        # Optional: decoder_static_q4_dml.onnx (graphs/static_decoder.py) decodes
        # with a fixed-length cache that stays on the GPU, about 25x faster per
        # token than sending the growing cache through the host every step.
        self.device_id = device_id
        self.step = None
        static = graphs / "decoder_static_q4_dml.onnx"
        if static.is_file():
            self.step = create_session(static, device_id, dims={
                "batch_size": 1, "sequence_length": 1,
                "past_sequence_length": STEP_CACHE, "total_sequence_length": STEP_CACHE + 1})
            self.present = [value.name for value in self.step.get_outputs()[1:]]
            if [n.partition(".")[2] for n in self.past] != [n.partition(".")[2] for n in self.present]:
                raise ValueError("Unexpected Qwen step decoder cache format")

    def _stepper(self, cache, length):
        """A function (embeds, position) -> logits for each further token."""
        state = {"cache": cache, "length": length}
        if self.step is not None and length + 32 < STEP_CACHE:
            io = self.step.io_binding()
            values = []
            for value in cache:
                # Left-pad to the fixed length; masked slots are ignored.
                padded = np.zeros((1, value.shape[1], STEP_CACHE, value.shape[3]), np.float32)
                padded[:, :, STEP_CACHE - length:] = value
                values.append(ort.OrtValue.ortvalue_from_numpy(padded, "dml", self.device_id))
            mask = np.zeros((1, STEP_CACHE + 1), np.int64)
            mask[0, STEP_CACHE - length:] = 1
            state.update(values=values, mask=mask)

            def fast(embeds, position):
                io.bind_cpu_input("inputs_embeds", embeds)
                io.bind_cpu_input("attention_mask", state["mask"])
                io.bind_cpu_input("position_ids", position)
                for name, value in zip(self.past, state["values"]):
                    io.bind_ortvalue_input(name, value)
                io.bind_output("logits", "cpu")
                for name in self.present:
                    io.bind_output(name, "dml")  # fresh buffers; never write into the inputs
                self.step.run_with_iobinding(io)
                outputs = io.get_outputs()
                state["values"] = list(outputs[1:])
                state["mask"] = np.concatenate([state["mask"][:, 1:], np.ones((1, 1), np.int64)], axis=1)
                return outputs[0].numpy()
            return fast

        def slow(embeds, position):
            state["length"] += 1
            inputs = dict(zip(self.past, state["cache"]))
            inputs.update(inputs_embeds=embeds, attention_mask=np.ones((1, state["length"]), np.int64),
                          position_ids=position)
            logits, *state["cache"] = self.decoder.run(None, inputs)
            return logits
        return slow

    def choose(self, image, prompt, choices, check, budget=64):
        """Probabilities over one-word answers from a single prefill. A small
        token budget suffices for a face and keeps this fast."""
        pixels, grid = image_patches(image, budget)
        _, height, width = grid[0]
        rows, cols = height // 2, width // 2
        count = rows * cols
        question = ("<|im_start|>user\n<|vision_start|>" + "<|image_pad|>" * count
                    + "<|vision_end|>" + prompt + "<|im_end|>\n<|im_start|>assistant\n")
        ids = np.array([self.tokenizer.encode(question, add_special_tokens=False).ids], dtype=np.int64)
        first = int(np.flatnonzero(ids[0] == self.image_id)[0])
        end = first + count
        pos = np.tile(np.arange(ids.size, dtype=np.int64), (3, 1))
        pos[:, first:end] = first + np.stack([np.zeros(count, dtype=np.int64),
                                               np.repeat(np.arange(rows), cols),
                                               np.tile(np.arange(cols), rows)])
        pos[:, end:] = first + max(rows, cols) + np.arange(ids.size - end)
        check()
        visual, = self.vision.run(None, {"pixel_values": pixels, "image_grid_thw": grid})
        check()
        embeds, = self.embed.run(None, {"input_ids": ids})
        embeds[0, first:end] = visual
        inputs = dict(zip(self.past, [np.empty((1, 8, 0, 128), np.float32)] * len(self.past)))
        inputs.update(inputs_embeds=embeds, attention_mask=np.ones((1, ids.size), np.int64),
                      position_ids=np.ascontiguousarray(pos[:, None, :]))
        logits, *_ = self.decoder.run(None, inputs)
        check()
        last = logits[0, -1]
        scores = []
        for word in choices:
            tokens = {self.tokenizer.encode(v, add_special_tokens=False).ids[0]
                      for v in (word, word.capitalize())}
            scores.append(max(float(last[t]) for t in tokens))
        scores = np.array(scores)
        probs = np.exp(scores - scores.max())
        return dict(zip(choices, (probs / probs.sum()).tolist()))

    def read(self, image, check):
        pixels, grid = image_patches(image)
        _, height, width = grid[0]
        rows, cols = height // 2, width // 2
        count = rows * cols
        question = ("<|im_start|>user\n<|vision_start|>" + "<|image_pad|>" * count
                    + "<|vision_end|>" + PROMPT + "<|im_end|>\n<|im_start|>assistant\n")
        ids = np.array([self.tokenizer.encode(question, add_special_tokens=False).ids], dtype=np.int64)
        first = int(np.flatnonzero(ids[0] == self.image_id)[0])
        end = first + count
        # Qwen uses 3-D positions for visual tokens and linear positions for text.
        pos = np.tile(np.arange(ids.size, dtype=np.int64), (3, 1))
        pos[:, first:end] = first + np.stack([np.zeros(count, dtype=np.int64),
                                               np.repeat(np.arange(rows), cols),
                                               np.tile(np.arange(cols), rows)])
        pos[:, end:] = first + max(rows, cols) + np.arange(ids.size - end)
        next_pos = int(pos.max()) + 1
        pos = np.ascontiguousarray(pos[:, None, :])
        check()
        visual, = self.vision.run(None, {"pixel_values": pixels, "image_grid_thw": grid})
        check()
        embeds, = self.embed.run(None, {"input_ids": ids})
        embeds[0, first:end] = visual
        inputs = dict(zip(self.past, [np.empty((1, 8, 0, 128), np.float32)] * len(self.past)))
        inputs.update(inputs_embeds=embeds, attention_mask=np.ones((1, ids.size), np.int64),
                      position_ids=pos)
        logits, *cache = self.decoder.run(None, inputs)
        step = self._stepper(cache, ids.size)
        tokens = []
        answer = ""
        for _ in range(24):
            check()
            last = logits[0, -1]
            if not np.isfinite(last).all():
                raise RuntimeError("Qwen produced invalid logits")
            token = int(np.argmax(last))
            if token in self.stop_ids:
                return answer, parse_motion(answer, ended=True)
            tokens.append(token)
            answer = self.tokenizer.decode(tokens)
            motion = parse_motion(answer, ended=False)
            if motion is not None:
                return answer, motion
            if answer.strip().lower() in {"still.", "no motion.", "nothing moves."}:
                break
            embeds, = self.embed.run(None, {"input_ids": np.array([[token]], dtype=np.int64)})
            pos = np.full((3, 1, 1), next_pos, dtype=np.int64)
            next_pos += 1
            logits = step(embeds, pos)
        return answer, None


class Grounder:
    def __init__(self, folder, device_id):
        self.tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
        self.session = create_session(folder / "model.onnx", device_id)
        self.inputs = [value.name for value in self.session.get_inputs()]
        self.mean = np.array([.485, .456, .406], np.float32)
        self.std = np.array([.229, .224, .225], np.float32)

    def detect(self, image, ids, check):
        resized = image.resize((800, 800), Image.Resampling.BILINEAR)
        pixels = (np.asarray(resized, np.float32) / 255 - self.mean) / self.std
        feeds = {"input_ids": ids, "token_type_ids": np.zeros_like(ids),
                 "attention_mask": np.ones_like(ids), "pixel_mask": np.ones((1, 800, 800), np.int64),
                 "pixel_values": np.ascontiguousarray(pixels.transpose(2, 0, 1)[None])}
        check()
        logits, boxes = self.session.run(["logits", "pred_boxes"], {k: feeds[k] for k in self.inputs})
        check()
        return logits, boxes

    def boxes(self, image, phrase, check, threshold):
        """Distinct boxes for one phrase, best first. This export only scores
        the first phrase of a multi-phrase prompt reliably, so ask one at a time."""
        ids = np.array([self.tokenizer.encode(phrase + ".").ids], dtype=np.int64)
        logits, boxes = self.detect(image, ids, check)
        scores = logits[0, :, 1:ids.size - 2].max(axis=-1)
        probs = 1 / (1 + np.exp(-np.clip(scores, -45, 45)))
        width, height = image.size
        kept = []
        for index in probs.argsort()[::-1][:12]:
            score = float(probs[index])
            if not math.isfinite(score) or score < threshold:
                break
            cx, cy, bw, bh = boxes[0, index]
            if not np.isfinite([cx, cy, bw, bh]).all():
                continue
            x0, y0 = max(0, round((cx - bw / 2) * width)), max(0, round((cy - bh / 2) * height))
            x1, y1 = min(width, round((cx + bw / 2) * width)), min(height, round((cy + bh / 2) * height))
            if x1 - x0 < 4 or y1 - y0 < 4:
                continue
            box = (x0, y0, x1 - x0, y1 - y0)
            if any(_iou(box, other) > .5 for _, other in kept):
                continue  # Several queries often find the same object.
            kept.append((score, box))
        return kept

    def faces(self, image, check):
        """Face and person boxes for the idle breathing cue."""
        return (self.boxes(image, "face", check, FACE_SCORE),
                self.boxes(image, "person", check, PERSON_SCORE))

    def locate(self, image, motion, check):
        # The detector receives only the noun after the reader has generated
        # a supported action. The original image is used for both models.
        ids = np.array([self.tokenizer.encode(motion.noun + ".").ids], dtype=np.int64)
        logits, boxes = self.detect(image, ids, check)
        # Exclude CLS, the full stop and SEP when scoring the noun.
        scores = logits[0, :, 1:ids.size - 2].max(axis=-1)
        probs = 1 / (1 + np.exp(-np.clip(scores, -45, 45)))
        width, height = image.size
        candidates = []
        for index in probs.argsort()[::-1][:6]:
            score = float(probs[index])
            if not math.isfinite(score) or score < .35:
                continue
            cx, cy, bw, bh = boxes[0, index]
            if not np.isfinite([cx, cy, bw, bh]).all():
                continue
            x0, y0 = max(0, round((cx - bw / 2) * width)), max(0, round((cy - bh / 2) * height))
            x1, y1 = min(width, round((cx + bw / 2) * width)), min(height, round((cy + bh / 2) * height))
            w, h = x1 - x0, y1 - y0
            if min(w, h) < 8 or w * h > width * height * .44:
                continue
            if motion.side == "left" and cx > .5 or motion.side == "right" and cx < .5:
                continue
            candidates.append((score, (x0, y0, w, h)))
        if not candidates:
            return None
        if motion.group:
            # For a group, show the largest clearly grounded instance.
            good = [c for c in candidates if c[0] >= candidates[0][0] - .12]
            return max(good, key=lambda c: c[1][2] * c[1][3])
        # A singular noun can match several people or limbs. Two similarly
        # scored, spatially distinct matches do not identify which one moved.
        best_score, (x, y, w, h) = candidates[0]
        for score, (bx, by, bw, bh) in candidates[1:]:
            if score < best_score - .06:
                break
            overlap = max(0, min(x+w, bx+bw) - max(x, bx)) * max(0, min(y+h, by+bh) - max(y, by))
            if overlap < .5 * min(w*h, bw*bh):
                return None
        return candidates[0]
