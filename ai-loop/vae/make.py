"""Makes the VAE graphs in this folder from the AniSora pack. Only for whoever changes them: the
worker has them built in (src/vae.rs) and needs no Python.
usage: python make.py <ai-pack-anisora>      (onnx, onnxruntime, numpy)

From each graph of the pack:
- everything in half precision, except the sum of squares in the channel norms (it would overflow)
- each 3x3x3 convolution done as a 3x3 one: the three frames it looks at become channels. It is
  the same sum; DirectML runs it about four times as fast (RX 6950 XT, 2026-12-22)
- the weights left out. weights.txt names them; the worker reads them from the pack
H and W stay free, and inputs and outputs keep their names (in half precision)."""
import os, sys, tempfile
import numpy as np, onnx, onnxruntime as ort
from onnx import helper, numpy_helper as nh
F32, F16 = onnx.TensorProto.FLOAT, onnx.TensorProto.FLOAT16
HERE = os.path.dirname(os.path.abspath(__file__))
BIG = 512   # bytes: anything larger is a weight of the pack


def session(path, save=None):
    so = ort.SessionOptions(); so.log_severity_level = 3
    if save:
        so.optimized_model_filepath = save
        so.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_BASIC
    return ort.InferenceSession(path, so, providers=['CPUExecutionProvider'])


def straight(m):
    """The attention has one head, so its `If (heads == 1)` always squeezes: put that branch in its place."""
    new = []
    for n in m.graph.node:
        if n.op_type != 'If': new.append(n); continue
        b = next(a.g for a in n.attribute if a.name == 'then_branch')
        assert [x.op_type for x in b.node] == ['Constant', 'Squeeze'] and len(n.output) == 1
        b.node[1].output[0] = n.output[0]; new += b.node
    del m.graph.node[:]; m.graph.node.extend(new)


def frames(path, shapes, d):
    """How many frames each value has (it does not depend on H and W), read off a small fixed-size copy;
    and the shapes of the outputs after the first (the caches)."""
    m = onnx.load(path)
    for i in m.graph.input:
        t = i.type.tensor_type; t.shape.Clear()
        for v in shapes[i.name]: t.shape.dim.add().dim_value = v
    for o in m.graph.output: o.type.tensor_type.ClearField('shape')
    del m.graph.value_info[:]
    a, b = os.path.join(d, 'a.onnx'), os.path.join(d, 'b.onnx')
    onnx.save(m, a); session(a, b); s = session(b)
    g = onnx.shape_inference.infer_shapes(onnx.load(b)).graph; out = {}
    for v in list(g.value_info) + list(g.input) + list(g.output):
        dim = v.type.tensor_type.shape.dim
        if len(dim) == 5 and dim[2].HasField('dim_value'): out[v.name] = dim[2].dim_value
    return out, [list(o.shape) for o in s.get_outputs()][1:]


def half(m):
    g = m.graph; del g.value_info[:]
    def conv(t):
        if t.data_type == F32:
            a = nh.to_array(t).astype(np.float16); assert np.isfinite(a).all(), t.name
            t.CopyFrom(nh.from_array(a, t.name))
    scales = {x for n in g.node if n.op_type == 'Resize' for x in n.input[1:]}   # Resize takes these in float only
    for t in g.initializer:
        if t.name not in scales: conv(t)
    for v in list(g.input) + list(g.output):
        if v.type.tensor_type.elem_type == F32: v.type.tensor_type.elem_type = F16
    made = {n.output[0]: n for n in g.node}
    def norm(x):   # the ReduceL2 this comes from, through a Transpose or not
        n = made.get(x)
        if n is not None and n.op_type == 'Transpose': n = made.get(n.input[0])
        return n is not None and n.op_type == 'ReduceL2'
    # a norm's floor that half precision holds
    g.initializer.append(nh.from_array(np.array(1e-4, np.float32), 'norm_floor'))
    new, same, wide = [], {}, set()
    for n in g.node:
        for a in n.attribute:
            if a.HasField('t'): conv(a.t)
            if n.op_type == 'Cast' and a.name == 'to' and a.i == F32: a.i = F16
        if n.op_type == 'ReduceL2':
            w = n.input[0] + '_wide'
            if w not in wide: wide.add(w); new.append(helper.make_node('Cast', [n.input[0]], [w], to=F32))
            n.input[0] = w
        if n.op_type == 'Clip' and norm(n.input[0]):
            o = n.output[0]; del n.input[2:]; n.input[1] = 'norm_floor'; n.output[0] = o + '_wide'
            new += [n, helper.make_node('Cast', [o + '_wide'], [o], to=F16)]
            continue
        if n.op_type == 'Expand' and n.input[0] in made and made[n.input[0]].op_type == 'Clip':
            same[n.output[0]] = n.input[0]; continue   # Div broadcasts by itself
        new.append(n)
    for n in new:
        for k, x in enumerate(n.input): n.input[k] = same.get(x, x)
    del g.node[:]; g.node.extend(new)


def flat(m, T):
    g = m.graph; init = {t.name: t for t in g.initializer}; new = []
    def ints(name, *v): init.setdefault(name, nh.from_array(np.array(v, np.int64), name)); return name
    for n in g.node:
        w = init.get(n.input[1]) if n.op_type == 'Conv' else None
        if w is None or list(w.dims[2:]) != [3, 3, 3]:
            new.append(n); continue
        a = {x.name: helper.get_attribute_value(x) for x in n.attribute}; p = list(a['pads'])
        assert a.get('group', 1) == 1 and list(a['strides']) == [1, 1, 1] and list(a.get('dilations', [1, 1, 1])) == [1, 1, 1]
        assert p[0] == p[3] == 0
        x, y, k = n.input[0], n.output[0], n.output[0] + '_c2'
        t, W, wn = T[y], nh.to_array(w), n.input[1] + '_c2'   # W: out, in, 3, 3, 3
        init[wn] = nh.from_array(W.transpose(0, 2, 1, 3, 4).reshape(W.shape[0], -1, 3, 3), wn)
        parts = [f'{k}_f{j}' for j in range(3)]
        for j in range(3):
            new.append(helper.make_node('Slice', [x, ints(f'c2_at_{j}', j), ints(f'c2_at_{j+t}', j + t), ints('c2_axis_2', 2)], [parts[j]]))
        new.append(helper.make_node('Concat', parts, [k + '_in'], axis=1))
        many = t > 1   # frames as the batch
        if many: new.append(helper.make_node('Transpose', [k + '_in'], [k + '_tr'], perm=[0, 2, 1, 3, 4]))
        ax = ints('c2_axis_0', 0) if many else ints('c2_axis_2', 2)
        new += [helper.make_node('Squeeze', [k + ('_tr' if many else '_in'), ax], [k + '_sq']),
                helper.make_node('Conv', [k + '_sq', wn] + list(n.input[2:]), [k + '_y'], name=n.name + '_c2',
                                 kernel_shape=[3, 3], strides=[1, 1], pads=[p[1], p[2], p[4], p[5]]),
                helper.make_node('Unsqueeze', [k + '_y', ax], [k + '_un' if many else y])]
        if many: new.append(helper.make_node('Transpose', [k + '_un'], [y], perm=[0, 2, 1, 3, 4]))
    used = {x for n in new for x in n.input}
    del g.node[:]; g.node.extend(new)
    del g.initializer[:]; g.initializer.extend([t for n, t in init.items() if n in used])


def bare(m, pack):
    """Takes the weights out; each must be the pack's own, by name."""
    own = {t.name: t for t in onnx.load(pack).graph.initializer}; names = []
    for t in [t for t in m.graph.initializer if len(t.raw_data) >= BIG]:
        a = nh.to_array(t); w = nh.to_array(own[t.name.removesuffix('_c2')])
        if t.name.endswith('_c2'): w = w.transpose(0, 2, 1, 3, 4).reshape(a.shape)
        assert np.array_equal(w.astype(np.float16), a), t.name
        names.append(t.name); m.graph.initializer.remove(t)
    return names


if __name__ == '__main__':
    pack = sys.argv[1]; lines = []
    H = W = 64
    with tempfile.TemporaryDirectory() as d:
        for first, rest, x1, x2 in [('venc_e0a', 'venc_e2', ('x', [1, 3, 1, H, W]), ('x', [1, 3, 4, H, W])),
                                    ('vdec_g0a', 'vdec_g2', *[('z', [1, 16, 1, H // 8, W // 8])] * 2)]:
            shapes = dict([x1])
            for name, x in ((first, x1), (rest, x2)):
                src = os.path.join(pack, name + '.onnx')
                T, caches = frames(src, {**shapes, x[0]: x[1]}, d)
                shapes = {f'c{i}': s for i, s in enumerate(caches)}
                m = onnx.load(src); straight(m)
                a, b = os.path.join(d, 'a.onnx'), os.path.join(d, 'b.onnx')
                onnx.save(m, a); session(a, b); m = onnx.load(b)   # constants folded
                half(m); flat(m, T); onnx.save(m, a); session(a)
                names = bare(m, src); lines += [f'{name} {n}' for n in names]
                m.doc_string = ''
                for n in m.graph.node: n.doc_string = ''
                onnx.save(m, os.path.join(HERE, name + '.onnx'))
                print(name, len(names), 'weights', len(m.SerializeToString()), 'bytes', flush=True)
    with open(os.path.join(HERE, 'weights.txt'), 'w', newline='\n') as f: f.write('\n'.join(lines) + '\n')
