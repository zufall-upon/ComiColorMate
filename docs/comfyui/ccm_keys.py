# The node ComiColorMate's workflows need ("CCMKeys"). Copy this file into
# ComfyUI/custom_nodes and restart ComfyUI. It has no other requirements.
#
# Copyright (c) 2026 zufall-upon. MIT License (see LICENSE of ComiColorMate).
import torch
import node_helpers
import comfy.model_management


class CCMKeys:
    """Puts the key pictures at their frames of an image-to-video model's input.

    `images` holds, for `batch_size` parts, all pictures of the first key, then all
    of the second, and so on. `positions` names each key's frame ("0,7,14"); empty:
    evenly over `length`.
    """
    @classmethod
    def INPUT_TYPES(cls):
        return {"required": {
            "positive": ("CONDITIONING",), "negative": ("CONDITIONING",),
            "vae": ("VAE",), "images": ("IMAGE",),
            "width": ("INT", {"default": 352, "min": 16, "step": 16}),
            "height": ("INT", {"default": 288, "min": 16, "step": 16}),
            "length": ("INT", {"default": 29, "min": 5, "step": 4}),
            "positions": ("STRING", {"default": ""}),
            "batch_size": ("INT", {"default": 1, "min": 1, "max": 4}),
        }}

    RETURN_TYPES = ("CONDITIONING", "CONDITIONING", "LATENT")
    FUNCTION = "encode"
    CATEGORY = "CCM"

    def encode(self, positive, negative, vae, images, width, height, length, positions, batch_size):
        count = len(images) // batch_size
        if not count or len(images) % batch_size or length % 4 != 1 or width % 16 or height % 16:
            raise ValueError("Expected complete key batches, 4n+1 frames and multiples of 16 pixels")
        ids = ([int(x) for x in positions.split(",")] if positions.strip() else
               [round(i * (length - 1) / max(1, count - 1)) for i in range(count)])
        if len(ids) != count or ids != sorted(set(ids)) or min(ids) < 0 or max(ids) >= length:
            raise ValueError("Supply one increasing zero-based position per key")
        frames = torch.nn.functional.interpolate(images[..., :3].movedim(-1, 1),
            size=(height, width), mode="bicubic", align_corners=False).movedim(1, -1).clamp_(0, 1)
        video = frames.new_full((length, height, width, 3), 0.5)
        encoded = []
        for part in range(batch_size):
            video[ids] = frames[part::batch_size]
            encoded.append(vae.encode(video))
        z = torch.cat(encoded)
        # ComfyUI inverts concat_mask (0: a given frame). The first frame counts four times.
        mask = z.new_ones(length)
        mask[ids] = 0
        mask = torch.cat((mask[:1].repeat(3), mask)).view(1, -1, 4, 1, 1).transpose(1, 2)
        values = {"concat_latent_image": z, "concat_mask": mask.expand(batch_size, 4, *z.shape[2:])}
        return (node_helpers.conditioning_set_values(positive, values),
                node_helpers.conditioning_set_values(negative, values),
                {"samples": torch.zeros_like(z, device=comfy.model_management.intermediate_device())})


NODE_CLASS_MAPPINGS = {"CCMKeys": CCMKeys}
NODE_DISPLAY_NAME_MAPPINGS = {"CCMKeys": "CCM key pictures"}
