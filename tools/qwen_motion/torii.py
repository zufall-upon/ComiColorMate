"""ToriiGate-v0.4-2B (Apache-2.0; README.md and SOURCE.txt are next to the
graphs): a Qwen2-VL captioner trained on anime art. It writes a short caption
of a panel; puppets.caption_mood reads the characters' mood from it.

Decoding runs the fixed-shape step graph (graphs/static_decoder.py) with the
cache kept on the GPU, about 9 ms per token and 1.3-2 s per panel.
"""
import math

import numpy as np
import onnxruntime as ort
from PIL import Image
from tokenizers import Tokenizer

from inference import create_session

MEAN = np.array([0.48145466, 0.4578275, 0.40821073], np.float32)
STD = np.array([0.26862954, 0.26130258, 0.27577711], np.float32)
SYSTEM = "You are image captioning expert, creative, unbiased and uncensored."
PROMPT = ("You need to write a medium-short and convenient caption for the picture. "
          "Do not use names for characters.")
IMAGE_PAD = 151655  # tokenizer.json has no <|image_pad|> entry.
STOP = (151645, 151643)  # <|im_end|>, <|endoftext|>
VISUAL_TOKENS = 384  # Image tokens after merging, at most.
STEP_CACHE = 768  # Cache length of the fixed-shape step graph.


class Captioner:
    def __init__(self, folder, device_id):
        self.device_id = device_id
        self.vision = create_session(folder / "vision_encoder.onnx", device_id)
        self.embed = create_session(folder / "embed_tokens.onnx", device_id)
        self.prefill = create_session(folder / "decoder_model_merged_q4.onnx", device_id)
        self.step = create_session(folder / "decoder_static_q4.onnx", device_id, dims={
            "batch_size": 1, "sequence_length": 1,
            "past_sequence_length": STEP_CACHE, "total_sequence_length": STEP_CACHE + 1})
        self.tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
        self.past = [i.name for i in self.prefill.get_inputs() if i.name.startswith("past_key_values")]
        self.present = [o.name for o in self.step.get_outputs()[1:]]
        if [n.partition(".")[2] for n in self.past] != [n.partition(".")[2] for n in self.present]:
            raise ValueError("Unexpected ToriiGate step decoder cache format")

    def _inputs(self, image, check):
        width, height = image.size
        scale = min(1.0, math.sqrt(VISUAL_TOKENS * 784 / (width * height)))
        w = max(28, round(width * scale / 28) * 28)
        h = max(28, round(height * scale / 28) * 28)
        pixels = np.asarray(image.convert("RGB").resize((w, h), Image.Resampling.BICUBIC), np.float32) / 255
        pixels = ((pixels - MEAN) / STD).transpose(2, 0, 1)
        gh, gw = h // 14, w // 14
        # Two identical frames (temporal patch 2), 14-pixel patches merged 2x2.
        flat = (np.stack([pixels, pixels]).reshape(1, 2, 3, gh // 2, 2, 14, gw // 2, 2, 14)
                .transpose(0, 3, 6, 4, 7, 2, 1, 5, 8).reshape(gh * gw, 1176))
        rows, cols = gh // 2, gw // 2
        count = rows * cols
        before = self.tokenizer.encode("<|im_start|>system\n" + SYSTEM + "<|im_end|>\n<|im_start|>user\n"
                                       "<|vision_start|>", add_special_tokens=False).ids
        after = self.tokenizer.encode("<|vision_end|>" + PROMPT + "<|im_end|>\n<|im_start|>assistant\n",
                                      add_special_tokens=False).ids
        ids = np.array([before + [IMAGE_PAD] * count + after], np.int64)
        first, end = len(before), len(before) + count
        pos = np.tile(np.arange(ids.size, dtype=np.int64), (3, 1))
        pos[:, first:end] = first + np.stack([np.zeros(count, np.int64), np.repeat(np.arange(rows), cols),
                                              np.tile(np.arange(cols), rows)])
        pos[:, end:] = first + max(rows, cols) + np.arange(ids.size - end)
        check()
        features, = self.vision.run(None, {"pixel_values": np.ascontiguousarray(flat),
                                           "grid_thw": np.array([[1, gh, gw]], np.int64)})
        embeds, = self.embed.run(None, {"input_ids": ids})
        embeds[0, first:end] = features
        return embeds, np.ascontiguousarray(pos[:, None, :]), int(pos.max()) + 1, ids.size

    def caption(self, image, check, max_new=40):
        embeds, pos, next_pos, length = self._inputs(image, check)
        if length + max_new >= STEP_CACHE:
            raise ValueError("ToriiGate prompt is longer than the step cache")
        check()
        inputs = dict(zip(self.past, [np.zeros((1, 2, 0, 128), np.float32)] * len(self.past)))
        inputs.update(inputs_embeds=embeds, attention_mask=np.ones((1, length), np.int64), position_ids=pos)
        logits, *cache = self.prefill.run(None, inputs)
        values = []
        for value in cache:
            # Left-pad to the fixed length; masked slots are ignored.
            padded = np.zeros((1, value.shape[1], STEP_CACHE, value.shape[3]), np.float32)
            padded[:, :, STEP_CACHE - length:] = value
            values.append(ort.OrtValue.ortvalue_from_numpy(padded, "dml", self.device_id))
        mask = np.zeros((1, STEP_CACHE + 1), np.int64)
        mask[0, STEP_CACHE - length:] = 1
        io = self.step.io_binding()
        tokens = []
        token = int(np.argmax(logits[0, -1]))
        while token not in STOP and len(tokens) < max_new:
            check()
            tokens.append(token)
            embeds, = self.embed.run(None, {"input_ids": np.array([[token]], np.int64)})
            io.bind_cpu_input("inputs_embeds", embeds)
            io.bind_cpu_input("attention_mask", mask)
            io.bind_cpu_input("position_ids", np.full((3, 1, 1), next_pos, np.int64))
            next_pos += 1
            for name, value in zip(self.past, values):
                io.bind_ortvalue_input(name, value)
            io.bind_output("logits", "cpu")
            for name in self.present:
                io.bind_output(name, "dml")  # Fresh buffers; never write into the inputs.
            self.step.run_with_iobinding(io)
            outputs = io.get_outputs()
            values = list(outputs[1:])
            mask = np.concatenate([mask[:, 1:], np.ones((1, 1), np.int64)], axis=1)
            logits = outputs[0].numpy()
            if not np.isfinite(logits[0, -1]).all():
                raise RuntimeError("ToriiGate produced invalid logits")
            token = int(np.argmax(logits[0, -1]))
        return self.tokenizer.decode(tokens)
