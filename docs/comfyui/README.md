# ComfyUIでAIの動きを作る / Making the AI motion with ComfyUI / 用 ComfyUI 生成 AI 动作

[日本語](#日本語) | [English](#english) | [简体中文](#简体中文)

## 日本語

ComiColorMateの「AI生成補完」を、自分で用意した[ComfyUI](https://github.com/comfyanonymous/ComfyUI)に作らせるための手引きです（v0.7.0から、実験的）。ComfyUIを使わないなら、読まなくてかまいません。

**先に知っておくこと**

- 「ComfyUI・」の項目を選ぶと、読んでいるページや作り置き・書き出しをする本から切り出した絵が、設定したアドレスのComfyUIに送られます。通信は暗号化されません（`http`）。自分のPCか、信用できる自宅のネットワークのPCだけで使ってください。
- 動かして確かめたのは、LinuxのRadeon RX 7900 XTX（24 GB、ROCm）と、ComfyUI v0.50.0の組み合わせだけです。WindowsのComfyUI、NVIDIA・IntelのGPU、VRAM 16 GBのGPUでは確かめていません。

### 1. 必要なもの

| | 標準（HIGHとLOWの2モデル） | 軽い方（LOWだけ） |
| --- | --- | --- |
| モデルの合計 | 約27.5 GB | 約17.3 GB |
| 測ったVRAM（カード全体の最大） | 23.1 GiB | 14.5 GiB |
| 1パーツの時間: 体と顔 | 約8秒 | 約8秒 |
| 1パーツの時間: 体と顔（高画質） | 約17秒 | 約17秒 |
| 1パーツの時間: AIにおまかせ（大きく動く） | RX 6950 XTで演技が約2分20秒、静かが約50秒（RX 7900 XTXでは未測定） | 使えません |
| 絵の違い | こちらを基準に調整しています | 口や体の動きが小さくなり、色合いが揺れることがあります |

時間はRX 7900 XTXで、2パーツ目からの値です。ComfyUIを起動した直後の1パーツ目は、モデルの読み込みで約1分かかりました。使ったPCのメモリ（RAM）は32 GBです。

### 2. ComfyUIに入れる

ComfyUIを終了してから入れます。`ComfyUI` は、ComfyUIをインストールしたフォルダーです（`models` と `custom_nodes` のある所）。

1. **[ComfyUI-GGUF](https://github.com/city96/ComfyUI-GGUF)**（Apache License 2.0）を、配布元の説明どおりに `custom_nodes` に入れます。
2. このフォルダーの **[`ccm_keys.py`](ccm_keys.py)** を、`ComfyUI/custom_nodes/` にコピーします。下絵を動画の決まった位置に置く、ComiColorMate用の小さなノード（`CCMKeys`）です。
3. 次のモデルをダウンロードして、名前を変えずに `ComfyUI/models/` の下に置きます。

| ファイル | GB | 置く所（`models/` の下） | 使うとき |
| --- | ---: | --- | --- |
| [`Index-Anisora-V3.2-High-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/High/Index-Anisora-V3.2-High-Q4_0.gguf) | 9.03 | `diffusion_models` | 標準だけ |
| [`Index-Anisora-V3.2-Low-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/Low/Index-Anisora-V3.2-Low-Q4_0.gguf) | 9.03 | `diffusion_models` | 両方 |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors) | 1.23 | `loras` | 標準だけ |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors) | 1.23 | `loras` | 両方 |
| [`umt5_xxl_fp8_e4m3fn_scaled.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors) | 6.74 | `text_encoders` | 両方 |
| [`wan_2.1_vae.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/vae/wan_2.1_vae.safetensors) | 0.25 | `vae` | 両方 |

4. ComfyUIを起動します。特別な起動オプションは要りません。

**ComfyUIだけで試す**

ComiColorMateにつなぐ前に、サンプルの下絵で動くか確かめられます。

1. [`sample`](sample) フォルダーの5枚（`ccm-key0.png`〜`ccm-key4.png`）を、`ComfyUI/input/` にコピーします。
2. ComfyUIの画面を開き直して、[`workflow.json`](workflow.json) を画面に落とし、実行します。LOWのモデルだけを入れたときは、[`workflow_low_only.json`](workflow_low_only.json) を使います。
3. タイトルが `CCM output` のノードに、そばをすする絵が29枚出れば準備完了です。動画ではなく、1コマずつの画像で出ます。

[`workflow_hq.json`](workflow_hq.json) と [`workflow_hq_low_only.json`](workflow_hq_low_only.json) は「体と顔（高画質）」用で、同じ下絵で試せます。`workflow.json` と `workflow_hq.json` は、アプリに入っている標準と同じものです。

別のPCのComfyUIを使うときは、ComfyUIを `--listen` 付きで起動すると、ほかのPCからつなげます。ComfyUIにはパスワードがないので、インターネットに公開しないでください。SSHのポート転送を使えば、`--listen` なしでもつなげます。

### 3. ComiColorMateにつなぐ

1. 設定の「導入」タブの「ComfyUI（別に用意した場合）」に、アドレスを入れます。同じPCなら空のままでかまいません（`127.0.0.1:8188`）。別のPCなら `192.168.1.20:8188` のように入れます。
2. 「つながるか確かめる」を押し、「つながりました」と出ることを見ます。
3. ComfyUIを、ComiColorMateと同じPCのGPUで動かしているときは、「ComfyUIをこのPCのGPUで動かしている」をオンにします。作る間、ComiColorMateが使っているGPUのメモリを空けます。
4. 「AI生成補完・作り置き…」の「AI生成補完」で、「ComfyUI・顔のみ」「ComfyUI・体と顔」「ComfyUI・体と顔（高画質）」「ComfyUI・AIにおまかせ（大きく動く）」のどれかを選びます。

画面の高さの約9%より小さいパーツは作らず、アプリの動きのままにします。

### 4. 作り方を変える

「AI生成補完・作り置き…」の「ComfyUIの作り方…」、または設定の「導入」タブのアドレスのそばの「作り方…」で開きます。文とシードは、変えたら「適用」を押します。ワークフローは、選ぶとすぐに使います。どちらも、表示中のページから作り直し、できた動きは自動で保存します。変えた条件で作った動きは、標準の動きとは別に保存します。標準に戻すと、前に作った動きをまた使います。

「AI生成」タブの「試しに再生成」で作った動きは、お試しなので自動では保存しません。気に入ったら、そばの「このページに保存」を押してください。「割り当て」で専用の設定にしたページの文を変えるには、「適用」のあとで「割り当て」も押します。

- **文**: 書いたとおりにComfyUIへ送ります。顔が写っている所と、写っていない所で別々に書けます。英語がおすすめです。「標準の文を入れる」で標準の文が入るので、そこから直せます。文を変えた最初の1回は、文の読み込みで約19秒長くかかりました。
- **シード**: 同じ文のまま、別の動きにします。0は標準です。番号を決めずに試すだけなら、何も変えずに「試しに再生成」を押せば、毎回別の動きになります。
- **まばたき・口の動き**: AI生成補完の画面のつまみです。0%が標準です。上げるほど下絵の口を大きく開け、50%からは「話している」という文も加えます。まばたきの文は1%から加わります。効き方は絵によって違います。
- **ワークフロー**: 「体と顔・顔のみ」用と「体と顔（高画質）」用を別々に選べます。

**AIにおまかせ（大きく動く）**（v0.7.2から）: 下絵を使わず、元の絵だけから、場面に合わせて大きく動かします。

- ComiColorMateが絵の中身を小さなAIで見分け、コマごとに次のどちらかに分けて、決まった規則で英語の文にして送ります。
  - **演技**: 飲む・食べる・笑う・泣く・叫ぶ・走るなど、何かをしている絵です。順番のある動作を2〜3個書いて送ります。81枚・4ステップで作り、約5秒で1回りします。
  - **静か**: それ以外の絵です。まばたき・呼吸・髪と服の揺れを頼みます。33枚・2ステップで作り、約2秒で1回りします。
  - アプリが動く向きまで見つけた所は、どちらでもなく、これまでと同じ作り方（49枚・2ステップ）です。
- 5秒と2秒の速さで動くのは、動きの頻度が「常に」のときです。ほかの頻度では、コマの動きの長さに合わせて縮めます。
- フキダシと、まわりが動かない所の文字は、元の絵のまま残します。フキダシを消した絵をComfyUIに送り、できた動きの上に元のフキダシを戻します。見つけられなかったフキダシや、動く所にある描き文字は、形が変わることがあります。
- 「ComfyUIの作り方…」には、いまの絵に送った文が出ます。直して「この文で作り直す」を押すと、その絵の動きだけを直した文で作り直します。残すには「このページに保存」を押します。文を消して空にした所は、自動の文に戻ります。動く所がいくつもあるときは [1] [2] と番号が付くので、番号は行の始めに残してください。
- 文の前の [演技] [静か] が、そのコマの分け方です。変えたいコマの文にカーソルを置いて「静か⇔演技」を押し、「この文で作り直す」を押します。文はその分け方に合わせて自動で作ります。
- 「どの絵にも足す文」に自分の文を入れると、自動の文の前に付きます。シードも効きます。「まばたき・口の動き」のつまみと、選んだワークフローは使いません。いつも同梱の [`workflow_act.json`](workflow_act.json) の構成で、枚数とステップ数だけを上のように変えて作ります。
- 標準の2モデル（HIGHとLOW）が必要です。
- 元の絵にない物（しっぽ、鳥、湯気など）が一瞬出る、細い線や小さな模様が動いている間にくずれる、ということがあります。気に入らないときは、作り直すか、ほかの項目を選んでください。

**軽い方（LOWだけ）にする**: VRAMが足りないときに試せます。HIGHのモデル2つ（表の「標準だけ」）は要りません。「使うワークフロー」の「選ぶ…」で、このフォルダーの次のファイルを選びます。「標準に戻す」で戻ります。

| 使う所 | ファイル |
| --- | --- |
| 体と顔・顔のみ | [`workflow_low_only.json`](workflow_low_only.json) |
| 体と顔（高画質） | [`workflow_hq_low_only.json`](workflow_hq_low_only.json) |

**自分で直したワークフローを使う**

1. 「標準を書き出す…」で標準のワークフローを保存し、ComfyUIの画面に落として開きます。
2. ステップ数、LoRA、モデル、大きさなどを直します。
3. ComfyUIのメニューの「エクスポート（API）」で保存し、「選ぶ…」で選びます。直すたびに選び直してください。

ComiColorMateは、ノードのタイトルで絵や文の入れ場所を見分けます。タイトルは変えないでください。

| タイトル | 役目 | ないとき |
| --- | --- | --- |
| `CCM key 0`、`CCM key 1`… | 下絵の画像。0から続きの番号で2枚以上。枚数を変えると、下絵の枚数も変わります | 使えません |
| `CCM output` | できた画像の出口（入力 `images`） | 使えません |
| `CCM size` | 作る大きさ（`width`、`height`）。縦横の比は、絵に合わせて変えます | ワークフローの大きさのまま |
| `CCM prompt` | 文と「まばたき・口の動き」の入れ場所 | アプリの文と「まばたき・口の動き」は効きません |
| `CCM prompt no face` | 顔が写っていない所の文の入れ場所 | `CCM prompt` に入れます |
| `CCM seed` | シードの入れ場所 | アプリのシードは効かず、何も変えずに作り直しても同じ動きになります |

アプリの文の欄が空のときは、ワークフローの中の文を使います。シードが0のときは、ワークフローの中のシードを使います。

### 5. うまくいかないとき

- **「つながりません」**: ComfyUIが起動しているか、アドレスとポートが合っているかを見ます。別のPCなら、`--listen` とファイアウォールも確かめます。
- **「ノード「CCMKeys」がありません」「ノード「UnetLoaderGGUF」がありません」**: 2.の1と2を入れて、ComfyUIを起動し直します。
- **それ以外の「ノードがありません」**: ComfyUIが古いかもしれません。確かめたのは v0.50.0 です。ComfyUIとComfyUI-GGUFを更新してください。v0.7.0に同梱の「軽い方」が使う `ComfySwitchNode`（If/Else Switch）は、ComfyUIに付いている標準ノードで、別に入れる物ではありません。今の「軽い方」は、このノードを使いません。
- **「モデル「…」がありません」**: 名前と置き場所を2.の表と比べます。サブフォルダーに入れると見つかりません。
- **途中で止まる、ComfyUIが落ちる**: メモリ不足のことがあります。軽い方を試してください。

## English

How to have ComiColorMate's AI generation made by a [ComfyUI](https://github.com/comfyanonymous/ComfyUI) you set up yourself (from v0.7.0, experimental). If you do not use ComfyUI, you can skip this.

**Before you start**

- With a "ComfyUI:" choice, pictures cut from the pages you read, and from books made ahead or exported, are sent to the ComfyUI at the address you set. The connection is not encrypted (`http`). Use it only with your own PC or one on a home network you trust.
- It was tested only with ComfyUI v0.50.0 on Linux with a Radeon RX 7900 XTX (24 GB, ROCm). ComfyUI on Windows, NVIDIA and Intel GPUs, and GPUs with 16 GB of VRAM are untested.

### 1. What you need

| | Standard (HIGH and LOW models) | Light (LOW only) |
| --- | --- | --- |
| Models in total | about 27.5 GB | about 17.3 GB |
| VRAM measured (peak of the whole card) | 23.1 GiB | 14.5 GiB |
| Time for a part: body and face | about 8 s | about 8 s |
| Time for a part: body and face (high quality) | about 17 s | about 17 s |
| Time for a part: left to the AI (large motion) | on an RX 6950 XT about 2 min 20 s for acting, about 50 s for quiet (not measured on an RX 7900 XTX) | cannot be used |
| Picture | the one the app is tuned for | mouths and bodies move less, and the colors may shift a little |

Times are for an RX 7900 XTX, from the second part on. The first part after ComfyUI starts took about a minute, as the models are loaded. The PC had 32 GB of RAM.

### 2. Put these into ComfyUI

Close ComfyUI first. `ComfyUI` is the folder it is installed in (with `models` and `custom_nodes`).

1. Add **[ComfyUI-GGUF](https://github.com/city96/ComfyUI-GGUF)** (Apache License 2.0) to `custom_nodes` as its page says.
2. Copy **[`ccm_keys.py`](ccm_keys.py)** from this folder to `ComfyUI/custom_nodes/`. It is a small node for ComiColorMate (`CCMKeys`) that puts the draft pictures at their places in the video.
3. Download these models and put them under `ComfyUI/models/` without renaming them.

| File | GB | Folder (under `models/`) | Used by |
| --- | ---: | --- | --- |
| [`Index-Anisora-V3.2-High-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/High/Index-Anisora-V3.2-High-Q4_0.gguf) | 9.03 | `diffusion_models` | standard only |
| [`Index-Anisora-V3.2-Low-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/Low/Index-Anisora-V3.2-Low-Q4_0.gguf) | 9.03 | `diffusion_models` | both |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors) | 1.23 | `loras` | standard only |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors) | 1.23 | `loras` | both |
| [`umt5_xxl_fp8_e4m3fn_scaled.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors) | 6.74 | `text_encoders` | both |
| [`wan_2.1_vae.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/vae/wan_2.1_vae.safetensors) | 0.25 | `vae` | both |

4. Start ComfyUI. No special options are needed.

**Try it in ComfyUI alone**

Before connecting ComiColorMate, you can see that everything works with the sample drafts.

1. Copy the five pictures in the [`sample`](sample) folder (`ccm-key0.png` to `ccm-key4.png`) to `ComfyUI/input/`.
2. Reload the ComfyUI page, drop [`workflow.json`](workflow.json) on it and run it. With only the LOW model, use [`workflow_low_only.json`](workflow_low_only.json).
3. You are ready when the node titled `CCM output` shows 29 pictures of a woman eating soba. They are single frames, not a video.

[`workflow_hq.json`](workflow_hq.json) and [`workflow_hq_low_only.json`](workflow_hq_low_only.json) are for "body and face (high quality)" and take the same drafts. `workflow.json` and `workflow_hq.json` are the standard ones built into the app.

To use a ComfyUI on another PC, start it with `--listen` so other PCs can connect. ComfyUI has no password, so never open it to the internet. SSH port forwarding works without `--listen`.

### 3. Connect ComiColorMate

1. On the Setup tab in Settings, under "ComfyUI (if you have set it up)", type the address. Leave it empty for this PC (`127.0.0.1:8188`); for another PC type it like `192.168.1.20:8188`.
2. Press "Test the connection" and look for "Connected".
3. If ComfyUI uses the GPU of the PC ComiColorMate runs on, turn on "ComfyUI runs on this PC's GPU". ComiColorMate then frees its GPU memory while parts are made.
4. In "AI generation and make-ahead…", choose "ComfyUI: faces only", "ComfyUI: body and face", "ComfyUI: body and face (high quality)" or "ComfyUI: left to the AI (large motion)".

Parts smaller than about 9% of the screen's height are not made; they keep the app's motion.

### 4. Change how it is made

Open "ComfyUI settings…" in "AI generation and make-ahead…", or "Settings…" beside the address on the settings' Setup tab. After changing the prompt or the seed, press "Apply". A workflow is used as soon as you choose it. Either way the open page is made again first, and finished motion is saved automatically. Motion made with your changes is saved apart from the standard motion. Go back to the standard and the earlier motion is used again.

Motion made with "Regenerate preview" on the AI tab is a trial and is not saved automatically. If you like it, press "Save to this page" beside it. To change the prompt of a page that has settings of its own, press "Assign" there after "Apply".

- **Prompt**: sent to ComfyUI as you write it, with separate text for parts that show a face and parts that do not. English is recommended. "Put in the standard" fills in the standard text to start from. The first part after a change of text took about 19 seconds longer.
- **Seed**: another motion from the same text. 0 is the standard. To just try, press "Regenerate preview" with nothing changed: each time gives another motion.
- **Blink & mouth cue**: the slider on the AI generation screen. 0% is the standard. Higher values open the mouth wider in the drafts, and from 50% the text also says the character is talking. Text about blinking is added from 1%. The effect depends on the picture.
- **Workflow**: chosen separately for "Body+face, face only" and "Body and face (HQ)".

**Left to the AI (large motion)** (from v0.7.2): no drafts; from the original picture alone, with a large motion that suits the scene.

- ComiColorMate recognizes what is in the picture with a small AI, sorts each panel into one of these two, and turns it into an English text by fixed rules.
  - **Acting**: somebody does something, such as drinking, eating, laughing, crying, shouting or running. The text names two or three actions in their order. 81 frames in 4 steps, a loop of about 5 seconds.
  - **Quiet**: all other pictures. The text asks for a blink, breathing, and hair and clothes that sway. 33 frames in 2 steps, a loop of about 2 seconds.
  - Where the app itself found which way something moves, it is neither: that is made as before (49 frames, 2 steps).
- The loops take 5 and 2 seconds with the motion frequency "Always". With the others they are shortened to the panel's own motion.
- Speech balloons, and lettering where nothing round it moves, stay as in the original: the picture is sent to ComfyUI without its balloons, and the original ones are put back over the motion. A balloon that was not found, and lettering drawn over moving parts, may change shape.
- "ComfyUI settings…" shows the prompt sent for the picture on screen. Edit it and press "Make again with this" to make the motion of that picture alone again with it; "Save to this page" keeps the result. A prompt you clear goes back to the automatic one. With several moving parts they are numbered [1], [2]…: keep the numbers at the start of their lines.
- [Acting] or [Quiet] in front of a prompt says how that panel was sorted. To change it, put the cursor in its prompt, press "Quiet ⇔ acting" and then "Make again with this". The prompt is made automatically to suit.
- Your own prompt, if you set one in "Added for every picture", goes before the automatic text, and the seed works too. The blink & mouth cue and a workflow you have chosen are not used: it is always made with the nodes of [`workflow_act.json`](workflow_act.json); only the frames and steps change as above.
- It needs both standard models (HIGH and LOW).
- Things that are not in the picture (a tail, a bird, steam) may show for a moment, and thin lines and small patterns may break up while they move. If you do not like the result, make it again or choose another item.

**The light one (LOW only)**: try this when VRAM runs out. The two HIGH models ("standard only" in the table) are not needed. Under "Workflow", press "Choose…" and pick these files from this folder. "Use standard" goes back.

| For | File |
| --- | --- |
| Body+face, face only | [`workflow_low_only.json`](workflow_low_only.json) |
| Body and face (HQ) | [`workflow_hq_low_only.json`](workflow_hq_low_only.json) |

**A workflow you edited yourself**

1. Save the standard workflow with "Export standard…" and drop the file onto ComfyUI's page to open it.
2. Change the steps, LoRA, model, size and so on.
3. Save it with "Export (API)" in ComfyUI's menu and pick it with "Choose…". Choose it again after each edit.

ComiColorMate finds where pictures and text go by the nodes' titles. Do not rename these.

| Title | What it is for | Without it |
| --- | --- | --- |
| `CCM key 0`, `CCM key 1`… | The draft pictures, numbered from 0 without gaps, two or more. With more or fewer of them, that many drafts are sent | Cannot be used |
| `CCM output` | Where the finished pictures come out (input `images`) | Cannot be used |
| `CCM size` | The size to make (`width`, `height`). Its shape is changed to suit the picture | The workflow's size stays |
| `CCM prompt` | Takes the prompt and the blink & mouth cue | The app's prompt and blink & mouth cue have no effect |
| `CCM prompt no face` | Takes the prompt for parts without a face | It goes into `CCM prompt` |
| `CCM seed` | Takes the seed | The app's seed has no effect, and making it again with nothing changed gives the same motion |

While the app's prompt is empty, the text in your workflow is used. While the seed is 0, the workflow's own seed is used.

### 5. When it does not work

- **"Cannot connect"**: see that ComfyUI is running and the address and port are right. For another PC, check `--listen` and the firewall too.
- **"ComfyUI has no node "CCMKeys"" or "UnetLoaderGGUF"**: do steps 1 and 2 of section 2, then restart ComfyUI.
- **"ComfyUI has no node …" with any other name**: your ComfyUI may be too old; v0.50.0 is the version tested. Update ComfyUI and ComfyUI-GGUF. `ComfySwitchNode` (If/Else Switch), used by the light workflows that came with v0.7.0, is one of ComfyUI's own nodes, not a custom node to look for. The light workflows here no longer use it.
- **"ComfyUI has no model …"**: compare the name and folder with the table in section 2. Models in subfolders are not found.
- **It stops half way, or ComfyUI exits**: memory may have run out. Try the light one.

## 简体中文

本说明介绍如何让自己准备的 [ComfyUI](https://github.com/comfyanonymous/ComfyUI) 来生成 ComiColorMate 的"AI 生成补全"（v0.7.0 起，实验性）。不使用 ComfyUI 时无需阅读。

**请先了解**

- 选择以"ComfyUI·"开头的项目后，从正在阅读的页面，以及预先生成或导出的书中裁剪的图片，会发送到所设地址的 ComfyUI。通信不加密（`http`）。请只用于自己的电脑，或可信任的家庭网络中的电脑。
- 仅在 Linux 的 Radeon RX 7900 XTX（24 GB、ROCm）与 ComfyUI v0.50.0 上确认过。Windows 版 ComfyUI、NVIDIA 和 Intel 的 GPU、显存 16 GB 的 GPU 均未确认。

### 1. 所需内容

| | 标准（HIGH 与 LOW 两个模型） | 轻量（仅 LOW） |
| --- | --- | --- |
| 模型合计 | 约 27.5 GB | 约 17.3 GB |
| 实测显存（整张显卡的峰值） | 23.1 GiB | 14.5 GiB |
| 每个部件的时间：身体和脸 | 约 8 秒 | 约 8 秒 |
| 每个部件的时间：身体和脸（高画质） | 约 17 秒 | 约 17 秒 |
| 每个部件的时间：交给AI（大幅动作） | 在 RX 6950 XT 上，表演约 2 分 20 秒，安静约 50 秒（未在 RX 7900 XTX 上测量） | 无法使用 |
| 画面差别 | 应用按此调整 | 嘴和身体的动作较小，色调可能略有波动 |

时间为 RX 7900 XTX 上从第二个部件起的数值。ComfyUI 启动后的第一个部件因加载模型，约需 1 分钟。所用电脑的内存为 32 GB。

### 2. 放入 ComfyUI

请先退出 ComfyUI。`ComfyUI` 指其安装文件夹（含有 `models` 和 `custom_nodes`）。

1. 按发布页的说明，将 **[ComfyUI-GGUF](https://github.com/city96/ComfyUI-GGUF)**（Apache License 2.0）放入 `custom_nodes`。
2. 将本文件夹中的 **[`ccm_keys.py`](ccm_keys.py)** 复制到 `ComfyUI/custom_nodes/`。这是 ComiColorMate 用的小节点（`CCMKeys`），用来把草图放到视频中的指定位置。
3. 下载以下模型，不要改名，放到 `ComfyUI/models/` 下。

| 文件 | GB | 位置（`models/` 下） | 用途 |
| --- | ---: | --- | --- |
| [`Index-Anisora-V3.2-High-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/High/Index-Anisora-V3.2-High-Q4_0.gguf) | 9.03 | `diffusion_models` | 仅标准 |
| [`Index-Anisora-V3.2-Low-Q4_0.gguf`](https://huggingface.co/youcef079/Index-Anisora-V3.2-GGUF/blob/main/Low/Index-Anisora-V3.2-Low-Q4_0.gguf) | 9.03 | `diffusion_models` | 两者 |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_high_noise.safetensors) | 1.23 | `loras` | 仅标准 |
| [`wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/loras/wan2.2_i2v_lightx2v_4steps_lora_v1_low_noise.safetensors) | 1.23 | `loras` | 两者 |
| [`umt5_xxl_fp8_e4m3fn_scaled.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors) | 6.74 | `text_encoders` | 两者 |
| [`wan_2.1_vae.safetensors`](https://huggingface.co/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/blob/main/split_files/vae/wan_2.1_vae.safetensors) | 0.25 | `vae` | 两者 |

4. 启动 ComfyUI。无需特殊启动选项。

**只用 ComfyUI 试运行**

连接 ComiColorMate 之前，可以先用示例草图确认能否运行。

1. 将 [`sample`](sample) 文件夹中的 5 张图片（`ccm-key0.png`～`ccm-key4.png`）复制到 `ComfyUI/input/`。
2. 重新打开 ComfyUI 页面，将 [`workflow.json`](workflow.json) 拖入页面并运行。只放入了 LOW 模型时，请使用 [`workflow_low_only.json`](workflow_low_only.json)。
3. 标题为 `CCM output` 的节点中出现 29 张吃荞麦面的图片，即表示准备完成。输出的是逐帧图片，不是视频。

[`workflow_hq.json`](workflow_hq.json) 和 [`workflow_hq_low_only.json`](workflow_hq_low_only.json) 用于"身体和脸（高画质）"，可使用同样的草图。`workflow.json` 和 `workflow_hq.json` 与应用内置的标准工作流相同。

使用另一台电脑上的 ComfyUI 时，用 `--listen` 启动后，其他电脑即可连接。ComfyUI 没有密码，请勿向互联网公开。使用 SSH 端口转发时无需 `--listen`。

### 3. 连接 ComiColorMate

1. 在设置的"安装"标签页的"ComfyUI（如已自行准备）"中填写地址。同一台电脑可留空（`127.0.0.1:8188`），另一台电脑请像 `192.168.1.20:8188` 这样填写。
2. 按"测试连接"，确认显示"已连接"。
3. 如果 ComfyUI 使用的是运行 ComiColorMate 的这台电脑的 GPU，请开启"ComfyUI 运行在本机的 GPU 上"。生成期间 ComiColorMate 会让出 GPU 显存。
4. 在"AI生成补全・预先生成…"中选择"ComfyUI·仅脸部"、"ComfyUI·身体和脸"、"ComfyUI·身体和脸（高画质）"或"ComfyUI·交给AI（大幅动作）"。

小于画面高度约 9% 的部件不会生成，保持应用自身的动作。

### 4. 更改生成方式

在"AI生成补全・预先生成…"中打开"ComfyUI 生成设置…"，或在设置的"安装"标签页中点击地址旁的"生成设置…"。更改提示词或种子后按"应用"。工作流在选择后立即使用。两者都会从当前页面开始重新生成，完成的动画会自动保存。用更改后的条件生成的动画会与标准动画分开保存。恢复标准后，会继续使用之前生成的动画。

用"AI生成"标签页的"预览重新生成"生成的动画只是试用，不会自动保存。满意时请按旁边的"保存到此页"。要更改已有专用设置的页面的提示词，请在"应用"之后再按"AI生成"标签页中的"应用"。

- **提示词**：按您所写的内容原样发送给 ComfyUI。有脸的部分和没有脸的部分可以分别填写。建议使用英语。可用"填入标准提示词"填入后再修改。更改提示词后的第一次生成约多花 19 秒。
- **种子**：提示词不变，生成不同的动画。0 为标准。只想试试时，不改任何设置直接按"预览重新生成"，每次都会得到不同的动画。
- **眨眼与口部动作**：AI 生成画面上的滑块。0% 为标准。数值越高，草图中的嘴张得越大；从 50% 起还会加入"正在说话"的提示词。眨眼的提示词从 1% 起加入。效果因画面而异。
- **工作流**："身体和脸／仅脸部"与"身体和脸（高画质）"可分别选择。

**交给AI（大幅动作）**（v0.7.2 起）：不使用草图，只根据原图，按场景做出大幅动作。

- ComiColorMate 用小型 AI 识别画面内容，把每个分格分为以下两种之一，并按固定规则写成英文提示词。
  - **表演**：正在做某事的画面，如喝、吃、笑、哭、喊、跑等。提示词按顺序写出 2～3 个动作。以 81 帧、4 步生成，约 5 秒循环一次。
  - **安静**：其他画面。只要求眨眼、呼吸以及头发和衣服的摆动。以 33 帧、2 步生成，约 2 秒循环一次。
  - 应用自己识别出运动方向的部分不属于这两种，仍按以前的方式生成（49 帧、2 步）。
- 只有动作频率设为“始终”时才按 5 秒和 2 秒循环；其他频率会缩短到该分格自身动作的长度。
- 对话框以及周围没有动作的文字保持原图不变：发送给 ComfyUI 的图片会去掉对话框，再把原来的对话框放回生成的动作之上。未能识别的对话框和画在运动部分上的文字可能会变形。
- “ComfyUI 生成设置…”中会显示已为当前图片发送的提示词。修改后按“用此提示词重新生成”，只用它重新生成这张图片的动画；要保留请按“保存到此页”。清空的部分会恢复为自动提示词。有多个动作部分时会标上 [1]、[2] 等编号，请把编号保留在行首。
- 提示词前的 [表演] 或 [安静] 表示该分格的分类。要更改时，把光标放在该提示词中，按“安静⇔表演”，再按“用此提示词重新生成”。提示词会按新的分类自动生成。
- 如果在“每张图片都附加的提示词”中填写了自己的提示词，会放在自动提示词之前，种子也有效。不使用眨眼与口部动作的滑块和所选的工作流，始终使用 [`workflow_act.json`](workflow_act.json) 的节点结构，只按上述方式改变帧数和步数。
- 需要标准的两个模型（HIGH 和 LOW）。
- 可能会短暂出现原图中没有的东西（尾巴、鸟、热气等），细线和小图案在动作中也可能变形。不满意时，请重新生成或选择其他项目。

**轻量版（仅 LOW）**：显存不足时可以尝试。不需要两个 HIGH 模型（表中的"仅标准"）。在工作流一栏中按"选择…"，选择本文件夹中的以下文件。按"恢复标准"即可恢复。

| 用途 | 文件 |
| --- | --- |
| 身体和脸／仅脸部 | [`workflow_low_only.json`](workflow_low_only.json) |
| 身体和脸（高画质） | [`workflow_hq_low_only.json`](workflow_hq_low_only.json) |

**使用自己修改的工作流**

1. 用"导出标准…"保存标准工作流，将文件拖入 ComfyUI 页面打开。
2. 修改步数、LoRA、模型、尺寸等。
3. 用 ComfyUI 菜单中的"导出（API）"保存，再按"选择…"选取。每次修改后请重新选择。

ComiColorMate 通过节点标题识别图片和提示词的位置，请勿更改以下标题。

| 标题 | 作用 | 没有时 |
| --- | --- | --- |
| `CCM key 0`、`CCM key 1`… | 草图图片，从 0 开始连续编号，至少两张。数量改变时，发送的草图数量也随之改变 | 无法使用 |
| `CCM output` | 成品图片的出口（输入 `images`） | 无法使用 |
| `CCM size` | 生成尺寸（`width`、`height`）。长宽比会按画面调整 | 保持工作流的尺寸 |
| `CCM prompt` | 接收提示词和眨眼与口部动作 | 应用的提示词和眨眼与口部动作无效 |
| `CCM prompt no face` | 接收没有脸的部分的提示词 | 填入 `CCM prompt` |
| `CCM seed` | 接收种子 | 应用的种子无效，不改任何设置重新生成也是同样的动画 |

应用中的提示词为空时，使用工作流中的提示词。种子为 0 时，使用工作流自带的种子。

### 5. 无法使用时

- **"无法连接"**：确认 ComfyUI 已启动，地址和端口正确。使用另一台电脑时，也请检查 `--listen` 和防火墙。
- **"没有节点"CCMKeys""或"UnetLoaderGGUF"**：完成第 2 节的步骤 1 和 2，然后重新启动 ComfyUI。
- **提示没有其他节点**：ComfyUI 的版本可能过旧，已确认的版本为 v0.50.0。请更新 ComfyUI 和 ComfyUI-GGUF。v0.7.0 附带的轻量版所用的 `ComfySwitchNode`（If/Else Switch）是 ComfyUI 自带的标准节点，无需另外安装。现在的轻量版已不再使用该节点。
- **"没有模型"…""**：对照第 2 节的表检查名称和位置。放在子文件夹中会找不到。
- **中途停止或 ComfyUI 退出**：可能是内存或显存不足，请尝试轻量版。

## ライセンス / Licenses / 许可

`ccm_keys.py` とワークフローはComiColorMateの一部で、MITライセンスです。モデルは同梱していません。各モデルの条件は配布元のページをご覧ください（2026-12-27の表示はどれもApache License 2.0）。 / `ccm_keys.py` and the workflows are part of ComiColorMate (MIT License). No model is included; see each model's page for its terms (all showed Apache License 2.0 on 2026-12-27). / `ccm_keys.py` 和工作流属于 ComiColorMate（MIT 许可）。不附带模型，各模型的条款请见发布页（2026-12-27 均显示为 Apache License 2.0）。
[Index-AniSora](https://huggingface.co/IndexTeam/Index-anisora) · [Wan2.2](https://huggingface.co/Wan-AI/Wan2.2-I2V-A14B) · [LightX2V](https://huggingface.co/lightx2v)
