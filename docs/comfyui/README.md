# ComfyUIでAIの動きを作る / Making the AI motion with ComfyUI / 用 ComfyUI 生成 AI 动作

[日本語](#日本語) | [English](#english) | [简体中文](#简体中文)

## 日本語

ComiColorMateの「AI生成補完」を、自分で用意した[ComfyUI](https://github.com/comfyanonymous/ComfyUI)に作らせるための手引きです（v0.7.0から、実験的）。ComfyUIを使わないなら、読まなくてかまいません。

**先に知っておくこと**

- 「ComfyUI・」の項目を選ぶと、読んでいるページや作り置き・書き出しをする本から切り出した絵が、設定したアドレスのComfyUIに送られます。通信は暗号化されません（`http`）。自分のPCか、信用できる自宅のネットワークのPCだけで使ってください。
- 動かして確かめたのは、LinuxのRadeon RX 7900 XTX（24 GB、ROCm）と、ComfyUI v0.50.0の組み合わせだけです。WindowsのComfyUI、NVIDIA・IntelのGPU、VRAM 16 GBのGPUでは確かめていません。

### 1. 必要なもの

| | 標準（HIGHとLOWの2モデル） | 軽い方（LOWだけ） |
| --- | --- | --- |
| モデルの合計 | 約27.5 GB | 約17.3 GB |
| 測ったVRAM（カード全体の最大） | 23.1 GiB | 14.5 GiB |
| 1パーツの時間: 体と顔 | 約8秒 | 約8秒 |
| 1パーツの時間: 体と顔（高画質） | 約17秒 | 約17秒 |
| 絵の違い | こちらを基準に調整しています | 口や体の動きが小さくなり、色合いが揺れることがあります |

時間はRX 7900 XTXで、2パーツ目からの値です。ComfyUIを起動した直後の1パーツ目は、モデルの読み込みで約1分かかりました。使ったPCのメモリ（RAM）は32 GBです。

### 2. ComfyUIに入れる

ComfyUIを終了してから入れます。`ComfyUI` は、ComfyUIをインストールしたフォルダーです（`models` と `custom_nodes` のある所）。

1. **[ComfyUI-GGUF](https://github.com/city96/ComfyUI-GGUF)**（Apache License 2.0）を、配布元の説明どおりに `custom_nodes` に入れます。
2. このフォルダーの **[`ccm_keys.py`](ccm_keys.py)** を、`ComfyUI/custom_nodes/` にコピーします。下絵を動画の決まった位置に置く、ComiColorMate用の小さなノード（`CCMKeys`）です。
3. 次のモデルをダウンロードして、名前を変えずに `ComfyUI/models/` の下に置きます。

| ファイル | GB | 置く所（`models/` の下） | 使うとき |
| --- | ---: | --- | --- |
| [`Index-Anisora-V3.2-High-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/High/Index-Anisora-V3.2-High-Q4_0.gguf) | 9.03 | `diffusion_models` | 標準だけ |
| [`Index-Anisora-V3.2-Low-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/Low/Index-Anisora-V3.2-Low-Q4_0.gguf) | 9.03 | `diffusion_models` | 両方 |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors) | 1.23 | `loras` | 標準だけ |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors) | 1.23 | `loras` | 両方 |
| [`umt5_xxl_fp8_e4m3fn_scaled.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors) | 6.74 | `text_encoders` | 両方 |
| [`wan_2.1_vae.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/vae/wan_2.1_vae.safetensors) | 0.25 | `vae` | 両方 |

4. ComfyUIを起動します。特別な起動オプションは要りません。

別のPCのComfyUIを使うときは、ComfyUIを `--listen` 付きで起動すると、ほかのPCからつなげます。ComfyUIにはパスワードがないので、インターネットに公開しないでください。SSHのポート転送を使えば、`--listen` なしでもつなげます。

### 3. ComiColorMateにつなぐ

1. 設定の「導入」タブの「ComfyUI（別に用意した場合）」に、アドレスを入れます。同じPCなら空のままでかまいません（`127.0.0.1:8188`）。別のPCなら `192.168.1.20:8188` のように入れます。
2. 「つながるか確かめる」を押し、「つながりました」と出ることを見ます。
3. ComfyUIを、ComiColorMateと同じPCのGPUで動かしているときは、「ComfyUIをこのPCのGPUで動かしている」をオンにします。作る間、ComiColorMateが使っているGPUのメモリを空けます。
4. 「AI生成補完・作り置き…」の「AI生成補完」で、「ComfyUI・顔のみ」「ComfyUI・体と顔」「ComfyUI・体と顔（高画質）」のどれかを選びます。

画面の高さの約9%より小さいパーツは作らず、アプリの動きのままにします。

### 4. 軽い方（LOWだけ）に替える

VRAMが足りないときに試せます。HIGHのモデル2つ（表の「標準だけ」）は要りません。`ComiColorMate-data` の中に `comfyui` フォルダーを作り、このフォルダーのファイルを名前を変えて置きます。元に戻すには消します。

| このファイルを | この名前で置く |
| --- | --- |
| [`workflow_low_only.json`](workflow_low_only.json) | `ComiColorMate-data/comfyui/workflow.json` |
| [`workflow_hq_low_only.json`](workflow_hq_low_only.json) | `ComiColorMate-data/comfyui/workflow_hq.json` |

自分で作ったワークフロー（API形式）も、同じ名前で置けば使えます。ノードの名前（`_meta` の `title`）で見分けるので、`CCM key 0` から始まる下絵の `LoadImage`、`CCM size`、`CCM seed`、`CCM prompt`、`CCM output` を残してください。替える前に作って保存した動きは、そのまま使われます。

### 5. うまくいかないとき

- **「つながりません」**: ComfyUIが起動しているか、アドレスとポートが合っているかを見ます。別のPCなら、`--listen` とファイアウォールも確かめます。
- **「ノード「CCMKeys」がありません」「ノード「UnetLoaderGGUF」がありません」**: 2.の1と2を入れて、ComfyUIを起動し直します。
- **「モデル「…」がありません」**: 名前と置き場所を2.の表と比べます。サブフォルダーに入れると見つかりません。
- **途中で止まる、ComfyUIが落ちる**: メモリ不足のことがあります。軽い方を試してください。

## English

How to have ComiColorMate's AI generation made by a [ComfyUI](https://github.com/comfyanonymous/ComfyUI) you set up yourself (from v0.7.0, experimental). If you do not use ComfyUI, you can skip this.

**Before you start**

- With a "ComfyUI:" choice, pictures cut from the pages you read, and from books made ahead or exported, are sent to the ComfyUI at the address you set. The connection is not encrypted (`http`). Use it only with your own PC or one on a home network you trust.
- It was tested only with ComfyUI v0.50.0 on Linux with a Radeon RX 7900 XTX (24 GB, ROCm). ComfyUI on Windows, NVIDIA and Intel GPUs, and GPUs with 16 GB of VRAM are untested.

### 1. What you need

| | Standard (HIGH and LOW models) | Light (LOW only) |
| --- | --- | --- |
| Models in total | about 27.5 GB | about 17.3 GB |
| VRAM measured (peak of the whole card) | 23.1 GiB | 14.5 GiB |
| Time for a part: body and face | about 8 s | about 8 s |
| Time for a part: body and face (high quality) | about 17 s | about 17 s |
| Picture | the one the app is tuned for | mouths and bodies move less, and the colors may shift a little |

Times are for an RX 7900 XTX, from the second part on. The first part after ComfyUI starts took about a minute, as the models are loaded. The PC had 32 GB of RAM.

### 2. Put these into ComfyUI

Close ComfyUI first. `ComfyUI` is the folder it is installed in (with `models` and `custom_nodes`).

1. Add **[ComfyUI-GGUF](https://github.com/city96/ComfyUI-GGUF)** (Apache License 2.0) to `custom_nodes` as its page says.
2. Copy **[`ccm_keys.py`](ccm_keys.py)** from this folder to `ComfyUI/custom_nodes/`. It is a small node for ComiColorMate (`CCMKeys`) that puts the draft pictures at their places in the video.
3. Download these models and put them under `ComfyUI/models/` without renaming them.

| File | GB | Folder (under `models/`) | Used by |
| --- | ---: | --- | --- |
| [`Index-Anisora-V3.2-High-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/High/Index-Anisora-V3.2-High-Q4_0.gguf) | 9.03 | `diffusion_models` | standard only |
| [`Index-Anisora-V3.2-Low-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/Low/Index-Anisora-V3.2-Low-Q4_0.gguf) | 9.03 | `diffusion_models` | both |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors) | 1.23 | `loras` | standard only |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors) | 1.23 | `loras` | both |
| [`umt5_xxl_fp8_e4m3fn_scaled.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors) | 6.74 | `text_encoders` | both |
| [`wan_2.1_vae.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/vae/wan_2.1_vae.safetensors) | 0.25 | `vae` | both |

4. Start ComfyUI. No special options are needed.

To use a ComfyUI on another PC, start it with `--listen` so other PCs can connect. ComfyUI has no password, so never open it to the internet. SSH port forwarding works without `--listen`.

### 3. Connect ComiColorMate

1. On the Setup tab in Settings, under "ComfyUI (if you have set it up)", type the address. Leave it empty for this PC (`127.0.0.1:8188`); for another PC type it like `192.168.1.20:8188`.
2. Press "Test the connection" and look for "Connected".
3. If ComfyUI uses the GPU of the PC ComiColorMate runs on, turn on "ComfyUI runs on this PC's GPU". ComiColorMate then frees its GPU memory while parts are made.
4. In "AI generation and make-ahead…", choose "ComfyUI: faces only", "ComfyUI: body and face" or "ComfyUI: body and face (high quality)".

Parts smaller than about 9% of the screen's height are not made; they keep the app's motion.

### 4. Change to the light one (LOW only)

Try this when VRAM runs out. The two HIGH models ("standard only" in the table) are not needed. Make a `comfyui` folder in `ComiColorMate-data` and put these files there under new names. Delete them to go back.

| This file | Under this name |
| --- | --- |
| [`workflow_low_only.json`](workflow_low_only.json) | `ComiColorMate-data/comfyui/workflow.json` |
| [`workflow_hq_low_only.json`](workflow_hq_low_only.json) | `ComiColorMate-data/comfyui/workflow_hq.json` |

A workflow of your own (API format) works under the same names. Nodes are found by their names (`title` in `_meta`), so keep the drafts' `LoadImage` nodes from `CCM key 0` on, `CCM size`, `CCM seed`, `CCM prompt` and `CCM output`. Motion saved before the change goes on being used.

### 5. When it does not work

- **"Cannot connect"**: see that ComfyUI is running and the address and port are right. For another PC, check `--listen` and the firewall too.
- **"ComfyUI has no node "CCMKeys"" or "UnetLoaderGGUF"**: do steps 1 and 2 of section 2, then restart ComfyUI.
- **"ComfyUI has no model …"**: compare the name and folder with the table in section 2. Models in subfolders are not found.
- **It stops half way, or ComfyUI exits**: memory may have run out. Try the light one.

## 简体中文

本说明介绍如何让自己准备的 [ComfyUI](https://github.com/comfyanonymous/ComfyUI) 来生成 ComiColorMate 的"AI 生成补全"（v0.7.0 起，实验性）。不使用 ComfyUI 时无需阅读。

**请先了解**

- 选择以"ComfyUI·"开头的项目后，从正在阅读的页面，以及预先生成或导出的书中裁剪的图片，会发送到所设地址的 ComfyUI。通信不加密（`http`）。请只用于自己的电脑，或可信任的家庭网络中的电脑。
- 仅在 Linux 的 Radeon RX 7900 XTX（24 GB、ROCm）与 ComfyUI v0.50.0 上确认过。Windows 版 ComfyUI、NVIDIA 和 Intel 的 GPU、显存 16 GB 的 GPU 均未确认。

### 1. 所需内容

| | 标准（HIGH 与 LOW 两个模型） | 轻量（仅 LOW） |
| --- | --- | --- |
| 模型合计 | 约 27.5 GB | 约 17.3 GB |
| 实测显存（整张显卡的峰值） | 23.1 GiB | 14.5 GiB |
| 每个部件的时间：身体和脸 | 约 8 秒 | 约 8 秒 |
| 每个部件的时间：身体和脸（高画质） | 约 17 秒 | 约 17 秒 |
| 画面差别 | 应用按此调整 | 嘴和身体的动作较小，色调可能略有波动 |

时间为 RX 7900 XTX 上从第二个部件起的数值。ComfyUI 启动后的第一个部件因加载模型，约需 1 分钟。所用电脑的内存为 32 GB。

### 2. 放入 ComfyUI

请先退出 ComfyUI。`ComfyUI` 指其安装文件夹（含有 `models` 和 `custom_nodes`）。

1. 按发布页的说明，将 **[ComfyUI-GGUF](https://github.com/city96/ComfyUI-GGUF)**（Apache License 2.0）放入 `custom_nodes`。
2. 将本文件夹中的 **[`ccm_keys.py`](ccm_keys.py)** 复制到 `ComfyUI/custom_nodes/`。这是 ComiColorMate 用的小节点（`CCMKeys`），用来把草图放到视频中的指定位置。
3. 下载以下模型，不要改名，放到 `ComfyUI/models/` 下。

| 文件 | GB | 位置（`models/` 下） | 用途 |
| --- | ---: | --- | --- |
| [`Index-Anisora-V3.2-High-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/High/Index-Anisora-V3.2-High-Q4_0.gguf) | 9.03 | `diffusion_models` | 仅标准 |
| [`Index-Anisora-V3.2-Low-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/Low/Index-Anisora-V3.2-Low-Q4_0.gguf) | 9.03 | `diffusion_models` | 两者 |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors) | 1.23 | `loras` | 仅标准 |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors) | 1.23 | `loras` | 两者 |
| [`umt5_xxl_fp8_e4m3fn_scaled.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors) | 6.74 | `text_encoders` | 两者 |
| [`wan_2.1_vae.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/vae/wan_2.1_vae.safetensors) | 0.25 | `vae` | 两者 |

4. 启动 ComfyUI。无需特殊启动选项。

使用另一台电脑上的 ComfyUI 时，用 `--listen` 启动后，其他电脑即可连接。ComfyUI 没有密码，请勿向互联网公开。使用 SSH 端口转发时无需 `--listen`。

### 3. 连接 ComiColorMate

1. 在设置的"安装"标签页的"ComfyUI（如已自行准备）"中填写地址。同一台电脑可留空（`127.0.0.1:8188`），另一台电脑请像 `192.168.1.20:8188` 这样填写。
2. 按"测试连接"，确认显示"已连接"。
3. 如果 ComfyUI 使用的是运行 ComiColorMate 的这台电脑的 GPU，请开启"ComfyUI 运行在本机的 GPU 上"。生成期间 ComiColorMate 会让出 GPU 显存。
4. 在"AI生成补全・预先生成…"中选择"ComfyUI·仅脸部"、"ComfyUI·身体和脸"或"ComfyUI·身体和脸（高画质）"。

小于画面高度约 9% 的部件不会生成，保持应用自身的动作。

### 4. 换成轻量版（仅 LOW）

显存不足时可以尝试。不需要两个 HIGH 模型（表中的"仅标准"）。在 `ComiColorMate-data` 中新建 `comfyui` 文件夹，将本文件夹中的文件改名放入。删除即可恢复。

| 将此文件 | 以此名称放置 |
| --- | --- |
| [`workflow_low_only.json`](workflow_low_only.json) | `ComiColorMate-data/comfyui/workflow.json` |
| [`workflow_hq_low_only.json`](workflow_hq_low_only.json) | `ComiColorMate-data/comfyui/workflow_hq.json` |

自己制作的工作流（API 格式）以相同名称放置也可使用。应用按节点名称（`_meta` 的 `title`）识别，请保留从 `CCM key 0` 开始的草图 `LoadImage`、`CCM size`、`CCM seed`、`CCM prompt`、`CCM output`。更换前已保存的动作会继续使用。

### 5. 无法使用时

- **"无法连接"**：确认 ComfyUI 已启动，地址和端口正确。使用另一台电脑时，也请检查 `--listen` 和防火墙。
- **"没有节点"CCMKeys""或"UnetLoaderGGUF"**：完成第 2 节的步骤 1 和 2，然后重新启动 ComfyUI。
- **"没有模型"…""**：对照第 2 节的表检查名称和位置。放在子文件夹中会找不到。
- **中途停止或 ComfyUI 退出**：可能是内存或显存不足，请尝试轻量版。

## ライセンス / Licenses / 许可

`ccm_keys.py` とワークフローはComiColorMateの一部で、MITライセンスです。モデルは同梱していません。各モデルの条件は配布元のページをご覧ください（2026-12-27の表示はどれもApache License 2.0）。 / `ccm_keys.py` and the workflows are part of ComiColorMate (MIT License). No model is included; see each model's page for its terms (all showed Apache License 2.0 on 2026-12-27). / `ccm_keys.py` 和工作流属于 ComiColorMate（MIT 许可）。不附带模型，各模型的条款请见发布页（2026-12-27 均显示为 Apache License 2.0）。
[Index-AniSora](https://huggingface.co/IndexTeam/Index-anisora) · [Wan2.2](https://huggingface.co/Wan-AI/Wan2.2-I2V-A14B) · [LightX2V](https://huggingface.co/lightx2v)
