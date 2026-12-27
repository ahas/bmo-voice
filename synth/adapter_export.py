"""Turns a voice's `lora.pt` into the `adapter.safetensors` a repository voice carries, checked as the reader checks
it. Run in an environment that holds torch, beside `reading.py`.

usage: python adapter_export.py <lora.pt> <adapter.safetensors>
"""

import sys

import torch
from safetensors.torch import save_file

import reading


def main() -> int:
    source, made = sys.argv[1:]
    folded = torch.load(source, map_location="cpu", weights_only=True)
    state = {name: tensor.contiguous() for name, tensor in folded["state"].items()}
    metadata = {"scale": repr(float(folded["scale"]))}

    try:
        reading.adapter_scale({name: list(tensor.shape) for name, tensor in state.items()}, metadata)
    except ValueError as why:
        print(why, file=sys.stderr)

        return 1

    save_file(state, made, metadata=metadata)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
