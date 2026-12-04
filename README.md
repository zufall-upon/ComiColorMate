# ComiColorMate

NeeView・Chrome・Edge・Firefoxで白黒漫画を開くと、元の明るさと線を生かした淡い色がつきます。Windows x64用のポータブルアプリです。着色は手元のPCで実行し、原本への書き込みはありません。

**[Windows x64 ポータブル版 v0.2.0 をダウンロード](https://github.com/zufall-upon/ComiColorMate/releases/download/v0.2.0/ComiColorMate-v0.2.0-windows-x64.zip)**

標準のColorUNetとSana Manga Coloringを同梱しています。ZIPをすべて展開すると、どちらのモデルもオフラインで使えます。

## 着色の例

### オリジナル漫画『鉢植えの新入り』

![花屋の店員と植木鉢の子猫。左は着色オフ、右は標準のColorUNetで濃さ80%を選んだ同じページの実画面](docs/flower-shop-80.jpg)

花屋の店先を描いた4コマです。Chromeで同じページを開き、トレイで「着色の濃さ」を80%にして撮影しました。表紙を参照せず、標準のColorUNetが葉や子猫、人物の肌の色を推定しています。白黒原稿はこの作例用にAIで生成しました。[v0.1での45%表示を見る](docs/flower-shop-comparison.jpg) · [白黒原稿を開く（PNG）](docs/flower-shop-page.png)

### 葛飾北斎『北斎漫画』

![葛飾北斎の描いた旅人と馬。左は着色オフ、右は標準モデルの着色を45%重ねた画面](docs/hokusai-comparison.jpg)

葛飾北斎『北斎漫画』初編の一図を白黒で表示し、同じ画面で着色を切り替えました。右は表紙の参照なしで標準モデルが推定した色です。原画像はメトロポリタン美術館のオープンアクセス資料です（CC0、Rogers Fund, 1931、JIB81.1）。[作品と原画像](https://www.metmuseum.org/art/collection/search/57679) · [画像の利用条件](https://www.metmuseum.org/about-the-met/policies-and-documents/open-access)

## 読み始める

1. リリースのZIPを、書き込み可能なフォルダーに展開します。画像付きの操作案内は、同梱の `はじめに.html` で開けます。
2. `ComiColorMate-data` をEXEの隣に置いたまま、EXEをダブルクリックします。初回に約152 MiBの標準モデルと実行用ファイルを追加で展開し、通知領域に常駐します。
3. NeeViewまたは対応ブラウザを手前にして読みます。白黒ページが静止してから着色を開始します。NeeViewでColorUNetを選んでカラーの表紙や口絵を表示すると、その色を以後のページの参考にします。

推論またはキャッシュの読み出しが終わると、選んだフェード時間（初期設定は0.375秒）をかけて、選んだ濃さまで色が浮かびます。ページをめくると前の色が消えます。トレイの右クリックメニューでは、有効な項目の左にチェックがつきます。

NeeViewでColorUNetがカラー原稿の配色を取り込んでいる間、ウィンドウの縁にミントから薄紫、杏色へ移る細い枠が出ます。保存が終わると枠がすっと消えます。すでに記憶した同じ配色を使うときや、配色参照を使わないSanaでは表示されません。

| 操作 | 方法 |
| --- | --- |
| 着色を一時停止・再開 | `Ctrl + Alt + C` または通知領域のアイコンを左クリック |
| 別のビューアを対象にする・解除する | 対象のウィンドウを手前にして `Ctrl + Alt + Shift + C`。同じ操作で解除 |
| トレイから別のビューアを指定 | ビューアを一度手前にしてから、通知領域のアイコンを右クリックし「直前のウィンドウを対象にする」を選ぶ。もう一度選ぶと解除 |
| 推論に使うCPU・GPUを選択 | 通知領域のアイコンを右クリックし「推論デバイス」を開く。チェックが現在の設定。選択は次回起動にも引き継がれます |
| ブラウザ着色を切り替える | トレイの「ブラウザの白黒ページを着色」。初期設定はオンで、選択を記憶します |
| 着色モデルを選ぶ | トレイの「着色モデル」を開きます。左のチェックが現在のモデルで、次回起動にも引き継がれます |
| 着色の濃さを変える | 「着色の濃さ」から45%（初期値）・80%・100%を選びます。選択を記憶し、キャッシュにある同じページでも濃さを変えられます |
| 色が浮かぶ速さを選ぶ | 通知領域の犬アイコンを右クリックし、「フェード時間」で0.375秒か0.188秒を選ぶ。左にチェックがつき、次回起動にも引き継がれます |
| アプリを終了 | 通知領域のアイコンを右クリックし「終了」を選ぶ |

Chrome・Edge・Firefoxでは前面のウィンドウに表示された白黒の領域が対象です。拡張機能は不要です。スクロールして画面が静止すると着色し直します。掲示板の濃い背景や黒いビューア枠がある場合、表示中の大きな白黒画像を1つ検出して、その範囲に着色します。元から色のある部分は原稿の色を使います。境界が判別できない場合は従来の本文範囲の推定を使います。ブラウザでは表示中の画面から配色を推定します。

## 表紙を開かずに色を参照する

NeeView 46のイベントスクリプトを一度設定すると、作品の途中から読み始めても、ComiColorMateが本の保存場所からカラー表紙を探せます。通常の画面着色はEXEを起動するだけで使えます。

1. NeeViewの設定で「スクリプト」→「スクリプトを使用する」を有効にし、「スクリプト フォルダーの場所」を開きます。
2. 初回起動時に展開された `ComiColorMate-data\runtime-0.1\neeview\OnBookLoaded.nvjs` をそのフォルダーにコピーします。すでに同名のイベントを使っている場合は、同梱ファイルを `ComiColorMateBook.nvjs` に改名してコピーし、既存の `OnBookLoaded.nvjs` の末尾に `include("ComiColorMateBook.nvjs");` を追記します。
3. NeeViewで本を開き直します。対象はZIP・CBZ・画像フォルダーです。JPEG・PNG・WebPのうち、`cover` や `表紙` を含む候補、続いて先頭付近の画像を調べ、色のあるものを採用します。

スクリプトは本を開いた時だけWindows PowerShellを使い、作品パスを一時フォルダー内の小さなファイルに渡します。画面から取り込んだカラー原稿も参照に使います。表紙と登場人物の色の対応はモデルの推定です。表紙情報が得られない本では、白黒画像だけで色を推定します。 [NeeView 46のスクリプトマニュアル](https://neelabo.github.io/NeeView/ja-jp/script-manual.html)

## 推論と保存場所

標準の着色モデルは参照画像対応のColorUNet-Manga-61M（FP16）です。本ごとにカラー原稿の特徴量を保存します。「自動」はRadeon 780Mを優先し、使用できない場合はCPUで推論します。GPU名を選ぶと、そのGPUでDirectMLを試します。CPU推論は最大4スレッドです。キャッシュ済みのページは、デバイスを切り替えた後もすぐに復元できます。トレイアイコンにマウスを置くと、待機・処理中・着色表示中の状態を確認できます。 [モデルカード](https://huggingface.co/PianoNic/ColorUNet-Manga-61M)

追加のlookx2/manga-colorization（INT8）は長辺576ピクセルで色を推定します。このモデルを自分で入手した場合は、次の表の場所に置いてアプリを再起動すると、トレイの「着色モデル」から選べます。[追加モデルの配布元](https://huggingface.co/lookx2/manga-colorization)

### Sanaで彩度や配色を選ぶ

Sana Manga Coloringは漫画用の拡散モデルです。ポータブルZIPにはDirectML対応のモデル（展開後約2.7 GB）が入っています。ソースからビルドする場合は、次のコマンドでビルド先にモデルを追加できます。スクリプトが取得したモデルとDirectML用に調整したグラフのSHA-256を照合します。

```powershell
.\tools\install-sana.ps1 -Destination '.\dist\ComiColorMate-data\models\sana-4ce79a1-dml'
```

アプリを起動し直し、犬アイコンを右クリックして「着色モデル」→「Sana Manga Coloring」→「このモデルを使う」を選びます。同じメニューで **雰囲気・時間帯・光・彩度・配色** を指定できます。初期値は彩度「鮮やか」、ほかは「おまかせ」です。設定を変えたページはその組み合わせで着色し、以前の設定に戻すと対応するキャッシュを使えます。Sana全体で最近の32画面を保存します。

「推論デバイス」でGPUを指定するとDirectMLを使い、実行できない場合はCPUに切り替えます。Sanaは1ページにつき20ステップを計算します。初回と入力サイズが変わったときはGPU用の準備時間が加わります。[Sanaのモデルカード](https://huggingface.co/masterofaudio2077/sana-manga-coloring) · [ONNX INT8版](https://huggingface.co/masterofaudio2077/sana-manga-coloring-onnx-int8)

上の花屋の漫画（720×1080、1ページ）で、キャッシュを使わずに同じ設定で測ると、モデルの準備後の推論はRadeon RX 6950 XTで4.25秒、CPUで83.89秒でした。この測定では初回のGPU準備に別途7.25秒かかりました。

同じ原稿で、Sanaの彩度を「鮮やか」、配色を「明るい原色」、着色の濃さを80%にすると、花や店先が朱色に染まりました。[Sanaの実画面を見る](docs/flower-shop-sana-80.jpg)

| EXEの隣の `ComiColorMate-data` 内 | 内容 |
| --- | --- |
| `ComiColorMate.sqlite3` | 作品別の参照特徴量と着色済みページのキャッシュ。モデル別に最近使った32画面。見開きは1画面。JPEG品質90、1件最大2 MiBで、大きすぎる場合は縮小保存。旧版の画像を初回に圧縮し、空き領域を回収します |
| `models\manga-colorizer-int8.onnx` | 追加モデル。SHA-256は `cbf5f19c289107f37de2add52b03c6ed713800a33ac2baf80ad3188c22c152f3` |
| `ComiColorMate.log` | 実際に使った推論デバイス、処理時間、エラー |
| `runtime-0.1\` | 同梱モデル、推論用DLL、NeeView用スクリプト、第三者ライセンス |

表示が黒くなる、あるいは着色されないビューアでは、まずNeeViewの通常ウィンドウで確認してください。画面取得の互換性はビューアと描画方式に依存します。NeeView以外では作品名を判別できない場合があり、タブやタイトル変更後の表紙情報の再利用は限定されます。

## 自己診断とCPU指定

アプリをいったん終了し、EXEのフォルダーでPowerShellを開いて実行します。

```powershell
Start-Process .\ComiColorMate.exe -ArgumentList '--self-test' -Wait
Get-Content .\ComiColorMate-data\self-test.txt -Encoding UTF8
```

`PASS` は合成画像の参照抽出、着色、SQLiteへの書き込みと再読込が通ったことを示します。実際のNeeViewの画面取得やオーバーレイは本を開いて確認できます。CPUだけで推論したい時は `ComiColorMate.exe --cpu` で起動します。自己診断にも `--cpu` を併用できます。

表示を診断するときは、アプリを終了して `ComiColorMate.exe --verify-display` で起動すると、デスクトップのスクリーンショットに着色レイヤーを含められます。通常起動に戻すと、着色レイヤーは再び画面キャプチャから除外されます。

## ソースからビルドする

Windows x64、Rust 1.85.1以降のMSVCツールチェーン、Visual Studio Build Toolsの「C++ によるデスクトップ開発」とWindows SDKを用意します。ソースフォルダーのPowerShellで次を実行します。

```powershell
rustup target add x86_64-pc-windows-msvc
.\build.ps1
```

初回は `tools\models.ps1` がモデル・DLLを取得し、SHA-256を照合します。配布ZIPの `ComiColorMate.exe` を `build.ps1` と同じ場所に置いておけば、そこから同梱資材を展開できます。Cargoの依存パッケージを初めて取得する場合はネット接続が必要です。ロックファイルに固定した依存関係でビルドし、`--prepare-only` で同梱リソースの展開を検査します。完成した単体EXEは `dist\ComiColorMate.exe` にあります。外部資材を再取得・検証するには `.\build.ps1 -RefreshAssets` を使います。

Rustと関連ライブラリの表記は `third-party\Rust-NOTICES.txt` にあります。モデル、ONNX Runtime、DirectML、Visual C++ランタイムを含む全表記は起動後の `ComiColorMate-data\runtime-0.1\licenses\` で確認できます。

## ライセンス

ComiColorMateの自作コードはMITライセンスです。著作権表示とライセンス本文を添えて、利用・改変・再配布できます。[MITライセンス全文](LICENSE)

モデルと外部ライブラリには各配布元の条件が適用されます。SanaのONNXモデルはApache-2.0で、導入先に配布元とグラフの変更内容を記載した `sana-NOTICE.txt` が入ります。作例画像の出典は「着色の例」に記載しています。[Sanaモデルの表記](tools/sana-NOTICE.txt)
