# AniSora local Vulkan FFN bridge

Build with build.cmd (MSVC /O2 /LD /MT /EHsc /std:c++17 and Vulkan SDK headers).
It opens the worker's adapter (CCM_FFN_ADAPTER, the DXGI index; else the one with
the most dedicated VRAM) and the Vulkan device with the same LUID.
Link ggml-base, ggml-vulkan, d3d12, dxgi and vulkan-1. The local runtime
uses ONNX Runtime 1.22.1 with DirectML. Build the existing ggml b11368
(1fb7ef3e3327f18f1e99d294115b8493d54e196a) shared Vulkan backend with
ggml-b11368.patch applied; no model or new runtime assets are included.

The reader can retain the existing face-only worker for up to six
seconds after a completed batch. Only the two immutable FFN GPU weight
buffers persist, and are reused once under the existing GPU lease.
Other settings, cancellation, timeout or local GPU demand discard the
worker. Older DLLs keep the existing behavior.

After its weights are loaded the bridge multiplies known numbers through the
shared buffers (first and last block) and compares a few rows with the CPU's
answer (ffn-check.h; "FFN check: error ..." on stderr). A wrong answer or an
error makes the worker use the DirectML stack instead, the slower way: at most
12.5 GB, no decoder loaded beside it, and rests between GPU calls.

ccm_ffn_times gives the time in each part of a block (block_parts_ms in the
worker's log: attention and the first part, FFN up, GELU, FFN down, the rest).
CCM_FFN_QUEUE=compute puts the DirectML work on a compute queue instead of the
direct one, to compare how smooth the desktop stays; not measured yet.
