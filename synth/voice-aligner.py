#!/usr/bin/env python
"""The aligner: Qwen3-ForcedAligner on the node's processor, saying when each word of a text is said in a sound
(docs/voice-plan.md, 「The speech server」). It runs as a child of the speech server, at the lowest priority and first
to be ended where memory runs out. Its libraries are loaded as it starts and its model at the first request.

A request on standard input is a JSON line `{units, samples}` followed by that many 32-bit float mono samples at
16 kHz. The answer on standard output is a JSON line `{times}`, a row a unit of `[start, end, start score, end score]`
in seconds. Libraries or a model that cannot be loaded or asked end the process. A closed standard input ends it too.

The model is read from `ALIGNER_CACHE_DIR` as `ALIGNER_MODEL` at `ALIGNER_MODEL_REVISION`; nothing is downloaded here.
"""

import json
import os
import sys

import numpy as np

THREADS = 3
# The processor capabilities under which the model's sums in bfloat16 are the processor's own rather than emulated.
BFLOAT16_CAPABILITIES = ("avx512_bf16", "amx_bf16", "bf16")


class Model:
    def __init__(self) -> None:
        import torch
        from huggingface_hub import snapshot_download
        from transformers import AutoModelForTokenClassification, AutoProcessor

        torch.set_num_threads(THREADS)
        self.folder = snapshot_download(os.environ["ALIGNER_MODEL"], revision=os.environ["ALIGNER_MODEL_REVISION"],
                                        cache_dir=os.environ["ALIGNER_CACHE_DIR"], local_files_only=True)
        self.torch = torch
        self.loader = AutoModelForTokenClassification
        self.processor = AutoProcessor.from_pretrained(self.folder)
        self.model = None

    def load(self) -> None:
        if self.model is not None:
            return

        able = self.torch.cpu.get_capabilities()
        own = any(able.get(name) for name in BFLOAT16_CAPABILITIES)
        self.model = self.loader.from_pretrained(self.folder, dtype=self.torch.bfloat16 if own else self.torch.float32)

    def times(self, sound, units: list[str]) -> list[list[float]]:
        # The turn is built here rather than by `prepare_forced_aligner_inputs`, which splits the words itself and takes
        # a few languages alone.
        content = [{"type": "audio", "audio": sound}, *({"type": "text", "text": unit} for unit in units)]
        inputs = self.processor.apply_chat_template([[{"role": "user", "content": content}]], tokenize=True,
                                                    return_dict=True).to(self.model.device, self.model.dtype)

        with self.torch.inference_mode():
            logits = self.model(**inputs).logits

        marker = self.model.config.timestamp_token_id
        # A start and an end a unit, in turn.
        scores = logits[0][inputs["input_ids"][0] == marker].float().softmax(-1).max(-1).values.tolist()
        words = self.processor.decode_forced_alignment(logits=logits, input_ids=inputs["input_ids"],
                                                       word_lists=[units], timestamp_token_id=marker)[0]

        return [[word["start_time"], word["end_time"], scores[2 * at], scores[2 * at + 1]]
                for at, word in enumerate(words)]


def main() -> None:
    os.nice(19)

    with open("/proc/self/oom_score_adj", "w") as score:
        score.write("1000")

    # The card is the hearer's and the reader's.
    os.environ["CUDA_VISIBLE_DEVICES"] = ""
    # Libraries print to standard output, which is the answers' alone: theirs goes to the journal.
    out = os.fdopen(os.dup(1), "wb")
    os.dup2(2, 1)
    model = Model()

    while head := sys.stdin.buffer.readline():
        asked = json.loads(head)
        sound = np.frombuffer(sys.stdin.buffer.read(4 * asked["samples"]), dtype="<f4").copy()
        model.load()
        out.write(json.dumps({"times": model.times(sound, asked["units"])}).encode() + b"\n")
        out.flush()


if __name__ == "__main__":
    main()
