"""Build ONNX graphs for a Qwen2-VL-2B fine-tune (e.g. ToriiGate-v0.4-2B)
by writing its weights into the onnx-community/Qwen2-VL-2B-Instruct graphs.

Only the graph protos of the public export are used (a few MB); every
weight comes from the fine-tune's model.safetensors (bfloat16 -> float32).
Unnamed decoder weights are identified by the MatMul node that uses them
and are the transposed Linear weights; lm_head is the tied embedding.

Usage: python build_qwen2vl_onnx.py <graphs dir> <model.safetensors> <out dir>
  graphs dir holds vision_encoder.onnx and decoder_model_merged.onnx
"""
import argparse
import json
import re
import struct
from collections import defaultdict
from pathlib import Path

import numpy as np
import onnx
from onnx import helper, numpy_helper, TensorProto
from onnx.external_data_helper import uses_external_data


class SafeTensors:
    def __init__(self, path):
        self.file = open(path, "rb")
        size = struct.unpack("<Q", self.file.read(8))[0]
        self.header = json.loads(self.file.read(size))
        self.base = 8 + size

    def __getitem__(self, name):
        meta = self.header[name]
        start, end = meta["data_offsets"]
        self.file.seek(self.base + start)
        raw = self.file.read(end - start)
        if meta["dtype"] == "BF16":
            bits = np.frombuffer(raw, np.uint16).astype(np.uint32) << 16
            array = bits.view(np.float32)
        elif meta["dtype"] == "F32":
            array = np.frombuffer(raw, np.float32)
        elif meta["dtype"] == "F16":
            array = np.frombuffer(raw, np.float16).astype(np.float32)
        else:
            raise ValueError(f"{name}: unsupported dtype {meta['dtype']}")
        return array.reshape(meta["shape"])


def fill(model, weights, source_of, out_path):
    used = 0
    for init in model.graph.initializer:
        if not uses_external_data(init):
            continue
        name, transpose = source_of(init.name)
        array = weights[name]
        if transpose:
            array = array.T
        expected = tuple(init.dims)
        if array.shape != expected:
            raise ValueError(f"{init.name} <- {name}: shape {array.shape} != {expected}")
        init.ClearField("external_data")
        init.data_location = TensorProto.DEFAULT
        init.raw_data = np.ascontiguousarray(array, np.float32).tobytes()
        used += 1
    onnx.save_model(model, str(out_path), save_as_external_data=True, all_tensors_to_one_file=True,
                    location=out_path.name + "_data", size_threshold=1024)
    return used


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("graphs", type=Path)
    parser.add_argument("safetensors", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    weights = SafeTensors(args.safetensors)

    vision = onnx.load(str(args.graphs / "vision_encoder.onnx"), load_external_data=False)
    n = fill(vision, weights, lambda name: ("visual." + name, False), args.out / "vision_encoder.onnx")
    print(f"vision_encoder: {n} weights")

    decoder = onnx.load(str(args.graphs / "decoder_model_merged.onnx"), load_external_data=False)
    initializers = {i.name for i in decoder.graph.initializer}
    users = defaultdict(list)
    for node in decoder.graph.node:
        for i in node.input:
            if i in initializers:
                users[i].append(node)

    def decoder_source(name):
        if not (name.startswith("onnx::") or name.startswith("/")):
            return name, False
        [node] = users[name]
        match = re.fullmatch(r"/(.+)/MatMul", node.name)
        if node.op_type != "MatMul" or not match:
            raise ValueError(f"cannot identify {name} used by {node.op_type} {node.name}")
        source = match.group(1).replace("/", ".") + ".weight"
        if source == "lm_head.weight" and source not in weights.header:
            source = "model.embed_tokens.weight"  # tie_word_embeddings
        return source, True
    n = fill(decoder, weights, decoder_source, args.out / "decoder_model_merged.onnx")
    print(f"decoder_model_merged: {n} weights")

    table = weights["model.embed_tokens.weight"]
    embed = helper.make_model(
        helper.make_graph(
            [helper.make_node("Gather", ["embed_tokens.weight", "input_ids"], ["inputs_embeds"])],
            "embed_tokens",
            [helper.make_tensor_value_info("input_ids", TensorProto.INT64, ["batch_size", "sequence_length"])],
            [helper.make_tensor_value_info("inputs_embeds", TensorProto.FLOAT,
                                           ["batch_size", "sequence_length", table.shape[1]])],
            [numpy_helper.from_array(np.ascontiguousarray(table, np.float32), "embed_tokens.weight")]),
        opset_imports=[helper.make_opsetid("", 14)])
    onnx.save_model(embed, str(args.out / "embed_tokens.onnx"), save_as_external_data=True,
                    all_tensors_to_one_file=True, location="embed_tokens.onnx_data", size_threshold=1024)
    print(f"embed_tokens: {table.shape}")


if __name__ == "__main__":
    main()
