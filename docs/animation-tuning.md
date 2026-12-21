# AI生成アニメの調整 / AI animation tuning

通知領域の **「AI生成補完・作り置き…」** から開きます。

- **AIアニメの重ね具合（0〜100%）**：生成アニメを通常モーションにどれだけ重ねるか。再生成せずに比較できます。0%なら通常モーションだけ、100%が従来どおりです。
- **まばたき・口の動き（0〜100%）**：まばたきや口の動きを意識した条件の比率です。設定後に **「試しに再生成」** を押してください。0%が元の設定です。素材によって効果は異なり、まばたきや発話を必ず入れる機能ではありません。
- **自分の設定 1〜3**：調整した2つの値を「保存」し、「読み込み」で戻せます。「初期値」はつまみを100%／0%に戻すだけで、保存枠や既存の作り置きは消しません。試しに再生成した結果は一時比較用です。全パーツがそろったら「このページに保存」で、現在表示しているページの調整と生成アニメを置き換えます。生成や保存に失敗しても前の保存内容は変わりません。
- アプリの通常ZIPに補助ファイルを同梱しているので、インストール済みのAniSoraモデルの再ダウンロードは不要です。自由文のプロンプト入力を処理するテキストエンコーダーは同梱していません。

## ページと本への割り当て

表示中の画面で調整し、「既定の範囲」「顔のみ」「顔と体」から選びます。「このページ」または「この本」を選んで「割り当て」。優先順位は **ページ → 本 → 既定** です。同じ範囲を選び「解除」で戻せます。ページは現在の表示単位（見開きなら見開き全体）。本への割り当ては識別済みのNeeViewの本に対応します。上部の生成設定が「オフ」の場合は生成しません。

書き出した設定ファイルには数値2つだけが入ります。通常の書き出しに、割り当て、パス、ファイル名、閲覧履歴、画像、プロンプトは含みません。「自由文付きで書き出す」を選んだ場合のみ、編集中の文章を同じファイルに含めます。読み込みは変換を自動開始しません。作り置きは既定の条件で行い、異なる指定のページは閲覧時にその条件で生成します。

## 自由文プロンプト（任意）

**[準備ガイド（配布元リンク・Windowsでの手順）](prompt-setup.html)**

「自由文（上級者向け）」→「標準文を編集」で標準文のコピーを開き、UTF-8で保存して「変換して適用」を押します。保存済みページや本で使うには「試しに再生成」で試すか、その範囲に改めて「割り当て」ます。「標準文に戻す」後に割り当て直すと、その範囲も標準に戻ります。自由文の使用中、まばたき・口の動きは無効です。変換に失敗しても適用中の文は変わりません。

通常の生成・数値調整・プリセットには追加ダウンロード不要です。自由文の変換だけ、データフォルダ内に以下を手動で準備してください。CPUでオフライン変換し、文章は外部送信しません。

- prompt-lab/.venv：Python 3.11 以降の環境。CPU版 torch、transformers、sentencepiece、safetensors が必要です。
- prompt-lab/encoder：ローカル保存した Wan2.2-TI2V-5B-Diffusers のモデルルート（tokenizer と text_encoder を含む）。
- prompt-lab/projection.safetensors：対応する AniSora 3.1 と LightX2V LoRA から、同梱の tools/anisora-prompt-encode.py に --build-projection --anisora-dir MODEL_DIR --lora LORA_FILE --output projection.safetensors を指定して作成します。作成後、変換のために元のチェックポイントを置き続ける必要はありません。

自由文は512トークン以内。変換は数GBのメモリを使うため、重い処理と同時に実行しないことをおすすめします。

## PR歓迎 / Contributions welcome

- 通常モーション：[`src/panel_motion.rs`](../src/panel_motion.rs)（動き・タイミング）と [`src/window_motion.rs`](../src/window_motion.rs)（描画・生成アニメの重ね方）。
- 生成アニメの条件：[`ai-loop/prompts`](../ai-loop/prompts) を出発点に、元絵の線や人物がどれだけ残るか、同じコマ・条件で比較してください。短い比較GIFや失敗例も歓迎です。
- AniSoraのプロンプトは、配布前に数値データへ変換しています。ソース上の文だけを直しても現在のZIPには反映されません。パックの通知文書は [AniSora-NOTICE](../third-party/AniSora-NOTICE.txt) です。

Open **AI generation** from the tray. **AI overlay** takes effect without generating again; **Blink & mouth cue** applies to the next manual “Regenerate preview” preview. Save and load your own values in slots 1–3. PRs for motion, conditioning and before/after examples are welcome.
