#!/usr/bin/env python
"""The reader: Fish S2-Pro, quantized onto the card, reading lines in a voice's delivery as a stream (docs/voice-plan.md,
「The reader」). It runs in the fish-speech environment as a child of the speech server, which holds the card's lock and
says when the card may be used.

The server writes one JSON object a line on standard input:

- `{do: "load", voice, voices?}`: stand on the card for this voice, loading it, coming back to it or writing it into
  the model that stands; answered `ready`. `voices` is every voice it may be asked for, the default first: between
  lines the weights of `--voices-ready` of their adapters are copied to host memory, so a change to one is short;
- `{do: "say", id, text, passage, live, voice}`: read a line; `passage` names the answer it is a sentence of, or is null;
  `live` is `{talk, line, ahead_of}` for a line of a live talk and else null (`reading.Turns`);
- `{do: "drop", id}`: leave the line;
- `{do: "park"}`: empty the card, the weights and every line in hand kept in host memory; answered `parked`.

A `voice` is `{folder, adapter, reference_words, temperature, top_p, breaths, names?, speed?, pauses?}`, `speed` and
`pauses` the line's pace (`pace.Pace`), 1 where left out, `adapter` the file folded into the model where it stands: a `.safetensors` one is read as that alone (`reading.adapter_scale`). Each answer on standard output is a JSON object a
line: `{did: "ready"}`, `{did: "parked"}`, `{did: "block", id, bytes}` followed by that many bytes of 32-bit float mono
samples at 44.1 kHz, `{did: "end", id}` and `{did: "failed", id, why}`, the id null where the load failed.
`{did: "building"}` and `{did: "built"}` stand around weights made from the checkpoint that a line or a load waits
for. A closed standard input ends the process.

usage: <fish-speech>/.venv/bin/python voice-reader.py --fish <dir> --base <dir> --compiled <dir> --lines-at-once <n>
       [--voices-ready <n>]
"""

import argparse
import json
import os
import queue
import sys
import threading
import time
import traceback
from collections import OrderedDict
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

import reading
import stray
from pace import Pace

# The positions the model is built with: the voice's clip, what is carried, a bundle's words and its sound.
CONTEXT = 4096
SEED = 5310
TOP_K = 30
# How far under the loudness speech is held against a window counts as quiet to the pace.
PAUSE_UNDER_DB = 35


def journal(said: str) -> None:
    print(f"voice-reader: {said}", file=sys.stderr, flush=True)


def checked_scale(adapter: Path) -> float:
    """The scale of a safetensors adapter whose header holds, its tensors unread."""
    from safetensors import safe_open

    with safe_open(adapter, framework="pt") as file:
        shapes = {name: file.get_slice(name).get_shape() for name in file.keys()}

        return reading.adapter_scale(shapes, file.metadata())


def read_adapter(adapter: Path) -> tuple[dict, float]:
    """The adapter's pairs and the scale they are folded in by."""
    import torch

    if adapter.suffix != ".safetensors":
        folded = torch.load(adapter, map_location="cpu", weights_only=True)

        return folded["state"], float(folded["scale"])

    from safetensors.torch import load_file

    scale = checked_scale(adapter)

    return load_file(adapter, device="cpu"), scale


def linears_of(model) -> dict:
    """The model's Linear layers by name."""
    import torch

    return {name: module for name, module in model.named_modules() if isinstance(module, torch.nn.Linear)}


def adapter_layers(state: dict, linears: dict) -> list:
    """The names of the layers the adapter's pairs are for, each a Linear the pair fits."""
    names = sorted({key.rsplit(".", 1)[0] for key in state})

    for name in names:
        a, b = state[f"{name}.lora_A"], state[f"{name}.lora_B"]

        if name not in linears or (b.shape[0], a.shape[1]) != tuple(linears[name].weight.shape):
            raise ValueError(f"the adapter's {name} does not fit the model's layer")

    return names


def adapted(weight, state: dict, scale: float, name: str):
    """A layer's weight with the adapter's pair for it added in."""
    a = state[f"{name}.lora_A"].float()
    b = state[f"{name}.lora_B"].float()

    return (weight.float() + scale * (b @ a)).to(weight.dtype)


def fold(model, adapter: Path) -> None:
    """The adapter added into the weights of the layers it names."""
    state, scale = read_adapter(adapter)
    linears = linears_of(model)

    for name in adapter_layers(state, linears):
        linears[name].weight.data = adapted(linears[name].weight.data, state, scale, name)


def quantizations() -> dict:
    """How the layers are quantized, by the prefix of their names: the slow model's to int4 in groups of 32, the fast
    model's to int8."""
    from torchao.quantization import Int4WeightOnlyConfig, Int8WeightOnlyConfig

    return {"layers.": Int4WeightOnlyConfig(group_size=32, version=1), "fast_layers.": Int8WeightOnlyConfig()}


def build_model(base: Path, adapter: Path):
    """The two autoregressive models with the adapter folded in, quantized a layer at a time onto the card."""
    import torch
    from fish_speech.models.text2semantic.llama import DualARTransformer, precompute_freqs_cis
    # Imported before the meta device is entered: the tokenizer's library cannot be imported inside it.
    from fish_speech.tokenizer import FishTokenizer  # noqa: F401
    from torchao.quantization import quantize_

    with torch.device("meta"):
        model = DualARTransformer.from_pretrained(str(base), load_weights=True, max_length=CONTEXT)

    config = model.config
    model.freqs_cis = precompute_freqs_cis(config.max_seq_len, config.head_dim, config.rope_base)
    model.causal_mask = torch.tril(torch.ones(config.max_seq_len, config.max_seq_len, dtype=torch.bool))
    model.fast_freqs_cis = precompute_freqs_cis(config.num_codebooks, config.fast_head_dim, config.rope_base)
    left = [name for name, tensor in [*model.named_parameters(), *model.named_buffers()] if tensor.is_meta]

    if left:
        raise RuntimeError(f"the base weights left {len(left)} tensors unloaded, {left[0]} first")

    if adapter.is_file():
        fold(model, adapter)

    model.eval()

    def linear_of(prefix: str):
        return lambda module, name: isinstance(module, torch.nn.Linear) and name.startswith(prefix)

    for prefix, quantization in quantizations().items():
        quantize_(model, quantization, filter_fn=linear_of(prefix), device="cuda")

    return model.to(device="cuda")


def quantized(weight, name: str):
    """A layer's weight as `build_model` holds it: quantized by its name's prefix, or as it is where none names it."""
    import torch
    from torchao.quantization import quantize_

    quantization = next((how for prefix, how in quantizations().items() if name.startswith(prefix)), None)

    if quantization is None:
        return weight

    # torchao quantizes the children of a module, so the layer stands alone in one.
    holder = torch.nn.Module()
    holder.linear = torch.nn.Linear(weight.shape[1], weight.shape[0], bias=False, device="meta")
    holder.linear.weight = torch.nn.Parameter(weight, requires_grad=False)
    quantize_(holder, quantization, device="cuda")

    return holder.linear.weight


def layer_weights(base: Path, adapter: Path, linears: dict) -> Iterator[tuple]:
    """`(name, weight)` for each of `linears`, each weight as `build_model` makes it with this adapter, one layer in
    memory at a time. An adapter that does not fit is refused before the first."""
    from fish_speech.models.text2semantic.llama import _remap_fish_qwen3_omni_keys
    from safetensors import safe_open

    state, scale = read_adapter(adapter) if adapter.is_file() else ({}, 0.0)
    paired = set(adapter_layers(state, linears))
    shards = json.loads((base / "model.safetensors.index.json").read_text())["weight_map"]
    stored = _remap_fish_qwen3_omni_keys(OrderedDict((name, name) for name in shards))

    for name in linears:
        kept = stored[f"{name}.weight"]

        with safe_open(base / shards[kept], framework="pt", device="cpu") as file:
            weight = file.get_tensor(kept)

        if name in paired:
            weight = adapted(weight, state, scale, name)

        yield name, quantized(weight, name)


def build_codec(base: Path, device: str = "cuda", dtype=None):
    """The codec, with each of its transformers' attention mask made at that transformer's own block length rather than
    the 32,768 its code builds them at."""
    import hydra
    import torch
    from hydra import compose, initialize_config_dir
    from hydra.utils import instantiate

    # Imported for the resolvers it registers, and for where the package's configurations stand beside it.
    import fish_speech.models.dac.inference as codec_code

    hydra.core.global_hydra.GlobalHydra.instance().clear()

    with initialize_config_dir(version_base="1.3", config_dir=str(Path(codec_code.__file__).parents[2] / "configs")):
        codec = instantiate(compose(config_name="modded_dac_vq"))

    for module in codec.modules():
        block = getattr(getattr(module, "config", None), "block_size", None)

        if isinstance(block, int) and isinstance(getattr(module, "causal_mask", None), torch.Tensor):
            module.causal_mask = torch.tril(torch.ones(block, block, dtype=torch.bool))

    state = torch.load(base / "codec.pth", map_location="cpu", mmap=True, weights_only=True)
    state = state.get("state_dict", state)

    if any("generator" in key for key in state):
        state = {key.replace("generator.", ""): value for key, value in state.items() if "generator." in key}

    codec.load_state_dict(state, strict=False, assign=True)

    return codec.eval().to(dtype=torch.bfloat16 if dtype is None else dtype).to(device)


def decoded(codec, codes, made: int):
    """The sound of the frames of `codes` from `made` on: the whole bundle's codes dequantized, since the quantizer
    reads across them, and only the new frames decoded, on `LEFT_FRAMES` before them."""
    latents = codec.quantizer.decode(codes[None])
    per = latents.shape[-1] // codes.shape[1]
    low = max(0, made - reading.LEFT_FRAMES)

    return codec.decoder(latents[..., low * per:]).squeeze()[(made - low) * reading.HOP:]


def leaves(tensor):
    """The tensors that own memory under `tensor`: itself, or the inner ones of a quantized wrapper."""
    from torch.utils._python_dispatch import is_traceable_wrapper_subclass

    if not is_traceable_wrapper_subclass(tensor):
        yield tensor

        return

    for name in tensor.__tensor_flatten__()[0]:
        yield from leaves(getattr(tensor, name))


def written(into, made: list) -> None:
    """`made`, the inner tensors of a weight, copied into those `into` already holds, so nothing that reads them
    moves."""
    import torch

    with torch.no_grad():
        for held, given in zip(leaves(into), made, strict=True):
            held.copy_(given, non_blocking=True)


def pinned(tensor):
    """`tensor` copied into page-locked host memory, which is never swapped out."""
    import torch

    copy = torch.empty(tensor.shape, dtype=tensor.dtype, pin_memory=True)

    with torch.no_grad():
        copy.copy_(tensor)

    return copy


def available_memory() -> int:
    """The host memory a process can take without swapping, in bytes."""
    rows = Path("/proc/meminfo").read_text().splitlines()

    return next(int(row.split()[1]) * 1024 for row in rows if row.startswith("MemAvailable:"))


def card_storages(modules) -> list:
    """Every card storage the modules hold, each once."""
    import torch

    found = {}

    for root in modules:
        for module in root.modules():
            held = [*module._parameters.values(), *module._buffers.values(),
                    *(value for value in vars(module).values() if isinstance(value, torch.Tensor))]

            for tensor in held:
                for leaf in () if tensor is None else leaves(tensor):
                    if leaf.is_cuda:
                        storage = leaf.untyped_storage()

                        if storage.nbytes():
                            found[storage.data_ptr()] = storage

    return list(found.values())


class FrameStep:
    """The step that makes one frame once the prompt is read: the slow model's token and the fast model's codebooks,
    sampled as fish-speech's own decode step samples them, compiled by inductor at its fixed shapes and replayed as one
    CUDA graph. Its attention reads the whole context, masked to what has been written. The graph reads the weights
    and caches at the addresses they had when it was captured, so it is let go (`forget`) before they move and captured
    again by the next frame; the compiled kernels outlive every graph. A step that fails to compile is taken uncompiled
    from then on."""

    def __init__(self) -> None:
        import torch
        import torch._inductor.config
        from fish_speech.models.text2semantic.inference import decode_one_token_ar

        # Random numbers drawn by the same calls as uncompiled.
        torch._inductor.config.fallback_random = True

        def frame(model, x, input_pos, temperature, top_p, top_k, semantic_logit_bias, previous_tokens):
            return decode_one_token_ar(model, x, input_pos, temperature, top_p, top_k, semantic_logit_bias, None, None,
                                       previous_tokens=previous_tokens)

        self.plain = frame
        self.compiled = torch.compile(frame, mode="default", fullgraph=True, dynamic=False)
        self.broken = False
        # How long the last capture took, in seconds: one that compiled is told by it.
        self.captured_s = 0.0
        self.forget()

    def forget(self) -> None:
        self.graph = None
        self.inputs: list | None = None
        self.sampling: tuple | None = None
        self.out = None

    def __call__(self, model, x, input_pos, temperature, top_p, semantic_logit_bias, previous_tokens):
        import torch
        from torch.nn.attention import SDPBackend, sdpa_kernel

        with sdpa_kernel(SDPBackend.MATH):
            if not self.broken and self.graph is None:
                try:
                    self.capture(model, x, input_pos, temperature, top_p, semantic_logit_bias, previous_tokens)
                except torch.cuda.OutOfMemoryError:
                    self.forget()
                    raise
                except Exception as failure:
                    journal(f"the frame step could not be compiled, so it runs uncompiled: {type(failure).__name__}: {failure}")
                    self.broken = True
                    self.forget()

            if self.broken:
                return self.plain(model, x, input_pos, temperature, top_p, TOP_K, semantic_logit_bias, previous_tokens)

        frame_x, frame_pos, frame_previous, *sampled = self.inputs
        frame_x.copy_(x)
        frame_pos.copy_(input_pos)
        frame_previous.copy_(previous_tokens)

        # The sampling's tensors stand the same for every frame of a line, so they are copied in only where others are
        # handed in.
        if any(held is not given for held, given in zip(self.sampling, (temperature, top_p, semantic_logit_bias))):
            for into, given in zip(sampled, (temperature, top_p, semantic_logit_bias)):
                into.copy_(given)

            self.sampling = (temperature, top_p, semantic_logit_bias)

        self.graph.replay()

        return self.out

    def capture(self, model, x, input_pos, temperature, top_p, semantic_logit_bias, previous_tokens) -> None:
        """The compiled frame run twice on a side stream, as a capture asks, then captured on copies of the inputs; the
        generator's state is put back after."""
        import torch

        started = time.monotonic()
        inputs = [tensor.clone() for tensor in (x, input_pos, previous_tokens, temperature, top_p, semantic_logit_bias)]
        frame_x, frame_pos, frame_previous, frame_temperature, frame_top_p, frame_bias = inputs
        arguments = (model, frame_x, frame_pos, frame_temperature, frame_top_p, TOP_K, frame_bias, frame_previous)
        drawn = torch.cuda.get_rng_state()
        side = torch.cuda.Stream()
        side.wait_stream(torch.cuda.current_stream())

        with torch.cuda.stream(side):
            for _ in range(2):
                self.compiled(*arguments)

        torch.cuda.current_stream().wait_stream(side)
        graph = torch.cuda.CUDAGraph()

        with torch.cuda.graph(graph):
            out = self.compiled(*arguments)

        torch.cuda.set_rng_state(drawn)
        torch.cuda.synchronize()
        self.graph, self.inputs, self.out = graph, inputs, out
        self.sampling = (temperature, top_p, semantic_logit_bias)
        self.captured_s = time.monotonic() - started


def pace_of(voice: dict) -> Pace | None:
    """A new line's pace, None where the voice's is the usual one."""
    speed, pauses = voice.get("speed", 1), voice.get("pauses", 1)

    return None if speed == pauses == 1 else Pace(reading.RATE, speed, pauses)


@dataclass
class Turn:
    """One bundle as it was read: its sentences as the model was given them, its codes and each frame's loudness."""

    said: list[str]
    codes: object
    levels: np.ndarray


@dataclass
class Strand:
    """A conversation the model carries on: its turns, the tokens of what the cache was last written with, how many
    positions of the cache hold them, the characters said since its last breath, and the cache past the clip kept in
    host memory while another strand has the card's. `reference` is what its sound is judged against."""

    turns: list = field(default_factory=list)
    tokens: np.ndarray | None = None
    fed: int = 0
    since_breath: int = 0
    saved: list | None = None
    reference: stray.Reference | None = None


@dataclass
class Line:
    """A line in hand: what is left of it, its strand, and where the bundle being read stands."""

    id: int
    voice: dict
    bundles: list
    strand: Strand
    opening: reading.Opening = field(default_factory=reading.Opening)
    at: int = 0
    # The seconds of sound sent of it.
    made_s: float = 0.0
    # The voice as its files stood when the line was asked, so files replaced meanwhile do not cut it off.
    key: tuple = ()
    # Set while a bundle is being read.
    said: list | None = None
    prompt: np.ndarray | None = None
    cur: object = None
    position: object = None
    previous: object = None
    random: object = None
    codes: list = field(default_factory=list)
    levels: list = field(default_factory=list)
    made: int = 0
    most: int = 0
    sampling: tuple | None = None
    # A laugh is not judged.
    judged: bool = True
    judge: stray.Judge | None = None
    place: stray.Place | None = None
    hearing: reading.Hearing | None = None
    # What the line's sound passes through on its way out.
    pace: Pace | None = None


class Mouth:
    """The model and the codec for one voice, on the card or parked in host memory, and the reading of lines."""

    def __init__(self, base: Path, voices_ready: int) -> None:
        self.base = base
        self.voices_ready = voices_ready
        # Every voice it may be asked for, the default first, and the adapters stood on, the latest first.
        self.voices: list[dict] = []
        self.used: list = []
        # The copies of adapters' weights, by `adapter_of`: each layer's inner tensors. An adapter that could not be
        # read is not tried again, and after memory ran short none is made until the voice changes.
        self.copies: dict = {}
        self.unreadable: set = set()
        self.short = False
        # Whether fewer held than asked was journalled since the voice last changed.
        self.told_fewer = False
        # The copy being made, a layer to a step.
        self.making: Iterator[None] | None = None
        self.copy_bytes = 0
        self.model = None
        self.codec = None
        self.step = None
        self.key = None
        # The adapter folded into the model, as `adapter_of` tells it; `()` while its weights are no adapter's.
        self.folded: tuple | None = ()
        # Each voice's encoded clip and what its sound is judged against, by its `key_of`.
        self.clips: dict[tuple, tuple] = {}
        self.parked: list | None = None
        self.lines_parked: list = []
        # The strand whose rows the card's cache holds past the clip's.
        self.owner: Strand | None = None

    @staticmethod
    def adapter_of(voice: dict) -> tuple | None:
        """The adapter file the voice has, told from any other, None where it has none."""
        adapter = Path(voice["adapter"])

        return (str(adapter), adapter.stat().st_mtime_ns) if adapter.is_file() else None

    @classmethod
    def key_of(cls, voice: dict) -> tuple:
        clip = Path(voice["folder"]) / "reference.wav"

        return (voice["folder"], voice["reference_words"], cls.adapter_of(voice),
                clip.stat().st_mtime_ns if clip.is_file() else 0)

    def check(self, voice: dict) -> None:
        """A safetensors adapter that does not hold is refused before anything standing is let go for it."""
        adapter = Path(voice["adapter"])

        if adapter.suffix == ".safetensors" and adapter.is_file():
            checked_scale(adapter)

    def hold(self, voices: list) -> None:
        """The voices there are now: what is kept of any other goes."""
        self.voices = voices
        self.making, self.told_fewer = None, False

        if voices:
            keys = {self.key_of(voice) for voice in voices}
            self.clips = {key: clip for key, clip in self.clips.items() if key in keys}

    def turning(self, voice: dict) -> bool:
        """A change to `voice` noted; whether its weights are to be made from the checkpoint."""
        adapter = self.adapter_of(voice)
        self.used = [adapter, *(one for one in self.used if one != adapter)]
        self.making, self.short, self.told_fewer = None, False, False

        return self.model is None or self.folded != adapter and adapter not in self.copies

    def review(self) -> list:
        """The copies not to be held let go, and then `(adapter, voice)` of the one to make next, as a list of one."""
        import torch

        listed = {}

        for voice in self.voices:
            adapter = self.adapter_of(voice)

            if adapter not in self.unreadable:
                listed.setdefault(adapter, voice)

        default = list(listed)[:1]
        latest = [one for one in self.used if one in listed and one not in default]
        order = list(dict.fromkeys([*default, *latest, *listed]))

        wanted = min(self.voices_ready, len(order)) if len(order) > 1 and self.voices_ready > 1 else 0

        while True:
            available = available_memory()
            let_go, make = reading.copies(order, self.copies, self.voices_ready, self.copy_bytes, available)

            if not let_go:
                if not make and len(self.copies) < wanted and not self.told_fewer:
                    self.told_fewer = True
                    journal(f"{len(self.copies)} of {wanted} copies of voices' weights held: "
                            f"{available >> 20} MiB of memory free")

                return [] if self.short else [(adapter, listed[adapter]) for adapter in make]

            for adapter in let_go:
                del self.copies[adapter]

            # Page-locked memory is cached once freed, so it is handed back for the next reading of what is free.
            torch._C._host_emptyCache()
            journal(f"let {len(let_go)} copies of voices' weights go, {len(self.copies)} held")

    def prepare(self) -> bool:
        """One step of the copies kept ready, taken while no line waits; false once none is left to take."""
        # A change that failed let the model go, and a copy is made only beside one.
        if self.model is None:
            return False

        if self.making is None:
            make = self.review()

            if not make:
                return False

            self.making = self.copying(*make[0])

        if next(self.making, True) is not None:
            self.making = None

        return True

    def copying(self, adapter: tuple | None, voice: dict) -> Iterator[None]:
        """A copy of the adapter's weights made a layer to a step: the standing one's taken off the card, another's
        built from the checkpoint."""
        import gc

        import torch

        linears = linears_of(self.model)
        standing = self.folded == adapter
        made = ((name, linears[name].weight) for name in linears) if standing \
            else layer_weights(self.base, Path(voice["adapter"]), linears)
        copy = {}
        started = time.monotonic()
        longest = 0.0

        try:
            while True:
                began = time.monotonic()
                layer = next(made, None)

                if layer is None:
                    break

                try:
                    copy[layer[0]] = [pinned(leaf) for leaf in leaves(layer[1])]
                except (RuntimeError, MemoryError) as failure:
                    self.short = True
                    journal(f"no memory for a copy of a voice's weights: {type(failure).__name__}: {failure}")

                    return

                longest = max(longest, time.monotonic() - began)
                yield

            self.copies[adapter] = copy
        except torch.cuda.OutOfMemoryError as failure:
            self.short = True
            journal(f"no card memory to make a copy of a voice's weights: {failure}")
        except Exception as failure:
            self.unreadable.add(adapter)
            journal(f"a voice's adapter could not be read, so no copy of it is made: "
                    f"{type(failure).__name__}: {failure}")
        finally:
            layer = made = None

            if adapter not in self.copies:
                copy.clear()
                torch._C._host_emptyCache()

            # What quantizing took is given back.
            gc.collect()
            torch.cuda.empty_cache()

        if adapter in self.copies:
            size = sum(leaf.nbytes for held in copy.values() for leaf in held)
            journal(f"copied a voice's weights: {size} bytes in {time.monotonic() - started:.1f} s, "
                    f"the longest step {longest:.2f} s")

    def standing(self, voice: dict) -> Iterator[None]:
        """The voice on the card, ready to read, in steps: parked weights put back, another adapter's written into the
        standing model a layer to a step, and a model loaded where none stands. `key` is None until it is whole."""
        key = self.key_of(voice)

        if self.key == key and self.parked is None:
            return

        if self.parked is not None:
            self.unpark()

        if self.key != key:
            try:
                if self.model is None:
                    self.load(voice)
                else:
                    yield from self.change(voice)
            except Exception as failure:
                # A model loaded or written halfway is none to keep, and the failed frames hold its layers on the card.
                traceback.clear_frames(failure.__traceback__)
                self.release()
                raise

            self.key = key

        # A captured graph reads the weights where they stand, so one that stands holds for every voice.
        if self.step.graph is None:
            self.warm(voice)

        # Memory is read at each change once the voice stands: a parked card takes the most of it, and a copy let go
        # before the change is one it cannot be written from.
        self.review()

    def change(self, voice: dict) -> Iterator[None]:
        """Another voice put into the standing model."""
        import gc

        import torch

        adapter = self.adapter_of(voice)
        self.key = self.owner = None

        if self.folded != adapter:
            self.folded = ()
            linears = linears_of(self.model)
            copy = self.copies.get(adapter)
            made = copy.items() if copy is not None else \
                ((name, list(leaves(weight))) for name, weight in
                 layer_weights(self.base, Path(voice["adapter"]), linears))

            # Every layer, since the last adapter may have touched ones this one does not.
            for name, weight in made:
                written(linears[name].weight, weight)
                yield

            # What quantizing took is given back, or the card holds more with every change.
            torch.cuda.empty_cache()
            self.folded = adapter

        self.hear(voice)
        # And what encoding the clip and reading it in took.
        gc.collect()
        torch.cuda.empty_cache()

    def load(self, voice: dict) -> None:
        import torch

        folded = self.adapter_of(voice)
        self.model = build_model(self.base, Path(voice["adapter"]))
        self.folded = folded
        self.copy_bytes = sum(leaf.nbytes for linear in linears_of(self.model).values()
                              for leaf in leaves(linear.weight))
        self.codec = build_codec(self.base)

        with torch.device("cuda"):
            self.model.setup_caches(max_batch_size=1, max_seq_len=self.model.config.max_seq_len, dtype=torch.bfloat16)

        self.model._cache_setup_done = True
        config = self.model.config
        self.end = self.model.tokenizer.get_token_id("<|im_end|>")
        self.rows = config.num_codebooks + 1
        self.bias = torch.full((1, 1, config.vocab_size), float("-inf"), device="cuda", dtype=torch.bfloat16)
        self.bias[0, 0, config.semantic_begin_id:config.semantic_end_id + 1] = 0
        self.bias[0, 0, self.end] = 0
        self.barred_bias = self.bias.clone()
        self.barred_bias[0, 0, self.end] = float("-inf")

        if self.step is None:
            self.step = FrameStep()

        self.hear(voice)

    def hear(self, voice: dict) -> None:
        """The voice's part of the cache written from its clip, which is encoded once and kept."""
        import torch

        key = self.key_of(voice)

        if key not in self.clips:
            self.clips[key] = self.encoded_clip(voice)

        self.reference, self.clip_reference = self.clips[key]
        clip = self.encoded([], None)
        self.clip = clip.shape[1]

        with torch.inference_mode():
            self.random_from(SEED)
            self.fill(clip, 0, *self.sampling_of(voice), self.bias)

    def encoded_clip(self, voice: dict) -> tuple:
        """The clip's words and codes, and the reference a line's sound is judged against."""
        import torch
        import torchaudio
        import soundfile as sf

        audio, rate = sf.read(Path(voice["folder"]) / "reference.wav", dtype="float32", always_2d=True)
        mono = torchaudio.functional.resample(torch.from_numpy(audio.mean(axis=1))[None], rate, self.codec.sample_rate)

        with torch.inference_mode():
            heard = mono[None].to(device="cuda", dtype=torch.bfloat16)
            codes, _ = self.codec.encode(heard, torch.tensor([heard.shape[2]], device="cuda", dtype=torch.long))

        words = (voice["reference_words"], (codes[0] if codes.ndim == 3 else codes).cpu())

        return words, stray.Reference.of_clip(mono[0].numpy())

    def warm(self, voice: dict) -> None:
        """A short line read and thrown away, so the step is compiled and captured before the reader says it is ready."""
        import gc

        line = self.line(0, voice, "Ready.", Strand())

        for made_s in (0.0, reading.FIRST_S):
            line.made_s = made_s
            self.block(line)

        self.owner = None
        journal(f"the frame step was captured in {self.step.captured_s:.1f} s")

        # What is made by now stays to the end: left out of collecting, a change's own collecting is short.
        if not gc.get_freeze_count():
            gc.collect()
            gc.freeze()

    def park(self, lines: list) -> None:
        """Everything off the card: the graph let go, each storage copied to host memory and emptied in place, so every
        tensor stays the object the compiled step knows."""
        import torch

        if self.model is None or self.parked is not None:
            return

        self.making = None
        self.step.forget()
        torch.cuda.synchronize()

        for line in lines:
            if line.said is not None:
                line.cur, line.position, line.previous = line.cur.cpu(), line.position.cpu(), line.previous.cpu()

        self.bias, self.barred_bias = self.bias.cpu(), self.barred_bias.cpu()
        self.parked = []

        copied = self.copied_storages()

        for storage in card_storages([self.model, self.codec]):
            held = copied.get(storage.data_ptr())
            self.parked.append((storage, storage.cpu() if held is None else held, storage.nbytes()))
            storage.resize_(0)

        torch.cuda.empty_cache()
        journal(f"parked; {torch.cuda.memory_allocated() >> 20} MiB left allocated on the card, "
                f"{torch.cuda.memory_reserved() >> 20} MiB reserved")
        self.lines_parked = list(lines)

    def copied_storages(self) -> dict:
        """By the address of a card storage, the storage of the copy that holds the same bytes."""
        copy = self.copies.get(self.folded)

        if copy is None:
            return {}

        linears = linears_of(self.model)

        return {leaf.untyped_storage().data_ptr(): held.untyped_storage()
                for name, held_leaves in copy.items()
                for leaf, held in zip(leaves(linears[name].weight), held_leaves, strict=True)
                if leaf.is_contiguous() and leaf.untyped_storage().nbytes() == leaf.nbytes}

    def unpark(self) -> None:
        for storage, held, size in self.parked:
            storage.resize_(size)
            storage.copy_(held)

        self.parked = None
        self.bias, self.barred_bias = self.bias.cuda(), self.barred_bias.cuda()

        for line in self.lines_parked:
            if line.said is not None:
                line.cur, line.position, line.previous = line.cur.cuda(), line.position.cuda(), line.previous.cuda()

        self.lines_parked = []

    def release(self) -> None:
        import gc

        import torch

        if self.step is not None:
            self.step.forget()

        self.model = self.codec = self.parked = self.owner = self.key = self.making = None
        self.folded = ()
        self.lines_parked = []
        gc.unfreeze()
        gc.collect()

        if torch.cuda.is_available():
            torch.cuda.empty_cache()

    def encoded(self, turns: list, text: str | None) -> np.ndarray:
        """The conversation's tokens: the voice's clip, the turns carried and, where `text` is given, that turn's words
        with the sound still to come."""
        from fish_speech.models.text2semantic import inference

        words, clip = self.reference
        conversation = inference.Conversation()

        def add(role: str, parts: list, **more) -> None:
            conversation.append(inference.Message(role=role, parts=parts, cal_loss=False,
                                                  **({"add_im_start": True, "add_im_end": True} | more)))

        def words_part(said: str):
            return inference.TextPart(text=said, cal_loss=False)

        add("system", [words_part("convert the provided text to speech reference to the following:\n\nText:\n"),
                       words_part(f"<|speaker:0|>{words}"), words_part("\n\nSpeech:\n"),
                       inference.VQPart(codes=clip, cal_loss=False)])

        for turn in turns:
            add("user", [words_part(" ".join(turn.said))])
            add("assistant", [inference.VQPart(codes=turn.codes, cal_loss=False)], modality="voice")

        if text is not None:
            add("user", [words_part(text)])
            add("assistant", [], modality="voice", add_im_end=False)

        return conversation.encode_for_inference(self.model.tokenizer, num_codebooks=self.model.config.num_codebooks)[0].numpy()

    def sampling_of(self, voice: dict) -> tuple:
        import torch

        return tuple(torch.tensor(voice[name], device="cuda", dtype=torch.bfloat16) for name in ("temperature", "top_p"))

    def random_from(self, seed: int) -> None:
        import torch

        torch.manual_seed(seed)

    def bias_of(self, line: Line):
        return self.barred_bias if line.hearing.end_barred else self.bias

    def fill(self, tokens: np.ndarray, start: int, temperature, top_p, bias):
        """The positions of `tokens` from `start` on written into the cache; answers the frame sampled after them."""
        import torch
        from fish_speech.models.text2semantic.inference import decode_one_token_ar

        asked = torch.from_numpy(tokens[:, start:]).cuda().reshape(1, tokens.shape[0], -1)
        end = tokens.shape[1]

        return decode_one_token_ar(self.model, asked, torch.arange(start, end, device="cuda"), temperature, top_p, TOP_K,
                                   bias, None, None, kv_len=end).clone().view(1, self.rows, 1)

    def caches(self) -> list:
        return [layer.attention.kv_cache for layer in self.model.layers]

    def take(self, strand: Strand) -> None:
        """The card's cache made this strand's, the one that had it put away in host memory."""
        if self.owner is strand:
            return

        if self.owner is not None:
            self.owner.saved = [(cache.k_cache[:, :, self.clip:self.owner.fed].to("cpu"),
                                 cache.v_cache[:, :, self.clip:self.owner.fed].to("cpu")) for cache in self.caches()]

        if strand.saved is not None:
            for cache, (keys, values) in zip(self.caches(), strand.saved):
                cache.k_cache[:, :, self.clip:strand.fed] = keys.cuda()
                cache.v_cache[:, :, self.clip:strand.fed] = values.cuda()

            strand.saved = None

        self.owner = strand

    def line(self, id: int, voice: dict, text: str, strand: Strand) -> Line:
        return Line(id, voice, reading.bundles(text, voice.get("names", [])), strand, key=self.key_of(voice),
                    judged=text != reading.LAUGH, pace=pace_of(voice))

    def carried(self, strand: Strand, within_line: bool, text: str) -> list:
        """The turns the next bundle carries on from: every one for a new sentence of an answer where they and it fit
        the context, and else the last about 10 s of the latest."""
        if not strand.turns:
            return []

        if not within_line:
            spoken = self.encoded(strand.turns, text).shape[1] + reading.likely_frames(text)

            if spoken <= CONTEXT:
                return strand.turns

        last = strand.turns[-1]
        said, start = reading.carried(last.said, last.levels)
        turns = [Turn(said, last.codes[:, start:], last.levels[start:])]

        return turns if self.encoded(turns, text).shape[1] + reading.likely_frames(text) <= CONTEXT else []

    def open(self, line: Line) -> None:
        """The line's next bundle put to the model: what differs from the cache is written, and its first frame
        sampled."""
        import torch

        sentences = line.bundles[line.at]
        strand = line.strand

        if line.voice["breaths"]:
            sentences, strand.since_breath = reading.breathed(sentences, strand.since_breath)

        text = " ".join(sentences)

        # A further sentence of an answer keeps the pause it starts with, and goes out as it is made.
        if line.at == 0 and strand.turns:
            line.opening.open = True

        strand.turns = self.carried(strand, line.at > 0, text)
        tokens = self.encoded(strand.turns, text)

        if tokens.shape[1] >= CONTEXT:
            raise ValueError("the line's words do not fit the context")

        self.take(strand)
        shared = 0 if strand.tokens is None else min(reading.first_difference(strand.tokens, tokens), strand.fed)
        start = max(self.clip, min(shared, tokens.shape[1] - 1))
        line.sampling = self.sampling_of(line.voice)

        if line.random is None:
            self.random_from(SEED)
        else:
            torch.cuda.set_rng_state(line.random)

        line.hearing = reading.Hearing()
        line.cur = self.fill(tokens, start, *line.sampling, self.bias_of(line))
        line.position = torch.tensor([tokens.shape[1]], device="cuda", dtype=torch.int)
        line.previous = torch.zeros((self.rows, self.ras()), dtype=torch.int, device="cuda")
        line.random = torch.cuda.get_rng_state()
        line.said, line.prompt = sentences, tokens
        line.codes = [] if int(line.cur[0, 0, 0]) == self.end else [line.cur[0, 1:].clone()]
        line.levels, line.made, line.most = [], 0, reading.most_frames(text)
        strand.fed = tokens.shape[1]
        strand.tokens = np.concatenate((tokens, line.cur[0].cpu().numpy()), axis=1)
        strand.reference = strand.reference or self.clip_reference.afresh()
        line.judge = stray.Judge(strand.reference) if line.judged else None
        line.place = None

    def again(self, line: Line, kept: np.ndarray) -> None:
        """The bundle being read taken back to the frames of `kept`, one column a frame, and the next one sampled anew:
        the generator goes on, so the same frames do not come again."""
        import torch

        strand = line.strand
        tokens = np.concatenate((line.prompt, kept), axis=1)
        start = min(reading.first_difference(strand.tokens, tokens), strand.fed, tokens.shape[1] - 1)
        line.cur = self.fill(tokens, max(self.clip, start), *line.sampling, self.bias_of(line))
        line.random = torch.cuda.get_rng_state()
        strand.fed = tokens.shape[1]
        strand.tokens = np.concatenate((tokens, line.cur[0].cpu().numpy()), axis=1)
        line.position = torch.tensor([strand.fed], device="cuda", dtype=torch.int)
        # As the frames made one by one leave it: the first frame of a bundle is never in it.
        made = strand.tokens[:, line.prompt.shape[1] + 1:][:, -self.ras():]
        line.previous = torch.zeros((self.rows, self.ras()), dtype=torch.int, device="cuda")

        if made.shape[1]:
            line.previous[:, -made.shape[1]:] = torch.from_numpy(made).cuda()

        frames = kept.shape[1]
        line.codes = [torch.from_numpy(kept[1:, at:at + 1]).to(line.cur) for at in range(frames)]

        if int(line.cur[0, 0, 0]) != self.end:
            line.codes.append(line.cur[0, 1:].clone())

        del line.levels[frames:]
        line.made = min(line.made, frames)

    def reread(self, line: Line) -> None:
        """The bundle that made nothing audible taken back to its start, its judge with it."""
        self.again(line, line.prompt[:, :0])

        if line.judge is not None:
            line.strand.reference.back(line.judge.first.mark)
            line.judge = stray.Judge(line.strand.reference)

        line.place = None
        journal(f"a bundle made no sound, so it is read again, time {line.hearing.rereadings}")

    def judged(self, line: Line, sound: np.ndarray, ahead_of_playing) -> tuple[np.ndarray, bool]:
        """What of the sound may go out, and whether the bundle was taken back to be read again. A stray sound is read
        again at its place while `stray.settled` says so, and after that goes out muted or in its lowest reading."""
        judge = line.judge
        out, flag = judge.take(sound)
        parts = [out]

        while flag is not None:
            if line.place is None or judge.passed:
                line.place = stray.Place(flag.frame)

            place = line.place
            frames = line.strand.tokens[:, line.prompt.shape[1]:][:, :len(line.codes)]
            place.ratios.append(flag.ratio)
            place.takes.append(frames[:, place.frame:].copy())
            ahead = ahead_of_playing()
            if ahead is not None:
                ahead += sum(map(len, parts)) / reading.RATE

            outcome, take = stray.settled(flag.kind, place.ratios, ahead, place.given_up)
            place.given_up = outcome != "again"
            high = f" at {flag.ratio:.1f} times the voice's pitch" if np.isfinite(flag.ratio) else ""
            journal(f"a stray {flag.kind}{high}, reading {len(place.ratios)} of its place: "
                    f"{outcome}{'' if take is None else f' reading {take + 1}'}")

            if outcome == "again" or take is not None and take != len(place.ratios) - 1:
                kept = frames[:, :place.frame]

                if take is not None:
                    kept = np.concatenate((kept, place.takes[take]), axis=1)

                self.again(line, kept)
                judge.rewind(place.frame)

                if outcome != "again":
                    judge.settle(outcome)

                return np.concatenate(parts), True

            judge.settle(outcome)
            out, flag = judge.take(np.zeros(0, dtype=np.float32))
            parts.append(out)

        return np.concatenate(parts), False

    @staticmethod
    def ras() -> int:
        from fish_speech.models.text2semantic import inference

        return inference.RAS_WIN_SIZE

    def block(self, line: Line, ahead_of_playing=lambda: None) -> tuple[np.ndarray, bool]:
        """One block of the line: the sound made, empty while its opening is held, and whether the line has ended."""
        import torch

        with torch.inference_mode():
            if line.said is None:
                if line.at >= len(line.bundles):
                    return line.opening.rest(), True

                self.open(line)
            else:
                self.take(line.strand)
                torch.cuda.set_rng_state(line.random)

            strand = line.strand
            ended = int(line.cur[0, 0, 0]) == self.end
            frames = []

            size = reading.block_frames(line.made_s)

            while not ended and len(frames) < size:
                if strand.fed >= CONTEXT - 1 or len(line.codes) >= line.most:
                    journal("a reading ran to its end without closing its turn, so it is ended")
                    ended = True

                    break

                made = self.step(self.model, line.cur, line.position, *line.sampling, self.bias_of(line), line.previous)
                line.cur = made.clone().view(1, self.rows, 1)
                strand.fed += 1
                line.position += 1
                line.previous = line.previous.roll(-1, 1)
                line.previous[:, -1] = line.cur[0, :, 0]

                if int(line.cur[0, 0, 0]) == self.end:
                    ended = True
                else:
                    line.codes.append(line.cur[0, 1:].clone())
                    frames.append(line.cur[0].clone())

            line.random = torch.cuda.get_rng_state()

            if frames:
                strand.tokens = np.concatenate((strand.tokens, torch.cat(frames, 1).cpu().numpy()), axis=1)

            sound = np.zeros(0, dtype=np.float32)

            if len(line.codes) > line.made:
                codes = torch.cat(line.codes, 1)
                sound = decoded(self.codec, codes, line.made).float().cpu().numpy()
                line.levels.extend(np.sqrt(np.mean(sound.reshape(-1, reading.HOP) ** 2, axis=1)))
                line.made = codes.shape[1]

            if line.judge is not None:
                sound, rewound = self.judged(line, sound, ahead_of_playing)
                ended = ended and not rewound

                if ended:
                    sound = np.concatenate((sound, line.judge.finish()))

            line.hearing.take(sound)

            if ended and line.hearing.reread():
                self.reread(line)
                ended = False

            if ended:
                if line.made:
                    strand.turns = [*strand.turns,
                                    Turn(line.said, torch.cat(line.codes, 1).cpu(), np.array(line.levels))]

                line.said = None
                line.at += 1

        out = line.opening.take(sound)
        done = ended and line.at >= len(line.bundles)

        return (np.concatenate((out, line.opening.rest())), True) if done else (out, False)


class Reader:
    """The commands taken in turn with the reading: a command is answered between two blocks."""

    def __init__(self, mouth: Mouth, out, at_once: int) -> None:
        self.mouth = mouth
        self.out = out
        self.commands: queue.Queue = queue.Queue()
        self.lines: list[Line] = []
        self.turns = reading.Turns(at_once)
        self.answers = reading.Answers()
        self.standing = False
        # The voice being stood a step at a time, by its lines' key, and the steps left of it.
        self.build: tuple[tuple, Iterator[None]] | None = None
        # Whether `building` was said and `built` is owed.
        self.building = False

    def say_back(self, message: dict, sound: bytes = b"") -> None:
        self.out.write(json.dumps(message).encode() + b"\n" + sound)
        self.out.flush()

    def listen(self) -> None:
        for said in sys.stdin.buffer:
            self.commands.put(json.loads(said))

        # The server is gone, and with it the card's lock: the card is left at once.
        os._exit(0)

    def run(self) -> None:
        threading.Thread(target=self.listen, daemon=True, name="commands").start()

        while True:
            self.turn()

    def turn(self) -> None:
        """A command obeyed where one is in, else a block of a line made, else a step of the copies, else the next
        command waited for."""
        if self.commands.empty() and self.standing:
            if self.lines:
                self.read_one()

                return

            if self.mouth.prepare():
                return

        self.obey(self.commands.get())

    def built(self) -> None:
        if self.building:
            self.building = False
            self.say_back({"did": "built"})

    def obey(self, command: dict) -> None:
        match command["do"]:
            case "load":
                self.build = None
                self.built()

                try:
                    self.mouth.hold(command.get("voices", []))

                    for _ in self.steps_to(command["voice"]):
                        pass

                    self.built()
                except Exception as failure:
                    journal(f"the reader could not stand up: {type(failure).__name__}: {failure}")
                    self.say_back({"did": "failed", "id": None, "why": str(failure)[:300]})
                    os._exit(1)

                self.standing = True
                self.say_back({"did": "ready"})
            case "park":
                # Its steps go on anew once back; dropped first, so the card holds nothing of theirs.
                self.build = None
                self.built()
                self.mouth.park(self.lines)
                self.standing = False
                self.say_back({"did": "parked"})
            case "say":
                voice = command["voice"]
                # A laugh carries nothing of a passage on, and with nothing said before it takes no breath.
                name = None if command["text"] == reading.LAUGH else command.get("passage")
                strand = Strand() if name is None else self.answers.of(name, Strand)
                line = self.mouth.line(command["id"], voice, command["text"], strand)
                self.lines.append(line)
                self.turns.add(line.id, time.monotonic(), name, command.get("live"))
            case "drop":
                for line in [line for line in self.lines if line.id == command["id"]]:
                    self.leave(line)
            case other:
                raise ValueError(f"no command {other}")

    def steps_to(self, voice: dict) -> Iterator[None]:
        """The steps that stand the mouth on `voice`; a change of voice forgets what was carried before the first."""
        if self.mouth.key != self.mouth.key_of(voice):
            self.mouth.check(voice)

            if self.mouth.key is not None:
                self.forget()

            if self.mouth.turning(voice) and not self.building:
                self.building = True
                self.say_back({"did": "building"})

        return self.mouth.standing(voice)

    def stood(self, line: Line) -> bool:
        """One step of standing the mouth on the line's voice; true once it stands, every line that waited for it then
        read in it."""
        if self.build is None:
            steps = self.steps_to(line.voice)

            if line not in self.lines:
                self.built()

                return False

            self.build = (line.key, steps)

        key, steps = self.build

        # A step yields None.
        if next(steps, True) is None:
            return False

        self.build = None
        self.built()

        for waiting in self.lines:
            if waiting.key == key:
                waiting.key = self.mouth.key

        return True

    def forget(self) -> None:
        """What was carried is of another voice. A line that has sounded cannot go on in it and fails; the rest start
        afresh."""
        self.answers.clear()

        for line in list(self.lines):
            if not line.made_s:
                line.strand, line.said, line.at, line.random = Strand(), None, 0, None
                line.opening = reading.Opening()
                line.pace = pace_of(line.voice)
            else:
                self.fail(line, "the voice changed")

    def leave(self, line: Line) -> None:
        self.lines.remove(line)
        self.turns.drop(line.id)

        # A voice no line waits for any more is left halfway.
        if self.build is not None and all(other.key != self.build[0] for other in self.lines):
            self.build = None
            self.built()

    def fail(self, line: Line, why: str) -> None:
        self.leave(line)

        if self.mouth.owner is line.strand:
            self.mouth.owner = None

        line.strand.tokens, line.strand.fed, line.strand.turns, line.strand.saved = None, 0, [], None
        line.strand.reference = None
        self.say_back({"did": "failed", "id": line.id, "why": why[:300]})

    @staticmethod
    def paced(line: Line, sound: np.ndarray, done: bool) -> np.ndarray:
        """A block at the line's pace, with all that the pace still holds where the line has ended."""
        if sound.size:
            sound = line.pace.feed(sound, line.strand.reference.level - PAUSE_UNDER_DB)

        return np.concatenate((sound, line.pace.finish())) if done else sound

    def read_one(self) -> None:
        if self.build is None:
            # A line in another voice waits for those in the one that stands.
            ready = {line.id: line for line in self.lines if line.key == self.mouth.key} \
                or {line.id: line for line in self.lines}
            chosen = self.turns.next(time.monotonic(), among=ready)

            if chosen is None:
                return

            line = ready[chosen]
        else:
            # A voice on its way is finished before the turns are asked again, or two would undo each other's.
            line = next(line for line in self.lines if line.key == self.build[0])

        try:
            if self.mouth.key != line.key and not self.stood(line):
                return

            sound, done = self.mouth.block(line, lambda: self.turns.ahead(line.id, time.monotonic()))

            if line.pace is not None:
                sound = self.paced(line, sound, done)
        except Exception as failure:
            self.build = None
            self.built()
            journal(f"a line could not be read: {type(failure).__name__}: {failure}")

            # A change of voice may already have failed it.
            if line in self.lines:
                self.fail(line, str(failure))

            return

        if sound.size:
            seconds = len(sound) / reading.RATE
            line.made_s += seconds
            self.turns.made(line.id, seconds, time.monotonic())
            raw = sound.astype("<f4").tobytes()
            self.say_back({"did": "block", "id": line.id, "bytes": len(raw)}, raw)

        if done:
            self.leave(line)
            self.say_back({"did": "end", "id": line.id})


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--fish", required=True)
    parser.add_argument("--base", required=True)
    parser.add_argument("--compiled", required=True)
    parser.add_argument("--lines-at-once", type=int, required=True)
    parser.add_argument("--voices-ready", type=int, default=1)
    args = parser.parse_args()

    # Both are read as torch is imported and first touches the card.
    os.environ["TORCHINDUCTOR_CACHE_DIR"] = str(Path(args.compiled).resolve())
    os.environ.setdefault("PYTORCH_CUDA_ALLOC_CONF", "expandable_segments:True")
    sys.path.insert(0, str(Path(args.fish).resolve()))

    # Libraries print to standard output, which is the answers' alone: theirs goes to the journal.
    out = os.fdopen(os.dup(1), "wb")
    os.dup2(2, 1)

    Reader(Mouth(Path(args.base).resolve(), args.voices_ready), out, args.lines_at_once).run()


if __name__ == "__main__":
    main()
