NeeView から ComiColorMate を操作するスクリプト

かんたん登録
1. 本体または追加ZIPをすべて展開し、Install-NeeView.cmd をダブルクリックします。
2. 普段使う ComiColorMate.exe を選びます。NeeViewのスクリプトフォルダーを確認し、「登録する」を押します。
   空欄なら、NeeViewの「オプション → スクリプト フォルダーを開く」で表示される場所を選んでください。
3. NeeViewの「オプション → 設定」の「スクリプト」で「スクリプトを使用する」をオンにして、本を開き直します（ページをめくるだけでもかまいません）。
   この先の手順は、登録の画面の「登録後の手順を見る」でいつでも見られます。
4. NeeView 46.3では「ファイル → 外部アプリで開く」の「ComiColorMate 再開」で起動できます。
   同じ場所に「ComiColorMate 一時停止」「ComiColorMate 終了」もあります。
   40.8にはこのメニューがないため、下のキーで使います。

おすすめ：キーひとつで使う「裏方モード」
NeeViewの「コマンド設定」で「ComiColorMate 一時停止／再開」にキーを割り当てます。一覧に出てこない場合はNeeViewを起動し直します。
そのキーでComiColorMateが起動し、NeeViewの漫画だけに色と動きをつけます。もう一度押すと一時停止し、NeeViewを閉じると自動で終了します（作り置きの途中なら、終わってから終了します）。
ComiColorMateがすでに動いているときは、裏方モードにはならず、そのアプリの一時停止／再開になります。先に終了してからキーを押してください（タスクトレイのアイコンを右クリック →「終了」）。
ブラウザの漫画でも使うときは、ComiColorMate.exe を直接起動してください。

ページの先読みも一緒に設定されます。既存のキー割り当てや独自のページ変更イベントを引き続き使えます。
ComiColorMate.exe を移動したときは、新しい場所を選んでもう一度「登録する」を押してください。

Quick setup: extract the entire add-on ZIP, open Install-NeeView.cmd, select your existing
ComiColorMate.exe and NeeView script folder, then click Register. In NeeView, open Option → Settings, turn on "Use scripts"
on the Script page and open the book again. Recommended: in "Edit commands", give a key to
"ComiColorMate 一時停止／再開" (pause / resume). The key starts ComiColorMate for NeeView only, pauses it
when pressed again, and the app exits by itself when you close NeeView. If ComiColorMate is already running,
exit it first (right-click its icon in the system tray → Exit); otherwise the key only pauses that one. NeeView 46.3 also has 再開 (Resume),
一時停止 (Pause) and 終了 (Quit) in File → Open in external app. Page prefetch is configured at the same time.

NeeViewのキーで、着色と動きをGIF・WebP・MP4に保存する

1. かんたん登録（または下の手動登録）を済ませ、NeeViewでスクリプトを有効にします。
2. 設定のコマンド一覧で「動きを」を検索し、使うものにキーを割り当てます。一覧に出てこない場合はNeeViewを起動し直します。
   ComiColorMate 表示中の動きをGIFに保存 ／ WebPに保存 ／ MP4に保存
3. ComiColorMateを起動し、録りたいページを手前にしたままキーを押します。

GIFとWebPは6秒、MP4は設定の「この作品」タブで選んだ秒数です。保存先はWindowsの「ビデオ」内の ComiColorMate フォルダーで、終わるとエクスプローラーで選択されます。
録画中はウィンドウを動かさないでください。ページの上に重なった通知なども映ります。
ほかのソフトや録画用の再起動は不要です。ComiColorMate が起動していないときは何もしません。

以前のGIF録画を登録済みの方へ
「登録する」をもう一度押すと、キーの割り当てを残したまま新しい方法に変わります。スクリプトを書き換えていた場合は置き換えません。
そのあと残る Record-ComiColorMateGif.ps1 と Start-ComiColorMateRecording.ps1 は削除してかまいません。

Save the page with a key in NeeView

Run Install-NeeView.cmd, turn on "Use scripts", then search for 動きを in "Edit commands" and assign keys to the GIF, WebP or MP4 command. With ComiColorMate running and the page in front, press the key. The file is saved in Videos\ComiColorMate and shown in Explorer. No other software or restart is needed. If you registered the older GIF command, click Register again: your shortcut stays, and an edited script is left as it is.

ComiColorMate.exe は、起動中の ComiColorMate を次のコマンドで操作できます。
すでに起動中ならコマンドを送って終了します。未起動から起動する操作では、本体の準備を待ってから送信します。

  ComiColorMate.exe --command=on             再開（一時停止していたら元に戻す）
  ComiColorMate.exe --command=off            一時停止（表示を消し、処理も止める）
  ComiColorMate.exe --command=toggle         一時停止と再開を切り替え
  ComiColorMate.exe --command=color-on       着色だけオン（color-off / color-toggle も使えます）
  ComiColorMate.exe --command=motion-on      アニメーションだけオン（motion-off / motion-toggle も使えます）
  ComiColorMate.exe --command=save-gif       表示中のページを着色と動きごと保存（save-webp / save-mp4 も使えます）
  ComiColorMate.exe --command=quit           ComiColorMate を終了

on / off / toggle は作品ごとの設定を変えません。白黒指定でアニメーションだけの作品は、再開後もそのままです。
一時停止は保存されず、ComiColorMate を起動し直すと有効な状態から始まります。
color-* / motion-* は、トレイの「自動着色」「アニメーション」と同じく、表示中の作品の各設定を変えて保存します。
ComiColorMate が起動していないときは、on / toggle / color-on / color-toggle / motion-on / motion-toggle で
ComiColorMate を起動します（このとき toggle は再開として扱います）。color-on などは起動後にその作品の設定を変えます。off 系・save 系と quit は何もしません。
この方法で起動した ComiColorMate は、コマンドを呼び出したアプリ（NeeView から呼べば NeeView）だけを対象にし、
ブラウザやほかのアプリには反応しません。コマンドプロンプトなどから手で打ったときは絞り込みません。
（設定は変わりません。普通に起動したときは、これまでどおりです。）
終了コードは、0 が送信成功、2 が送信先なし、または起動・送信失敗、3 が未知のコマンドです。

手動でショートカットを登録する場合
1. NeeView の設定の「スクリプト」で、「スクリプトを使用する」をオンにします。
2. NeeView のメニュー「スクリプト フォルダーを開く」で開いたフォルダーに、ComiColorMate- で始まる .nvjs をコピーします。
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

【古い先読みスクリプトを設定済みの方へ】
次のページが正しく選ばれないときは、スクリプトを新しくしてください。既存のスクリプトから exe の場所を控え、新しい先読み用スクリプトに同じ場所を指定してください。既存の OnPageChanged.nvjs に include を追加した場合は、include 先のファイルを更新します。
