# AI生成アニメの調整 / AI animation tuning

タスクトレイの **「AI生成補完・作り置き…」** から開きます。

- **AIアニメの重ね具合（0〜100%）**：生成アニメを通常モーションにどれだけ重ねるか。再生成せずに比較できます。0%なら通常モーションだけ、100%が従来どおりです。
- **まばたき・口の動き（0〜100%）**：まばたきや口の動きを意識した条件の比率です。設定後に **「試しに再生成」** を押してください。0%が元の設定です。素材によって効果は異なり、まばたきや発話を必ず入れる機能ではありません。「ComfyUI・」の項目でも使えます（下絵の口の開き方と、送る文が変わります）。
- **初期値**：つまみを100%／0%に戻すだけで、既存の作り置きは消しません。値を残すには、設定画面の「この作品」タブでプリセットとして保存します。
- **再生成と保存**：試しに再生成した結果は一時比較用です。全パーツがそろったら「このページに保存」で、現在表示しているページの調整と生成アニメを置き換えます。生成や保存に失敗しても前の保存内容は変わりません。
- アプリの通常ZIPに補助ファイルを同梱しているので、インストール済みのAniSoraモデルの再ダウンロードは不要です。自由文のプロンプト入力を処理するテキストエンコーダーは同梱していません。
- AniSoraに渡す下絵は1ループ5枚だけなので、速い往復は結果で弱まります。仕上げ（`src/follow.rs`）が、下絵の動いている間だけ、AIの絵を下絵の姿勢までずらして戻します。混ぜないので線は二重になりません。保存済みの結果にも、作り直しなしで効きます。

## ページと本への割り当て

表示中の画面で調整し、「このページだけ変える」の「AI生成補完」で「上の選択と同じ」か「このPC・顔のみ」などを選んで「割り当て」を押すと、そのページだけに使われます。優先順位は **ページ → 作品のプリセット → 全体の設定** です。「解除」で戻せます。ページは現在の表示単位（見開きなら見開き全体）。上部の生成設定が「オフ」の場合は生成しません。

作品全体には、設定画面の「この作品」タブでプリセットを選びます。プリセットには動き・AI生成（重ね具合、まばたき・口、自由文）・着色（モデルと濃さ）がまとめて入り、同じプリセットを使う作品すべてに効きます。プリセットを使っている作品でタブの設定を変えると、すぐ画面に効きますが、プリセットには「変更を保存」を押したときに入ります（「変更を取り消す」で戻せます）。以前の「この作品だけの設定」と、AIの「この本」への割り当ては、その本を開いたときに作品名のプリセットへ移ります。

書き出した設定ファイルには数値2つだけが入ります。通常の書き出しに、割り当て、パス、ファイル名、閲覧履歴、画像、プロンプトは含みません。「このPCの自由文: 付けて書き出す」を選んだ場合のみ、編集中の文章を同じファイルに含めます。読み込みは変換を自動開始しません。作り置きは、ページに割り当てた条件、なければ全体の設定の条件で行います。作品のプリセットだけが違う条件のページは、閲覧時にその条件で生成します。

## 自由文プロンプト（任意）

この節は「このPC・」の項目で使う自由文の説明です。「ComfyUI・」の項目では、下の準備も変換も要りません。「ComfyUIの作り方…」に書いた文を、そのままComfyUIへ送ります（[作り方を変える](comfyui/README.md#4-作り方を変える)）。

**[準備ガイド（配布元リンク・Windowsでの手順）](prompt-setup.html)**

「ファイル・自由文…」→「このPCの自由文: 編集」で標準文のコピーを開き、UTF-8で保存して「このPCの自由文: 変換して適用」を押します。保存済みページや本で使うには「試しに再生成」で試すか、その範囲に改めて「割り当て」ます。「このPCの自由文: 標準に戻す」の後に割り当て直すと、その範囲も標準に戻ります。自由文の使用中、まばたき・口の動きは無効です。変換に失敗しても適用中の文は変わりません。

通常の生成・数値調整・プリセットには追加ダウンロード不要です。自由文の変換だけ、データフォルダ内に以下を手動で準備してください。CPUでオフライン変換し、文章は外部送信しません。

- prompt-lab/.venv：Python 3.11 以降の環境。CPU版 torch、transformers、sentencepiece、safetensors が必要です。
- prompt-lab/encoder：ローカル保存した Wan2.2-TI2V-5B-Diffusers のモデルルート（tokenizer と text_encoder を含む）。
- prompt-lab/projection.safetensors：対応する AniSora 3.1 と LightX2V LoRA から、同梱の tools/anisora-prompt-encode.py に --build-projection --anisora-dir MODEL_DIR --lora LORA_FILE --output projection.safetensors を指定して作成します。作成後、変換のために元のチェックポイントを置き続ける必要はありません。

自由文は512トークン以内。変換は数GBのメモリを使うため、重い処理と同時に実行しないことをおすすめします。

## PR歓迎 / Contributions welcome

- 通常モーション：[`src/panel_motion.rs`](../src/panel_motion.rs)（動き・タイミング）と [`src/window_motion.rs`](../src/window_motion.rs)（描画・生成アニメの重ね方）。
- 生成アニメの条件：[`ai-loop/prompts`](../ai-loop/prompts) を出発点に、元絵の線や人物がどれだけ残るか、同じコマ・条件で比較してください。短い比較GIFや失敗例も歓迎です。
- AniSoraのプロンプトは、配布前に数値データへ変換しています。ソース上の文だけを直しても現在のZIPには反映されません。パックの通知文書は [AniSora-NOTICE](../third-party/AniSora-NOTICE.txt) です。

Open **AI generation** from the tray. **AI overlay** takes effect without generating again; **Blink & mouth cue** applies to the next “Regenerate preview”. To keep your own values, save them as a preset on the settings’ This title tab. For the “ComfyUI:” choices, the prompt, workflow and seed are changed in “ComfyUI settings…”; see [Change how it is made](comfyui/README.md#4-change-how-it-is-made). PRs for motion, conditioning and before/after examples are welcome.
