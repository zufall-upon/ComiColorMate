"""Express Koharu Layout HighRes attention with standard FP32 ONNX ops for DirectML.

The upstream export uses com.microsoft.MultiHeadAttention on FP16 casts, which
DirectML evaluates incorrectly. Each attention becomes Reshape/Transpose,
MatMul, Softmax and MatMul on the FP32 tensors before the casts. Queries are
processed in chunks to bound the size of the score matrix.

Measured on the 1920x1920 input: the six-head backbone attends over 25,604
tokens (global layers) or 4 windows of 6,401 tokens, a 16 GB score matrix
unchunked; 32 query chunks keep each step near 0.5 GB. The eight-head
decoder attends with 300 queries and needs no chunks. DirectML must run
this graph with graph fusion disabled, otherwise the fused partition keeps
every chunk's scores alive at once.

Usage: python rebuild_layout.py <koharu-layout-highres.onnx> <output.onnx>
"""
import argparse
from pathlib import Path

import numpy as np
import onnx
from onnx import helper, numpy_helper, TensorProto

# Global backbone layers (25,604 tokens), windowed layers (4 x 6,401), decoder.
GLOBAL = {"mha3", "mha6", "mha9"}
CHUNKS_GLOBAL, CHUNKS_WINDOW = 32, 32  # 6.6 s/page; 64 is no faster, 8 pages out of VRAM

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("source", type=Path)
parser.add_argument("output", type=Path)
parser.add_argument("--fp16-attention", action="store_true",
                    help="compute scores in FP16 like upstream (measured no faster on DirectML)")
args = parser.parse_args()
HALF = args.fp16_attention

model = onnx.load(str(args.source))
graph = model.graph
producer = {o: n for n in graph.node for o in n.output}
consumers = {}
for n in graph.node:
    for i in n.input:
        consumers.setdefault(i, []).append(n)

graph.initializer.extend([
    numpy_helper.from_array(np.asarray([0, 0, -1], np.int64), "ccm_merge"),
    numpy_helper.from_array(np.asarray([-1], np.int64), "ccm_last"),
])
for heads in {helper.get_attribute_value(a) for n in graph.node if n.op_type == "MultiHeadAttention"
              for a in n.attribute if a.name == "num_heads"}:
    graph.initializer.append(numpy_helper.from_array(np.asarray([0, 0, heads, -1], np.int64), f"ccm_heads{heads}"))

drop = set()
nodes = []
for source in graph.node:
    if source.op_type != "MultiHeadAttention":
        nodes.append(source)
        continue
    attrs = {a.name: helper.get_attribute_value(a) for a in source.attribute}
    assert set(attrs) == {"num_heads"}, attrs
    heads = attrs["num_heads"]
    q16, k16, v16 = source.input[:3]
    assert all(not i for i in source.input[3:])
    fp32 = []
    for name in (q16, k16, v16):
        cast = producer[name]
        assert cast.op_type == "Cast" and len(consumers[name]) == 1
        fp32.append(cast.input[0])
        drop.add(id(cast))
    [out_cast] = consumers[source.output[0]]
    assert out_cast.op_type == "Cast"
    drop.add(id(out_cast))
    q, k, v = fp32
    base = source.name or source.output[0]

    def add(op, inputs, suffix, **attr):
        name = f"{base}/ccm_{suffix}"
        nodes.append(helper.make_node(op, inputs, [name], name=name, **attr))
        return name

    def split_heads(x, label, perm):
        return add("Transpose", [add("Reshape", [x, f"ccm_heads{heads}"], label + "_r")], label, perm=perm)

    Q = split_heads(q, "q", [0, 2, 1, 3])
    K = split_heads(k, "k", [0, 2, 3, 1])
    V = split_heads(v, "v", [0, 2, 1, 3])
    if HALF:
        K = add("Cast", [K], "k16", to=TensorProto.FLOAT16)
        V = add("Cast", [V], "v16", to=TensorProto.FLOAT16)
    # 1/sqrt(head_dim) from the runtime shape.
    dim = add("Cast", [add("Slice", [add("Shape", [Q], "shape"), "ccm_last", "ccm_last_end"], "dim")], "dimf",
              to=TensorProto.FLOAT)
    Qs = add("Div", [Q, add("Sqrt", [dim], "sqrt")], "qs")
    if HALF:
        Qs = add("Cast", [Qs], "q16", to=TensorProto.FLOAT16)
    tag = q16.split("_")[0]
    count = 1 if heads == 8 else CHUNKS_GLOBAL if tag in GLOBAL else CHUNKS_WINDOW
    names = [f"{base}/ccm_qc{i}" for i in range(count)]
    if count == 1:
        names = [Qs]
    else:
        nodes.append(helper.make_node("Split", [Qs], names, name=f"{base}/ccm_split", axis=2, num_outputs=count))
    parts = []
    for i, chunk in enumerate(names):
        scores = add("MatMul", [chunk, K], f"s{i}")
        weights = add("Softmax", [scores], f"w{i}", axis=-1)
        parts.append(add("MatMul", [weights, V], f"o{i}"))
    joined = add("Concat", parts, "cat", axis=2) if len(parts) > 1 else parts[0]
    if HALF:
        joined = add("Cast", [joined], "o32", to=TensorProto.FLOAT)
    merged = add("Transpose", [joined], "merged", perm=[0, 2, 1, 3])
    nodes.append(helper.make_node("Reshape", [merged, "ccm_merge"], [out_cast.output[0]], name=f"{base}/ccm_out"))

graph.initializer.append(numpy_helper.from_array(np.asarray([np.iinfo(np.int64).max], np.int64), "ccm_last_end"))
kept = [n for n in nodes if id(n) not in drop]
del graph.node[:]
graph.node.extend(kept)
opsets = [o for o in model.opset_import if o.domain != "com.microsoft"]
del model.opset_import[:]
model.opset_import.extend(opsets)
onnx.checker.check_model(model)
onnx.save_model(model, str(args.output))
print(f"{args.output}: replaced attention, {len(kept)} nodes")
