"""Make the RT-DETRv4 Manga109-s graph run correctly on DirectML.

DirectML returns wrong values for MatMul with a one-dimensional operand (the
distribution "integral" of each decoder layer multiplies (N, 33) by a
33-vector). Each such vector becomes a (33, 1) matrix, and the extra axis is
squeezed from the product. Nothing else changes.

Usage: python rebuild_rtdetr.py <model.onnx> <output.onnx>
"""
import argparse
from pathlib import Path

import numpy as np
import onnx
from onnx import helper, numpy_helper

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("source", type=Path)
parser.add_argument("output", type=Path)
args = parser.parse_args()

model = onnx.load(str(args.source))
inferred = onnx.shape_inference.infer_shapes(model)
ranks = {}
for info in list(inferred.graph.value_info) + list(inferred.graph.input) + list(inferred.graph.output):
    if info.type.tensor_type.HasField("shape"):
        ranks[info.name] = len(info.type.tensor_type.shape.dim)
for init in model.graph.initializer:
    ranks[init.name] = len(init.dims)
for node in model.graph.node:
    if node.op_type == "Constant":
        value = next(a for a in node.attribute if a.name == "value")
        ranks[node.output[0]] = len(value.t.dims)

graph = model.graph
graph.initializer.append(numpy_helper.from_array(np.asarray([-1], np.int64), "ccm_last_axis"))
nodes, fixed = [], 0
for node in graph.node:
    if node.op_type != "MatMul" or ranks.get(node.input[1]) != 1:
        nodes.append(node)
        continue
    assert ranks.get(node.input[0], 2) >= 2, node.name
    base = node.name or node.output[0]
    column = f"{base}/ccm_column"
    product = f"{base}/ccm_product"
    nodes.append(helper.make_node("Unsqueeze", [node.input[1], "ccm_last_axis"], [column], name=column))
    nodes.append(helper.make_node("MatMul", [node.input[0], column], [product], name=base))
    nodes.append(helper.make_node("Squeeze", [product, "ccm_last_axis"], list(node.output), name=f"{base}/ccm_squeeze"))
    fixed += 1
del graph.node[:]
graph.node.extend(nodes)
onnx.checker.check_model(model)
onnx.save_model(model, str(args.output))
print(f"{args.output}: {fixed} vector MatMul nodes rewritten")
