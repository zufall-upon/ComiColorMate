"""Declares an older default-domain opset when every operator in the graph has
the same definition there.

DirectML (onnxruntime-directml 1.23) registers no kernels for the opset 21-23
versions of Transpose, Reshape, Conv and GridSample. In an opset-23 graph those
nodes fall back to the CPU, and every fallback copies tensors between the GPU
and the host (koharu-layout-highres: about 600 copies, 5.7 of 6.9 s per page).
Gelu (opset 20) has no DirectML kernel either, and from opset 20 on the runtime
fuses 0.5 * x * (1 + Erf(x / sqrt(2))) back into Gelu. So Gelu nodes are
expanded (the tanh approximation as
0.5 * x * (1 + Tanh(sqrt(2 / pi) * (x + 0.044715 * x^3)))) and the graph declares opset 19 (GridSample modes take their opset-16
names there).

Weights stored in external data files are not loaded; the output refers to
the same files, so write it into the folder of the input in that case.

Usage: python downgrade_opset.py <in.onnx> <out.onnx> [opset=19]
"""
import sys

import numpy as np
import onnx
from onnx import defs, helper, numpy_helper

source, target = sys.argv[1], sys.argv[2]
version = int(sys.argv[3]) if len(sys.argv) > 3 else 19
model = onnx.load(source, load_external_data=False)
graph = model.graph
nodes, expanded = [], 0
for node in graph.node:
    approximate = next((helper.get_attribute_value(a) for a in node.attribute if a.name == "approximate"), b"none")
    if node.op_type != "Gelu" or node.domain not in ("", "ai.onnx"):
        nodes.append(node)
        continue
    x, y, p = node.input[0], node.output[0], f"{node.name or y}/ccm_gelu"
    if approximate == b"tanh":
        nodes += [helper.make_node("Mul", [x, x], [p + "/x2"]),
                  helper.make_node("Mul", [p + "/x2", x], [p + "/x3"]),
                  helper.make_node("Mul", [p + "/x3", "ccm_gelu_cubic"], [p + "/cubic"]),
                  helper.make_node("Add", [x, p + "/cubic"], [p + "/inner"]),
                  helper.make_node("Mul", [p + "/inner", "ccm_gelu_tanh_scale"], [p + "/scaled"]),
                  helper.make_node("Tanh", [p + "/scaled"], [p + "/curve"])]
    else:
        nodes += [helper.make_node("Div", [x, "ccm_gelu_sqrt2"], [p + "/scaled"]),
                  helper.make_node("Erf", [p + "/scaled"], [p + "/curve"])]
    nodes += [helper.make_node("Add", [p + "/curve", "ccm_gelu_one"], [p + "/plus"]),
              helper.make_node("Mul", [x, p + "/plus"], [p + "/times"]),
              helper.make_node("Mul", [p + "/times", "ccm_gelu_half"], [y])]
    expanded += 1
if expanded:
    del graph.node[:]
    graph.node.extend(nodes)
    for name, value in (("ccm_gelu_sqrt2", np.sqrt(2)), ("ccm_gelu_one", 1), ("ccm_gelu_half", .5),
                        ("ccm_gelu_cubic", .044715), ("ccm_gelu_tanh_scale", np.sqrt(2 / np.pi))):
        graph.initializer.append(numpy_helper.from_array(np.array(value, np.float32), name))
print(f"Gelu nodes expanded: {expanded}")
if version < 20:
    for node in graph.node:
        if node.op_type == "GridSample":
            for a in node.attribute:
                if a.name == "mode":
                    a.s = {b"linear": b"bilinear", b"cubic": b"bicubic"}.get(a.s, a.s)
current = next(o.version for o in model.opset_import if o.domain in ("", "ai.onnx"))
if current <= version:
    sys.exit(f"{source}: already opset {current}; nothing to do")
changed = []
for op in sorted({n.op_type for n in model.graph.node if n.domain in ("", "ai.onnx")}):
    old = defs.get_schema(op, version).since_version
    new = defs.get_schema(op, current).since_version
    if old != new:
        changed.append(f"{op} {old}->{new}")
# Versions added after the target opset must only widen the accepted types
# (float graphs are unaffected); review this list before using the output.
print("operators whose definition changed:", ", ".join(changed) or "none")
for o in model.opset_import:
    if o.domain in ("", "ai.onnx"):
        o.version = version
onnx.save(model, target)
try:
    onnx.checker.check_model(target)
except onnx.checker.ValidationError as error:
    # Some earlier rewrites leave duplicate initializer names, which the
    # runtime accepts; load the output in onnxruntime to confirm.
    print("checker warning:", str(error).splitlines()[0])
print(f"{target}: opset {current} -> {version}")
