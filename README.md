# ComiColorMate

[日本語](#日本語) | [English](#english) | [简体中文](#简体中文)

[紹介・動作デモ / Overview & demo / 介绍与演示](https://zufall-upon.github.io/ComiColorMate/)

![オリジナル漫画『鉢植えの新入り』をNeeViewで開いたときのアニメーション / Animation of the original manga "The New Arrival in a Pot" in NeeView / 在 NeeView 中打开原创漫画《花盆里的新来客》时的动画](docs/animation-demo.gif)

**ダウンロード / Download / 下载 · v0.5.1**

- [ComiColorMate v0.5.1 Windows x64 ポータブル版（着色＋軽量アニメ / Portable: coloring + light animation / 便携版：上色＋轻量动画）](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.5.1/ComiColorMate-v0.5.1-windows-x64.zip)
- [前の版 / Previous version / 上一版本 v0.5.0](https://github.com/zufall-upon/ComiColorMate/releases/tag/v0.5.0)
- [Android版（ComittoNxX-CCMver） / Android version / Android 版](https://github.com/zufall-upon/ComittoNxX-CCMver-oss)

## 日本語

NeeView・Chrome・Edge・Firefoxで開いた白黒漫画に、元の線と明るさを生かした淡い色をつけ、コマの人物や擬音を動かすWindows x64用のポータブルアプリです。処理はすべて手元のPCで行い、原本は書き換えません。

### v0.5.1 の変更点

- **自分でアニメを調整**：生成の重ね具合と表情の指示を0〜100%で調整し、プリセットを保存・共有できます。ページや本ごとに「顔のみ」「顔と体」を指定でき、任意の追加セットアップで標準プロンプトの文章も編集できます。[調整ガイド・PR歓迎の項目](docs/animation-tuning.md)

- AI生成補完を2ステップに短縮し、元の動きを残しながら、まばたきや口の動きを調整しました。
- 生成中は完了パーツを「1/3」のように表示します。手動での再生成では、すべてのパーツがそろってから差し替えます。
- 同じ起動中に、同じ表示サイズで合成済みのページに戻ると、その結果を再利用できます。
- **更新方法:** アプリを終了し、このZIPを使用中のフォルダーに上書きしてください。導入済みのAniSoraモデルの再ダウンロードは不要です。既存の作り置きは引き続き使えます。手動の再生成は表示中のページで比較するための一時プレビューです。

### v0.5.0 の変更点

- **v0.5.0fix1（2026-12-20）:** 設定画面の「hip_bob_aggressive」と「表示言語」の選択欄が空欄になっていた不具合を修正しました（別の項目と内部の番号が重なっていました）。
- **AI生成補完を追加しました（別途ダウンロード、専用VRAM 13GB以上のGPUが必要）**。表示中のページの動きのパーツを、AI（Index-AniSora V3.1）が裏で作り直して重ねます。Pythonは使わず、すべて手元のPCで動きます。設定の「セットアップ」タブでAI生成補完パック（約11.4 GB）をダウンロードし、通知領域メニューの「AI生成補完・作り置き…」でオンにします。
  - 「体と顔」と「顔のみ」を選べます。1パーツにかかる時間は、RX 6950 XTで約60〜75秒です。「GPU控えめ（50%）」も選べます。
  - AIがGPUを使っている間は、画面の動きが止まります。
  - できたパーツはページごとに保存され、次からはすぐに表示されます（最大100GB、古いものから自動で消えます）。
  - 「2倍速で再生（アクション向け）」をオンにすると、AIのパーツを同じ時間で2回再生します（作り直しはしません）。
  - **お試しの実験機能です。** 保存の仕組みは今後の版で変わることがあり、そのときは作り置きしたパーツが使えなくなって、作り直しになることがあります。
  - 要望や不具合は、なるべく[GitHubのIssues](https://github.com/zufall-upon/ComiColorMate/issues)に書いてください（GitHubのアカウントが必要です）。
- **AI生成補完・作り置き画面**: とても時間がかかるため（数百画面で十数時間かかることがあります）、フォルダーの本をまとめて作り置きできます（サブフォルダーの扱い、一時停止・再開・停止、進み具合の表示）。NeeViewを閉じても作り置きは続きます。読書中は待ち、NeeViewを最小化しているときや5分操作がないときに作ります（「読書中も作る」をオンにすると読書中も進めます）。先読みしたページのパーツも、同じ条件で裏で作ります。AIが使えないとき（パックがない・VRAMが足りないなど）は、その理由を表示します。
- 設定画面を小さくし（タブはスクロール）、AIの項目はAI生成補完の画面に移しました。
- 推論デバイスの「自動」は、Radeon 780Mに限らず内蔵GPUを優先し、古いIntel UHD / HD Graphicsは使いません。
- 追加のモデル（lookx2・Manga Light Colorizer V6）は、`models` フォルダーの中ならどこに置いても見つかるようにしました。
- exeのファイル情報のバージョンが0.4.0のままだったのを直しました（v0.4.1）。

### v0.4.1 の変更点

- **Manga Light Colorizer V6（手動導入）を速くしました**。学習時と同じ512四方で推論し、SAMエンコーダーを使わない方式（配布元の推論コードにある、SAMの代わりにゼロを渡す方式）に切り替えました。CPUでは1ページ約4.5秒→約1.2秒です。`v6_sam_encoder.onnx` は不要になりました（置いたままでも問題ありません）。色味は以前と少し変わります。気になる点があればお知らせください。
- ページをめくってから色がつくまでを短くしました（着色の前後処理・表紙の色合わせ・先読みの貼り合わせを複数コアで処理。一度着色したページに戻ったときは、動きの解析が終わるのを待たずに色を表示します）。
- 動きの解析が同じページで2回走り、ゲージが95%付近で長く止まって見えることがあった不具合を修正しました（解析中にページが切り替わると、終わった結果を捨てていました）。
- 軽量（CPU）の動きの解析で使うCPUのスレッド数の上限を4から8にしました（論理コア数の半分まで）。高品質（GPU）は4のままです。
- 軽量（CPU）・高品質（GPU）とも、体の動きを先に付け、表情と擬音はあとから足すようにしました。ページをめくってから動き出すまでが短くなります。
- 軽量の表情モデルを wd-convnext-tagger-v3（INT8）に替えました。判定はほぼ同じで、表情の解析が約2倍速くなります。
- 呼び出し元（NeeViewなど）を閉じたあと、動きの解析が終わるまで本体が残ることがあったのを、2秒以内に終わるようにしました。
- GPUがリセットされたとき（ドライバーの応答なし・スリープ復帰など）、動きの解析が重いモデルのままCPUで続けていたのをやめ、そのページの解析を止めて次のページからGPUで作り直すようにしました。着色もGPUで作り直してから続けます。
- NeeViewでの先読みを、設定の「セットアップ」タブで2・4・8・32ページから選べるようにしました（既定は4ページ）。次のページの**動きも先に解析**し、めくった瞬間から動きます。NeeViewのスクリプトが古いときは同じタブに赤字で案内が出るので、「NeeViewに登録…」をもう一度押してください。
- v0.4.0fix1 の修正（下記）を含みます。

### v0.4.0 の変更点

- **v0.4.0fix1（2026-12-14）:** フラッシュするような動きになる不具合を修正。描き直しの途中で人物が元の姿勢に一瞬戻って見える問題を直し、細かい震えを遅く滑らかにし、1フレームの描画を軽くしました。
- **軽量アニメ（CPU）を同梱**。GPUパックなしでもコマが動きます。方式は「自動」が既定で、GPUパックとGPUがあれば高品質（GPU）、なければ軽量で動きます。どちらも同じ解析をアプリ内で行い（Python不要）、検出の調整・自動・表情・擬音は両方で効きます。
- 設定は犬アイコンの右クリック →「設定…」の**小さな設定ウィンドウ**にまとめました。開いたままでも動き、変更はすぐ反映されます。位置は次回も復元します。
- 画面表示は**日本語・English・简体中文**。Windowsの表示言語に合わせ、トレイの「言語 / Language / 语言」でも切り替えられます。
- head_slide・shaft_bob・hip_bob_aggressive は 自動／オン／オフ と大きさ（小／普／大）を選べます。各項目の下に何が動くかの説明があります。
- 検出の調整（軽量のみ）のスライダーを動かすと、数秒だけ画面に人物の判定（枠・確からしさ・H/S/Pの○×）が薄く出て、自動で消えます。
- 表紙の色合わせを**すべての着色モデル**で使います（ColorUNet・Manga Light Colorizer V6・lookx2・Sana）。
- 着色や解析の途中は、画面の右上に小さなゲージと数字が出ます。
- 設定の「この作品」タブの「GIFに保存」で、読んでいるページを着色と動きごと6秒のGIFに保存できます（「ビデオ」内の `ComiColorMate`）。FFmpeg不要、NeeView以外のビューアやブラウザでも使えます。
- 前の動きがよい方は v0.3.16 をお使いください（`ComiColorMate-data` はそのまま使えます）。

### 使い方

1. ZIPを展開して `ComiColorMate.exe` を起動します。通知領域に犬のアイコンが出ます。`motion-lite` フォルダーはexeの隣に置いたままにしてください。
2. NeeViewか対応ブラウザで白黒ページを開くと色がつき、コマが動きます。オフラインで使えます。
3. GPUでより細かく動かしたいときは、設定の「導入」タブでGPUパックをダウンロードし、「着色」タブの「使うGPU・CPU」でGPUを選びます。
4. AI生成補完を使うときは、設定の「導入」タブでAI生成補完パック（約11.4 GB）をダウンロードし、通知領域メニューの「AI生成補完・作り置き…」でオンにします。専用VRAMが13GB以上のGPUが必要です。動きのパーツをAI（Index-AniSora）が裏で作り、できたものは保存されて次からすぐ表示されます。同じ画面からフォルダーの本をまとめて作り置きすることもできます。

着色とアニメーションのオン・オフは全作品共通です。特定の作品だけ止めたいときは、設定の「この作品」タブで「この作品では着色しない／アニメしない」を選びます。

### 主な操作

| 操作 | 方法 |
| --- | --- |
| 着色のオン・オフ | `Ctrl + Alt + C`、またはアイコンを右クリック →「自動着色」 |
| 設定（この作品・動き・着色・AI生成・作り置き・導入・データ） | アイコンを左クリック（右クリック →「設定…」でも可） |
| 表示言語 | アイコンを右クリック →「言語 / Language / 语言」 |
| 別のビューアを対象にする・解除する | そのウィンドウを手前にして `Ctrl + Alt + Shift + C` |
| 読んでいるページをGIFに保存 | 設定の「この作品」タブ →「GIFに保存」 |
| 保存データを消す | 設定の「保存データ」タブ |
| 終了 | アイコンを右クリック →「終了」 |

NeeViewへの登録（ページ送り・メニュー・先読み・GIF録画）は、設定の「導入」タブの「NeeViewに登録…」から行えます。詳しくは同梱の `はじめに.html` と [詳しい説明](docs/details-ja.md) をご覧ください。

## English

ComiColorMate adds soft colors to black-and-white manga in NeeView, Chrome, Edge and Firefox while keeping the original lines and shading, and animates characters and sound effects in the panels. It is a portable app for Windows x64. Everything runs on your PC, and your files are never changed.

### What's new in v0.5.1

- **Tune your animation:** adjust AI blend and expression cues from 0 to 100%, then save or share your own presets. Set faces only or face and body per page or book. Editable prompts are optional and require extra setup. [Tuning guide and PRs](docs/animation-tuning.md)

- AI animation refinement now uses two generation steps. Blink and mouth motion were refined while keeping the underlying motion.
- Generation displays completed parts, such as 1/3. Manual regeneration replaces the visible result only when all parts are ready.
- Returning to a recently viewed page at the same size can reuse its prepared animation while the app is open.
- **Updating:** Exit the app and extract this ZIP over your existing installation. The installed AniSora model and saved animations can be reused. Manual regeneration is a temporary preview for the current page.

### What's new in v0.5.0

- **v0.5.0fix1 (2026-12-20):** Fixed the "hip_bob_aggressive" and "Language" lists in Settings showing empty (they shared internal ids with other items).
- **AI generation is new (separate download, needs a GPU with 13 GB or more of dedicated VRAM).** The AI (Index-AniSora V3.1) remakes the moving parts of the page on screen in the background and lays them over the motion. It runs entirely on your PC without Python. Download the AI generation pack (about 11.4 GB) on the Setup tab in Settings, then turn it on in "AI generation and make-ahead…" in the notification area menu.
  - Choose "Body and face" or "Faces only". A part takes about 60-75 seconds on an RX 6950 XT. "Gentle on the GPU (50%)" is also available.
  - The screen's motion pauses while the AI uses the GPU.
  - Finished parts are saved by page and show at once next time (up to 100 GB; the oldest go first).
  - "Play at double speed (for action)" plays the AI parts twice in the same time (nothing is made again).
  - **This is an experimental trial feature.** How parts are saved may change in later versions; parts made ahead may then no longer be used and have to be made again.
  - Please post requests and problems to [GitHub Issues](https://github.com/zufall-upon/ComiColorMate/issues) where you can (a GitHub account is needed).
- **The AI generation and make-ahead window**: because AI generation is very slow (a few hundred screens can take over ten hours), it makes parts ahead for the books in a folder (subfolder options, pause, resume and stop, progress). It keeps going after NeeView closes. It waits while you read and works while NeeView is minimized or nobody has used the PC for 5 minutes ("Also while reading" lets it go on while you read). Parts for the pages read ahead are made in the background under the same rule. When the AI cannot run (no pack, too little VRAM etc.), the window says why.
- The settings window is smaller (its tabs scroll); the AI items moved to the AI generation window.
- Auto device now prefers any built-in GPU, not only the Radeon 780M, and skips old Intel UHD / HD Graphics.
- Added models (lookx2, Manga Light Colorizer V6) are found anywhere inside the `models` folder.
- The EXE's file version said 0.4.0 in v0.4.1; it now matches the release.

### What's new in v0.4.1

- **Manga Light Colorizer V6 (manual install) is faster.** It now runs at 512×512, the size it was trained at, without the SAM encoder (the publisher's own zero-input method). On CPU a page takes about 1.2 s instead of 4.5 s. `v6_sam_encoder.onnx` is no longer needed (leaving it in place is fine). Colors differ slightly from before; please tell us if something looks off.
- Pages get their color sooner after a turn: V6 pre/post-processing, cover color matching and placing prefetched pages now use several CPU cores, and a page colored before shows its color at once instead of waiting for the motion analysis of the previous page.
- Fixed the motion analysis running twice on the same page, which could leave the progress gauge near 95% for a long time (a page turn during the analysis threw the finished result away).
- The light (CPU) motion analysis may now use up to 8 CPU threads instead of 4 (at most half the logical cores). High quality (GPU) stays at 4.
- Light (CPU) and high-quality (GPU) motion now start with body movement first and add expressions and sound effects afterwards, so pages begin to move sooner after a turn.
- The light expression model is now wd-convnext-tagger-v3 (INT8): about the same tags, about twice as fast.
- After the calling app (NeeView etc.) closes, ComiColorMate now exits within 2 seconds instead of staying until a running motion analysis finished.
- When the GPU is reset (driver timeout, resume from sleep etc.), the motion analysis no longer carries on with the full-size models on the CPU: that page's analysis stops and the next page starts on a fresh GPU session. Coloring rebuilds its GPU session too before carrying on.
- NeeView prefetch can now cover 2, 4, 8 or 32 pages, chosen on the settings' Setup tab (4 by default). The next pages' **motion is analysed ahead too**, so a page moves as soon as it is turned to. If NeeView's script is an old version, the same tab says so in red: press "Register…" there again.
- Includes the v0.4.0fix1 fixes below.

### What's new in v0.4.0

- **v0.4.0fix1 (2026-12-14):** Fixed motion that looked like flashing. Characters no longer snap back to their rest pose for a frame while the screen redraws, fast shakes are slower and smoother, and each frame draws faster.
- **A light CPU animation mode is bundled**, so panels move without the GPU pack. The default engine is Auto: high quality (GPU) when the GPU pack and a GPU are available, light otherwise. Both run the same analysis inside the app (no Python), so detection tuning, Auto, expressions and sound effects work in either.
- Settings are in **one small window** (right-click the dog icon → Settings…). It can stay open while you read, changes apply at once, and its position is remembered.
- The interface is in **Japanese, English and Simplified Chinese**. It follows the Windows display language, and you can switch it under "言語 / Language / 语言" in the tray menu.
- head_slide, shaft_bob and hip_bob_aggressive each have Auto / On / Off and a size (small / normal / large), with a short description of what moves.
- When you move a detection slider (light mode only), faint boxes show for a few seconds where people were found, with their scores and H/S/P marks, then fade out.
- Cover color matching now works with **every coloring model** (ColorUNet, Manga Light Colorizer V6, lookx2 and Sana).
- A small gauge with numbers appears at the top right of the reader while coloring or analysis runs.
- Save GIF on the This title tab records the page on screen, colors and motion included, as a six-second GIF in `Videos\ComiColorMate`. No FFmpeg is needed, and it works with any supported viewer or browser.
- If you prefer the previous motion, keep using v0.3.16 (your `ComiColorMate-data` folder works with both).

### Getting started

1. Extract the ZIP and run `ComiColorMate.exe`. A dog icon appears in the notification area. Keep the `motion-lite` folder next to the EXE.
2. Open a black-and-white page in NeeView or a supported browser. It is colored and its panels move. No internet connection is needed.
3. For finer GPU motion, download the GPU pack on the Setup tab in Settings, then choose your GPU under GPU / CPU on the Coloring tab.
4. For AI generation, download the AI generation pack (about 11.4 GB) on the Setup tab in Settings, then turn it on in "AI generation and make-ahead…" in the notification area menu. It needs a GPU with 13 GB or more of dedicated VRAM. The AI (Index-AniSora) makes the moving parts in the background; finished parts are saved and show at once next time. The same window can also make them ahead for the books in a folder.

Color and animation are turned on or off for all books at once. To skip one book, tick "Don't color this title" or "Don't animate this title" on the This title tab in Settings.

### Controls

| Action | How |
| --- | --- |
| Turn color on or off | `Ctrl + Alt + C`, or right-click the icon → Auto color |
| Settings (this title, motion, coloring, AI, make ahead, setup, data) | Left-click the icon (or right-click → Settings…) |
| Language | Right-click the icon → 言語 / Language / 语言 |
| Follow another viewer, or stop following it | Bring its window to the front and press `Ctrl + Alt + Shift + C` |
| Save the page on screen as a GIF | This title tab in Settings → Save GIF |
| Clear saved data | The Saved data tab in Settings |
| Exit | Right-click the icon → Exit |

To add page turning, the menu, prefetch and GIF recording to NeeView, use Register… on the Setup tab. See the bundled `はじめに.html` (Japanese, English and Chinese) and the [detailed guide (Japanese)](docs/details-ja.md).

## 简体中文

ComiColorMate 为在 NeeView、Chrome、Edge、Firefox 中打开的黑白漫画加上保留原有线条和明暗的淡色，并让分格中的人物和拟声词动起来。这是 Windows x64 便携版应用。所有处理都在本机完成，不会修改原文件。

### v0.5.1 更新内容

- 可在0–100%之间调整生成强度和表情指示，并保存、共享自己的预设。可以按页或按书指定仅脸部或脸部和身体；可选的自定义提示词需要额外配置。[调整说明](docs/animation-tuning.md)

- AI 动画补全改为两步生成，保留原有动作，并改善眨眼和嘴部动作。
- 生成时显示已完成部分（如 1/3）。手动重新生成时，全部部分就绪后才替换当前动画。
- 在同一次运行中以相同尺寸返回近期页面时，可以复用已合成的动画。
- **更新：** 退出程序后，将此 ZIP 解压覆盖到原文件夹即可，不需要重新下载已安装的 AniSora 模型。原有缓存仍可使用；手动重新生成仅预览当前页面。

### v0.5.0 更新内容

- **v0.5.0fix1（2026-12-20）：** 修复了设置窗口中"hip_bob_aggressive"和"显示语言"下拉列表显示为空的问题（与其他项目的内部编号重复）。
- **新增 AI 生成补全（需另行下载，需要专用显存 13GB 以上的 GPU）。** AI（Index-AniSora V3.1）会在后台重新生成当前页面的动作部件并叠加显示。不使用 Python，全部在本机运行。在设置的"安装"标签页下载 AI 生成补全包（约 11.4 GB），再在通知区域菜单的"AI生成补全・预先生成…"中开启。
  - 可选择"身体和脸"或"仅脸部"。在 RX 6950 XT 上每个部件约需 60～75 秒。也可选择"GPU节制（50%）"。
  - AI 使用 GPU 期间，画面的动画会暂停。
  - 完成的部件按页面保存，下次立即显示（最多 100GB，从最旧的开始自动删除）。
  - 开启"2倍速播放（适合动作场景）"后，AI 部件会在相同时间内播放两次（不会重新生成）。
  - **这是试验性的体验功能。** 保存方式在今后的版本中可能改变，届时预先生成的部件可能无法再使用，需要重新生成。
  - 需求和问题请尽量写在 [GitHub Issues](https://github.com/zufall-upon/ComiColorMate/issues)（需要 GitHub 账号）。
- **AI 生成补全・预先生成窗口**：由于 AI 生成补全非常耗时（几百个画面可能需要十几个小时），可为文件夹中的书批量预先生成（子文件夹选项、暂停・继续・停止、进度显示）。关闭 NeeView 后也会继续。阅读期间会等待，在 NeeView 最小化或 5 分钟无操作时生成（开启"阅读时也生成"后阅读期间也会继续）。预读页面的部件也按同样的条件在后台生成。AI 无法运行时（没有包、显存不足等）会显示原因。
- 缩小了设置窗口（标签页可滚动），AI 相关项目移到了 AI 生成补全窗口。
- 推理设备的"自动"现在优先使用任何内置 GPU（不限于 Radeon 780M），并跳过旧的 Intel UHD / HD Graphics。
- 追加的模型（lookx2、Manga Light Colorizer V6）放在 `models` 文件夹中的任意位置都能找到。
- 修正了 v0.4.1 中 exe 文件信息的版本仍显示为 0.4.0 的问题。

### v0.4.1 更新内容

- **加快了 Manga Light Colorizer V6（手动导入）。** 现在以训练时的 512×512 推理，并且不使用 SAM 编码器（发布者推理代码中用零代替 SAM 的方式）。CPU 上每页约 4.5 秒→约 1.2 秒。不再需要 `v6_sam_encoder.onnx`（保留也没问题）。颜色会与之前略有不同，如有在意之处请告诉我们。
- 缩短了翻页后到上色的时间（着色前后处理、封面配色、预读页面的贴合改为多核处理；回到已上色的页面时，不再等待上一页的动作分析，立即显示颜色）。
- 修复了同一页的动作分析会运行两次、进度条看起来长时间停在 95% 附近的问题（分析中切换页面时，已完成的结果被丢弃了）。
- 轻量（CPU）动作分析使用的 CPU 线程上限由 4 提高到 8（最多为逻辑核心数的一半）。高画质（GPU）仍为 4。
- 轻量（CPU）和高画质（GPU）动作都改为先加上身体动作，表情和拟声词随后补上，翻页后更快开始动。
- 轻量表情模型改为 wd-convnext-tagger-v3（INT8）：判定基本相同，表情分析约快一倍。
- 调用方（NeeView 等）关闭后，ComiColorMate 会在 2 秒内退出，不再等正在运行的动作分析结束。
- GPU 被重置时（驱动无响应、从睡眠恢复等），动作分析不再用大模型在 CPU 上继续，而是停止本页分析，从下一页起重新建立 GPU 会话。上色也会先在 GPU 上重建后继续。
- NeeView 预读页数可在设置的“安装”选项卡中选择 2、4、8 或 32 页（默认 4 页）。后续页面的**动作也会提前分析**，翻到即动。若 NeeView 脚本是旧版本，同一选项卡会以红字提示，请再次点击“注册…”。
- 包含下面 v0.4.0fix1 的修复。

### v0.4.0 更新内容

- **v0.4.0fix1（2026-12-14）：** 修复了动作看起来像闪烁的问题。重绘时人物不再瞬间回到原来的姿势，细小的抖动变得更慢、更平滑，每帧的绘制也更轻。
- **内置轻量动画（CPU）**，无需 GPU 包也能让分格动起来。方式默认为"自动"：有 GPU 包和 GPU 时使用高质量（GPU），否则使用轻量。两者都在应用内进行相同的分析（无需 Python），检测调整、自动、表情和拟声词在两种方式下都有效。
- 设置集中到**一个小设置窗口**（右键单击小狗图标 →"设置…"）。窗口打开时也能继续使用，修改立即生效，窗口位置会被记住。
- 界面支持**日语、English、简体中文**。默认跟随 Windows 显示语言，也可以在托盘菜单的"言語 / Language / 语言"中切换。
- head_slide、shaft_bob、hip_bob_aggressive 可分别选择 自动／开／关 和幅度（小／中／大），每项下方有说明。
- 移动检测调整的滑块时（仅轻量），画面上会淡淡显示几秒人物的判定（框、可信度、H/S/P 的 ○×），然后自动消失。
- 封面配色匹配现在适用于**所有上色模型**（ColorUNet、Manga Light Colorizer V6、lookx2、Sana）。
- 上色或分析进行中时，阅读画面右上角会显示小进度条和数字。
- 在设置的"此作品"标签页按"保存 GIF"，可把正在阅读的页面连同上色和动画保存为 6 秒 GIF（"视频"中的 `ComiColorMate`）。无需 FFmpeg，NeeView 以外的阅读器和浏览器也能用。
- 如果更喜欢之前的动画，请继续使用 v0.3.16（`ComiColorMate-data` 文件夹两个版本都能用）。

### 使用方法

1. 解压 ZIP 并运行 `ComiColorMate.exe`。通知区域会出现小狗图标。请把 `motion-lite` 文件夹保留在 exe 旁边。
2. 在 NeeView 或支持的浏览器中打开黑白页面，即可上色并让分格动起来。无需联网。
3. 想用 GPU 获得更细致的动画时，在设置的"安装"标签页下载 GPU 包，再在"上色"标签页的"使用的GPU/CPU"中选择 GPU。
4. 使用 AI 生成补全时，在设置的"安装"标签页下载 AI 生成补全包（约 11.4 GB），再在通知区域菜单的"AI生成补全・预先生成…"中开启。需要专用显存 13GB 以上的 GPU。AI（Index-AniSora）会在后台生成动作部件，完成后会保存，下次立即显示。在同一窗口中还可以为文件夹中的书预先生成。

上色和动画的开关对所有作品通用。只想停用某部作品时，在设置的"此作品"标签页中勾选"此作品不上色"或"此作品不播放动画"。

### 主要操作

| 操作 | 方法 |
| --- | --- |
| 开启或关闭上色 | `Ctrl + Alt + C`，或右键单击图标 →"自动上色" |
| 设置（此作品、动画、上色、AI生成、预先生成、安装、数据） | 左键单击图标（或右键单击 →"设置…"） |
| 显示语言 | 右键单击图标 →"言語 / Language / 语言" |
| 跟随或取消跟随其他阅读器 | 将其窗口置于前台并按 `Ctrl + Alt + Shift + C` |
| 将正在阅读的页面保存为 GIF | 设置的"此作品"标签页 →"保存 GIF" |
| 删除保存数据 | 设置的"保存数据"标签页 |
| 退出 | 右键单击图标 →"退出" |

如需在 NeeView 中注册翻页、菜单、预读和 GIF 录制，请使用设置"安装"标签页中的"注册…"。详见附带的 `はじめに.html`（日语、英语、中文）和[详细说明（日语）](docs/details-ja.md)。

## 作例 / Examples / 示例

### オリジナル漫画『鉢植えの新入り』 / Original manga "The New Arrival in a Pot" / 原创漫画《花盆里的新来客》

![花屋の店員と植木鉢の子猫。左は着色オフ、右は標準モデルで濃さ80% / A florist and a kitten in a flowerpot. Left: color off. Right: the default model at 80% strength](docs/flower-shop-80.jpg)

Chromeで表示し、標準モデルの濃さを80%にした実画面です。白黒原稿はこの作例用にAIで生成しました。 / A real screen in Chrome with the default model at 80% strength. The black-and-white page was generated with AI for this example. / 在 Chrome 中以默认模型 80% 浓度显示的实际画面。黑白原稿为此示例由 AI 生成。
[白黒原稿 / Original page (PNG)](docs/flower-shop-page.png) · [Sanaで着色 / Colored with Sana](docs/flower-shop-sana-80.jpg) · [白黒のまま動かす / Animation without color (GIF)](docs/animation-original.gif)

![同じページをAI生成補完で動かしたNeeViewの画面 / The same page in NeeView with AI generation on / 同一页面在 NeeView 中开启 AI 生成补全后的画面](docs/ai-generation-demo.gif)

AI生成補完をオンにしてNeeViewで表示した実画面から、ページ部分を切り出しました。店員と子猫の動きはAI（Index-AniSora）が作ったものです。 / A real NeeView screen with AI generation on, cropped to the page. The AI (Index-AniSora) made the florist's and the kitten's motion. / 从开启 AI 生成补全后在 NeeView 中显示的实际画面裁剪出页面部分。店员和小猫的动作由 AI（Index-AniSora）生成。

![AI生成補完・作り置きの画面。334画面で残り約1002分と表示 / The AI generation and make-ahead window showing about 1002 minutes left for 334 screens / AI 生成补全・预先生成窗口，334 个画面显示剩余约 1002 分钟](docs/ai-window.png)

AI生成補完はとても時間がかかります。この例では、フォルダーの334画面を作り置きするのに、残り約1002分（約17時間、目安）と表示されています（RX 6950 XT）。フォルダー名は伏せています。 / AI generation is very slow. Here, making 334 screens of a folder ahead shows about 1002 minutes (about 17 hours, an estimate) left on an RX 6950 XT. The folder name is hidden. / AI 生成补全非常耗时。此例中为文件夹预先生成 334 个画面，显示剩余约 1002 分钟（约 17 小时，估计值，RX 6950 XT）。文件夹名已隐去。

### 葛飾北斎『北斎漫画』 / Katsushika Hokusai, *Hokusai Manga* / 葛饰北斋《北斋漫画》

![葛飾北斎の描いた旅人と馬。左は着色オフ、右は標準モデルの着色を45%重ねた画面 / A traveler and a horse by Hokusai. Left: color off. Right: the default model at 45% strength](docs/hokusai-comparison.jpg)

原画像はメトロポリタン美術館のオープンアクセス資料です。 / The source image is from The Metropolitan Museum of Art Open Access (CC0, Rogers Fund, 1931, JIB81.1). / 原图来自大都会艺术博物馆开放获取资料（CC0）。
[作品と原画像 / Artwork](https://www.metmuseum.org/art/collection/search/57679) · [利用条件 / Terms](https://www.metmuseum.org/about-the-met/policies-and-documents/open-access)

## ライセンス / License / 许可

ComiColorMateの自作コードはMITライセンスです。モデルと外部ライブラリには各配布元の条件が適用されます。 / ComiColorMate's own code is under the MIT License. Models and third-party libraries follow their own terms. / ComiColorMate 自身的代码采用 MIT 许可。模型和第三方库遵循各自的条款。
[MITライセンス / MIT License](LICENSE) · [Sanaモデルの表記 / Sana model notice](tools/sana-NOTICE.txt) · [AI生成補完パック（Index-AniSora・Wan2.1、Apache 2.0）の表記 / AI generation pack notice (Index-AniSora, Wan2.1, Apache 2.0)](third-party/AniSora-NOTICE.txt)
