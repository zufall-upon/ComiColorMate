"""Makes the attention graphs that take their cross attention keys and values ready made, from the
stage graphs in tools/anisora-fast. Only for whoever changes them (onnx, numpy).
usage: python make_kv.py <repository>/tools/anisora-fast
  stack_L_prefix-kv.onnx   stack_L_prefix.onnx with text_k, text_v, image_k, image_v in place of ctx, and
                           attention in fewer pieces: text and picture 40 heads at once, self attention GROUP
  keys_text.onnx, keys_image.onnx   ctx, bi -> those of one block (the same for every size and step)
and brings files.sha256 up to date."""
import glob, hashlib, os, sys
import numpy as np, onnx
from onnx import helper, numpy_helper as nh
F16, HEADS, DIM = 10, 40, 128
GROUP = 8   # self attention heads at a time (4 in the first graphs)
SCALE = 0.29736328125   # the graphs' own: 1 / 128^(1/4), on queries and keys
# names in those graphs: queries, keys, values as (1, tokens, 40, 128), and what each attention gives
SELF = ('type_as_3', 'type_as_4', 'view_2', '_unsafe_view')
CROSS = {'text': ('view_4', 'view_5', '_unsafe_view_1', 512), 'image': ('view_6', 'view_7', '_unsafe_view_2', 257)}
CROSS_Q = 'view_3'
HEAD_FIRST = [0, 2, 1, 3]
value = lambda name, *shape: helper.make_tensor_value_info(name, F16, list(shape))


class Graph:
    def __init__(self, src):
        self.m = onnx.load(src, load_external_data=False); g = self.m.graph
        self.nodes = list(g.node); self.init = {t.name: t for t in g.initializer}
        self.inputs = {i.name: i for i in g.input}; self.outputs = list(g.output); self.k = 0
        self.L = self.inputs['x'].type.tensor_type.shape.dim[1].dim_value

    def ints(self, *v):
        n = 'new_i_' + '_'.join(map(str, v)); self.init.setdefault(n, nh.from_array(np.array(v, np.int64), n)); return n

    def add(self, op, ins, out=None, **a):
        self.k += 1; out = out or f'new_{self.k}'
        self.nodes.append(helper.make_node(op, ins, [out], name=f'new_{op}_{self.k}', **a)); return out

    def scale(self, x, out=None):
        self.init.setdefault('new_scale', nh.from_array(np.array(SCALE, np.float16), 'new_scale'))
        return self.add('Mul', [x, 'new_scale'], out)

    def queries(self, x): return self.scale(self.add('Transpose', [x], perm=HEAD_FIRST))
    def keys(self, x, out=None): return self.scale(self.add('Transpose', [x], perm=[0, 2, 3, 1]), out)
    def values(self, x, out=None): return self.add('Transpose', [x], out, perm=HEAD_FIRST)

    def attention(self, q, k, v, group, out):
        """q (1, 40, L, 128), k (1, 40, 128, S), v (1, 40, S, 128) -> out (1, L, 5120), made before by other nodes"""
        self.nodes = [n for n in self.nodes if out not in n.output]; ys = []
        for a in range(0, HEADS, group):
            part = lambda x: x if group == HEADS else self.add('Slice', [x, self.ints(a), self.ints(a + group), self.ints(1)])
            ys.append(self.add('MatMul', [self.add('Softmax', [self.add('MatMul', [part(q), part(k)])], axis=-1), part(v)]))
        y = ys[0] if len(ys) == 1 else self.add('Concat', ys, axis=1)
        self.add('Reshape', [self.add('Transpose', [y], perm=HEAD_FIRST), self.ints(1, self.L, HEADS * DIM)], out)

    def save(self, path, outputs):
        """Only what the outputs need, in an order that works."""
        made = {o: n for n in self.nodes for o in n.output}; order, seen = [], set()
        todo = [(o.name, False) for o in outputs]
        while todo:
            x, back = todo.pop(); n = made.get(x)
            if n is None: continue
            if back:
                if id(n) not in seen: seen.add(id(n)); order.append(n)
            elif id(n) not in seen:
                todo.append((x, True)); todo += [(i, False) for i in n.input]
        used = {x for n in order for x in n.input}; g = self.m.graph
        del g.node[:]; g.node.extend(order)
        del g.initializer[:]; g.initializer.extend([t for n, t in self.init.items() if n in used])
        del g.input[:]; g.input.extend([i for n, i in self.inputs.items() if n in used])
        del g.output[:]; g.output.extend(outputs); del g.value_info[:]
        onnx.save(self.m, path)
        print(os.path.basename(path), len(order), 'nodes', [i.name for i in g.input], os.path.getsize(path), 'bytes', flush=True)


def prefix(src, path):
    g = Graph(src); q = g.queries(CROSS_Q)
    for name, (_, _, out, n) in CROSS.items():
        g.inputs[name + '_k'] = value(name + '_k', 1, HEADS, DIM, n); g.inputs[name + '_v'] = value(name + '_v', 1, HEADS, n, DIM)
        g.attention(q, name + '_k', name + '_v', HEADS, out)
    a, k, v, out = SELF
    g.attention(g.queries(a), g.keys(k), g.values(v), GROUP, out)
    g.save(path, g.outputs)


def keys(src, path, name):
    g = Graph(src); k, v, _, n = CROSS[name]
    g.keys(k, name + '_k'); g.values(v, name + '_v')
    g.save(path, [value(name + '_k', 1, HEADS, DIM, n), value(name + '_v', 1, HEADS, n, DIM)])


if __name__ == '__main__':
    d = sys.argv[1]
    for src in sorted(glob.glob(os.path.join(d, 'stack_*_prefix.onnx'))): prefix(src, src.replace('_prefix', '_prefix-kv'))
    for name in CROSS: keys(os.path.join(d, 'stack_960_prefix.onnx'), os.path.join(d, f'keys_{name}.onnx'), name)
    with open(os.path.join(d, 'files.sha256'), 'w', newline='\n') as f:
        for p in sorted(glob.glob(os.path.join(d, '*.onnx'))): f.write(f'{hashlib.sha256(open(p, "rb").read()).hexdigest()}  {os.path.basename(p)}\n')
