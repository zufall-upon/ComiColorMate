import sys, torch, torch.nn as nn, torch.nn.functional as F
sys.path.insert(0, ".")
from ifnet import IFNet

class Flow(nn.Module):
    """RIFE (Practical-RIFE 4.22 lite weights) at t = 0.5, giving the motion field instead of the picture:
    flow (1x4xHxW: t->0 x,y and t->1 x,y in pixels) and mask (1x1xHxW, 0..1)."""
    def __init__(self, net):
        super().__init__()
        self.net = net
    def forward(self, img0, img1):
        n, _, h, w = img0.shape
        tenFlow_div = torch.stack([(w - 1.0) / 2.0 * torch.ones(()), (h - 1.0) / 2.0 * torch.ones(())])
        hx = torch.linspace(-1.0, 1.0, w).view(1, 1, 1, w).expand(n, 1, h, w)
        vy = torch.linspace(-1.0, 1.0, h).view(1, 1, h, 1).expand(n, 1, h, w)
        grid = torch.cat([hx, vy], 1)
        ts = torch.full((n, 1, h, w), 0.5)
        f0, f1 = self.net.encode(img0[:, :3]), self.net.encode(img1[:, :3])
        net = self.net
        img0 = img0.clamp(0.0, 1.0); img1 = img1.clamp(0.0, 1.0)
        from warplayer import warp
        warped0, warped1 = img0, img1
        flow = mask = feat = None
        blocks = [net.block0, net.block1, net.block2, net.block3]
        for i in range(4):
            if flow is None:
                flow, mask, feat = blocks[i](torch.cat((img0, img1, f0, f1, ts), 1), None, scale=net.scale_list[i])
            else:
                wf0 = warp(f0, flow[:, :2], tenFlow_div, grid)
                wf1 = warp(f1, flow[:, 2:4], tenFlow_div, grid)
                fd, m0, feat = blocks[i](torch.cat((warped0, warped1, wf0, wf1, ts, mask, feat), 1), flow, scale=net.scale_list[i])
                mask = m0
                flow = flow + fd
            warped0 = warp(img0, flow[:, :2], tenFlow_div, grid)
            warped1 = warp(img1, flow[:, 2:4], tenFlow_div, grid)
        return flow, torch.sigmoid(mask)

net = IFNet()
sd = torch.load(sys.argv[1], map_location="cpu")
sd = {k.replace("module.", ""): v for k, v in sd.items() if not k.replace("module.", "").startswith(("teacher.", "caltime."))}
net.load_state_dict(sd, strict=True)
net.eval()
m = Flow(net).eval()
# Test: a textured square moving 12 px right, 6 down.
def frame(x, y, H=384, W=448):
    img = torch.full((1, 3, H, W), 0.8)
    g = torch.arange(60)
    tex = ((g.view(-1, 1) * 37) ^ (g.view(1, -1) * 91)) % 200 / 255.0
    img[0, :, y:y + 60, x:x + 60] = tex.float()
    return img
a, b = frame(150, 120), frame(162, 126)
with torch.no_grad():
    flow, mask = m(a, b)
v = flow[0, 2:4] - flow[0, :2]
print("motion at square centre", v[:, 153, 186].tolist(), "background", v[:, 20, 20].tolist())
torch.onnx.export(m, (a, b), sys.argv[2], input_names=["img0", "img1"], output_names=["flow", "mask"],
    dynamic_axes={"img0": {2: "h", 3: "w"}, "img1": {2: "h", 3: "w"}, "flow": {2: "h", 3: "w"}, "mask": {2: "h", 3: "w"}},
    opset_version=17, dynamo=False)
print("exported")
