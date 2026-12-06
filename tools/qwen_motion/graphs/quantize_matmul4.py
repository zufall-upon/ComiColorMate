"""Quantize the MatMul weights of an ONNX graph to 4 bits (MatMulNBits),
the format DirectML runs for the current Qwen3-VL decoder.

Usage: python quantize_matmul4.py <in.onnx> <out.onnx> [block size]
"""
import sys
from pathlib import Path

import onnx
from onnxruntime.quantization.matmul_4bits_quantizer import MatMul4BitsQuantizer

source, target = Path(sys.argv[1]), Path(sys.argv[2])
block = int(sys.argv[3]) if len(sys.argv) > 3 else 32
model = onnx.load(str(source))  # external data is loaded alongside
quantizer = MatMul4BitsQuantizer(model, block_size=block, is_symmetric=True)
quantizer.process()
quantized = quantizer.model.model
counts = {}
for node in quantized.graph.node:
    counts[node.op_type] = counts.get(node.op_type, 0) + 1
print("MatMulNBits", counts.get("MatMulNBits", 0), "MatMul left", counts.get("MatMul", 0))
target.parent.mkdir(parents=True, exist_ok=True)
onnx.save_model(quantized, str(target), save_as_external_data=True, all_tensors_to_one_file=True,
                location=target.name + "_data", size_threshold=1024)
