# ComiColorMate

[日本語](#日本語) | [English](#english) | [简体中文](#简体中文)

[紹介・動作デモ / Overview & demo / 介绍与演示](https://zufall-upon.github.io/ComiColorMate/)

| v0.7.1 | v0.7.2 |
|:---:|:---:|
| ![白黒の絵に色がつき、めがねの女の人が年越しそばをすする / A black-and-white picture turns to color, and a woman with glasses slurps New Year's Eve soba / 黑白画面变为彩色，戴眼镜的女子吃着跨年荞麦面 (v0.7.1)](docs/year-end-soba.gif) | ![白黒の絵に色がつき、めがねの女の人が年越しそばをすする / A black-and-white picture turns to color, and a woman with glasses slurps New Year's Eve soba / 黑白画面变为彩色，戴眼镜的女子吃着跨年荞麦面 (v0.7.2)](docs/year-end-soba-v0.7.2.gif) |
| ComfyUI・体と顔（高画質）<br>ComfyUI: body and face (high quality)<br>ComfyUI·身体和脸（高画质） | ComfyUI・AIにおまかせ（大きく動く）<br>ComfyUI: left to the AI (large motion)<br>ComfyUI·交给AI（大幅动作） |

同じ絵の新旧です。着色はSana、動きは自分で用意したComfyUI（実験的）で作った例です。どちらもZIPのほかに用意が必要です。[くわしく](#year-end) / The same picture, before and now. Colored with Sana, moved with a ComfyUI set up by the user (experimental); both need more than the ZIP. [Details](#year-end) / 同一张图的新旧对比。使用 Sana 上色，由用户自备的 ComfyUI 生成动作（实验性），两者都需要在 ZIP 之外另行准备。[详情](#year-end)

![オリジナル漫画『鉢植えの新入り』をNeeViewで開いたときのアニメーション / Animation of the original manga "The New Arrival in a Pot" in NeeView / 在 NeeView 中打开原创漫画《花盆里的新来客》时的动画](docs/animation-demo.gif)

**ダウンロード / Download / 下载 · v0.7.4**

- [ComiColorMate v0.7.4 Windows x64 ポータブル版（着色＋軽量アニメ / Portable: coloring + light animation / 便携版：上色＋轻量动画）](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.7.4/ComiColorMate-v0.7.4-windows-x64.zip)
- [変更点・前の版 / What's new and older versions / 更新内容与旧版本](https://github.com/zufall-upon/ComiColorMate/releases)
- [Android版（ComittoNxX-CCMver） / Android version / Android 版](https://github.com/zufall-upon/ComittoNxX-CCMver-oss)

AI生成補完は Radeon（RX 6950 XT）で動作確認済み / AI animation tested on Radeon (RX 6950 XT) / AI 动画补全已在 Radeon（RX 6950 XT）上确认可用 · [測定条件 / Measurements / 测定条件](docs/benchmarks.md)

## 日本語

NeeView・Chrome・Edge・Firefoxで開いた白黒漫画に、元の線と明るさを生かした淡い色をつけ、コマの人物や擬音を動かすWindows x64用のポータブルアプリです。処理はすべて手元のPCで行い（自分で用意したComfyUIを選んだときだけ、絵をそこへ送ります）、原本は書き換えません。

AI生成補完（試験的）では、画像から動画を作るAI（Index-AniSora V3.1、Wan2.1 14Bベース）を、WindowsのDirectMLで動かします。「高速版にする」を押すと（専用VRAM 16GB以上か12GBのGPU）、TransformerのブロックをVulkanで計算します。CUDAもROCmもPythonも使いません。RX 6950 XTで、体のパーツ1つ（352×288・29コマ・2ステップ）が、読み込みを含めて高速版で約25秒、高速版なしで約75秒です（GPUの設定で変わります）。

### 使い方

1. ZIPを展開して `ComiColorMate.exe` を起動します。タスクトレイにComiColorMateのアイコンが出ます。初回は小さな窓で、言語・着色・コマの動きを選びます。`motion-lite` と `rife` のフォルダーはexeの隣に置いたままにしてください。
2. NeeViewか対応ブラウザで白黒ページを開くと色がつき、コマが動きます。オフラインでも使えます（ネットにつながるときは、新しい版をGitHubに自動で確かめます）。
3. GPUでより細かく動かしたいときは、設定の「導入」タブでGPUパックをダウンロードし、「着色」タブの「使うGPU・CPU」でGPUを選びます。
4. AI生成補完を使うときは、設定の「導入」タブでAI生成補完パック（約11.4 GB）をダウンロードし、タスクトレイのメニューの「AI生成補完・作り置き…」でオンにします。専用VRAMが12GB以上のGPUが必要です。動きのパーツをAI（Index-AniSora）が裏で作り、できたものは保存されて次からすぐ表示されます。同じ画面からフォルダーの本をまとめて作り置きすることもできます。専用VRAMが16GB以上なら、「導入」タブの「高速版にする」で速くなります（試験的）。12GBのGPUでは「高速版にする」が必須です（実物の12GBのGPUでは未確認）。

**起動したときに「WindowsによってPCが保護されました」と出たら**: exeに発行元の署名がないために出る警告です。[Releases](https://github.com/zufall-upon/ComiColorMate/releases) から入手したZIPなら、「詳細情報」→「実行」で起動できます。ZIPが本物かは、ReleasesのファイルにあるSHA-256と、PowerShellの `Get-FileHash` の結果を比べると確かめられます。

着色とアニメーションのオン・オフは全作品共通です。特定の作品だけ止めたいときは、設定の「この作品」タブで「この作品では着色しない／アニメしない」を選びます。

### 主な操作

| 操作 | 方法 |
| --- | --- |
| 着色のオン・オフ | `Ctrl + Alt + C`、またはアイコンを右クリック →「自動着色」 |
| 設定（この作品・動き・着色・AI生成・作り置き・導入・データ） | アイコンを左クリック（右クリック →「設定…」でも可） |
| 表示言語 | アイコンを右クリック →「言語 / Language / 语言」 |
| 別のビューアを対象にする・解除する | そのウィンドウを手前にして `Ctrl + Alt + Shift + C` |
| 元の絵と見比べる | 漫画を手前にして `Ctrl + Alt + X` を押している間、元の絵を表示。離すと戻る |
| 作品の色の基準を選ぶ | カラーページを表示して、設定の「この作品」タブ →「このページの色で読む」 |
| 読んでいるページを動画で保存 | 設定の「この作品」タブ →「GIFに保存」「WebPに保存」「MP4に保存」。NeeViewではキーにも割り当て可 |
| 着色した本を書き出す（動くWebP・AIの動き入りも） | アイコンを右クリック →「着色した本の書き出し…」 |
| 保存データを消す | 設定の「データ」タブ |
| 終了 | アイコンを右クリック →「終了」 |

NeeViewへの登録（ページ送り・メニュー・先読み・動画の保存）は、設定の「導入」タブの「NeeViewに登録…」から行えます。詳しくは同梱の `はじめに.html` と [詳しい説明](docs/details-ja.md) をご覧ください。

画面の動きの表示がおかしいときは、`ComiColorMate.exe` の隣に `gpu-motion-off.txt` という名前の空のファイルを置くと、GPUを使わずに描きます（消すと戻ります）。NPUのあるPCでは、表情の解析をNPUに任せることもできます（実験的、[NPUの説明](docs/npu.md)）。

### 更新するとき

設定の「データ」タブの「更新」で、「更新する」→「再起動して更新」を押します。「この版はスキップ」「前の版に戻す」も同じ欄です。新しい版の自動確認は最初からオンで、GitHubに接続します（チェックを外すか、起動引数 `--no-update-check` で止められます）。NeeViewだけを対象に起動しているときは、差し替えるだけで起動し直しません。

v0.6.0以前にはこの機能がないので、アプリを終了し、新しいZIPを使用中のフォルダーに上書きします。導入済みのモデルと作り置きは、そのまま使えます。手で前の版に戻すには、アプリを終了し、`ComiColorMate-data\update\backup-v{前の版}\` の中身をフォルダーに上書きします。くわしくは[詳しい説明](docs/details-ja.md#旧版から更新する)、版ごとの変更点は [Releases](https://github.com/zufall-upon/ComiColorMate/releases) をご覧ください。

### ほかの着色モデル

- **Sana Manga Coloring**: 設定の「導入」タブからダウンロードできます（約2.7 GB）。
- **[lookx2/manga-colorization](https://huggingface.co/lookx2/manga-colorization)**（配布元に「ライセンス未確定」とあります）と **[Manga Light Colorizer V6](https://huggingface.co/sharky172/manga-light-colorizer/tree/main/models)**（CC BY-NC-SA 4.0、非商用）: ZIPには入っていません。配布元から `manga-colorizer-int8.onnx` か `v6_generator.onnx` をダウンロードして `ComiColorMate-data\models` に入れ、アプリを起動し直すと、「着色」タブの「モデル」で選べます。[くわしく](docs/details-ja.md#追加モデルの置き方)

### やめるとき（アンインストール）

1. アイコンを右クリック →「終了」でアプリを終了します。
2. **NeeViewに登録した場合は、先にスクリプトを消します。** 残すと、アプリのフォルダーを消したあとも、NeeViewがページをめくるたびに、なくなったexeを呼び出そうとします。NeeViewの「オプション → スクリプト フォルダーを開く」で開いた場所から、`ComiColorMate` で始まる `.nvjs` と、`OnPageChanged.nvjs`・`OnBookLoaded.nvjs` を削除してください。この2つに自分で書いた処理があるときは、ファイルは残し、`;include("ComiColorMatePages.nvjs");` と `;include("ComiColorMateBook.nvjs");` の行だけを、行ごと消します。「ファイル → 外部アプリで開く」に「ComiColorMate 再開」「ComiColorMate 一時停止」「ComiColorMate 終了」があれば、NeeViewの外部アプリの設定から消します。最後にNeeViewを起動し直します。
3. `ComiColorMate.exe` のあるフォルダーを削除します。設定、保存した色と動き、ダウンロードしたパックも一緒に消えます。レジストリには何も書き込んでいません。保存した動画は「ビデオ」の `ComiColorMate` フォルダーに残ります。

### ComfyUIで作る（実験的）
AI生成補完の動きを、自分で用意したComfyUI（同じPCでも、自宅の別のPCでも）で作れます。モデルはIndex-AniSora V3.2です。Radeon RX 7900 XTX（24 GB、Linux）で、体のパーツ1つが約8秒、高画質で約17秒でした。ほかのGPUとWindowsのComfyUIでは確かめていません。

モデル（約27.5 GB）と、同梱の小さなノードをComfyUIに入れる必要があります。**[ComfyUIの用意のしかた](docs/comfyui/README.md)** を見て入れたら、設定の「導入」タブでアドレスを確かめ、「AI生成補完・作り置き…」で「ComfyUI・」で始まる項目を選びます。読んでいるページの絵が、暗号化されない通信でそのComfyUIに送られます。

「ComfyUI・AIにおまかせ（大きく動く）」は、下絵を使わず、絵に合わせた文をアプリが自動で作って、大きく動かします。飲む・笑うなどの場面は、約5秒の演技にします。1パーツの時間は、RX 7900 XTXで演技が約1分、ほかが約14秒でした（RX 6950 XTでは約2分20秒と約65秒）。送った文はアプリの画面で見て、絵ごとに直して作り直せます。

送る文、使うワークフロー、シード、まばたき・口の動きの強さは、アプリの画面で変えられます。標準のワークフローを書き出してComfyUIで直し、自分のワークフローとして使うこともできます。

## English

ComiColorMate adds soft colors to black-and-white manga in NeeView, Chrome, Edge and Firefox while keeping the original lines and shading, and animates characters and sound effects in the panels. It is a portable app for Windows x64. Everything runs on your PC (only if you choose a ComfyUI you set up yourself are pictures sent to it), and your files are never changed.

The AI animation (experimental) runs an image-to-video model (Index-AniSora V3.1, based on Wan2.1 14B) on Windows with DirectML, plus Vulkan for the transformer blocks after "Make faster" (GPUs with 16 GB or more of dedicated VRAM, or 12 GB). No CUDA, no ROCm, no Python. On an RX 6950 XT, one body part (352 × 288, 29 frames, 2 steps) takes about 25 seconds including loading with the fast version, and about 75 without it (GPU tuning changes this).

### Getting started

1. Extract the ZIP and run `ComiColorMate.exe`. The ComiColorMate icon appears in the system tray. The first time, a small window asks for the language, the coloring and how much the panels move. Keep the `motion-lite` and `rife` folders next to the EXE.
2. Open a black-and-white page in NeeView or a supported browser. It is colored and its panels move. It works offline (when online, it automatically asks GitHub for new versions).
3. For finer GPU motion, download the GPU pack on the Setup tab in Settings, then choose your GPU under GPU / CPU on the Coloring tab.
4. For AI generation, download the AI generation pack (about 11.4 GB) on the Setup tab in Settings, then turn it on in "AI generation and make-ahead…" in the system tray menu. It needs a GPU with 12 GB or more of dedicated VRAM. The AI (Index-AniSora) makes the moving parts in the background; finished parts are saved and show at once next time. The same window can also make them ahead for the books in a folder. With 16 GB or more of dedicated VRAM, "Make faster" on the Setup tab speeds it up (experimental). A 12 GB GPU cannot do without it (not yet tested on a real 12 GB card).

**If "Windows protected your PC" appears**: Windows shows this because the EXE is not signed by a publisher. If you downloaded the ZIP from [Releases](https://github.com/zufall-upon/ComiColorMate/releases), choose "More info", then "Run anyway". To check the ZIP, compare the SHA-256 shown next to the file on Releases with the result of `Get-FileHash` in PowerShell.

Color and animation are turned on or off for all books at once. To skip one book, tick "Don't color this title" or "Don't animate this title" on the This title tab in Settings.

### Controls

| Action | How |
| --- | --- |
| Turn color on or off | `Ctrl + Alt + C`, or right-click the icon → Auto color |
| Settings (this title, motion, coloring, AI, make ahead, setup, data) | Left-click the icon (or right-click → Settings…) |
| Language | Right-click the icon → 言語 / Language / 语言 |
| Follow another viewer, or stop following it | Bring its window to the front and press `Ctrl + Alt + Shift + C` |
| Compare with the original | Hold `Ctrl + Alt + X` with the manga in front; let go to return |
| Choose the colors a book follows | Show a color page, then This title tab in Settings → Use this page's colors |
| Save the page on screen moving | This title tab in Settings → Save GIF, Save WebP or Save MP4. NeeView can also do it with a key |
| Export a colored book (also with motion or AI motion) | Right-click the icon → Export colored book… |
| Clear saved data | The Data tab in Settings |
| Exit | Right-click the icon → Exit |

To add page turning, the menu, prefetch and saving with a key to NeeView, use Register… on the Setup tab. See the bundled `はじめに.html` (Japanese, English and Chinese) and the [detailed guide (Japanese)](docs/details-ja.md).

If the motion on screen looks wrong, put an empty file named `gpu-motion-off.txt` next to `ComiColorMate.exe`: it is then drawn without the GPU (delete the file to go back). On a PC with an NPU, expressions can be read on the NPU (experimental, see [NPU](docs/npu.md)).

### Updating

On the Data tab in Settings, under Updates, press "Update", then "Restart and update". "Skip this version" and "Go back to v…" are there too. The automatic check for new versions is on by default and connects to GitHub (untick it, or start with `--no-update-check`). When started for NeeView only, the files are swapped and the app is not restarted.

v0.6.0 and earlier do not have this: exit the app and extract the new ZIP over your existing folder. Installed models and animations made ahead are kept. To go back by hand, exit the app and copy the contents of `ComiColorMate-data\update\backup-v{previous version}\` over the folder. What changed in each version is on the [Releases](https://github.com/zufall-upon/ComiColorMate/releases) page.

### Other coloring models

- **Sana Manga Coloring**: download it on the Setup tab in Settings (about 2.7 GB).
- **[lookx2/manga-colorization](https://huggingface.co/lookx2/manga-colorization)** (its page says that the license is not established) and **[Manga Light Colorizer V6](https://huggingface.co/sharky172/manga-light-colorizer/tree/main/models)** (CC BY-NC-SA 4.0, non-commercial): these are not in the ZIP. Download `manga-colorizer-int8.onnx` or `v6_generator.onnx` from its page, put it in `ComiColorMate-data\models` and restart the app. It can then be chosen under Model on the Coloring tab.

### Uninstalling

1. Exit the app: right-click the icon → Exit.
2. **If you registered it with NeeView, delete the scripts first.** If they stay, NeeView goes on trying to call the missing EXE at every page turn, even after the app's folder is gone. In NeeView, choose Option → Open scripts folder, and delete the `.nvjs` files whose names start with `ComiColorMate`, plus `OnPageChanged.nvjs` and `OnBookLoaded.nvjs`. If you wrote code of your own in those two, keep the files and delete only these whole lines: `;include("ComiColorMatePages.nvjs");` and `;include("ComiColorMateBook.nvjs");`. If File → Open in external app lists "ComiColorMate 再開", "ComiColorMate 一時停止" and "ComiColorMate 終了", remove them in NeeView's external app settings. Then restart NeeView.
3. Delete the folder that holds `ComiColorMate.exe`. The settings, the saved colors and motion and the downloaded packs go with it. The app writes nothing to the registry. Videos you saved stay in the `ComiColorMate` folder in Videos.

### Making the motion with ComfyUI (experimental)
The AI motion can be made by a ComfyUI you set up yourself, on the same PC or another one at home, with the Index-AniSora V3.2 model. On a Radeon RX 7900 XTX (24 GB, Linux) a body part took about 8 seconds, and about 17 in high quality. Other GPUs and ComfyUI on Windows are untested.

ComfyUI needs the models (about 27.5 GB) and a small node that comes with the app. Follow **[Setting up ComfyUI](docs/comfyui/README.md#english)**, test the address on the Setup tab in Settings, then choose an item starting with "ComfyUI:" in the AI generation window. Pictures of the pages you read are sent to that ComfyUI over an unencrypted connection.

"ComfyUI: left to the AI (large motion)" uses no drafts: the app writes a text that suits each picture and the picture moves more. Somebody drinking, laughing and so on gets about 5 seconds of acting. On an RX 7900 XTX a part took about 1 minute for acting and about 14 seconds otherwise (on an RX 6950 XT about 2 minutes 20 seconds and about 65 seconds). The app shows the text it sent; you can edit it for one picture and make its motion again.

You can change the prompt, the workflow, the seed and the strength of blinks and mouths on the app's screen. You can also export the standard workflow, edit it in ComfyUI and use it as your own.

## 简体中文

ComiColorMate 为在 NeeView、Chrome、Edge、Firefox 中打开的黑白漫画加上保留原有线条和明暗的淡色，并让分格中的人物和拟声词动起来。这是 Windows x64 便携版应用。所有处理都在本机完成（仅当选择自行准备的 ComfyUI 时，图片才会发送到该处），不会修改原文件。

AI 动画补全（实验性）在 Windows 上通过 DirectML 运行图生视频模型（Index-AniSora V3.1，基于 Wan2.1 14B）；启用加速版后（专用显存 16GB 以上或 12GB 的 GPU），会用 Vulkan 计算 Transformer 块。无需 CUDA、ROCm、Python。在 RX 6950 XT 上，一个身体部分（352×288、29 帧、2 步）含加载，加速版约 25 秒，未启用加速版约 75 秒（随 GPU 设置而变化）。

### 使用方法

1. 解压 ZIP 并运行 `ComiColorMate.exe`。系统托盘会出现 ComiColorMate 图标。首次启动时，可在小窗口中选择语言、上色和分格动画。请把 `motion-lite` 和 `rife` 文件夹保留在 exe 旁边。
2. 在 NeeView 或支持的浏览器中打开黑白页面，即可上色并让分格动起来。可离线使用（联网时会自动向 GitHub 检查新版本）。
3. 想用 GPU 获得更细致的动画时，在设置的"安装"标签页下载 GPU 包，再在"上色"标签页的"使用的GPU/CPU"中选择 GPU。
4. 使用 AI 生成补全时，在设置的"安装"标签页下载 AI 生成补全包（约 11.4 GB），再在系统托盘菜单的"AI生成补全・预先生成…"中开启。需要专用显存 12GB 以上的 GPU。AI（Index-AniSora）会在后台生成动作部件，完成后会保存，下次立即显示。在同一窗口中还可以为文件夹中的书预先生成。专用显存 16GB 以上时，可在"安装"标签页按"启用加速版"提速（实验性）。12GB 的 GPU 必须启用加速版（尚未在真实的 12GB 显卡上确认）。

**如果出现"Windows 已保护你的电脑"**：这是因为 exe 没有发布者签名。如果 ZIP 是从 [Releases](https://github.com/zufall-upon/ComiColorMate/releases) 下载的，请点击"更多信息"→"仍要运行"。要核对 ZIP，可将 Releases 中文件旁显示的 SHA-256 与 PowerShell 的 `Get-FileHash` 结果进行比较。

上色和动画的开关对所有作品通用。只想停用某部作品时，在设置的"此作品"标签页中勾选"此作品不上色"或"此作品不播放动画"。

### 主要操作

| 操作 | 方法 |
| --- | --- |
| 开启或关闭上色 | `Ctrl + Alt + C`，或右键单击图标 →"自动上色" |
| 设置（此作品、动画、上色、AI生成、预先生成、安装、数据） | 左键单击图标（或右键单击 →"设置…"） |
| 显示语言 | 右键单击图标 →"言語 / Language / 语言" |
| 跟随或取消跟随其他阅读器 | 将其窗口置于前台并按 `Ctrl + Alt + Shift + C` |
| 与原图对比 | 漫画在前台时按住 `Ctrl + Alt + X` 显示原图，松开即恢复 |
| 选择作品的配色基准 | 显示彩色页，然后在设置的"此作品"标签页 →"使用本页的配色" |
| 将正在阅读的页面保存为动态文件 | 设置的"此作品"标签页 →"保存 GIF"、"保存 WebP"或"保存 MP4"。在 NeeView 中也可分配按键 |
| 导出上色书籍（也可带动画或 AI 动作） | 右键单击图标 →"导出上色书籍…" |
| 删除保存数据 | 设置的"数据"标签页 |
| 退出 | 右键单击图标 →"退出" |

如需在 NeeView 中注册翻页、菜单、预读和按键保存动画，请使用设置"安装"标签页中的"注册…"。详见附带的 `はじめに.html`（日语、英语、中文）和[详细说明（日语）](docs/details-ja.md)。

如果画面上的动画显示异常，请在 `ComiColorMate.exe` 旁边放一个名为 `gpu-motion-off.txt` 的空文件，即可不使用 GPU 绘制（删除后恢复）。在带有 NPU 的电脑上，还可以用 NPU 分析表情（实验性，见 [NPU 说明](docs/npu.md)）。

### 更新

在设置的"数据"标签页的"更新"中，按"更新"，再按"重启并更新"。"跳过此版本"和"恢复到 v…"也在同一处。新版本的自动检查默认开启，并会连接 GitHub（取消勾选，或使用启动参数 `--no-update-check` 即可关闭）。仅针对 NeeView 启动时，只替换文件，不会重新启动程序。

v0.6.0 及更早版本没有此功能：请退出程序后，将新的 ZIP 解压覆盖到正在使用的文件夹。已安装的模型和预先生成的动画会保留。手动恢复旧版本时，请退出程序，将 `ComiColorMate-data\update\backup-v{旧版本}\` 中的内容覆盖到程序文件夹。各版本的更新内容请见 [Releases](https://github.com/zufall-upon/ComiColorMate/releases)。

### 其他上色模型

- **Sana Manga Coloring**：可在设置的"安装"标签页下载（约 2.7 GB）。
- **[lookx2/manga-colorization](https://huggingface.co/lookx2/manga-colorization)**（发布页注明许可尚未确定）和 **[Manga Light Colorizer V6](https://huggingface.co/sharky172/manga-light-colorizer/tree/main/models)**（CC BY-NC-SA 4.0，非商用）：ZIP 中不包含。请从发布页下载 `manga-colorizer-int8.onnx` 或 `v6_generator.onnx`，放入 `ComiColorMate-data\models` 并重新启动程序，即可在"上色"标签页的"模型"中选择。

### 卸载

1. 右键单击图标 →"退出"，退出程序。
2. **如果已在 NeeView 中注册，请先删除脚本。** 如果保留脚本，即使删除了程序文件夹，NeeView 仍会在每次翻页时尝试调用已不存在的 exe。在 NeeView 中选择"选项 → 打开脚本文件夹"，删除以 `ComiColorMate` 开头的 `.nvjs` 文件，以及 `OnPageChanged.nvjs` 和 `OnBookLoaded.nvjs`。如果这两个文件中有自己编写的内容，请保留文件，只删除 `;include("ComiColorMatePages.nvjs");` 和 `;include("ComiColorMateBook.nvjs");` 这两整行。如果"文件 → 用外部应用打开"中有"ComiColorMate 再開""ComiColorMate 一時停止""ComiColorMate 終了"，请在 NeeView 的外部应用设置中删除。最后重新启动 NeeView。
3. 删除 `ComiColorMate.exe` 所在的文件夹。设置、保存的颜色和动画以及下载的包会一并删除。程序不会写入注册表。已保存的视频会留在"视频"中的 `ComiColorMate` 文件夹。

### 使用 ComfyUI 生成（实验性）
可以用自己准备的 ComfyUI（同一台电脑或家中的另一台电脑）来生成 AI 动作，模型为 Index-AniSora V3.2。在 Radeon RX 7900 XTX（24 GB、Linux）上，一个身体部件约 8 秒，高画质约 17 秒。其他 GPU 和 Windows 版 ComfyUI 未确认。

需要把模型（约 27.5 GB）和随附的小节点放入 ComfyUI。请按 **[ComfyUI 的准备方法](docs/comfyui/README.md#简体中文)** 放好，在设置的"安装"标签页测试地址，然后在 AI 生成补全窗口中选择以"ComfyUI·"开头的项目。正在阅读的页面图片会通过未加密的通信发送到该 ComfyUI。

“ComfyUI·交给AI（大幅动作）”不使用草图，由应用根据图片自动编写提示词，动作幅度更大。喝东西、大笑等场面会生成约 5 秒的表演。在 RX 7900 XTX 上，每个部件的表演约需 1 分钟，其他约需 14 秒（在 RX 6950 XT 上约为 2 分 20 秒和 65 秒）。应用会显示已发送的提示词，可以逐图修改并重新生成。

可以在应用画面中更改提示词、工作流、种子以及眨眼与口部动作的强度。也可以导出标准工作流，在 ComfyUI 中修改后作为自己的工作流使用。

## 作例 / Examples / 示例

### オリジナル漫画『鉢植えの新入り』 / Original manga "The New Arrival in a Pot" / 原创漫画《花盆里的新来客》

![花屋の店員と植木鉢の子猫。左は着色オフ、右は標準モデルで濃さ80% / A florist and a kitten in a flowerpot. Left: color off. Right: the default model at 80% strength](docs/flower-shop-80.jpg)

Chromeで表示し、標準モデルの濃さを80%にした実画面です。白黒原稿はこの作例用にAIで生成しました。 / A real screen in Chrome with the default model at 80% strength. The black-and-white page was generated with AI for this example. / 在 Chrome 中以默认模型 80% 浓度显示的实际画面。黑白原稿为此示例由 AI 生成。
[白黒原稿 / Original page (PNG)](docs/flower-shop-page.png) · [Sanaで着色 / Colored with Sana](docs/flower-shop-sana-80.jpg) · [白黒のまま動かす / Animation without color (GIF)](docs/animation-original.gif)

![同じページをAI生成補完で動かしたNeeViewの画面 / The same page in NeeView with AI generation on / 同一页面在 NeeView 中开启 AI 生成补全后的画面](docs/ai-generation-demo.gif)

AI生成補完をオンにしてNeeViewで表示した実画面から、ページ部分を切り出しました。店員と子猫の動きはAI（Index-AniSora）が作ったものです。 / A real NeeView screen with AI generation on, cropped to the page. The AI (Index-AniSora) made the florist's and the kitten's motion. / 从开启 AI 生成补全后在 NeeView 中显示的实际画面裁剪出页面部分。店员和小猫的动作由 AI（Index-AniSora）生成。

![AI生成補完・作り置きの画面。334画面で残り約1002分と表示 / The AI generation and make-ahead window showing about 1002 minutes left for 334 screens / AI 生成补全・预先生成窗口，334 个画面显示剩余约 1002 分钟](docs/ai-window.png)

AI生成補完はとても時間がかかります。この例では、フォルダーの334画面を作り置きするのに、残り約1002分（約17時間、目安）と表示されています（RX 6950 XT）。フォルダー名は伏せています。 / AI generation is very slow. Here, making 334 screens of a folder ahead shows about 1002 minutes (about 17 hours, an estimate) left on an RX 6950 XT. The folder name is hidden. / AI 生成补全非常耗时。此例中为文件夹预先生成 334 个画面，显示剩余约 1002 分钟（约 17 小时，估计值，RX 6950 XT）。文件夹名已隐去。

<a id="year-end"></a>

### ComfyUIで動かした年末の絵 / Year-end pictures moved with ComfyUI / 用 ComfyUI 生成动作的年末插画

![新年の初日の出の前で、ひつじを抱いた女の子の髪が風になびく / Before the first sunrise of the year, a girl holds a lamb, her hair in the wind / 新年日出前，抱着小羊的女孩头发随风飘动](docs/year-end-sunrise.gif)

![羽根つきで負けて顔に墨で丸とバツを描かれ、涙目になった女の子 / A teary girl with a circle and a cross inked on her face after losing at hanetsuki / 打羽子板输了、脸上被墨水画上圆圈和叉号而眼泪汪汪的女孩](docs/year-end-hanetsuki.gif)

ページ先頭の年越しそばと、この2枚は、NeeViewの実画面を録り、ページ部分を切り出したものです。着色はSana（濃さ80%）です。動きは、年越しそばのv0.7.2の側が「ComfyUI・AIにおまかせ（大きく動く）」、v0.7.1の側とこの2枚が「ComfyUI・体と顔（高画質）」です。元の白黒の絵は、この作例用に画像生成AI（Anima）で作りました。最初の白黒から色への切り替わりは編集で加え、動かない部分のちらつきも編集で止めています。 / The soba pictures at the top of this page and these two were recorded from a real NeeView screen and cropped to the page, and colored with Sana at 80% strength. The v0.7.2 soba picture was moved with "ComfyUI: left to the AI (large motion)", the v0.7.1 one and these two with "ComfyUI: body and face (high quality)". The black-and-white pictures were generated with an image AI (Anima) for these examples. The change from black and white to color at the start was added in editing, which also removed flicker from the parts that stand still. / 页面顶部的荞麦面与这两张图都是录制 NeeView 的实际画面并裁剪出页面部分，使用 Sana（浓度 80%）上色。v0.7.2 一侧荞麦面的动作由“ComfyUI·交给AI（大幅动作）”生成，v0.7.1 一侧和这两张由“ComfyUI·身体和脸（高画质）”生成。黑白原图为此示例由图像生成 AI（Anima）制作。开头从黑白变为彩色的切换是后期编辑添加的，静止部分的闪烁也在编辑中去除。

### 葛飾北斎『北斎漫画』 / Katsushika Hokusai, *Hokusai Manga* / 葛饰北斋《北斋漫画》

![葛飾北斎の描いた旅人と馬。左は着色オフ、右は標準モデルの着色を45%重ねた画面 / A traveler and a horse by Hokusai. Left: color off. Right: the default model at 45% strength](docs/hokusai-comparison.jpg)

原画像はメトロポリタン美術館のオープンアクセス資料です。 / The source image is from The Metropolitan Museum of Art Open Access (CC0, Rogers Fund, 1931, JIB81.1). / 原图来自大都会艺术博物馆开放获取资料（CC0）。
[作品と原画像 / Artwork](https://www.metmuseum.org/art/collection/search/57679) · [利用条件 / Terms](https://www.metmuseum.org/about-the-met/policies-and-documents/open-access)

## ライセンス / License / 许可

ComiColorMateの自作コードはMITライセンスです。モデルと外部ライブラリには各配布元の条件が適用されます。 / ComiColorMate's own code is under the MIT License. Models and third-party libraries follow their own terms. / ComiColorMate 自身的代码采用 MIT 许可。模型和第三方库遵循各自的条款。
[MITライセンス / MIT License](LICENSE) · [Sanaモデルの表記 / Sana model notice](tools/sana-NOTICE.txt) · [AI生成補完パック（Index-AniSora・Wan2.1、Apache 2.0）の表記 / AI generation pack notice (Index-AniSora, Wan2.1, Apache 2.0)](third-party/AniSora-NOTICE.txt) · [補間モデル（Practical-RIFE、MIT）の表記 / Interpolation model notice (Practical-RIFE, MIT)](third-party/Practical-RIFE-LICENSE.txt)
