# ccm-ai-loop

`ComiColorMate-AiLoop.exe` turns a ComiColorMate GIF (plus, optionally, its original image) into an
AI-finished seamless loop (about 3 s at 12 fps). A single image alone also works (free image-to-video).

- Model: Kandinsky 6.0 Lite distill (MIT), video-to-video from PiFlow step 8 (2 model steps).
- VAE: TAEHV (madebyollin/taehv, MIT) in place of the HunyuanVideo VAE.
  AniSora's own VAE runs from graphs built into the exe (`vae/`, `src/vae.rs`): half precision, 3x3x3
  convolutions as 3x3 ones, weights converted from the installed pack in memory. If they do not load,
  the pack's graphs run as before; `CCM_VAE_FULL=1` asks for those, to compare.
- Runtime: the app's ONNX Runtime 1.22 + DirectML (`ComiColorMate-data/runtime-0.1`), loaded at run time.
  No Python and no new crates (same pinned `image` / `windows` versions as the app).
- GPU: the adapter with the most dedicated VRAM (never the integrated GPU), `--adapter N` to force.
  Every GPU call is followed by a pause of `call * (1/util - 1)` (`--util`, default 0.95).
  Stops with exit code 91 when this process uses more than 12.5 GB dedicated (less on a smaller or busier card) or 1.5 GB shared GPU memory,
  90 when free RAM is below 6 GB. One run at a time (lock file in %TEMP%).
  While a stack still loads on another thread its uploads count as shared memory: our calls then wait until
  that is under 1.5 GB again (`upload_wait_s`) instead of ending the run. Once it has loaded the limit ends it.
  AniSora's quick path does not pause (`src/pace.rs`), except: `--util` under 0.75, no Vulkan
  FFN, or a card named in `gpu-rest.txt` in the pack folder. That file is written after a GPU
  error, or when the PC went down during a run; delete it to try full pace again.

## Use

Drop a GIF and its original image (or one image) onto the exe. Output: `<name>-ai-loop.gif`
(and `.mp4` when `ffmpeg.exe` is on PATH or given with `--ffmpeg`) next to the input.

Options: `--start N` (0-9, default 8 = 2 steps with a GIF, 0 for an image; 7 = 3 steps, about 6 s slower at 384), `--reuse-parts A-B|none` (2 steps default 2-5: the second step skips
  core parts 2..5 and reuses their first-step residual; PSNR 32.1 dB vs the full step), `--raw` (write `<out>.rgb` for the app instead of a GIF: "CCMAL001", width, height, frames, frame ms as u32 LE,
  then RGB frames), `--seed N`, `--preset NAME`
(`motion`, `sizzle`, `sizzle_free`), `--small` (320x320), `--out PATH` (no extension), `--pack DIR`,
`--runtime DIR`, `--no-wait`, `--core-fusion` (DML graph fusion on the core: -5 % time, +2.7 GB VRAM). AniSora: `--ani-keys N` (3-29 draft frames shown to the model, evenly spread; the pack has 5). Test only: `--ani-key-list 0,3,6,...,28` (those frames). Test only: `--dump DIR`, `--clip-raw FILE`.

Shapes: square 384x384, portrait 320x448 (aspect < 0.85), landscape 448x320 (aspect > 1.18), chosen from
the original image (or the artwork area of the GIF).

## Speed (RX 6950 XT, bench GIF, one run each)

| shape / steps | total | wall |
|---|---|---|
| 384, 3 steps (`--start 7`) | 23.3 s | 24.0 s |
| 384, 2 steps, `--reuse-parts none` | 16.9 s | 17.5 s |
| 384, 2 steps (default, reuse 2-5) | 13.7 s | 14.1 s |
| 320, 2 steps (`--small --start 8`) | 13.1 s | 13.6 s |

Almost all of it is the 32 transformer blocks (24 GPU calls of 0.7-1.0 s at 384, 3 steps); self-attention over
6912 tokens is about 0.1 s per block on DirectML whatever the head chunking (7/14/28 heads), and the
com.microsoft MultiHeadAttention op was only 8 % faster. The weights load on a second thread during the clip
and the encode.

## Model pack

`ai-pack/` is searched in `ComiColorMate-data/ai-pack`, then `temp/wan22-dml/ai-pack`, upward from the exe.
It is built by `temp/wan22-dml/scripts/k6_pack.py` + `k6_pack_upload.py` (Python, offline, once) and holds:
`manifest.txt`, `core/` (shared 4-block graph per shape, 8 weight blobs, upload graph), `embed/`, `out/`,
`rope/`, `presets/` (prompt embeddings precomputed for all 10 steps), `taehv/`. About 3.3 GB.

## Build

    cd ai-loop
    cargo build --release      # target\release\ComiColorMate-AiLoop.exe
    cargo test --release

Validated against the torch-free Python reference (`scripts/k6_ai_loop_nt.py`): identical latents and
frames for the same draft clip, seed and preset.