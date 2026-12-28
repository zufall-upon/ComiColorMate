# RIFE motion field for the AI parts' in-betweens (src/rife.rs)

`rife-flow.onnx` (19.5 MB, FP32, opset 17): RIFE at t = 0.5 with the motion field as
output instead of the picture.

- Inputs `img0`, `img1`: 1x3xHxW RGB 0..1, H and W multiples of 32 (any size).
- Outputs `flow`: 1x4xHxW (middle to img0 x, y, middle to img1 x, y, in pixels), `mask`: 1x1xHxW.
- The app takes `flow[2..4] - flow[0..2]` as the whole move between the frames.

## Weights and code

- Weights: `flownet.pkl` from huggingface.co/daydreamlive/RIFE (MIT, a mirror of
  Practical-RIFE). The mirror calls it 4.25, but its layers are those of 4.22 lite
  (four blocks, 192/128/64/32 channels): it loads into IFNet_HDv3_v4_22_lite only.
  The training-only `teacher.` and `caltime.` weights are left out.
- Network code: IFNet_HDv3_v4_22_lite.py and warplayer.py from the `vsrife` package
  (MIT), which are Practical-RIFE's (MIT, hzwer).
- Practical-RIFE does not name its training data. The original RIFE paper trained on
  Vimeo90K, a research dataset; check before selling the model with the app.

## Export

```
python -m venv venv && venv/bin/pip install torch onnx vsrife
cp <site-packages>/vsrife/IFNet_HDv3_v4_22_lite.py ifnet.py   # "from .warplayer" -> "from warplayer"
cp <site-packages>/vsrife/warplayer.py .
venv/bin/python export.py flownet.pkl rife-flow.onnx
```

The script checks a textured square moved (12, 6) px: it prints about (11.9, 6.0).
