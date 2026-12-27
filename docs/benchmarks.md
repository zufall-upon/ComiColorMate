# AI generation: measurements

[English](#english) | [日本語](#日本語)

## English

ComiColorMate's AI generation runs an image-to-video model on your PC. These numbers come from one PC, so they show what is possible, not what every PC will do. The conditions are listed so you can compare with your own.

### What runs

- **Model:** Index-AniSora V3.1 (based on Wan2.1 I2V 14B), with the LightX2V step distillation LoRA merged. Transformer weights are 4-bit (block size 32), the rest float16. Details: [AniSora notice](../third-party/AniSora-NOTICE.txt).
- **Runtime:** ONNX Runtime with DirectML, and ggml on Vulkan for the transformer blocks (the "Make faster" files, 16 GB of dedicated VRAM or more, or 12 GB). No CUDA, no ROCm, no Python.
- **Per part:** 29 frames (5 key frames given to the model), 2 denoising steps, 40 transformer blocks per step.

### Test PC

| | |
| --- | --- |
| GPU | AMD Radeon RX 6950 XT, 16 GB (RDNA 2, RX 6000 series) |
| Driver | AMD 32.0.21045.35002 (2026-12-10) |
| OS | Windows 11 |
| CPU | AMD Ryzen 9 7900 |

### Results (v0.5.2, fast version)

| Job | Size | Model compute | Total |
| --- | --- | --- | --- |
| One body part (landscape) | 352 × 288, 29 frames | 15.0–16.3 s | 24.9–25.9 s |
| One body part (square) | 304 × 304, 29 frames | 14.5 s | 24.2 s |
| One face part, first | 160 × 192, 29 frames | 9.3–12.0 s | 13.5–14.3 s |
| One face part, next (model kept on the GPU) | 160 × 192, 29 frames | 3.8 s | 7.2 s |
| Face and body, 3 parts in one batch | — | — | 61.5–63.5 s |

- "Model compute" is the denoising steps. "Total" is from the request to the finished frames, including loading the models, the image encoder and the VAE, with a newly started worker each time (files already in the OS cache).
- Peak dedicated VRAM of the worker: about 12.6 GB (while the models load). About 9.7 GB while the body model runs.
- The clips are small. The app lays them over the page and finishes them against the original lines, so they are not 480p videos and should not be compared with them.

### Check it on your PC

After a generation, `ComiColorMate-data/ComiColorMate.log` has lines like `AIループ: パーツ0 作成 25.3秒` (time to make the part) and `ai-loop-log.jsonl` next to the EXE has the details (`denoise_s`, `vram_phase_gb`, `ggml_blocks`). Reports with other GPUs are welcome in the [Issues](https://github.com/zufall-upon/ComiColorMate/issues).

## 日本語

ComiColorMateのAI生成補完は、画像から動画を作るAIモデルを手元のPCで動かします。以下は1台のPCでの実測です。どのPCでも同じ時間になるわけではありません。自分のPCと比べられるように、条件を書いています。

### 動かしているもの

- **モデル:** Index-AniSora V3.1（Wan2.1 I2V 14Bがベース）に、LightX2Vのステップ蒸留LoRAを合わせたもの。Transformerの重みは4ビット（ブロック32）、それ以外はfloat16です。詳しくは [AniSoraの表記](../third-party/AniSora-NOTICE.txt)。
- **実行環境:** ONNX Runtime＋DirectMLと、Transformerのブロックを計算するggml（Vulkan）。後者は「高速版にする」で作るファイルで、専用VRAMが16GB以上か12GBのときに使われます。CUDA・ROCm・Pythonは使いません。
- **1パーツ:** 29コマ（モデルに渡すキーフレームは5枚）、2ステップ、1ステップあたりTransformerのブロック40個。

### 測定したPC

| | |
| --- | --- |
| GPU | AMD Radeon RX 6950 XT 16GB（RDNA 2、RX 6000シリーズ） |
| ドライバー | AMD 32.0.21045.35002（2026-12-10） |
| OS | Windows 11 |
| CPU | AMD Ryzen 9 7900 |

### 結果（v0.5.2、高速版）

| 内容 | 大きさ | モデルの計算 | 全体 |
| --- | --- | --- | --- |
| 体のパーツ1つ（横長） | 352×288、29コマ | 15.0〜16.3秒 | 24.9〜25.9秒 |
| 体のパーツ1つ（正方形） | 304×304、29コマ | 14.5秒 | 24.2秒 |
| 顔のパーツ1つ（1つ目） | 160×192、29コマ | 9.3〜12.0秒 | 13.5〜14.3秒 |
| 顔のパーツ1つ（続けて2つ目、モデルをGPUに残したまま） | 160×192、29コマ | 3.8秒 | 7.2秒 |
| 顔と体の3パーツ（まとめて） | — | — | 61.5〜63.5秒 |

- 「モデルの計算」は、ノイズを取り除くステップの時間です。「全体」は、依頼してからコマができるまでの時間で、モデル・画像エンコーダー・VAEの読み込みを含みます。毎回、生成用のプロセスを起動し直して測りました（ファイルはOSのキャッシュに載った状態）。
- 生成用プロセスの専用VRAMは、最大で約12.6GB（モデルの読み込み中）。体のモデルの計算中は約9.7GBです。
- できる動画は小さく、アプリが元の線に合わせて仕上げてからページに重ねます。480pの動画とは別物なので、そのまま比べられるものではありません。

### 自分のPCで確かめる

生成のあと、`ComiColorMate-data/ComiColorMate.log` に `AIループ: パーツ0 作成 25.3秒` のような行（パーツを作るのにかかった時間）が出ます。exeの隣の `ai-loop-log.jsonl` には詳しい数字（`denoise_s`、`vram_phase_gb`、`ggml_blocks`）があります。ほかのGPUでの結果は、[Issues](https://github.com/zufall-upon/ComiColorMate/issues) で教えてもらえるとうれしいです。