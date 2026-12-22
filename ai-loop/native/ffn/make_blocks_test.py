"""Inputs and answers for blocks-test: the pack's own block graph run on the CPU, all 40 blocks in turn, with
the pack's text and time step, and random numbers for the picture. Development only (onnx, numpy, onnxruntime).
usage: python make_blocks_test.py <pack folder> <repository> <new folder> [tokens = 64] [blocks = 40]"""
import os, sys, time
import numpy as np, onnx, onnxruntime as ort
from onnx import numpy_helper as nh
pack, repo, out = sys.argv[1:4]
tokens = int(sys.argv[4]) if len(sys.argv) > 4 else 64
blocks = int(sys.argv[5]) if len(sys.argv) > 5 else 40
os.makedirs(out)
# The 960 token graph with another number of tokens: only its shapes know the 960.
m = onnx.load(os.path.join(repo, 'tools/anisora-v051/stack_960.onnx'), load_external_data=False); g = m.graph
for t in g.initializer:
    if t.data_type == 7 and not t.external_data:
        a = nh.to_array(t)
        if (a == 960).any(): t.CopyFrom(nh.from_array(np.where(a == 960, tokens, a), t.name))
for v in list(g.input) + list(g.output) + list(g.value_info):
    for d in v.type.tensor_type.shape.dim:
        if d.dim_value == 960: d.dim_value = tokens
for name in ('stack_w_bs32_lx.bin', 'block.onnx.data'): os.link(os.path.join(pack, name), os.path.join(out, name))
graph = os.path.join(out, 'block.onnx'); onnx.save(m, graph)
places = {}
for line in open(os.path.join(pack, 'manifest.txt')):
    w = line.split()
    if w and w[0] == 'blob': places[w[1]] = (np.float16 if w[2] == 'f16' else np.float32, int(w[3]), int(w[4]))
def blob(name):
    kind, at, n = places[name]
    with open(os.path.join(pack, 'tables.bin'), 'rb') as f: f.seek(at); return np.frombuffer(f.read(n), kind)
r = np.random.default_rng(1)
x = r.standard_normal((1, tokens, 5120)).astype(np.float16)
ctx = np.concatenate([(r.standard_normal((257, 5120)) * .3).astype(np.float16), blob('text_ctx').reshape(512, 5120)])[None]
at = np.linspace(0, 3167, tokens).astype(int)   # positions all over the picture and the time
feed = dict(ctx=ctx, tproj=blob('e0_0').reshape(1, 6, 5120), cos=blob('rope_cos_portrait').reshape(-1, 128)[at].reshape(1, tokens, 1, 128),
            sin=blob('rope_sin_portrait').reshape(-1, 128)[at].reshape(1, tokens, 1, 128))
x.tofile(os.path.join(out, 'x.f16'))
for k, v in feed.items(): v.tofile(os.path.join(out, k + ('.f32' if k in ('cos', 'sin') else '.f16')))
o = ort.SessionOptions(); o.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_BASIC
s = ort.InferenceSession(graph, o, providers=['CPUExecutionProvider'])
for i in range(blocks):
    t = time.time(); x = s.run(None, dict(feed, x=x, bi=np.array(i, np.int64)))[0]
    x.tofile(os.path.join(out, f'out{i}.f16'))
    print(f'block {i}: {time.time() - t:.1f} s, rms {np.sqrt(np.mean(x.astype(np.float64) ** 2)):.3f}, largest {np.abs(x).max():.1f}', flush=True)
