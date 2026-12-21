"""Compile a custom AniSora prompt from local safetensors, without network access."""
import argparse
import os
from pathlib import Path
import sys
import tempfile

MAX_CHARS = 4096
MAX_BYTES = 16384
MAX_TOKENS = 512
HIDDEN = 4096
PROJECTED = 5120
OUTPUT_BYTES = MAX_TOKENS * PROJECTED * 2


def read_prompt(path):
    with path.open("rb") as handle:
        data = handle.read(MAX_BYTES + 1)
    if len(data) > MAX_BYTES:
        raise ValueError("prompt file exceeds 16 KiB")
    text = data.decode("utf-8-sig")
    if not text.strip() or "\x00" in text:
        raise ValueError("prompt must be nonempty text without NUL characters")
    if len(text) > MAX_CHARS:
        raise ValueError("prompt exceeds 4096 characters")
    return text


def write_atomic(path, data, expected=None):
    if expected is not None and len(data) != expected:
        raise RuntimeError("wrong output size")
    fd, temp = tempfile.mkstemp(prefix=".ccm-prompt-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as output:
            output.write(data)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temp, path)
    finally:
        try:
            os.unlink(temp)
        except FileNotFoundError:
            pass


def setup_cpu():
    # Apply before importing transformers/huggingface_hub/torch.
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"
    os.environ["DO_NOT_TRACK"] = "1"
    os.environ["OMP_NUM_THREADS"] = "2"
    os.environ["MKL_NUM_THREADS"] = "2"

    os.environ["OPENBLAS_NUM_THREADS"] = "2"
    if os.name == "nt":
        # Load current system Visual C++ runtime before older portable Python's
        # bundled copy, matching the established local bake environment.
        import ctypes
        system32 = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32"
        for name in ("vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll"):
            try:
                ctypes.WinDLL(str(system32 / name))
            except OSError:
                pass
        ctypes.windll.kernel32.SetPriorityClass(ctypes.windll.kernel32.GetCurrentProcess(), 0x4000)

    import torch

    torch.set_num_threads(2)
    torch.set_num_interop_threads(1)


def encode(text, encoder_dir, anisora_file, lora_file, projection_file=None):
    setup_cpu()
    import torch
    import torch.nn.functional as f
    from transformers import AutoTokenizer, UMT5EncoderModel

    tokenizer = AutoTokenizer.from_pretrained(
        encoder_dir / "tokenizer", local_files_only=True, trust_remote_code=False
    )
    tokens = tokenizer(
        [text], padding=False, truncation=False, return_attention_mask=True,
        return_tensors="pt", verbose=False,
    )
    length = tokens.input_ids.shape[-1]
    if not 1 <= length <= MAX_TOKENS:
        return None

    model = UMT5EncoderModel.from_pretrained(
        encoder_dir / "text_encoder", torch_dtype=torch.bfloat16,
        local_files_only=True, low_cpu_mem_usage=True, use_safetensors=True,
    ).eval()
    with torch.inference_mode():
        encoded = model(tokens.input_ids, tokens.attention_mask).last_hidden_state
        if tuple(encoded.shape) != (1, length, HIDDEN):
            raise ValueError("incompatible encoder dimensions")
        v = torch.zeros((1, MAX_TOKENS, HIDDEN), dtype=torch.float32)
        v[:, :length] = encoded.float()
    del model, encoded

    w = read_projection(anisora_file, lora_file, projection_file)
    with torch.inference_mode():
        w0, b0, w2, b2 = (w[name] for name in WEIGHTS)
        result = f.linear(f.gelu(f.linear(v, w0, b0), approximate="tanh"), w2, b2).half()
        if tuple(result.shape) != (1, MAX_TOKENS, PROJECTED) or not torch.isfinite(result).all().item():
            raise ValueError("invalid projected prompt")
        return result.numpy().astype("<f2", copy=False).tobytes()


WEIGHTS = {
    "text_embedding.0.weight": (PROJECTED, HIDDEN),
    "text_embedding.0.bias": (PROJECTED,),
    "text_embedding.2.weight": (PROJECTED, PROJECTED),
    "text_embedding.2.bias": (PROJECTED,),
}


def read_base_tensor(handle, header, payload, name, shape):
    # Avoid memory-mapping the ~61 GiB checkpoint: on Windows committing the
    # mapping can exceed the pagefile even though we need only four tensors.
    import torch

    entry = header[name]
    dtype = {"BF16": torch.bfloat16, "F16": torch.float16, "F32": torch.float32}[entry["dtype"]]
    start, end = entry["data_offsets"]
    import math
    size = math.prod(shape) * torch.empty((), dtype=dtype).element_size()
    if tuple(entry["shape"]) != shape or start < 0 or end - start != size:
        raise ValueError("bad projection tensor")
    handle.seek(payload + start)
    data = bytearray(size)
    if handle.readinto(data) != size:
        raise ValueError("incomplete projection tensor")
    return torch.frombuffer(data, dtype=dtype).reshape(shape).float()


def read_projection(anisora_file, lora_file, projection_file=None):
    import torch
    from safetensors import safe_open

    if projection_file is not None:
        with safe_open(projection_file, framework="pt", device="cpu") as handle:
            if set(handle.keys()) != set(WEIGHTS):
                raise ValueError("unexpected projection contents")
            result = {name: handle.get_tensor(name) for name in WEIGHTS}
            if any(
                tuple(result[name].shape) != shape or result[name].dtype != torch.float32
                for name, shape in WEIGHTS.items()
            ):
                raise ValueError("incompatible projection dimensions or type")
            return result

    import json
    import struct

    with (
        anisora_file.open("rb") as base,
        safe_open(lora_file, framework="pt", device="cpu") as lora,
        torch.inference_mode(),
    ):
        size, = struct.unpack("<Q", base.read(8))
        if not 0 < size <= 8 * 1024 * 1024:
            raise ValueError("invalid checkpoint header size")
        header = json.loads(base.read(size))
        keys = set(lora.keys())

        def tensor(key, suffix, shape):
            name = f"{key}.{suffix}"
            projection = read_base_tensor(base, header, 8 + size, name, shape)
            layer = f"diffusion_model.{key}"
            up, down = f"{layer}.lora_up.weight", f"{layer}.lora_down.weight"
            if suffix == "weight" and (up in keys or down in keys):
                projection = projection + (lora.get_tensor(up).float() @ lora.get_tensor(down).float()).reshape(shape)
            diff = f"{layer}.diff" if suffix == "weight" else f"{layer}.diff_b"
            if diff in keys:
                projection = projection + lora.get_tensor(diff).float().reshape(shape)
            return projection

        return {
            name: tensor(*name.rsplit(".", 1), shape)
            for name, shape in WEIGHTS.items()
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("prompt-file", "output", "encoder-dir", "anisora-dir", "lora", "projection"):
        parser.add_argument(f"--{name}", type=Path, required=(name == "output"))
    parser.add_argument("--build-projection", action="store_true",
                        help="write merged AniSora text weights as .safetensors; no encoder needed")
    args = parser.parse_args()

    def error(message):
        print(message, file=sys.stderr)
        return 1

    if args.build_projection:
        if not args.anisora_dir or not args.lora or args.projection or args.prompt_file or args.encoder_dir:
            parser.error("--build-projection requires --anisora-dir and --lora only, besides --output")
    elif not args.prompt_file or not args.encoder_dir or (
        (args.projection is not None and (args.anisora_dir or args.lora))
        or (args.projection is None and (not args.anisora_dir or not args.lora))
    ):
        parser.error("encoding requires --prompt-file, --encoder-dir and either --projection or --anisora-dir with --lora")

    if not args.build_projection:
        try:
            text = read_prompt(args.prompt_file)
        except UnicodeError:
            return error("Prompt file is not valid UTF-8.")
        except OSError:
            return error("Cannot read prompt file.")
        except ValueError as exc:
            return error(str(exc))

    try:
        encoder = args.encoder_dir.resolve(strict=True) if args.encoder_dir else None
        checkpoint = ((args.anisora_dir / "diffusion_pytorch_model.safetensors").resolve(strict=True)
                      if args.anisora_dir else None)
        lora = args.lora.resolve(strict=True) if args.lora else None
        projection = args.projection.resolve(strict=True) if args.projection else None
        output = args.output
        dest = output.resolve()
        expected_suffix = ".safetensors" if args.build_projection else ".f16"
        inputs = [p for p in (checkpoint, lora, projection) if p is not None]
        if (
            output.suffix.lower() != expected_suffix or output.is_symlink()
            or dest.suffix.lower() != expected_suffix or not output.parent.is_dir()
            or (args.prompt_file and dest == args.prompt_file.resolve(strict=True))
            or (encoder and dest.is_relative_to(encoder))
            or (checkpoint and not args.build_projection and dest.is_relative_to(checkpoint.parent))
            or dest in inputs
        ):
            return error("Output must be a separate file with the expected extension.")
        if (
            (encoder and (not (encoder / "tokenizer").is_dir() or not (encoder / "text_encoder").is_dir()))
            or any(not p.is_file() or p.suffix.lower() != ".safetensors" for p in inputs)
        ):
            return error("Local tokenizer, encoder or model weights are missing.")
    except (OSError, RuntimeError):
        return error("Cannot resolve local input or output paths.")

    # Optional local libraries can print paths/diagnostics on failure. Suppress
    # both streams while they execute; emit only actionable error categories.
    try:
        import contextlib
        with (
            open(os.devnull, "w", encoding="utf-8") as sink,
            contextlib.redirect_stdout(sink),
            contextlib.redirect_stderr(sink),
        ):
            if args.build_projection:
                setup_cpu()
                from safetensors.torch import save
                weights = read_projection(checkpoint, lora)
                data = save(weights, metadata={"format": "ccm-anisora-text-projection-v1"})
            else:
                data = encode(text, encoder, checkpoint, lora, projection)
    except ImportError:
        return error("Local Python needs torch, transformers, safetensors and the model tokenizer dependencies.")
    except Exception:
        return error("Local prompt encoding failed. Check model compatibility and available RAM.")
    if data is None:
        return error("Prompt exceeds the encoder limit of 512 tokens.")
    try:
        write_atomic(output, data, None if args.build_projection else OUTPUT_BYTES)
    except (OSError, RuntimeError):
        return error("Cannot write the encoded prompt.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
