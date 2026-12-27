# AniSora local Vulkan bridge

Build with build.cmd (MSVC /O2 /LD /MT /EHsc /std:c++17 and Vulkan SDK headers).
It opens the worker's adapter (CCM_FFN_ADAPTER, the DXGI index; else the one with
the most dedicated VRAM) and the Vulkan device with the same LUID.
Link ggml-base, ggml-vulkan, d3d12, dxgi and vulkan-1. The local runtime
uses ONNX Runtime 1.22.1 with DirectML. Build the existing ggml b11368
(1fb7ef3e3327f18f1e99d294115b8493d54e196a) shared Vulkan backend with
ggml-b11368.patch applied; no model or new runtime assets are included.
Integer dot products ("int dot: 1" on stderr) are on when CCM_FFN_INTDOT is 1; the
worker sets that unless the variable is there already (0: off). They round the
activations to 8 bits as well: the two FFN products of a body went from 100 to
70 ms on the RX 6950 XT, their error in the check below from 0.024 to 0.005.

The reader can retain the existing face-only worker for up to six
seconds after a completed batch. Only the two immutable FFN GPU weight
buffers persist, and are reused once under the existing GPU lease.
Other settings, cancellation, timeout or local GPU demand discard the
worker. Older DLLs keep the existing behavior.

## Whole blocks in ggml (blocks.h)

The bridge first tries to run each block in ggml alone: attention, cross
attention and FFN in one graph per block, with no DirectML and no shared
buffers. "Blocks open: ..." on stderr and "ggml_blocks": "true" in the worker's
log say so. If that cannot open (no Vulkan device of the card's name or two of
them, a wrong answer in the check, no memory, weights that stay outside VRAM)
it says why and goes on as described in the next section. CCM_BLOCKS=0 always
does that, to compare; CCM_BLOCKS=1 never does and fails instead. The worker sets
1 on a 12 GB card, where the other way (12.3 GB) has no room.

It needs nothing new: the weights come from the pack's stack_w_bs32_lx.bin and
are repacked into Q4_0 while they load. They do not depend on the number of
tokens, so a face and a body share one stack (ccm_ffn_whole, ccm_ffn_grid).
Attention makes a table of weights for some heads at a time, with its sums in
32 bits; ggml's flash attention took 13 times as long for a body
(block-bench.cpp). The whole block's time is the first number of block_parts_ms.

CCM_BLOCK_TABLE_MB is the largest such table (420): the worker sets 210 on a 12 GB card,
which halves a body's heads at a time and takes 485 MB of work buffer instead of 677. The
result is the same to the byte, and a block took as long. CCM_BLOCK_SLOW_MS is the time for one
block above which its weights count as outside VRAM (800 for a body, 380 for a face): the worker
doubles it on a 12 GB card. A body's block whose weights were outside took 5504 ms.

To compare: CCM_BLOCK_HEADS (heads at a time in self attention), CCM_BLOCK_EXACT=0
(its sums in 16 bits), CCM_BLOCK_FINE (matrices kept away from integer dot
products: 63 the attention's, 192 the FFN's).

make_blocks_test.py runs the pack's own graph on the CPU and writes its inputs
and answers; blocks-test.cpp runs blocks.h on them and prints the difference
after each block. Both are for development only and run on a Linux software
Vulkan device too (GGML_VK_VISIBLE_DEVICES=0, CCM_BLOCK_SLOW_MS=9999999).

## The FFN alone in ggml

After its weights are loaded the bridge multiplies known numbers through the
shared buffers (first and last block) and compares a few rows with the CPU's
answer (ffn-check.h; "FFN check: error ..." on stderr). A wrong answer or an
error makes the worker use the DirectML stack instead, the slower way: at most
12.5 GB, no decoder loaded beside it, and rests between GPU calls.
The check also times the products. Weights that Windows put outside the card's
own memory give right answers about 25 times slower: they are loaded once more,
and if that does not help the worker uses the DirectML stack.

ccm_ffn_times gives the time in each part of a block (block_parts_ms in the
worker's log: attention and the first part, FFN up, GELU, FFN down, the rest).
CCM_FFN_QUEUE=compute puts the DirectML work on a compute queue instead of the
direct one, to compare how smooth the desktop stays; not measured yet.

The keys and values of the cross attention depend only on the text and the
picture. With keys_text.onnx, keys_image.onnx and stack_L_prefix-kv.onnx beside
the weights (made by make_kv.py, shipped in tools/anisora-fast, added to fast
files made earlier when the app starts) the bridge makes them on the GPU when
the text or the picture changes ("Attention keys: ..." on stderr) instead of in
every call. Prefix alone, RX 6950 XT, median per block: 239 to 202 ms at L=3168,
93 to 70 ms at L=960. Without those files, or with CCM_FFN_CTX=1, it runs the
first prefix graphs as before.

With those files and the fast VAE the worker opens the bridge on another thread
while CLIP and the VAE encoder run ("prefetch_fast_stack" in its log), if its
VRAM limit is 13.2 GB or more (a face: 11.5); stack_load_s is then only the time still waited
for. ccm_ffn_cancel_open(1) ends such an open early when the run is left.
CCM_FFN_SERIAL=1 opens it after the encoder as before, to compare.

ccm_ffn_open_for loads the DirectML graphs and the FFN's weights side by side
and makes the first part's text keys while it opens ("Attention keys: text … ms
ahead", then "Stack open: …" with the time of each side). It also loads the
graph for the pictures' keys (1.1 GB) unless a body's encoder is still running.
vram_after_stack_gb in the log is our own VRAM right after it.
CCM_FFN_SERIAL=1 also puts these loads one after the other again; 2 does only
that and still opens beside the encoder.
