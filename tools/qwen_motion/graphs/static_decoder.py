"""Make a Qwen2-VL decoder graph usable with a fixed-size, GPU-resident cache.

Each present.N.{key,value} output drops its oldest position (Slice from 1), so
with past length P the outputs have length P again and can be bound as the
next step's past without leaving the GPU. Masked (attention_mask 0) slots
pad the cache until it fills. The attention mask and outputs get their own
dimension name so all shapes can be fixed with free-dimension overrides.
The weights stay in the source graph's external data file.

Works for the Qwen2-VL (ToriiGate) and the rebuilt Qwen3-VL decoders.

Usage: python static_decoder.py <decoder.onnx> <out.onnx>  (same folder)
"""
import sys

import numpy as np
import onnx
from onnx import helper, numpy_helper

source, target = sys.argv[1], sys.argv[2]
model = onnx.load(source, load_external_data=False)
graph = model.graph
for value in graph.input:
    if value.name == "attention_mask":
        value.type.tensor_type.shape.dim[1].dim_param = "total_sequence_length"
graph.initializer.extend([
    numpy_helper.from_array(np.array([1], np.int64), "ccm_trim_one"),
    numpy_helper.from_array(np.array([np.iinfo(np.int64).max], np.int64), "ccm_trim_end"),
    numpy_helper.from_array(np.array([2], np.int64), "ccm_trim_axis"),
])
present = [o.name for o in graph.output if o.name.startswith("present")]
# Attention reads the full cache it just built, so every internal producer
# and consumer moves to the untrimmed name; only the graph outputs are trimmed.
for node in graph.node:
    node.output[:] = [o + "_full" if o in present else o for o in node.output]
    node.input[:] = [i + "_full" if i in present else i for i in node.input]
# Range needs scalar bounds. Some exports pass one-element tensors, which
# only fails once all dimensions are fixed; squeeze them first.
initializer_shapes = {i.name: list(i.dims) for i in graph.initializer}
squeezed = 0
nodes = []
for node in graph.node:
    if node.op_type == "Range":
        for k, name in enumerate(node.input):
            if initializer_shapes.get(name) == []:
                continue
            scalar = f"{node.name}/ccm_scalar{k}"
            nodes.append(helper.make_node("Squeeze", [name], [scalar], name=scalar))
            node.input[k] = scalar
            squeezed += 1
    nodes.append(node)
del graph.node[:]
graph.node.extend(nodes)
for name in present:
    graph.node.append(helper.make_node("Slice", [name + "_full", "ccm_trim_one", "ccm_trim_end", "ccm_trim_axis"], [name],
                                       name=name + "/ccm_trim"))
for value in graph.output:
    if value.name in present:
        value.type.tensor_type.shape.dim[2].dim_param = "past_sequence_length"
onnx.save_model(model, target)
print(f"{target}: {len(present)} cache outputs trimmed, {squeezed} Range bounds squeezed")
