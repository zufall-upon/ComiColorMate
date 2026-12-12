# ComiColorMate — 読んでいる漫画のコマをAIで動かすWindowsアプリ

[日本語](#日本語) | [English](#english)

![オリジナル漫画『鉢植えの新入り』をNeeViewで開いたときのアニメーション / Animation of the original manga "The New Arrival in a Pot" in NeeView](docs/animation-demo.gif)

**Windows x64 ポータブル版 / Portable downloads · v0.3.16**

- [通常版（着色） / Standard · 141 MB](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.3.16/ComiColorMate-v0.3.16-windows-x64.zip)
- [GPUアニメ同梱版 / GPU animation + coloring · 1.12 GB](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.3.16/ComiColorMate-v0.3.16-windows-x64-motion.zip)


## 日本語

NeeView・Chrome・Edge・Firefoxで開いた白黒漫画に、元の線と明るさを生かした淡い色をつけ、コマの人物や擬音を動かします。Windows x64用のポータブルアプリです。処理はすべて手元のPCで行い、原本は書き換えません。

### 使い方

1. ZIPを展開して `ComiColorMate.exe` を起動します。通知領域に犬のアイコンが出ます。
2. NeeViewか対応ブラウザで白黒ページを開くと色がつきます。標準の着色モデルは同梱済みで、オフラインで使えます。
3. コマを動かすには、通常版ではアイコンを右クリックして「アニメーション用モデルをダウンロード」を選びます（約1.12 GB、導入時に約3 GBの空きが必要）。GPUアニメ同梱版ではこのダウンロードを省けます。「推論デバイス」でGPUを選び、「アニメーション」をオンにします。

着色とアニメーションのオン・オフは作品ごとに保存されます。

### NeeViewでGIF録画

通常版・GPUアニメ同梱版のどちらにも録画ツールが入っています。`Install-NeeView.cmd` で登録し、NeeViewのスクリプトを有効にします。以前に登録した方も再登録してください。コマンド設定で「GIF」を検索し、録画用のキーを割り当てます。

ComiColorMateを起動し、録りたいページを手前にしてキーを押すと、**6秒間のループGIF** を「ビデオ」内の `ComiColorMate` に保存します。初回は必要に応じて [FFmpeg](https://ffmpeg.org/download.html#build-windows) の `ffmpeg.exe` を選び、録画用の再起動を許可します。通知などの映り込みにご注意ください。[録画の手順と注意点](docs/details-ja.md#neeviewでgifを録画する)

### 旧版からの更新

ComiColorMateを終了し、v0.3.16の通常版ZIPの中身を、普段の `ComiColorMate.exe` があるフォルダーに上書きコピーします。**v0.3.14・v0.3.15の動きのパックはそのまま使えます。** それ以前のパックをお使いの方は、起動後にトレイの「アニメーション用モデルをダウンロード」で更新してください。作品ごとの設定と着色キャッシュは引き継がれます。以前の版で保存した動きは、次にページを開いたときに作り直します。[オフラインでの更新手順](docs/details-ja.md#旧版から更新する)

### 主な操作

| 操作 | 方法 |
| --- | --- |
| 着色のオン・オフ | `Ctrl + Alt + C`、またはアイコンを左クリック |
| 設定（モデル・GPU・濃さ・動きなど） | アイコンを右クリック |
| 別のビューアを対象にする・解除する | そのウィンドウを手前にして `Ctrl + Alt + Shift + C` |
| 着色とアニメのキャッシュを消す | 「データ管理 → キャッシュ削除」で「個別」か「全体」を選び、対象を確認 |
| 終了 | アイコンを右クリックして「終了」 |

**NeeViewから操作するには**、本体または追加ZIPの `Install-NeeView.cmd` を開き、普段使う `ComiColorMate.exe` を選んで「登録する」を押します。NeeViewの設定でスクリプトを有効にし、本を開くかページをめくってください。NeeView 46.3では **「ファイル → 外部アプリで開く」** に「ComiColorMate 再開」「一時停止」「終了」が並びます。40.8ではコマンド設定からキーを割り当てられます。ページの先読みも一緒に設定されます。[NeeView用の追加ZIP](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.3.16/ComiColorMate-v0.3.16-NeeView-Setup.zip) · [詳しい設定手順](neeview-scripts/README.txt)

追加の着色モデル（Sana Manga Coloring）、表紙の色の参照、保存場所、自己診断、ビルド方法は [詳しい説明](docs/details-ja.md) にあります。

## English

ComiColorMate adds soft colors to black-and-white manga in NeeView, Chrome, Edge and Firefox while keeping the original lines and shading, and it animates characters and sound effects in the panels. It is a portable app for Windows x64. Everything runs on your PC, and your files are never changed.

### Getting started

1. Extract the ZIP and run `ComiColorMate.exe`. A dog icon appears in the notification area.
2. Open a black-and-white page in NeeView or a supported browser to color it. The default coloring model is built in and works offline.
3. To animate panels with the standard edition, right-click the tray icon and choose "Download the animation model" (about 1.12 GB, with about 3 GB of free space needed). The GPU animation edition already includes it. Choose your GPU under "Inference device" and turn on "Animation".

Color and animation are turned on or off for each book separately, and the choice is remembered.

### Updating an existing installation

Exit ComiColorMate and copy the contents of the v0.3.16 standard ZIP over your existing installation. **An installed v0.3.14 or v0.3.15 motion pack works with the new EXE.** For older packs, start the app and choose “Download the animation model” from the tray menu. Your book settings and coloring cache carry over. The app recalculates older animation plans as you revisit each page. For an offline pack update, place the v0.3.16 GPU animation ZIP beside the EXE and run `Install-Motion.cmd` before starting the app.

### Record a GIF in NeeView

Both portable ZIPs include the recorder. Run `Install-NeeView.cmd` again if you already use the integration. Enable scripts in NeeView, search for “GIF” in Command Settings and assign a shortcut. Start ComiColorMate, keep the page in front, then press the shortcut. Select [ffmpeg.exe](https://ffmpeg.org/download.html#build-windows) if prompted and confirm the restart for recording. FFmpeg is a separate download.

The recorder saves a six-second loop in `Videos/ComiColorMate`. Notifications or windows over the page may appear in the GIF. Other screen recorders can also capture the effects until you restart ComiColorMate normally.

### Controls

| Action | How |
| --- | --- |
| Turn color on or off | `Ctrl + Alt + C`, or left-click the icon |
| Settings (model, GPU, strength, motion and more) | Right-click the icon |
| Follow another viewer, or stop following it | Bring its window to the front and press `Ctrl + Alt + Shift + C` |
| Clear coloring and animation caches | Data management → Clear cache → This title or All titles, then confirm |
| Exit | Right-click the icon and choose "Exit" |

**To control ComiColorMate from NeeView**, open the bundled `Install-NeeView.cmd`, select your usual `ComiColorMate.exe` and click Install. Enable scripts in NeeView settings, then open a book or turn a page. In 46.3, the File menu’s external-app submenu gains three entries labeled 再開 (Resume), 一時停止 (Pause) and 終了 (Quit). In 40.8, assign shortcuts in Command Settings. The installer also sets up page prefetch. [Download the NeeView add-on](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.3.16/ComiColorMate-v0.3.16-NeeView-Setup.zip)

For optional coloring models, cover colors, data locations, the self-test and building from source, see the [detailed guide (Japanese)](docs/details-ja.md).

## 作例 / Examples

### オリジナル漫画『鉢植えの新入り』 / Original manga "The New Arrival in a Pot"

![花屋の店員と植木鉢の子猫。左は着色オフ、右は標準モデルで濃さ80% / A florist and a kitten in a flowerpot. Left: color off. Right: the default model at 80% strength](docs/flower-shop-80.jpg)

Chromeで表示し、標準モデルの濃さを80%にした実画面です。白黒原稿はこの作例用にAIで生成しました。 / A real screen in Chrome with the default model at 80% strength. The black-and-white page was generated with AI for this example.
[白黒原稿 / Original page (PNG)](docs/flower-shop-page.png) · [Sanaで着色 / Colored with Sana](docs/flower-shop-sana-80.jpg) · [白黒のまま動かす / Animation without color (GIF)](docs/animation-original.gif)

### 葛飾北斎『北斎漫画』 / Katsushika Hokusai, *Hokusai Manga*

![葛飾北斎の描いた旅人と馬。左は着色オフ、右は標準モデルの着色を45%重ねた画面 / A traveler and a horse by Hokusai. Left: color off. Right: the default model at 45% strength](docs/hokusai-comparison.jpg)

原画像はメトロポリタン美術館のオープンアクセス資料です。 / The source image is from The Metropolitan Museum of Art Open Access (CC0, Rogers Fund, 1931, JIB81.1).
[作品と原画像 / Artwork](https://www.metmuseum.org/art/collection/search/57679) · [利用条件 / Terms](https://www.metmuseum.org/about-the-met/policies-and-documents/open-access)

## ライセンス / License

ComiColorMateの自作コードはMITライセンスです。モデルと外部ライブラリには各配布元の条件が適用されます。 / ComiColorMate's own code is under the MIT License. Models and third-party libraries follow their own terms.
[MITライセンス / MIT License](LICENSE) · [Sanaモデルの表記 / Sana model notice](tools/sana-NOTICE.txt)
