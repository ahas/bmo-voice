"""Says the bench's sounds to a voice engine's hearing stream at the pace of speech and times the words that come back.

Prints times and rates alone. `erased` is the share of shown characters a later telling took back.
"""
import argparse
import asyncio
import json
import time
import unicodedata
import uuid
from pathlib import Path

import numpy as np
import soundfile as sf
import websockets

RATE, STEP = 16_000, 1_600
LEAD_S, TAIL_S = 1.0, 6.0
# How long the earlier sentence of `--after` may take to be confirmed once said.
EARLIER_S = 60.0


def letters(text):
    return "".join(c.lower() for c in unicodedata.normalize("NFKC", text) if c.isalnum())


def distance(a, b):
    row = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        last, row[0] = row[0], i
        for j, y in enumerate(b, 1):
            last, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, last + (x != y))
    return row[-1]


def silence(seconds):
    return np.zeros(int(seconds * RATE), np.int16)


class Talk:
    """One hearing stream: sound goes in at the pace of speech, and what comes back is kept with its moment."""

    def __init__(self, socket):
        self.socket = socket
        self.began = time.monotonic()
        self.sent = 0
        self.events = []
        self.speaking = False
        self.parted = False

    async def read(self):
        async for said in self.socket:
            at = time.monotonic()
            said = json.loads(said)
            self.events.append((at, said))
            if said["type"] == "speaking":
                self.speaking = said["on"]
            elif said["type"] == "part":
                self.parted = True

    async def send(self, chunk):
        # A chunk is sent once its last sample would have been said.
        self.sent += 1
        await asyncio.sleep(max(0, self.began + self.sent * STEP / RATE - time.monotonic()))
        await self.socket.send(chunk.tobytes())

    async def say_earlier(self, sound, start):
        """Says a sentence first and keeps the talk silent until it is confirmed in every talk said beside it."""
        whole = np.concatenate([silence(1), sound])
        for at in range(0, len(whole), STEP):
            await self.send(whole[at:at + STEP])
        said = time.monotonic()
        # A second of silence at least, so that a pause inside the sentence is not taken for its end.
        while time.monotonic() - said < 1 or not self.parted or self.speaking:
            if time.monotonic() - said > EARLIER_S:
                raise RuntimeError("the earlier sentence was not confirmed")
            await self.send(silence(STEP / RATE))
        start.ready += 1
        while start.ready < start.talks:
            await self.send(silence(STEP / RATE))


class Start:
    """The talks said at once, each ready for the measured sentence or not."""

    def __init__(self, talks):
        self.talks, self.ready = talks, 0


async def say(args, token, name, row, start):
    sound, _ = sf.read(args.sounds / f"{name}.wav", dtype="int16")
    whole = np.concatenate([silence(LEAD_S), sound, silence(TAIL_S)])
    url = f"{args.engine}/hearing-streams?talk=bench-{uuid.uuid4().hex[:12]}&silenceMs={args.silence}&patienceMs={args.patience}"
    async with websockets.connect(url, additional_headers={"authorization": f"Bearer {token}"}, max_size=None) as socket:
        talk = Talk(socket)
        reading = asyncio.create_task(talk.read())
        if args.after:
            # A sentence of the same language, so the talk's language is known when the measured one begins.
            first, _ = sf.read(args.sounds / f"{name.split('-')[0]}-l1.wav", dtype="int16")
            await talk.say_earlier(first, start)
        began = talk.began + talk.sent * STEP / RATE
        heard = len(talk.events)
        for at in range(0, len(whole), STEP):
            await talk.send(whole[at:at + STEP])
            ended = any(e["type"] == "speaking" and not e["on"] for _, e in talk.events[heard:])
            if ended and at > (LEAD_S * 1000 + row["ended_ms"]) * RATE // 1000 + RATE:
                break
        await asyncio.sleep(1.0)
        reading.cancel()
    return measured(name, row, began, talk.events[heard:])


def measured(name, row, began, events):
    onset = began + LEAD_S + row["began_ms"] / 1000
    offset = began + LEAD_S + row["ended_ms"] / 1000
    shown = [(at, e["text"]) for at, e in events if e["type"] == "partial"]
    parts = [(at, e) for at, e in events if e["type"] == "part"]
    fresh, before, erased, written = [], "", 0, 0
    for at, text in shown + [(at, e["text"]) for at, e in parts[:1]]:
        now = letters(text)
        same = next((i for i, (x, y) in enumerate(zip(before, now)) if x != y), min(len(before), len(now)))
        erased += len(before) - same
        written += len(now) - same
        if now != before:
            fresh.append(at)
        before = now
    live = [at for at in fresh if at <= offset]
    edges = [onset, *live, offset]
    final = letters("".join(e["text"] for _, e in parts))
    meant = letters(row["text"])
    timings = parts[-1][1]["timings"] if parts else {}
    return {
        "sound": name, "seconds": round((row["ended_ms"] - row["began_ms"]) / 1000, 2),
        "first_ms": round((fresh[0] - onset) * 1000) if fresh else None,
        "first_while_speaking": bool(live),
        "updates": len(live),
        "gaps_ms": [round((b - a) * 1000) for a, b in zip(live, live[1:])],
        "longest_still_ms": round(max(b - a for a, b in zip(edges, edges[1:])) * 1000),
        "final_ms": round((parts[-1][0] - offset) * 1000) if parts else None,
        "parts": len(parts), "unsure_parts": sum(e.get("wordsSure") is False for _, e in parts),
        "erased": round(erased / max(1, written), 3),
        "cer": round(distance(final, meant) / len(meant), 3),
        **{key: timings.get(key) for key in ("settledMs", "hearMs", "nodeMs", "cardWaitMs", "speakerMs", "behindMs", "device")},
        "quietMs": parts[-1][1].get("quietMs") if parts else None,
    }


def mid(values, p):
    values = sorted(v for v in values if v is not None)
    return values[min(len(values) - 1, int(p * len(values)))] if values else None


def summary(sel):
    gaps = [g for r in sel for g in r["gaps_ms"]]
    return {
        "first_ms p50/p90": [mid([r["first_ms"] for r in sel], p) for p in (.5, .9)],
        "gap_ms p50/p90": [mid(gaps, p) for p in (.5, .9)],
        "still_ms p50/p90": [mid([r["longest_still_ms"] for r in sel], p) for p in (.5, .9)],
        "final_ms p50/p90": [mid([r["final_ms"] for r in sel], p) for p in (.5, .9)],
        "settledMs p50/p90": [mid([r["settledMs"] for r in sel], p) for p in (.5, .9)],
        "hearMs p50": mid([r["hearMs"] for r in sel], .5), "nodeMs p50": mid([r["nodeMs"] for r in sel], .5),
        "speakerMs p50/p90": [mid([r["speakerMs"] for r in sel], p) for p in (.5, .9)],
        "erased mean": round(sum(r["erased"] for r in sel) / max(1, len(sel)), 3),
        "cer mean": round(sum(r["cer"] for r in sel) / max(1, len(sel)), 3),
        "no text": sum(r["parts"] == 0 or r["cer"] == 1 for r in sel), "unsure": sum(r["unsure_parts"] for r in sel),
    }


async def main():
    ask = argparse.ArgumentParser()
    ask.add_argument("engine")
    ask.add_argument("token", type=Path)
    ask.add_argument("sounds", type=Path)
    ask.add_argument("out", type=Path)
    ask.add_argument("--at-once", type=int, default=1)
    ask.add_argument("--repeat", type=int, default=2)
    ask.add_argument("--silence", type=int, default=300)
    ask.add_argument("--patience", type=int, default=1200)
    ask.add_argument("--after", action="store_true")
    args = ask.parse_args()
    token = args.token.read_text().strip()
    sounds = json.loads((args.sounds / "sounds.json").read_text())
    names = [n for _ in range(args.repeat) for n in sounds]
    rows = []
    for at in range(0, len(names), args.at_once):
        group = names[at:at + args.at_once]
        start = Start(len(group))
        rows += await asyncio.gather(*(say(args, token, n, sounds[n], start) for n in group))
        args.out.write_text(json.dumps(rows, indent=1))
    for kind, sel in (("short", [r for r in rows if r["seconds"] < 3]), ("long", [r for r in rows if r["seconds"] >= 3])):
        print(kind, len(sel), json.dumps(summary(sel)))


if __name__ == "__main__":
    asyncio.run(main())
