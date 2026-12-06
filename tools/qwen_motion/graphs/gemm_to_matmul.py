"""Rewrite Gemm(A, B, C) with a constant B into MatMul(A, B') + C so the
4-bit MatMul quantizer can compress it (the Qwen2-VL vision encoder uses
Gemm for its projections).

Usage: python gemm_to_matmul.py <in.onnx> <out.onnx>
"""
import sys
from pathlib import Path

import onnx
from onnx import helper, numpy_helper

source, target = Path(sys.argv[1]), Path(sys.argv[2])
model = onnx.load(str(source))
graph = model.graph
weights = {i.name: i for i in graph.initializer}
nodes, rewritten = [], 0
for node in graph.node:
    attrs = {a.name: helper.get_attribute_value(a) for a in node.attribute}
    if (node.op_type != "Gemm" or node.input[1] not in weights or attrs.get("transA", 0)
            or attrs.get("alpha", 1.0) != 1.0 or attrs.get("beta", 1.0) != 1.0):
        nodes.append(node)
        continue
    b = numpy_helper.to_array(weights[node.input[1]])
    if attrs.get("transB", 0):
        b = b.T
    name = node.input[1] + "_matmul"
    graph.initializer.append(numpy_helper.from_array(b.copy(), name))
    product = (node.name or node.output[0]) + "/ccm_matmul"
    if len(node.input) > 2 and node.input[2]:
        nodes.append(helper.make_node("MatMul", [node.input[0], name], [product], name=product))
        nodes.append(helper.make_node("Add", [product, node.input[2]], list(node.output), name=product + "_bias"))
    else:
        nodes.append(helper.make_node("MatMul", [node.input[0], name], list(node.output), name=product))
    rewritten += 1
del graph.node[:]
graph.node.extend(nodes)
used = {i for n in graph.node for i in n.input}
kept = [i for i in graph.initializer if i.name in used]
del graph.initializer[:]
graph.initializer.extend(kept)
target.parent.mkdir(parents=True, exist_ok=True)
onnx.save_model(model, str(target), save_as_external_data=True, all_tensors_to_one_file=True,
                location=target.name + "_data", size_threshold=1024)
print(f"{target}: {rewritten} Gemm -> MatMul")
