# 表情の解析をNPUで行う（実験的）

ComiColorMateの隣に `npu` フォルダーを置くと、表情の解析をCPUの代わりにNPUで行います。
NPU用の部品はComiColorMateに入っていません。フォルダーを置かなければ、何も変わりません。

## メリットとデメリット

Ryzen 7 8845HS（Ryzen AI 1.7.1、Windows 11）で、自作の絵の顔61個を測った結果です。

| 1つの顔あたり | CPU（ふだん） | NPU |
|---|---|---|
| CPU時間 | 約870～1490 ms | 約230～390 ms |
| 時間 | 約250～420 ms | 約170～270 ms |
| 変換前のモデルと同じ表情になった数 | 61個中61個 | 61個中59～60個 |

ほかの処理が動いている横で測ったため、時間に幅があります。

- **メリット**: CPUの負荷が減ります。顔の多いページほど効きます。
- **デメリット**: メモリを約1 GB使います（最初の準備中は約3 GB）。フォルダーは約450 MB、準備の結果を含めると約750 MBです。最初の1回は準備に1～2分かかります（その間はCPUで解析します）。表情がまれに変わります。
- 人物と擬音の解析、切り抜きは対象外です。

## 部品を同梱しない理由

- AMDの使用許諾契約は、Ryzen AI Softwareそのものの再配布を認めていません。
- 使えるのは対応するNPUのあるPCだけですが、大きさは約450 MBあり、ZIP全体と同じくらいです。
- Windowsが各社のNPU部品を配る仕組み（Windows ML）も調べましたが、Ryzen 7 8845HSのNPUは対象に入っていませんでした（2026年12月）。

## AMD: Ryzen 7040・8040・8000G・200シリーズ（XDNA 1）

確かめたのはRyzen 7 8845HSだけです。Ryzen AI 300などの新しい世代では確かめておらず、設定も変わります。

1. [AMDのページ](https://ryzenai.docs.amd.com/en/1.7.1/inst.html)から **Ryzen AI Software 1.7.1** を入手してインストールします。1.9.0には、この世代に必要な `4x4.xclbin` が入っていませんでした。
2. ComiColorMateの隣に `npu\runtime` フォルダーを作り、`C:\Program Files\RyzenAI\1.7.1\deployment` から次の6つをコピーします。
   `onnxruntime.dll`、`onnxruntime_providers_shared.dll`、`onnxruntime_providers_vitisai.dll`、`onnxruntime_vitisai_ep.dll`、`aiecompiler_client.dll`、`dyn_dispatch_core.dll`
3. `C:\Program Files\RyzenAI\1.7.1\voe-4.0-win_amd64\xclbins\phoenix\4x4.xclbin` を `npu` にコピーします。
4. 表情のモデルを変換します。このNPUは8ビットの計算しかできないため、そのままでは使えません。
   - [wd-convnext-tagger-v3](https://huggingface.co/SmilingWolf/wd-convnext-tagger-v3)（Apache-2.0）の `model.onnx` をダウンロードします。
   - 顔の描かれた絵を、できるだけ違うものを30枚以上、1つのフォルダーに集めます。絵はPCの外に出ません。
   - Python 3.10以降に `numpy onnx onnxruntime pillow` を入れて、[`tools/npu/convert.py`](../tools/npu/convert.py) を実行します（8845HSで約16分、空きメモリ約8 GB）。

   ```
   python convert.py model.onnx 絵のフォルダー npu\tagger.onnx
   ```
5. `npu\npu.txt` を次の内容で作ります。

   ```
   name = AMD Ryzen AI 1.7.1
   library = runtime/onnxruntime.dll
   path = runtime
   provider = VitisAI
   model = tagger.onnx
   layout = NCHW
   option.target = X1
   option.xlnx_enable_py3_round = 0
   option.xclbin = @/4x4.xclbin
   option.cache_dir = @/cache
   option.cache_key = tagger
   option.enable_cache_file_io_in_mem = 0
   ```

モデルや部品を入れ替えたときは、`npu\cache` を消してください。

## Intel: Core Ultra

**実機では確かめていません。** OpenVINOをCPUで動かし、モデルの結果が変換前と同じになることまでを確かめました。試した結果をIssueで教えてもらえると助かります。

1. [Intel.ML.OnnxRuntime.OpenVino](https://www.nuget.org/packages/Intel.ML.OnnxRuntime.OpenVino) 1.24.1をダウンロードし、拡張子を `.zip` に変えて開きます。`runtimes\win-x64\native` の中身をすべて `npu\runtime` にコピーします。
2. [wd-convnext-tagger-v3](https://huggingface.co/SmilingWolf/wd-convnext-tagger-v3) の `model.onnx` を `npu\tagger.onnx` として置きます。変換はいりません。
3. `npu\npu.txt` を次の内容で作ります。

   ```
   name = Intel OpenVINO
   library = runtime/onnxruntime.dll
   path = runtime
   provider = OpenVINO
   model = tagger.onnx
   layout = NHWC
   option.device_type = NPU
   option.cache_dir = @/cache
   ```

## 使えているかの確かめ方

`ComiColorMate-data\ComiColorMate.log` に次の行が出ます。

- `NPUを準備しています` … 見つけて、準備を始めました。
- `NPUで解析します` … NPUに切り替わりました。
- `NPUを使えません` または `NPUをやめてCPUで解析します` … 続けて理由が出ます。次に起動するまでCPUで解析します。

最初の4つの顔はCPUでも解析して比べ、結果が大きく違うときはNPUを使いません。
NPUの処理は別のプロセスで動きます。やめるときは、ComiColorMateを終了して `npu` フォルダーを消してください。

## `npu.txt` の書き方

| 項目 | 意味 |
|---|---|
| `name` | ログに出る名前 |
| `library` | NPUに対応した `onnxruntime.dll` |
| `path` | その部品を探すフォルダー（何行でも） |
| `provider` | ONNX Runtimeでの名前。`VitisAI`、`OpenVINO`、ほか |
| `model` | 入力が `input`（448×448、BGR、0～255）、出力が `output`（10861個のタグ）のモデル |
| `layout` | 入力の並び。`NCHW` または `NHWC` |
| `option.名前` | NPU側に渡す設定。値の先頭の `@` は `npu` フォルダーを表します |
