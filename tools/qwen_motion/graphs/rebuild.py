"""Express the exported vision attention with standard ONNX ops for DirectML."""
import argparse
from pathlib import Path

import numpy as np
import onnx
from onnx import helper, numpy_helper

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("upstream_onnx_directory", type=Path)
folder = parser.parse_args().upstream_onnx_directory
output = Path(__file__).resolve().parent
model=onnx.load(str(folder/'vision_encoder_q4.onnx'),load_external_data=False)
graph=model.graph
for name,value in [('ccm_heads',[0,0,16,64]),('ccm_hidden',[0,0,1024])]:
    graph.initializer.append(numpy_helper.from_array(np.asarray(value,dtype=np.int64),name))
graph.initializer.append(numpy_helper.from_array(np.float32(.125),'ccm_scale'))
nodes=[]
for source in graph.node:
    if source.op_type!='MultiHeadAttention':
        nodes.append(source);continue
    attrs={a.name:helper.get_attribute_value(a) for a in source.attribute}
    assert attrs=={'num_heads':16,'scale':.125} and len(source.output)==1
    q,k,v,bias,keymask,attn_mask,pastk,pastv=source.input
    assert not any([bias,keymask,pastk,pastv])
    def add(op,args,suffix,**attr):
        dest=source.name+'/ccm_'+suffix
        nodes.append(helper.make_node(op,args,[dest],name=dest,**attr))
        return dest
    def heads(inp,label,perm):
        return add('Transpose',[add('Reshape',[inp,'ccm_heads'],label+'_reshape')],label,perm=perm)
    Q=heads(q,'q',[0,2,1,3]);K=heads(k,'k',[0,2,3,1]);V=heads(v,'v',[0,2,1,3])
    dots=add('MatMul',[Q,K],'dots')
    scaled=add('Mul',[dots,'ccm_scale'],'scaled')
    weights=add('Softmax',[add('Add',[scaled,attn_mask],'masked')],'weights',axis=-1)
    vals=add('MatMul',[weights,V],'vals')
    merged=add('Transpose',[vals],'merged',perm=[0,2,1,3])
    nodes.append(helper.make_node('Reshape',[merged,'ccm_hidden'],list(source.output),name=source.name+'/ccm_out'))
del graph.node[:]
graph.node.extend(nodes)
onnx.save_model(model,str(output/'vision_encoder_q4_dml.onnx'))

# The exported language decoder uses grouped, causal attention with twice
# as many query heads as KV heads and a separate padding bias.
model=onnx.load(str(folder/'decoder_model_merged_q4.onnx'),load_external_data=False)
graph=model.graph
for name,value in {'ccm_q':[0,0,16,128],'ccm_kv':[0,0,8,128],'ccm_y':[0,0,2048],
                   'ccm_groups':np.repeat(np.arange(8),2),'ccm_length':1,
                   'ccm_past_axis':2,'ccm_zero':0,'ccm_one':1,'ccm_query_column':[1]}.items():
    graph.initializer.append(numpy_helper.from_array(np.asarray(value,dtype=np.int64),name))
graph.initializer.append(numpy_helper.from_array(np.float32(128**-.5),'ccm_scale'))
graph.initializer.append(numpy_helper.from_array(np.float32(-1e30),'ccm_neg'))
nodes=[]
def fixed(op,args,output,**attrs):
    nodes.append(helper.make_node(op,args,[output],name='ccm/'+output,**attrs))
    return output
total=fixed('Gather',[fixed('Shape',['attention_mask'],'ccm_mask_shape'),'ccm_length'],'ccm_total',axis=0)
past=fixed('Gather',[fixed('Shape',['past_key_values.0.key'],'ccm_past_shape'),'ccm_past_axis'],'ccm_past',axis=0)
successors=fixed('Range',[past,total,'ccm_one'],'ccm_query_idx')
column=fixed('Unsqueeze',[successors,'ccm_query_column'],'ccm_query_poses')
keys=fixed('Range',['ccm_zero',total,'ccm_one'],'ccm_keys')
causal=fixed('LessOrEqual',[keys,column],'ccm_causal')
for source in graph.node:
    if source.op_type!='GroupQueryAttention':
        nodes.append(source);continue
    attrs={a.name:helper.get_attribute_value(a) for a in source.attribute}
    assert attrs['num_heads']==16 and attrs['kv_num_heads']==8 and not attrs['do_rotary']
    assert abs(attrs['scale']-128**-.5)<1e-6 and not attrs['softcap'] and attrs['local_window_size']==-1
    q,k,v,pastk,pastv=source.input[:5]
    out,pk,pv=source.output
    def add(op,args,suffix,**attrs):
        return fixed(op,args,source.name+'/ccm_'+suffix,**attrs)
    def heads(inp,label,shape):
        return add('Transpose',[add('Reshape',[inp,shape],label+'_shaped')],label,perm=[0,2,1,3])
    Q=heads(q,'q','ccm_q');K=heads(k,'k','ccm_kv');V=heads(v,'v','ccm_kv')
    fixed('Concat',[pastk,K],pk,axis=2);fixed('Concat',[pastv,V],pv,axis=2)
    Kr=add('Gather',[pk,'ccm_groups'],'kr',axis=1);Vr=add('Gather',[pv,'ccm_groups'],'vr',axis=1)
    Kt=add('Transpose',[Kr],'kt',perm=[0,1,3,2]);dots=add('MatMul',[Q,Kt],'dots')
    biased=add('Add',[add('Mul',[dots,'ccm_scale'],'scaled'),source.input[10]],'biased')
    weights=add('Softmax',[add('Where',[causal,biased,'ccm_neg'],'masked')],'weights',axis=-1)
    merged=add('Transpose',[add('MatMul',[weights,Vr],'values')],'merged',perm=[0,2,1,3])
    fixed('Reshape',[merged,'ccm_y'],out)
del graph.node[:]
graph.node.extend(nodes)
onnx.save_model(model,str(output/'decoder_model_merged_q4_dml.onnx'))
