NeeView から ComiColorMate を操作するスクリプト

かんたん登録（ComiColorMate v0.3.16）
1. 本体または追加ZIPをすべて展開し、Install-NeeView.cmd をダブルクリックします。
2. 普段使う ComiColorMate.exe を選びます。NeeViewのスクリプトフォルダーを確認し、「登録する」を押します。
   空欄なら、NeeViewの「オプション → スクリプト フォルダーを開く」で表示される場所を選んでください。
3. NeeViewの設定でスクリプトを有効にして、本を開くかページをめくります。
4. NeeView 46.3では「ファイル → 外部アプリで開く」の「ComiColorMate 再開」で起動できます。
   同じ場所に「ComiColorMate 一時停止」「ComiColorMate 終了」もあります。
   40.8では、コマンド設定から「ComiColorMate 一時停止／再開」などにキーを割り当てます。

ページの先読みも一緒に設定されます。既存のキー割り当てや独自のページ変更イベントを引き続き使えます。
ComiColorMate.exe を移動したときは、新しい場所を選んでもう一度「登録する」を押してください。

Quick setup: extract the entire add-on ZIP, open Install-NeeView.cmd, select your existing
ComiColorMate.exe and NeeView script folder, then click Install. Enable scripts in NeeView
settings and open a book or turn a page. In NeeView 46.3, open the File menu's external-app
submenu and choose 再開 (Resume), 一時停止 (Pause) or 終了 (Quit). In 40.8, use Command Settings
to assign a shortcut. Page prefetch is configured at the same time.

NeeViewからComiColorMateの動きをGIFに保存する

準備

1. WindowsでNeeViewとComiColorMateを起動し、録りたいページで着色やアニメが見えることを確認します。
2. NeeViewの「スクリプト フォルダーを開く」で表示される場所に、次の3ファイルを一緒にコピーします。かんたん登録を済ませた場合はこの手順を省けます。
   neeview-scripts 内の ComiColorMate-RecordGif.nvjs、Record-ComiColorMateGif.ps1、Start-ComiColorMateRecording.ps1
   同名のファイルをカスタマイズした場合は、変更内容を控えてから手動で更新してください。
3. NeeViewでスクリプトを有効にし、設定のコマンド一覧で「GIF」を検索して「ComiColorMate 表示中の動きをGIFに保存」を選び、お好みのキーを割り当てます。一覧に出てこない場合はNeeViewを起動し直します。
4. Windows用の ffmpeg.exe を用意します。録画コマンドを初めて使うときに場所を選べます。同じフォルダーに置いた場合やPATHに登録済みの場合は自動で見つけます。
   Windows版FFmpegの入手先 https://ffmpeg.org/download.html#build-windows

録画

録りたいページを手前にしたまま、割り当てたキーを押します。通常のComiColorMateは効果を画面キャプチャから除外します。録画用に起動し直すか聞かれたら「はい」を選びます。NeeViewは開いたままです。以後、同じ起動中はキーを押すだけで録画できます。

漫画の表示領域を6秒間、毎秒12コマ、長辺最大800ピクセルで録画します。保存先はWindowsの「ビデオ」内の ComiColorMate フォルダーです。完了すると保存したGIFがエクスプローラーで選択されます。

録画中は同じページとウィンドウ位置を保ってください。表示領域には画面に重なる通知なども映ります。画面の変化がなければ保存せず知らせます。そのときはトレイの「動きをリピート」をオンにして、動きが見えるところで試してください。録画用に起動している間はOBSの「画面キャプチャ」にも効果が映ります。普段の方法でComiColorMateを起動し直すと通常の状態に戻ります。

Screen recording from NeeView

Run Install-NeeView.cmd or copy ComiColorMate-RecordGif.nvjs and the two .ps1 files from neeview-scripts into your NeeView script folder. Enable scripts and search for “GIF” in Command Settings and bind the recording command to a key. Start ComiColorMate, open the page in NeeView, then press the key. If prompted, select your Windows ffmpeg.exe and allow ComiColorMate to restart for capture. Keep NeeView in front until the GIF is saved in Videos\ComiColorMate. The add-on uses the visible screen region, including any windows or notifications covering it.

ComiColorMate.exe は、起動中の ComiColorMate を次のコマンドで操作できます。
すでに起動中ならコマンドを送って終了します。未起動から起動する操作では、本体の準備を待ってから送信します。

  ComiColorMate.exe --command=on             再開（一時停止していたら元に戻す）
  ComiColorMate.exe --command=off            一時停止（表示を消し、処理も止める）
  ComiColorMate.exe --command=toggle         一時停止と再開を切り替え
  ComiColorMate.exe --command=color-on       着色だけオン（color-off / color-toggle も使えます）
  ComiColorMate.exe --command=motion-on      アニメーションだけオン（motion-off / motion-toggle も使えます）
  ComiColorMate.exe --command=quit           ComiColorMate を終了

on / off / toggle は作品ごとの設定を変えません。白黒指定でアニメーションだけの作品は、再開後もそのままです。
一時停止は保存されず、ComiColorMate を起動し直すと有効な状態から始まります。
color-* / motion-* は、トレイの「自動着色」「アニメーション」と同じく、表示中の作品の各設定を変えて保存します。
ComiColorMate が起動していないときは、on / toggle / color-on / color-toggle / motion-on / motion-toggle で
ComiColorMate を起動します（このとき toggle は再開として扱います）。color-on などは起動後にその作品の設定を変えます。off 系と quit は何もしません。
この方法で起動した ComiColorMate は、コマンドを呼び出したアプリ（NeeView から呼べば NeeView）だけを対象にし、
ブラウザやほかのアプリには反応しません。コマンドプロンプトなどから手で打ったときは絞り込みません。
（設定は変わりません。普通に起動したときは、これまでどおりです。）
終了コードは、0 が送信成功、2 が送信先なし、または起動・送信失敗、3 が未知のコマンドです。

手動でショートカットを登録する場合
1. NeeView の設定で、スクリプトを有効にします。
2. NeeView のメニュー「スクリプト フォルダーを開く」で開いたフォルダーに、ComiColorMate- で始まる4本の .nvjs をコピーします。
3. コピーした .nvjs をメモ帳で開き、exe の行を ComiColorMate.exe の場所に書き換えます。
   フォルダーの区切りは / で書きます。例: var exe = "C:/Tools/ComiColorMate/ComiColorMate.exe"
   \ を1つだけで書くと消えてしまい、「指定されたファイルが見つかりません」になります（使うときは \\ と2つ重ねます）。
4. NeeView のコマンド一覧にスクリプトが追加されるので、ショートカットキーやメニュー、マウスジェスチャーに割り当てます。

右クリックメニューから使う
1. かんたん登録、または手動登録の 1〜3 を済ませます。
2. NeeView の設定の「コンテキストメニュー」ページを開き、
   「ComiColorMate 一時停止／再開」などのスクリプトのコマンドを項目に追加します。
3. 右クリックでメニューを開くには、設定の「コマンド設定」ページで
   「コンテキストメニューを開く」コマンドにマウスの右クリックを割り当てます。
   （初期状態では、画像の上でアプリケーションキーを押したときだけ開きます。）

NeeView のエフェクトパネルについて
エフェクトパネルの項目は NeeView に組み込まれたものだけで、スクリプトから項目を追加することはできません。
46.3では「ファイル → 外部アプリで開く」から操作できます。ショートカットキー、マウスジェスチャー、右クリックメニューにも割り当てられます。

スクリプトは NeeView のスクリプト関数 system(実行ファイル, 引数) で ComiColorMate.exe を起動しています。

ページの先読み（OnPageChanged.nvjs）
OnPageChanged.nvjs を置くと、NeeView でページが変わるたびに、表示中のページと次の32ページを ComiColorMate に知らせます。
ComiColorMate は手が空いているあいだに、そのページを画像ファイルから先に着色しておき、めくったときにすぐ表示します。
かんたん登録を使うと、以下の手動設定は不要です。
1. OnPageChanged.nvjs を、ほかの .nvjs と同じスクリプト フォルダーにコピーします。ファイル名は変えません。
2. exe の行を ComiColorMate.exe の場所に書き換えます（上の 3. と同じ書き方です）。
3. コマンドへの割り当ては不要です。NeeView がページの切り替えごとに自動で実行します。
すでに別の OnPageChanged.nvjs を使っている場合は、このファイルを ComiColorMatePages.nvjs などの名前でコピーし、
いまの OnPageChanged.nvjs の最後に include("ComiColorMatePages.nvjs") を書き足します。
・先読みできるのは、フォルダーと zip / cbz / rar / cbr / 7z / cb7 の中の JPEG・PNG・WebP・AVIF です。
・rar と 7z は Windows の tar、AVIF は Windows の画像機能（Microsoft Store の「AV1 Video Extension」など）で読みます。これらが使えないPCと、暗号化された書庫では、これまでどおり画面から着色します。
・Shift_JIS の名前が入った zip も読めます（Windows の既定の文字コードで読みます）。
・カラーページ、白紙、横長の見開き画像は先読みしません。Sana Manga Coloring を使っているときも先読みしません。
・画面に表示されたページと先読みした画像が一致したときだけ使います。拡大表示中などで一致しないときは、これまでどおり画面から着色します。
・ComiColorMate が起動していないときや一時停止中は、何もしません（ComiColorMate を起動することもありません）。

【v0.3.11の先読みを設定済みの方へ】
NeeView 40.8でも正しい次ページを選べるようにしました。既存のスクリプトから exe の場所を控え、新しい先読み用スクリプトに同じ場所を指定してください。既存の OnPageChanged.nvjs に include を追加した場合は、include 先のファイルを更新します。v0.3.11の本体と動きのモデルは引き続き使えます。
