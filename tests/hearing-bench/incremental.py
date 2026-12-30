"""The bench's sounds through an incremental hearing model on the processor, on a clock where sound comes at the pace of speech.

Prints times and rates alone; the times hold no diarizer, no node and no pause judging.
"""
import argparse
import json
import resource
import time
from pathlib import Path

import numpy as np
import sherpa_onnx
import soundfile as sf

from stream import distance, letters, mid

RATE, STEP = 16_000, 1_600


def main():
    ask = argparse.ArgumentParser()
    ask.add_argument("model", type=Path)
    ask.add_argument("sounds", type=Path)
    ask.add_argument("out", type=Path)
    ask.add_argument("--at-once", type=int, default=1)
    ask.add_argument("--threads", type=int, default=2)
    args = ask.parse_args()
    ear = sherpa_onnx.OnlineRecognizer.from_transducer(
        tokens=str(args.model / "tokens.txt"), encoder=str(args.model / "encoder.int8.onnx"),
        decoder=str(args.model / "decoder.int8.onnx"), joiner=str(args.model / "joiner.int8.onnx"),
        num_threads=args.threads, feature_dim=128, decoding_method="greedy_search")
    sounds = json.loads((args.sounds / "sounds.json").read_text())
    names, rows, spent, heard = list(sounds), [], 0.0, 0.0
    for at in range(0, len(names), args.at_once):
        talks = []
        for name in names[at:at + args.at_once]:
            sound, _ = sf.read(args.sounds / f"{name}.wav", dtype="float32")
            began, ended = (int(sounds[name][k] * RATE / 1000) for k in ("began_ms", "ended_ms"))
            # The 300 ms before the voice go in with it, as the engine's lead does; the words are asked for 500 ms after it.
            sound = np.concatenate([np.zeros(RATE), sound, np.zeros(2 * RATE)]).astype(np.float32)
            talks.append({"name": name, "s": sound[began + RATE - 4800:ended + RATE + 8000], "end": 4800 + ended - began,
                          "stream": ear.create_stream(), "text": "", "fresh": [], "erased": 0, "written": 0})
        free = 0.0
        for step in range(0, max(len(t["s"]) for t in talks) + STEP, STEP):
            for t in talks:
                if step >= len(t["s"]) + STEP:
                    continue
                now = min(step + STEP, len(t["s"])) / RATE
                began = time.perf_counter()
                if step < len(t["s"]):
                    t["stream"].accept_waveform(RATE, t["s"][step:step + STEP])
                else:
                    t["stream"].input_finished()
                while ear.is_ready(t["stream"]):
                    ear.decode_stream(t["stream"])
                text = letters(ear.get_result(t["stream"]))
                took = time.perf_counter() - began
                spent += took
                free = max(free, now) + took
                if text != t["text"]:
                    same = next((i for i, (x, y) in enumerate(zip(t["text"], text)) if x != y), min(len(text), len(t["text"])))
                    t["erased"] += len(t["text"]) - same
                    t["written"] += len(text) - same
                    t["text"] = text
                    t["fresh"].append(free)
                t["done"] = free
        for t in talks:
            onset, offset = 0.3, t["end"] / RATE
            heard += len(t["s"]) / RATE
            live = [f for f in t["fresh"] if f <= offset]
            edges = [onset, *live, offset]
            meant = letters(sounds[t["name"]]["text"])
            rows.append({"sound": t["name"], "seconds": round(offset - onset, 2),
                         "first_ms": round((t["fresh"][0] - onset) * 1000) if t["fresh"] else None,
                         "gaps_ms": [round((b - a) * 1000) for a, b in zip(live, live[1:])],
                         "longest_still_ms": round(max(b - a for a, b in zip(edges, edges[1:])) * 1000),
                         "final_after_cut_ms": round((t["done"] - len(t["s"]) / RATE) * 1000),
                         "erased": round(t["erased"] / max(1, t["written"]), 3),
                         "cer": round(distance(t["text"], meant) / len(meant), 3)})
            print(json.dumps(rows[-1]))
    args.out.write_text(json.dumps(rows, indent=1))
    for kind, sel in (("short", [r for r in rows if r["seconds"] < 3]), ("long", [r for r in rows if r["seconds"] >= 3])):
        print(kind, len(sel), json.dumps({
            "first_ms": [mid([r["first_ms"] for r in sel], p) for p in (.5, .9)],
            "gap_ms": [mid([g for r in sel for g in r["gaps_ms"]], p) for p in (.5, .9)],
            "still_ms": [mid([r["longest_still_ms"] for r in sel], p) for p in (.5, .9)],
            "final_after_cut_ms": [mid([r["final_after_cut_ms"] for r in sel], p) for p in (.5, .9)],
            "erased": round(sum(r["erased"] for r in sel) / len(sel), 3), "cer": round(sum(r["cer"] for r in sel) / len(sel), 3)}))
    print("work per second of sound", round(spent / heard, 3), "peak MiB", resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024)


main()
