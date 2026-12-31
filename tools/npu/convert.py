"""Makes the expression model for an NPU of the first Ryzen AI generation (XDNA 1: Ryzen
7040, 8040, 8000G, 200), which computes in 8 bits only. See docs/npu.md.

    python convert.py model.onnx pictures-folder tagger.onnx

model.onnx: SmilingWolf/wd-convnext-tagger-v3 (Apache-2.0) as published on Hugging Face.
pictures: at least some 30 drawings of faces of your own, varied; they never leave the PC.
Needs Python 3.10 or later with: numpy, onnx, onnxruntime, pillow. About 8 GB of free memory.

What it does:
- The graph is written anew with colour planes first and 1x1 convolutions for the matrix
  products, which the NPU takes. These are about 98 % of the arithmetic.
- What carries every rounding on to the end stays on the CPU in floating point: the
  depthwise convolutions, the LayerNorms, the sums and the last layer.
- The NPU has no GELU. HardSwish takes its place, with a scale of its own in each block,
  and the matrix behind it is fitted again to give what GELU gave (least squares).
- Channels are scaled to nearer ranges, so that 8 bits suit all of them.
"""
import sys, time
from pathlib import Path
import numpy as np, onnx, onnxruntime as ort
from onnx import TensorProto as T, helper as h, numpy_helper as nh
from PIL import Image

SIZE, BLOCKS, CLASSES = 448, 36, 10861
rng = np.random.default_rng(5)


def pictures(folder, count=176):
    """Squares as the app gives them (white margins, BGR): each picture whole, then parts."""
    files = [p for p in sorted(Path(folder).iterdir()) if p.suffix.lower() in ('.png', '.jpg', '.jpeg', '.webp')]
    if not files:
        sys.exit(f'no pictures in {folder}')
    def square(im):
        s = max(im.size); q = Image.new('RGB', (s, s), 'white'); q.paste(im, ((s - im.width) // 2, (s - im.height) // 2))
        return np.asarray(q.resize((SIZE, SIZE), Image.BICUBIC), np.float32)[:, :, ::-1].transpose(2, 0, 1)
    out = []
    for p in files:
        out.append(square(Image.open(p).convert('RGB')))
    while len(out) < count:
        im = Image.open(files[len(out) % len(files)]).convert('RGB')
        if rng.random() < .3: im = im.convert('L').convert('RGB')
        s = int(rng.uniform(.4, .9) * min(im.size)); x, y = int(rng.integers(0, im.width - s + 1)), int(rng.integers(0, im.height - s + 1)); out.append(square(im.crop((x, y, x + s, y + s))))
    out = np.stack(out[:max(count, 1)]); return out[rng.permutation(len(out))]


class Source:
    """The published model's weights in their order."""
    def __init__(self, path):
        m = onnx.load(path); self.w = {t.name: nh.to_array(t) for t in m.graph.initializer}
        self.nodes = [n for n in m.graph.node if any(i in self.w and self.w[i].size > 1 for i in n.input)]
    def big(self, n):
        return next(self.w[i] for i in n.input if i in self.w and self.w[i].size > 1)


def build(src, scale, exact):
    """The float graph. scale: ranges and fits by name ({}: as published). exact: with GELU.
    Returns the model, the tensors to measure by name, and each block's second matrix."""
    nodes, init, count, probe, second = [], {}, [0], {}, {}
    W, seq = src.w, src.nodes
    def const(a): count[0] += 1; init[f'c{count[0]}'] = np.asarray(a, np.float32); return f'c{count[0]}'
    def node(op, i, cpu=False, **a):
        if op == 'Conv': a = {'strides': [1, 1], 'dilations': [1, 1], 'pads': [0] * 4, 'group': 1, **a}
        count[0] += 1; o = ('cpu_' if cpu else '') + f'{op}_{count[0]}'
        domain = 'com.microsoft' if op in ('FusedConv', 'FastGelu') else None
        nodes.append(h.make_node(op, i, [o], name=o, domain=domain, **a)); return o
    def conv(x, w, b, cpu=False, **a):
        # The NPU's compiler trips over a float Conv: the CPU's go by another name.
        if cpu: a = {'strides': [1, 1], 'dilations': [1, 1], 'pads': [0] * 4, 'group': 1, **a}
        return node('FusedConv' if cpu else 'Conv', [x, const(w), const(b)], cpu, kernel_shape=list(w.shape[2:]), **a)
    def of(key, n): return scale.get(key, np.ones(n, np.float32))
    def norm(x, n, before, after):
        s, b = W[n.input[1]], W[n.input[2]]; y = node('Transpose', [x], True, perm=[0, 2, 3, 1]); y = node('Mul', [y, const(1 / before)], True)
        y = node('LayerNormalization', [y, const(s * after), const(b * after)], True, axis=-1, epsilon=1e-6); return node('Transpose', [y], True, perm=[0, 3, 1, 2])
    x = node('Mul', ['input', const(1 / 127.5)], True); x = node('Add', [x, const(-1.)], True); k = b = stage = 0; A = None
    while k < len(seq):
        n = seq[k]
        if k == 0:   # stem
            c = len(W[n.input[2]]); D, A = of('stem', c), of('A0', c); x = conv(x, W[n.input[1]] * D[:, None, None, None], W[n.input[2]] * D, True, strides=[4, 4]); probe['stem'] = [x]
            x = norm(x, seq[1], D, A); probe['A0'] = [x]; k = 2
        elif n.op_type == 'Conv':   # block
            ln, f1, b1, f2, b2, gamma = seq[k+1:k+7]; w, bias = W[n.input[1]], W[n.input[2]]; c = len(bias); D, L, A = of(f'D{b}', c), of(f'L{b}', c), of(f'A{stage}', c)
            y = conv(x, w * (D / A)[:, None, None, None], bias * D, True, group=c, pads=[3] * 4); probe[f'D{b}'] = [y]; y = norm(y, ln, D, L); probe[f'L{b}'] = [y]
            g = src.big(gamma).reshape(-1); z = 1. if exact else scale.get(f'z{b}', 2.); m, mb = src.big(f2) * g, src.big(b2) * g; second[b] = (m, mb)
            if not exact: m, mb = scale.get(f'w{b}', m), mb + scale.get(f'bias{b}', 0)
            y = conv(y, (src.big(f1).T / L[None])[:, :, None, None] * z, src.big(b1) * z); probe[f'F{b}'] = [y]; y = node('FastGelu' if exact else 'HardSwish', [y])
            y = conv(y, (m * A).T[:, :, None, None] / z, mb * A); probe.setdefault(f'A{stage}', []).append(y); x = node('Add', [x, y], True); probe[f'A{stage}'].append(x); k += 7; b += 1
        elif k < len(seq) - 2:   # to the next stage
            c = len(W[n.input[1]]); L = of(f'M{stage}', c); x = norm(x, n, of(f'A{stage}', c), L); probe[f'M{stage}'] = [x]; d = seq[k+1]; stage += 1; A = of(f'A{stage}', len(W[d.input[2]]))
            x = conv(x, W[d.input[1]] / L[None, :, None, None] * A[:, None, None, None], W[d.input[2]] * A, strides=[2, 2]); probe[f'A{stage}'] = [x]; k += 2
        else:   # head
            c = len(W[n.input[1]]); x = node('GlobalAveragePool', [x], True); x = norm(x, n, of(f'A{stage}', c), np.ones(c, np.float32)); e = seq[k+1]; x = node('Flatten', [x], True)
            x = node('Gemm', [x, const(W[e.input[1]]), const(W[e.input[2]])], True, transB=1); nodes.append(h.make_node('Sigmoid', [x], ['output'], name='cpu_last')); break
    assert b == BLOCKS, 'not wd-convnext-tagger-v3'
    return model(nodes, init), probe, second


def model(nodes, init, more=()):
    g = h.make_graph(nodes, 'wd-convnext', [h.make_tensor_value_info('input', T.FLOAT, [1, 3, SIZE, SIZE])], [h.make_tensor_value_info('output', T.FLOAT, [1, CLASSES])] + [h.make_tensor_value_info(v, T.FLOAT, None) for v in more], [nh.from_array(np.asarray(v), k) for k, v in init.items()])
    m = h.make_model(g, opset_imports=[h.make_opsetid('', 17), h.make_opsetid('com.microsoft', 1)]); m.ir_version = 9; return m


def session(m, more=()):
    m2 = onnx.ModelProto(); m2.CopyFrom(m); have = {o.name for o in m2.graph.output}; m2.graph.output.extend([h.make_tensor_value_info(v, T.FLOAT, None) for v in more if v not in have])
    o = ort.SessionOptions(); o.enable_cpu_mem_arena = False; return ort.InferenceSession(m2.SerializeToString(), o, providers=['CPUExecutionProvider'])


def fit(src, X):
    """HardSwish for GELU: the scale by block, then the second matrix by least squares, held
    to its old values as firmly as serves pictures left out best."""
    gelu = lambda y: y * .5 * (1 + np.tanh(.7978845608 * (y + .044715 * y ** 3))); swish = lambda v: v * np.clip(v / 6 + .5, 0, 1)
    m, probe, second = build(src, {}, True); out = {}; cut = int(len(X) * .85)
    for first in range(0, BLOCKS, 5):
        bs = list(range(first, min(first + 5, BLOCKS))); names = [probe[f'F{b}'][0] for b in bs]; s = session(m, names); Y = {b: [] for b in bs}
        for x in X:
            for b, a in zip(bs, s.run(names, {'input': x[None]})): a = a[0].reshape(a.shape[1], -1).T; Y[b].append(a[rng.choice(len(a), min(len(a), 140), False)].astype(np.float32))
        del s
        for b in bs:
            f = second[b][0].astype(np.float64); y, v = np.concatenate(Y[b][:cut]), np.concatenate(Y[b][cut:]); Y[b] = None; some = y[rng.choice(len(y), min(len(y), 4800), False)]; tried = []
            for z in np.arange(1.3, 2.7, .05): d = (gelu(some) - swish(z * some) / z) @ f; tried.append((((d - d.mean(0)) ** 2).mean(), z))
            z = min(tried)[1]; a = (swish(z * y) / z).astype(np.float64); d = (gelu(y) - a) @ f; ma, md = a.mean(0), d.mean(0); a -= ma; d -= md; G, H = a.T @ a / len(a), a.T @ d / len(a)
            av = (swish(z * v) / z).astype(np.float64); dv = (gelu(v) - av) @ f; best = (((dv - md) ** 2).mean(), None)
            for firm in (3., 1., .3, .1, .03, .01):
                w = np.linalg.solve(G + firm * np.trace(G) / len(G) * np.eye(len(G)), H); best = min(best, (((dv - md - (av - ma) @ w) ** 2).mean(), w), key=lambda t: t[0])
            w = best[1] if best[1] is not None else np.zeros_like(f); out[f'z{b}'] = float(z); out[f'w{b}'] = (f + w).astype(np.float32); out[f'bias{b}'] = (md - ma @ w).astype(np.float32)
        print(f'  fitted {bs[-1] + 1} of {BLOCKS} blocks', flush=True)
    return out


def ranges(src, scale, X):
    """Half way (the square root) to like ranges for all channels: all the way lifts the noise of quiet ones."""
    m, probe, _ = build(src, scale, False); keys = [k for k in probe if k[0] != 'F']; names = sorted({v for k in keys for v in probe[k]}); s = session(m, names); top = dict.fromkeys(names, 0.)
    for x in X:
        for v, a in zip(names, s.run(names, {'input': x[None]})): top[v] = np.maximum(top[v], np.quantile(np.abs(a[0]).reshape(a.shape[1], -1), .9995, axis=1))
    out = dict(scale)
    for k in keys: t = np.max([top[v] for v in probe[k]], axis=0); out[k] = np.sqrt(4 / np.maximum(t, t.max() * 1e-3)).astype(np.float32)
    return out


def step(a):
    """The power of two that loses least in 8 bits."""
    a = np.asarray(a, np.float32).reshape(-1); a = a if a.size < 400000 else rng.choice(a, 400000); top = int(np.ceil(np.log2(max(np.abs(a).max(), 1e-9) / 127)))
    return min((float(np.mean((np.clip(np.round(a / 2.**k), -128, 127) * 2.**k - a) ** 2)), 2.**k) for k in range(top - 6, top + 1))[1]


def to_int8(m, X):
    """Weights and what goes between the NPU's layers in 8 bits, in the form its compiler looks for."""
    I = {t.name: nh.to_array(t) for t in m.graph.initializer}; nodes, vals, extra = [], [], {}
    for n in m.graph.node:
        if n.op_type == 'HardSwish':
            o = n.output[0]; extra[o + '_k'] = np.float32(2731 / 16384 * 6)   # the NPU's sixth
            nodes += [h.make_node('HardSigmoid', [n.input[0]], [o + '_h'], name=o + '_h', alpha=1 / 6, beta=.5), h.make_node('Constant', [], [o + '_k'], name=o + '_k', value=h.make_tensor(o + '_k', T.FLOAT, [], [float(extra[o + '_k'])])), h.make_node('Mul', [o + '_h', o + '_k'], [o + '_s'], name=o + '_s'), h.make_node('Mul', [n.input[0], o + '_s'], [o], name=o)]; vals += [o + '_s', o]
        else:
            nodes.append(n)
            if n.op_type == 'Conv': vals.append(n.output[0])
    made = {o: n for n in nodes for o in n.output}; vals += [n.input[0] for n in nodes if n.op_type == 'Conv' and n.input[0] not in vals and made[n.input[0]].name.startswith('cpu_')]
    s = session(model(nodes, I), vals); keep = {v: [] for v in vals}
    for x in X:
        for v, a in zip(vals, s.run(vals, {'input': x[None]})): keep[v] += [rng.choice(a.reshape(-1), 25000), np.array([a.min(), a.max()], np.float32)]
    del s
    at = {v: 2.**-7 if v.endswith('_s') else step(np.concatenate(keep[v])) for v in vals}; out, init = [], {}
    for n in nodes:
        c = onnx.NodeProto(); c.CopyFrom(n)
        for j, i in enumerate(n.input):
            if i in at: c.input[j] = i + '_dq'
            elif i in I and n.op_type == 'Conv':
                z = step(I[i]); init.update({i + '_q': np.clip(np.round(I[i] / z), -128, 127).astype(np.int8), i + '_t': np.float32(z), i + '_z': np.int8(0)}); out.append(h.make_node('DequantizeLinear', [i + '_q', i + '_t', i + '_z'], [i + '_dq'], name=i + '_dq')); c.input[j] = i + '_dq'
            elif i in I: init[i] = I[i]
        out.append(c)
        for o in n.output:
            if o in at: init.update({o + '_t': np.float32(at[o]), o + '_z': np.uint8(128)}); out += [h.make_node('QuantizeLinear', [o, o + '_t', o + '_z'], [o + '_q'], name=o + '_q'), h.make_node('DequantizeLinear', [o + '_q', o + '_t', o + '_z'], [o + '_dq'], name=o + '_dq')]
    m = onnx.shape_inference.infer_shapes(model(out, init)); onnx.checker.check_model(m); return m


def main():
    if len(sys.argv) != 4: sys.exit(__doc__)
    t = time.time(); src = Source(sys.argv[1]); X = pictures(sys.argv[2]); print(f'{len(X)} pictures and parts', flush=True); first = X[:1]
    given = ort.InferenceSession(sys.argv[1], providers=['CPUExecutionProvider']).run(None, {'input': first.transpose(0, 2, 3, 1)})[0]; again = session(build(src, {}, True)[0]).run(None, {'input': first})[0]
    if np.abs(given - again).max() > 1e-3: sys.exit('the graph written anew differs from the model')
    scale = ranges(src, fit(src, X), X[:12]); m = to_int8(build(src, scale, False)[0], X[:16]); onnx.save(m, sys.argv[3])
    s, g = session(m), ort.InferenceSession(sys.argv[1], providers=['CPUExecutionProvider'])
    far = np.mean([np.abs(s.run(None, {'input': x[None]})[0] - g.run(None, {'input': x[None].transpose(0, 2, 3, 1)})[0]).mean() for x in X[:8]])
    print(f'{sys.argv[3]}: {Path(sys.argv[3]).stat().st_size / 1e6:.0f} MB in {(time.time() - t) / 60:.0f} minutes; tags off by {far:.5f} on average (8 bits on the CPU)')


if __name__ == '__main__':
    main()
