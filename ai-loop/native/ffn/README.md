# AniSora local Vulkan FFN bridge

Build with MSVC /O2 /LD /MT /EHsc /std:c++17 and Vulkan SDK headers.
Link ggml-base, ggml-vulkan, d3d12, dxgi and vulkan-1. The local runtime
uses ONNX Runtime 1.22.1 with DirectML. Build the existing ggml b11368
(1fb7ef3e3327f18f1e99d294115b8493d54e196a) shared Vulkan backend with
ggml-b11368.patch applied; no model or new runtime assets are included.

The reader can retain the existing face-only worker for up to six
seconds after a completed batch. Only the two immutable FFN GPU weight
buffers persist, and are reused once under the existing GPU lease.
Other settings, cancellation, timeout or local GPU demand discard the
worker. Older DLLs keep the existing behavior.
