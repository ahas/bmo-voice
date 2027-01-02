#!/usr/bin/env python
"""The speech server: a speech API in the shape of OpenAI's whose one speaking model, `supertonic-rvc`, has Supertonic
read a line and an installed RVC v2 voice give it its timbre, each piece brought to one loudness, and which
hears a spoken utterance with Qwen3-ASR
(docs/voice-plan.md, 「The speech server」).

Every request carries the server's bearer token:

- `POST /v1/audio/speech` `{model, voice, input, response_format?, passage?, language?, live?}`: the line as one unbroken
  OGG/Opus stream at 48 kHz, or, as `pcm`, mono 16-bit little-endian samples at 24 kHz, chunked, each piece on its way
  as soon as it is made; the answer's `Speech-Timing` header carries the first piece's stage times and device as JSON.
  A `language` is the two or three letters of the line's language, `und` where nothing names it;
- `POST /v1/audio/transcriptions?language=<code>&prefix=<text>&heard=<code>&names=<name,...>&spoken=<code>`: a WAV body
  answered as `{text, seconds, language?, languageSure?, wordsLikely?, languageClear?, timings}`, the text empty where the sound holds
  nothing to hear; without a
  `language` the model names the one it hears, and the answer's `language` is its English name; `languageSure` says
  whether that name can be relied on, always so where the query gave it; a `prefix` is what was heard of the sound's
  start, which the text of a sound over 3 s goes on from: it is taken with the `language` it is in, or, where no
  language is given, with `heard`, the one it was heard in, and is dropped where the sound is now clearly named
  another; `names` are names to listen for in a sound of up to 3 s, written only where the sound bears them; a sound of
  up to 3 s is answered empty where the model hears no words in it. The body may also be JSON, `{audio, lines}`: the WAV in
  base64 and up to 3 lines of up to 200 characters said just before, which a sound of up to 3 s is heard after and
  nothing keeps; beside them `before: {audio, text}`, taken with `spoken`, is a WAV of up to 5 s and the up to 200
  characters the speaker last said in it, which a short sound not clearly in another language may be heard to go on
  from, neither kept nor journalled; `spoken`, taken without a `language`, is the language the speaker was last surely heard in, which such
  a sound may be written in; where its language stays unsure, `wordsLikely` says whether the words written without
  what was said before are likely and those written after it are the same, letter case, punctuation and spacing aside;
  where a short sound heard after lines or names is surely in another language than `spoken`, `languageClear` says
  whether its name stands clearly above that of `spoken`;
- `POST /v1/audio/alignments` `{audio, units}`: a WAV or OGG/Opus in base64 and the words said in it, in order, answered
  as `{marks: [{text, start_ms, end_ms}]}`, the aligner's (`voice-aligner.py`) on the processor; a sound that cannot be
  read is a 422 `unreadable-sound` and an aligner that cannot be asked a 503 `aligner-away`;
- `GET /v1/models`: the model;
- `GET /v1/voices`: the installed voices' names;
- `GET` and `POST /v1/card` `{use}`: whether the card may be used, read and set; a ban is answered once the card
  stands empty. The `GET` also answers `reader`: `preparing`, `prepared`, `failed`, or null where no reader is to stand.

The models stand up once when the server starts and stay: Supertonic on the processor, the Applio converter's
processor copy, and the hearing model's processor copy beside its card copy in host memory. While the node's card turn is held (`synth/card_turn.py`) a card copy of the converter and Supertonic's
card sessions stand on it: a piece is read and converted on the card where they stand ready and on the processor
otherwise, a conversion alone waiting for a held card's weights to get there, and a step the card runs out of memory over is done on the processor for that
piece alone. The converter's and the hearing model's card copies each have one copy in host memory, made once and
kept while they stand on the card; a card let go drops what is on the card alone. An utterance is heard on
the card where the hearing model's copy stands there and on the processor otherwise. One piece is made at a time, the lines in
hand taking turns (`reading.Turns`): a new line's first piece first, so a line's first sound waits on its own first piece.
A line of a live talk says so in `live`, `{talk, line, ahead_of}`: the talk's name, the line's, and the names of the lines
it is played before, so the line the talk is playing is made first.

A voice with a `[reading]` table is spoken by the reader alone (`voice-reader.py`, run through `narrator.py`), which the
server puts on the card with its turn and takes off with it; each line is then one stream as the reader makes it. Its
lines wait up to 600 s for the reader and are a `503 reader-away` where it makes nothing of them, at once where the card
is banned or the node has no place for the server. With no line in hand the reader stands on the default voice: the one
`--default-voice` names, returned to `--default-voice-after` seconds after another voice's last line, with up to
`--voices-ready` voices' weights kept ready by the reader. A converted voice's line
in a language Supertonic does not read is a `400 unspoken-language`.
A line that is the mark of laughter alone is the reader's in the same way: it is a `503 reader-away` for a voice with no
`[reading]` table.

The first bytes wait until the whole line has been read through, so an unsayable line is a `400 unsayable-input` and
never a stream cut short; a failure after the first byte leaves the stream unterminated, as a caller that goes away
does, and the line's whole time goes to the journal.

A voice is a folder under `--voices` holding `voice.toml`, read at every request, so a voice put there or replaced is
spoken in from the next line on. An `engine = "supertonic-rvc"` folder's `voice.toml` may hold a `[reading]` table,
beside which `reference.wav` stands (and `lora.pt` where the voice has an adapter), and an `[effect]` table; without a
`[reading]` table the folder also holds `model.pth` and `model.index`. An `engine = "s2-pro"` folder holds a
`[reading]` table and `reference.wav`, and `adapter.safetensors` where the voice has an adapter.

usage: <applio>/.venv/bin/python voice-speech.py --voices <dir> --applio <dir> --token-file <file>
           --listen <address> --port <port> [--gpu-lock ~/.gpu.lock]
           [--reader <fish-speech> --weights <dir> --compiled <dir>] [--lines-at-once <n>]
           [--voices-ready <n>] [--default-voice <name>] [--default-voice-after <seconds>]

The aligner is told by `ALIGNER_WORD_CONFIDENCE` and `ALIGNER_LINE_CONFIDENCE`, the least the model's score of a word's
time and of a whole line may be for it to be taken. `HEARING_WORDS_LIKELY_AT_LEAST` is the least the mean log
probability of an answer's tokens may be for the words of a sound of an unsure language to be likely, which also
takes the same words from the answer made after what was said before.
"""

import argparse
import base64
import copy
import gc
import hmac
import io
import json
import math
import os
import re
import select
import signal
import socket
import sys
import tempfile
import textwrap
import threading
import time
import tomllib
import unicodedata
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import numpy as np
import soundfile as sf
import soxr

from aligner import Aligner, Away
from card_turn import CardTurn
from intonation import widened
from effect import Speaker
from level import Leveller, levelled
from narrator import Narrator
from reading import LAUGH, Turns, whole_sentences

MODEL = "supertonic-rvc"
# The engine of a voice the reader alone speaks.
READ_ENGINE = "s2-pro"
# The rate every line is answered at: OGG/Opus takes no 40 kHz, which many RVC voices are made at.
RATE = 48_000
# The rate of the bare samples a line is answered in where `pcm` is asked.
PCM_RATE = 24_000
# The rate the hearing model hears at.
HEAR_RATE = 16_000
# A sound none of whose 30 ms frames is louder than this (-55 dBFS) is heard as nothing, since a speech model may make
# up words for silence.
SILENT_RMS = 10 ** (-55 / 20)
# The most tokens a hearing may write: a base, and so many for each second of its sound.
HEAR_TOKENS_BASE = 64
HEAR_TOKENS_PER_SECOND = 8
# The tokens at a prefix's end that are heard again, since the sound that came after may change them.
PREFIX_HEARD_AGAIN = 5
# The most the log probability of an answer that brings in a listened-for name may fall short of the answer made
# without them; less for an answer of names alone, which a sound that holds no words is apt to draw.
NAMED_SHORT = 15.0
NAMES_ALONE_SHORT = 9.0
# The most it may fall short where the answer follows the lines said before; past this it recites them.
LINES_SHORT = 4.0
# The least the log probability of an answer must stand above that of ending at once for a short sound to hold words.
WORDS_AT_LEAST = 12.5
# The longest sound that is short: only such a one is heard after lines and names, which costs a longer one too much
# time, and may be taken to hold no words.
SHORT_SECONDS = 3
# Where the lines and names said before name another language than the sound alone, the sound's own is taken only from
# OWN_SECONDS of sound on, and where its name's log probability stands OWN_GAP above the next one's. A prefix's
# language is left only for one named that far above the next.
OWN_SECONDS = 1.6
OWN_GAP = 0.5
# A short sound surely named another language than the one spoken is clearly another where its name's log probability,
# after what was said before, stands this far above the spoken one's.
CLEAR_GAP = 2.0
# A naming alone is sure where the sound's seconds squared, times that gap with MOST_NAME_GAP of it at most, passes
# SURE_STRENGTH; seconds over SURE_SECONDS count as that many.
MOST_NAME_GAP = 8
SURE_STRENGTH = 50
SURE_SECONDS = 4
# A sound over SHORT_SECONDS is sure as well where the gap passes LIKELY_GAP and the answered tokens' mean log
# probability, the end's included, passes LIKELY_AT_LEAST.
LIKELY_GAP = 1.5
LIKELY_AT_LEAST = -0.15
# The most lines a sound is heard after, and the most characters of each.
MOST_LINES = 3
MOST_LINE = 200
# The longest sound a short one may be heard as going on from.
MOST_BEFORE_SECONDS = 5
# The least probability that what was said before goes on with a short sound's words in the language spoken for them to
# be taken over those of another it is not clearly in.
GOES_ON_AT_LEAST = 0.5
# The tokens an answer ends on.
END_TOKEN, TEXT_END_TOKEN = "<|im_end|>", "<|endoftext|>"
# An answer opens `language <name><asr_text>`, the name `None` where it hears no speech.
TEXT_START_TOKEN, NO_LANGUAGE = "<asr_text>", "None"
# A spoken utterance's WAV is bounded before it is read: five minutes at `HEAR_RATE`, 16 bit, mono.
MOST_SOUND = 10 * 1024 * 1024
PIECE_PAUSE = 0.25
# Supertonic ends every read on an abruptly cut syllable, so sentences are read together up to this. Past it Supertonic
# splits a Korean text itself and puts a pause of its own there, so a longer sentence is cut at its spaces first.
LONGEST_PIECE = 120
# The first piece is kept to this, a longer first sentence cut at its last comma within it, so the first sound waits on
# a short piece alone.
FIRST_PIECE = 60
# What a converted piece's silent start and end are cut at: this far below that piece's own peak.
TRIM_BELOW_PEAK_DB = 40
# A body is read whole into memory, so it is bounded before it is read.
MOST_BODY = 1024 * 1024
# An alignment's body carries its sound in base64 beside its words.
MOST_ALIGNMENT = (MOST_SOUND + 2) // 3 * 4 + MOST_BODY
# Longest a stopping server waits for the card to stand empty.
STOP_WAIT_S = 10.0
FIELDS = {"model", "voice", "input", "response_format", "passage", "language", "live"}
MOST_PASSAGE = 64
# What a line of a live talk says of its place in it, and the most characters of each name there.
LIVE_FIELDS = {"talk", "line", "ahead_of"}
MOST_LIVE_NAME = 64
CARD_FIELDS = {"use"}
# The reading speeds Supertonic takes, and its own where a voice names none.
SLOWEST_SPEED, FASTEST_SPEED, USUAL_SPEED = 0.7, 2.0, 1.05
# The most a voice may widen the pitch movement of its reads by.
MOST_INTONATION = 3.0
# The clip a reading voice reads after.
REFERENCE_CLIP = "reference.wav"
# The numbers of a voice's `[reading]` and `[effect]` tables with the least and most each takes; the sampling bounds
# are fish-speech's own request schema's.
READING_NUMBERS = {"temperature": (0.1, 1.0), "top_p": (0.1, 1.0), "gain_db": (-24.0, 24.0)}
# The pace of a reading, 1 where left out: its speed, and the ratio of its long pauses that is kept.
PACE_NUMBERS = {"speed": (0.7, 1.5), "pauses": (0.1, 1.0)}
EFFECT_NUMBERS = {"delay_ms": (0.0, 500.0), "gain_db": (-24.0, 24.0), "low_db": (-90.0, 0.0),
                  "high_db": (-90.0, 0.0), "hold_ms": (0.0, 500.0)}
# Supertonic reads on four threads on the node's processor, where it was measured as fast as any setting.
SUPERTONIC_THREADS = 4
# Supertonic's card sessions: cuDNN's default convolution search makes every read of a new length take ten times as long,
# and the arena is kept to what is asked of it beside the converter.
CARD_PROVIDER = ("CUDAExecutionProvider",
                 {"cudnn_conv_algo_search": "HEURISTIC", "arena_extend_strategy": "kSameAsRequested"})
# How long libsndfile may hold an OGG page back, in milliseconds (its SFC_SET_OGG_PAGE_LATENCY_MS, 0x1302); the
# default holds about a second of sound before the first byte of the stream goes out.
PAGE_LATENCY_MS = 60.0
# How often the answer looks at the caller's end while it waits for the next piece: a caller that goes away
# mid-line must be noticed even when no write is there to fail.
CALLER_POLL_S = 0.25
# The rate the reader's codec makes sound at.
READ_RATE = 44_100
# How long a line waits for the reader: as long as its caller waits for the answer.
READER_WAIT_S = float(os.environ.get("BMO_READER_WAIT_S", "600"))
# How often the maker asks whether the turn carries on while the reader has lines in hand.
KEEP_S = float(os.environ.get("BMO_READER_KEEP_S", "1"))
# How often the reader is looked at for its return to the default voice.
LOOK_S = float(os.environ.get("BMO_READER_LOOK_S", "1"))


class Gone(Exception):
    """The caller closed its end while the line was still on its way: the stream is left unterminated."""


@dataclass(frozen=True)
class Reading:
    """A voice's `[reading]` table: how the reader reads after the voice's clip."""

    reference_words: str
    temperature: float
    top_p: float
    breaths: bool
    gain_db: float
    # How names are respelled for the reading (`reading.named`).
    names: tuple[dict, ...] = ()
    speed: float = 1.0
    pauses: float = 1.0


@dataclass(frozen=True)
class Effect:
    """A voice's `[effect]` table: the filter graph laid over its speech, and the levels it is blended in by."""

    filter: str
    delay_ms: float
    gain_db: float
    low_db: float
    high_db: float
    hold_ms: float


@dataclass(frozen=True)
class Conversion:
    """How Supertonic reads for a voice and the converter gives the read its timbre."""

    base_voice: str
    language: str
    f0_median_hz: float
    index_rate: float
    protect: float
    speed: float = USUAL_SPEED
    intonation: float = 1.0


@dataclass(frozen=True)
class Voice:
    """One installed voice, as its folder declares it: converted, or read by the reader."""

    folder: Path
    engine: str
    # The file of the adapter the reader folds in, which need not stand.
    adapter: Path
    conversion: Conversion | None = None
    reading: Reading | None = None
    effect: Effect | None = None


@dataclass(frozen=True)
class Asked:
    """A line as it is asked for."""

    voice: Voice
    text: str
    format: str
    passage: str | None
    language: str | None
    live: dict | None


@dataclass(eq=False)
class Waiting:
    """A line waiting for the reader or being read by it; `silent_since` is None once it has made sound."""

    voice: Voice
    silent_since: float | None


class Refused(Exception):
    def __init__(self, status: int, code: str, why: str) -> None:
        super().__init__(why)
        self.status = status
        self.code = code


def journal(said: str) -> None:
    print(f"voice-speech: {said}", file=sys.stderr, flush=True)


def table_of(said: dict, name: str, texts: tuple[str, ...], numbers: dict, flags: tuple[str, ...] = ()) -> dict | None:
    """The fields of the voice's table `name`, every one of them given and within its range; None where the voice has
    no such table."""
    table = said.get(name)

    if table is None:
        return None

    if not isinstance(table, dict):
        raise ValueError(f"its voice.toml gives a {name} that is no table")

    for field in texts:
        if not isinstance(table.get(field), str) or not table[field].strip():
            raise ValueError(f"its voice.toml names no {name}.{field}")

    for field in flags:
        if type(table.get(field)) is not bool:
            raise ValueError(f"its voice.toml gives no true or false for {name}.{field}")

    for field, (least, most) in numbers.items():
        if type(table.get(field)) not in (int, float) or not least <= table[field] <= most:
            raise ValueError(f"its voice.toml gives a {name}.{field} that is not a number from {least} to {most}")

    return ({field: table[field] for field in (*texts, *flags)}
            | {field: float(table[field]) for field in numbers})


def names_of(table: dict | None) -> tuple[dict, ...]:
    """The `names` of a voice's `[reading]` table, none where it gives none."""
    names = [] if table is None else table.get("names", [])

    if not isinstance(names, list):
        raise ValueError("its voice.toml gives reading.names that are no list")

    for name in names:
        readings = [name.get(field) for field in ("latin", "other") if field in name] if isinstance(name, dict) else []

        if (not readings or type(name.get("address", False)) is not bool
                or any(not isinstance(said, str) or not said.strip() for said in (name.get("written"), *readings))):
            raise ValueError("each of its reading.names gives what is written and a latin or other reading, and address "
                             "as true or false")

    return tuple(names)


def pace_of(table: dict) -> dict:
    """The pace a voice's `[reading]` table gives, each number it names within its range."""
    given = {field: table[field] for field in PACE_NUMBERS if field in table}

    for field, value in given.items():
        least, most = PACE_NUMBERS[field]

        if type(value) not in (int, float) or not least <= value <= most:
            raise ValueError(f"its voice.toml gives a reading.{field} that is not a number from {least} to {most}")

    return {field: float(value) for field, value in given.items()}


def voice_at(folder: Path) -> Voice:
    """The voice a folder holds; `ValueError` or `OSError` saying why where it holds none."""
    with (folder / "voice.toml").open("rb") as file:
        said = tomllib.load(file)

    engine = said.get("engine")

    if engine not in (MODEL, READ_ENGINE):
        raise ValueError(f"its voice.toml names neither the engine {MODEL} nor {READ_ENGINE}")

    reading = table_of(said, "reading", ("reference_words",), READING_NUMBERS, ("breaths",))

    if reading is not None:
        if not (folder / REFERENCE_CLIP).is_file():
            raise ValueError(f"it holds no {REFERENCE_CLIP}")

        reading = Reading(**reading, names=names_of(said["reading"]), **pace_of(said["reading"]))

    if engine == READ_ENGINE:
        if reading is None:
            raise ValueError("its voice.toml gives no reading")

        # A filter graph is a program of ffmpeg's, which a voice from elsewhere does not get to run.
        if "effect" in said:
            raise ValueError(f"its voice.toml gives an effect, which the engine {READ_ENGINE} takes none of")

        return Voice(folder, engine, folder / "adapter.safetensors", reading=reading)

    effect = table_of(said, "effect", ("filter",), EFFECT_NUMBERS)

    if effect is not None and not effect["low_db"] < effect["high_db"]:
        raise ValueError("its voice.toml gives an effect.low_db that is not below effect.high_db")

    return Voice(folder, engine, folder / "lora.pt", conversion_of(folder, said) if reading is None else None, reading,
                 None if effect is None else Effect(**effect))


def conversion_of(folder: Path, said: dict) -> Conversion:
    for name in ("model.pth", "model.index"):
        if not (folder / name).is_file():
            raise ValueError(f"it holds no {name}")

    for field in ("base_voice", "language"):
        if not isinstance(said.get(field), str) or said[field] == "":
            raise ValueError(f"its voice.toml names no {field}")

    for field in ("f0_median_hz", "index_rate", "protect"):
        if type(said.get(field)) not in (int, float):
            raise ValueError(f"its voice.toml gives no number for {field}")

    if said["f0_median_hz"] <= 0:
        raise ValueError("its voice.toml gives an f0_median_hz that is not above zero")

    speed, intonation = said.get("speed", USUAL_SPEED), said.get("intonation", 1.0)

    if type(speed) not in (int, float) or not SLOWEST_SPEED <= speed <= FASTEST_SPEED:
        raise ValueError(f"its voice.toml gives a speed that is not a number from {SLOWEST_SPEED} to {FASTEST_SPEED}")

    if type(intonation) not in (int, float) or not 0 < intonation <= MOST_INTONATION:
        raise ValueError(f"its voice.toml gives an intonation that is not a number above 0, {MOST_INTONATION} at most")

    return Conversion(said["base_voice"], said["language"], float(said["f0_median_hz"]), float(said["index_rate"]),
                      float(said["protect"]), float(speed), float(intonation))


def voice_named(voices: Path, name: str) -> Voice:
    """The installed voice of this name: one folder directly under the voices folder, hidden ones left out."""
    if name != Path(name).name or name.startswith("."):
        raise Refused(404, "voice-not-installed", f"there is no voice {name}")

    try:
        return voice_at(voices / name)
    except (OSError, ValueError) as why:
        raise Refused(404, "voice-not-installed", f"there is no voice {name}: {why}") from None


def installed(voices: Path, told=journal) -> list[str]:
    names = []

    for folder in sorted(voices.iterdir()) if voices.is_dir() else []:
        if folder.name.startswith(".") or not folder.is_dir():
            continue

        try:
            voice_at(folder)
        except (OSError, ValueError) as why:
            told(f"{folder.name} is no voice: {why}")
            continue

        names.append(folder.name)

    return names


def sentences(text: str) -> list[str]:
    return [piece
            for sentence in whole_sentences(text)
            for piece in textwrap.wrap(sentence, LONGEST_PIECE, break_on_hyphens=False)]


def pieces_of(text: str) -> list[str]:
    """The line's pieces in the order they are made, each a run of sentences read together: up to `FIRST_PIECE`
    characters in the first and `LONGEST_PIECE` in every later one. A first sentence longer than `FIRST_PIECE`
    is cut at its last comma within it."""
    parts = sentences(text)

    if parts and len(parts[0]) > FIRST_PIECE:
        head = parts[0]
        cut = head.rfind(",", 0, FIRST_PIECE + 1)

        if cut > 0:
            tail = head[cut + 1:].strip()
            parts = [head[:cut + 1], *([tail] if tail else []), *parts[1:]]

    pieces = parts[:1]

    for part in parts[1:]:
        joined = f"{pieces[-1]} {part}"

        if len(joined) <= (FIRST_PIECE if len(pieces) == 1 else LONGEST_PIECE):
            pieces[-1] = joined
        else:
            pieces.append(part)

    return pieces


def out_of_card_memory(failure: Exception) -> bool:
    """Whether onnxruntime failed for want of card memory, which it names in its message alone."""
    said = str(failure)

    return "out of memory" in said.lower() or "Failed to allocate memory" in said


def put_on_card(model, device: str) -> None:
    """The model's weights and buffers copied onto the card, each keeping the host copy it came from. These models are
    only read there: what a step wrote into one would be lost as the host copy is laid back."""
    import torch

    for tensor in (*model.parameters(), *model.buffers()):
        if tensor.device.type == "cpu":
            tensor.host_copy = tensor.data
            tensor.data = tensor.host_copy.to(device)

    # A recurrent layer's weights must lie in one piece on the card, which torch's own move would see to.
    for module in model.modules():
        if isinstance(module, torch.nn.RNNBase):
            module.flatten_parameters()


def take_off_card(model) -> None:
    """The model back in host memory by dropping its card copies. A host copy is made only for a tensor that has none,
    one first read onto the card, and it is kept: a new one at every park would grow the process's memory."""
    for tensor in (*model.parameters(), *model.buffers()):
        if tensor.device.type != "cpu":
            if not hasattr(tensor, "host_copy"):
                tensor.host_copy = tensor.data.to("cpu")

            tensor.data = tensor.host_copy


def move_converter(converter, device: str) -> None:
    """Every model the converter holds, moved in place."""
    models = [converter.hubert_model, converter.net_g]
    pitch = converter.vc.f0_models.get("rmvpe") if converter.vc is not None else None

    if pitch is not None:
        models += [pitch.model.model, pitch.model.mel_extractor]

    for model in models:
        if model is None:
            continue

        if device == "cpu":
            take_off_card(model)
        else:
            put_on_card(model, device)


def trimmed(audio):
    """The piece with its silent start and end cut: whatever lies outside the first and the last sample above
    `TRIM_BELOW_PEAK_DB` under its peak."""
    loud = np.flatnonzero(np.abs(audio) >= np.max(np.abs(audio)) * 10 ** (-TRIM_BELOW_PEAK_DB / 20))

    return audio[loud[0]:loud[-1] + 1] if loud.size else audio


PAUSE = np.zeros(int(PIECE_PAUSE * RATE), dtype=np.float32)


def mono_sound(raw: bytes, formats: tuple[str, ...], refused: Refused):
    """A sound file of one of these formats as the samples the models hear: mono, at `HEAR_RATE`."""
    try:
        with sf.SoundFile(io.BytesIO(raw)) as file:
            if file.format not in formats:
                raise refused

            sound, rate = file.read(dtype="float32", always_2d=True), file.samplerate
    except sf.SoundFileError:
        raise refused from None

    sound = sound.mean(axis=1)

    return sound if rate == HEAR_RATE else soxr.resample(sound, rate, HEAR_RATE)


def heard_body(raw: bytes) -> tuple[bytes, list[str], tuple[bytes, str] | None]:
    """A hearing's JSON body as its WAV, the lines said before and, where it has one, the WAV and words its voice last
    said, each text made one line free of the model's marks."""
    refused = Refused(400, "bad-request", f"a JSON hearing is {{audio, lines, before?}}: a WAV in base64, up to "
                                          f"{MOST_LINES} lines of up to {MOST_LINE} characters and, before, "
                                          f"{{audio, text}} of as many characters")

    def plain(line) -> str:
        if not isinstance(line, str) or len(line) > MOST_LINE:
            raise refused

        return " ".join(line.split()).replace("<|", "<")

    try:
        body = json.loads(raw)

        if not isinstance(body, dict) or set(body) - {"before"} != {"audio", "lines"}:
            raise refused

        sound, lines, before = base64.b64decode(body["audio"], validate=True), body["lines"], body.get("before")

        if "before" in body:
            if not isinstance(before, dict) or set(before) != {"audio", "text"}:
                raise refused

            before = base64.b64decode(before["audio"], validate=True), plain(before["text"])

            if not before[1]:
                raise refused
    except (ValueError, TypeError):
        raise refused from None

    if not isinstance(lines, list) or len(lines) > MOST_LINES:
        raise refused

    return sound, [line for line in map(plain, lines) if line], before


def aligned_body(raw: bytes) -> tuple[bytes, list[str]]:
    """An alignment's JSON body as its sound and its words."""
    refused = Refused(400, "bad-request", "an alignment is {audio, units}: a sound in base64 and the words said in it")

    try:
        body = json.loads(raw)

        if not isinstance(body, dict) or set(body) != {"audio", "units"}:
            raise refused

        sound, units = base64.b64decode(body["audio"], validate=True), body["units"]
    except (ValueError, TypeError):
        raise refused from None

    if not isinstance(units, list) or not units or not all(isinstance(unit, str) and unit for unit in units):
        raise refused

    return sound, units


def names_heard(text: str, names: list[str]) -> list[str]:
    """The words of a text that are a listened-for name, a particle written onto it or not."""
    heads = tuple(head for name in names for head in re.findall(r"\w+", name))

    return [word for word in re.findall(r"\w+", text) if word.startswith(heads)] if heads else []


def silent(sound) -> bool:
    frame = HEAR_RATE * 30 // 1000
    frames = sound[:len(sound) // frame * frame].reshape(-1, frame)

    return not frames.size or float(np.sqrt(np.mean(frames ** 2, axis=1).max())) < SILENT_RMS


class Hearer:
    """Qwen3-ASR, resident in two copies as the converter is: one on the processor, and one for the card whose host memory
    copy is kept, on the card and off it."""

    def __init__(self, card: CardTurn) -> None:
        self.card = card
        self.features = None
        self.processor_copy = None
        self.card_copy = None
        self.on_card = False
        # Held while the card copy moves or hears.
        self.card_lock = threading.Lock()
        self.processor_lock = threading.Lock()

    def load(self) -> None:
        """Both copies read from the folder the setup fetched; nothing is downloaded here."""
        import torch
        from huggingface_hub import snapshot_download
        from transformers import AutoModelForMultimodalLM, AutoProcessor
        from transformers.models.qwen3_asr.processing_qwen3_asr import SUPPORTED_LANGUAGE_NAMES

        self.words_likely_at_least = float(os.environ["HEARING_WORDS_LIKELY_AT_LEAST"])
        folder = snapshot_download(os.environ["HEARING_MODEL"], revision=os.environ["HEARING_MODEL_REVISION"],
                                   cache_dir=os.environ["HEARING_CACHE_DIR"], local_files_only=True)
        self.reader = AutoProcessor.from_pretrained(folder)
        # Answers made together end where their own prompt does.
        self.reader.tokenizer.padding_side = "left"
        # A prefix's own tokenizer: it is used outside the hearing locks, and the processor's sets state on every call.
        self.cutter = copy.deepcopy(self.reader.tokenizer)
        # The turn that carries a sound, up to where the answer starts; the same for every sound.
        self.turn = self._turn()
        self.end = self.reader.tokenizer.convert_tokens_to_ids(END_TOKEN)
        self.ends = {self.end, self.reader.tokenizer.convert_tokens_to_ids(TEXT_END_TOKEN)}
        # Every language the model can name, and the naming of none, by the first token of the name.
        self.names = {self.reader.tokenizer.encode(f" {name}", add_special_tokens=False)[0]: name
                      for name in [*SUPPORTED_LANGUAGE_NAMES, NO_LANGUAGE]}
        self.processor_copy = AutoModelForMultimodalLM.from_pretrained(folder, dtype=torch.float32)
        self.card_copy = AutoModelForMultimodalLM.from_pretrained(folder, dtype=torch.float16)

    def _turn(self, context: str | None = None) -> str:
        messages = [{"role": "system", "content": [{"type": "text", "text": context}]}] if context else []
        messages.append({"role": "user", "content": [{"type": "audio", "audio": np.zeros(HEAR_RATE, dtype=np.float32)}]})

        return self.reader.apply_chat_template([messages], add_generation_prompt=True, tokenize=False)[0]

    def stand(self) -> None:
        """The card copy moved onto the card and warmed on a second of nothing, so no utterance pays for it."""
        import torch

        with self.card_lock:
            if self.on_card or not self.card.held():
                return

            try:
                put_on_card(self.card_copy, "cuda")
                second = np.zeros(HEAR_RATE, dtype=np.float32)
                inputs = self._inputs(self.card_copy, second, [self.turn])
                self._name_chances(self.card_copy, inputs)
                self._take_down(self.card_copy, inputs, len(second))
                self.on_card = True
                journal("the card hearer stands")
            except Exception as failure:
                take_off_card(self.card_copy)
                torch.cuda.empty_cache()
                journal(f"the card hearer did not stand up, so sound is heard on the processor: "
                        f"{type(failure).__name__}: {failure}")

    def park(self) -> None:
        with self.card_lock:
            if self.on_card:
                take_off_card(self.card_copy)
                self.on_card = False

    def hear(self, sound, language: str | None, prefix: str | None = None, names: list[str] | None = None,
             lines: list[str] | None = None, heard_in: str | None = None,
             spoken: str | None = None,
             before: tuple | None = None) -> tuple[str, str | None, bool, bool | None, bool | None, str]:
        """The sound's words, their language's English name where one is known, whether that language is sure, whether
        the words are likely, told of a short sound heard after lines or names whose language is unsure, whether a short
        sound surely in another language than the one `spoken` is clearly so, and the device they were heard on. A held card is asked to carry on first, as before a piece, so a resting turn is not
        taken for an idle one. A language given starts the answer in it; otherwise the model names one, which for a
        short sound is weighed against the one it names after the lines and names. The words of a short sound of an unsure
        language are likely where the answer made without them is, token for token, and the one made after them holds the
        same words. A prefix is what was heard of a long
        sound's start, in the given language or in `heard_in`: the answer goes on from it unless the sound is clearly
        named another, and the words handed back are both. A short sound is answered empty where no words are heard in it, and where
        lines said before or names to listen for are given, a second answer is made after them beside the first; where
        the two name other languages, the one `spoken` last is written in before the context's. Where both name one
        other than it, not clearly, and `before` holds the sound and words the speaker last said, the sound is written
        in the language spoken too, and that answer is taken where those words likely go on with it."""
        from transformers.models.qwen3_asr.processing_qwen3_asr import resolve_language

        import torch

        language = None if language is None else resolve_language(language)
        heard_in = None if heard_in is None else resolve_language(heard_in)
        spoken = None if spoken is None else resolve_language(spoken)
        short = len(sound) <= SHORT_SECONDS * HEAR_RATE
        names = (names or []) if short else []
        context = [*(lines or []), *([f"Vocabulary: {', '.join(names)}."] if names else [])] if short else []
        kept = self._kept(prefix) if prefix and not short else []
        turns = [self.turn, *([self._turn("\n".join(context))] if context else [])]
        seconds = len(sound) / HEAR_RATE
        # The turn each row of the answers is heard after: the sound alone, then, where there is a context,
        # the sound alone following the answer made after the context, and the context.
        per_language = [0, 0, 1] if context else [0]

        def decode(model, inputs, cache=None, likely=None) -> tuple[list[list[int]], tuple | None]:
            followings = [Following(self.ends, self.end, 0)] if context else [likely] if likely else []

            return self._take_down(model, inputs, len(sound), followings, cache)

        def taken(answers, logits, name: str | None, sure: bool, start: list[int]):
            if short and self._wordless(logits, 0, answers[0]):
                return "", name, sure, None, None

            if not context:
                return self._words([start + answers[0]])[0], name, sure, None, None

            plain, followed = self._words(answers[:2])
            likely = None if sure else same_words(plain, followed) and self._words_likely(logits, answers[0])

            if likely:
                return plain, name, sure, likely, None

            short_by = self._likelihood(logits, 0, answers[0]) - self._likelihood(logits, 1, answers[1])

            words = followed if short_by <= most_short(plain, followed, names, bool(lines)) else plain

            return words, name, sure, likely, None

        def lead(chances: dict[str, float], name: str) -> float:
            return chances[name] - sorted(chances.values())[-2]

        def strong(gap: float) -> bool:
            return min(seconds, SURE_SECONDS) ** 2 * min(gap, MOST_NAME_GAP) > SURE_STRENGTH

        def worded(gap: float, answer: list[int], likely: Likely) -> bool:
            return gap > LIKELY_GAP and float(likely.total) / len(answer) > LIKELY_AT_LEAST

        def written(name: str, start: list[int]) -> list[int]:
            return self.cutter.encode(f" {name}{TEXT_START_TOKEN}", add_special_tokens=False) + start

        def in_the_given(model):
            said = f"language {language}<asr_text>"
            start = self.cutter.decode(kept)
            prompts = [turns[row] + said + start for row in per_language]

            return taken(*decode(model, self._inputs(model, sound, prompts)), language, True, kept)

        def in_the_named(model):
            # The answer always opens with the word "language", so its name is the first step there is to weigh.
            inputs = self._inputs(model, sound, [turn + "language" for turn in turns])
            chances, cache, _ = self._name_chances(model, inputs)
            bare = chances[0]
            plain = max(bare, key=bare.get)

            if plain == NO_LANGUAGE:
                return "", None, False, None, None

            other = max(chances[1], key=chances[1].get) if context else NO_LANGUAGE
            gap = lead(bare, plain)

            own = spoken if context else None
            if other == plain or (other == NO_LANGUAGE and own is None):
                name, sure = plain, other == plain or strong(gap)
            elif seconds >= OWN_SECONDS and gap > OWN_GAP:
                name, sure = plain, strong(gap)
            else:
                name, sure = own or other, False

            start = kept if name == heard_in else []
            rows, endings = per_language, [written(name, start)] * len(per_language)
            # Both hearings name another language than the spoken one, not clearly.
            doubted = (before is not None and own is not None and other == plain != own
                       and chances[1][plain] - chances[1][own] < CLEAR_GAP)

            if doubted:
                rows, endings = [*rows, 0], [*endings, written(own, [])]

            inputs = self._go_on(model, inputs, cache, rows, endings)
            likely = None if short else Likely()
            answers, logits = decode(model, inputs, cache, likely)

            if likely:
                sure = sure or worded(gap, answers[0], likely)

            words, _, sure, likely, clear = taken(answers, logits, name, sure, start)

            if doubted and words:
                spoken_words = self._words([answers[-1]])[0]

                if spoken_words and not same_words(words, spoken_words) \
                        and self._goes_on(model, sound, before, own, spoken_words):
                    return spoken_words, own, True, None, None

            if words and sure and own and name != own:
                clear = chances[1][name] - chances[1][own] >= CLEAR_GAP

            return words, name, sure, likely, clear

        def in_the_heard(model):
            # The language heard and the prefix are written on at once, and one pass over the whole of it names the
            # sound where the name stands and gives the first token after it, so going on costs no pass more than a
            # given language does.
            inputs = self._inputs(model, sound, [self.turn + "language"])
            place = len(inputs["input_ids"][0]) - 1
            whole = self._written(model, inputs, [0], [written(heard_in, kept)])
            chances, cache, following = self._name_chances(model, {**inputs, **whole}, place)
            bare = chances[0]

            plain = max(bare, key=bare.get)

            if plain != heard_in and lead(bare, plain) > OWN_GAP:
                return in_the_named(model)

            first = int(following[0].argmax())
            answer = [first]
            # Only a sound over the short ones is gone on with, so its words are always weighed.
            likely = Likely()
            likely(None, following)

            if first not in self.ends:
                ends = {"input_ids": first, "attention_mask": 1}
                longer = {key: torch.cat([value, torch.tensor([[ends[key]]], device=model.device)], dim=1)
                          for key, value in whole.items()}
                answer += self._take_down(model, longer, len(sound), [likely], cache, taken=1)[0][0]

            gap = lead(bare, heard_in)

            return taken([answer], None, heard_in, strong(gap) or worded(gap, answer, likely), kept)

        if language is not None:
            take = in_the_given
        else:
            take = in_the_heard if heard_in and kept else in_the_named

        if self.card.ready() and self.card.keep(0.0):
            with self.card_lock:
                if self.on_card and self.card.ready():
                    try:
                        return *take(self.card_copy), "card"
                    except Exception as failure:
                        if not out_of_card_memory(failure):
                            raise

                        journal("the card has no room; this utterance is heard on the processor")

        with self.processor_lock:
            return *take(self.processor_copy), "processor"

    def _goes_on(self, model, sound, before: tuple, language: str, text: str) -> bool:
        """Whether what was said before likely goes on with these words in the sound: by the probability, the end
        included, of the words after it, written on with a space or without, the two sounds heard as one."""
        import torch

        earlier, said = before
        head = f"{self.turn}language {language}<asr_text>{said}"
        inputs = self._inputs(model, np.concatenate([earlier, sound]), [head] * 2)
        endings = [[*self.cutter.encode(words, add_special_tokens=False), self.end] for words in (f" {text}", text)]
        longer = {**inputs, **self._written(model, inputs, [0, 1], endings)}

        with torch.inference_mode():
            scores = model(**longer, position_ids=self._positions(longer), use_cache=False).logits

        width, longest = len(longer["input_ids"][0]), max(map(len, endings))
        odds = []

        for row, ending in enumerate(endings):
            # The first token follows the prompt's last, which the padding parts it from where this ending is short.
            places = [width - longest - 1, *range(width - len(ending), width - 1)]
            chances = scores[row][places].float().log_softmax(-1)
            odds.append(sum(float(chances[at][token]) for at, token in enumerate(ending)))

        return float(np.logaddexp(*odds)) >= math.log(GOES_ON_AT_LEAST)

    def _positions(self, inputs):
        """Each row numbered from its own start, as a decoding that goes on from a cache numbers it."""
        mask = inputs["attention_mask"]

        return (mask.cumsum(-1) - 1) * mask

    def _kept(self, prefix: str) -> list[int]:
        """The tokens of a prefix the answer goes on from: all but its last ones, and more where a character would
        be left cut."""
        kept = self.cutter.encode(prefix, add_special_tokens=False)[:-PREFIX_HEARD_AGAIN]

        while kept and "\ufffd" in self.cutter.decode(kept):
            kept.pop()

        return kept

    def _wordless(self, logits, row: int, answer: list[int]) -> bool:
        ending = float(logits[0][row].float().log_softmax(-1)[self.end])

        return self._likelihood(logits, row, answer) - ending < WORDS_AT_LEAST

    def _words_likely(self, logits, answer: list[int]) -> bool:
        """Whether the first row's answer, made without the context, is likely token for token, its end included."""
        tokens = next((at + 1 for at, token in enumerate(answer) if token in self.ends), len(answer))

        return self._likelihood(logits, 0, answer) / tokens >= self.words_likely_at_least

    def _likelihood(self, logits, row: int, answer: list[int]) -> float:
        """The log probability one row of a decoding gives an answer, its end included."""
        total = 0.0

        for step, token in zip(logits, answer):
            total += float(step[row].float().log_softmax(-1)[token])

            if token in self.ends:
                break

        return total

    def _inputs(self, model, sound, prompts: list[str]):
        return self.reader(text=prompts, audio=[sound] * len(prompts), sampling_rate=HEAR_RATE,
                           return_tensors="pt", padding=True).to(model.device, model.dtype)

    def _name_chances(self, model, inputs, place: int | None = None) -> tuple[list[dict[str, float]], object, object]:
        """The log probability each prompt gives each language's name, where the prompt ends or at `place`, what the
        model keeps of the prompts, and each prompt's logits at its end."""
        import torch

        kept = 1 if place is None else torch.tensor([place, len(inputs["input_ids"][0]) - 1], device=model.device)

        with torch.inference_mode():
            named = model(**inputs, position_ids=self._positions(inputs), use_cache=True, logits_to_keep=kept)

        rows = named.logits[:, 0].float().log_softmax(-1)

        return ([{name: float(row[token]) for token, name in self.names.items()} for row in rows],
                named.past_key_values, named.logits[:, -1])

    def _go_on(self, model, inputs, cache, rows: list[int], endings: list[list[int]]) -> dict:
        """The inputs that go on from the named prompts, the cache left holding the same rows. The sound is in the cache
        and is not handed over again."""
        import torch

        cache.batch_select_indices(torch.tensor(rows, device=model.device))

        return self._written(model, inputs, rows, endings)

    def _written(self, model, inputs, rows: list[int], endings: list[list[int]]) -> dict:
        """For each of `rows`, one of the prompts with its ending written on."""
        import torch

        ids, mask = inputs["input_ids"].tolist(), inputs["attention_mask"].tolist()
        pad = self.reader.tokenizer.pad_token_id
        longest = max(map(len, endings))

        return {
            "input_ids": torch.tensor([ids[row] + [pad] * (longest - len(ending)) + ending
                                       for row, ending in zip(rows, endings)], device=model.device),
            "attention_mask": torch.tensor([mask[row] + [0] * (longest - len(ending)) + [1] * len(ending)
                                            for row, ending in zip(rows, endings)], device=model.device),
        }

    def _take_down(self, model, inputs, samples: int, followings: list | None = None,
                   cache=None, taken: int = 0) -> tuple[list[list[int]], tuple | None]:
        """The tokens answered to each row of the inputs, and for a short sound each step's logits. `followings` see
        each step's scores. `taken` of the sound's most tokens already stand in the inputs."""
        import torch

        width = len(inputs["input_ids"][0])
        options = {"max_new_tokens": HEAR_TOKENS_BASE + HEAR_TOKENS_PER_SECOND * samples // HEAR_RATE - taken}

        if cache is not None:
            options["past_key_values"] = cache

        if followings:
            for following in followings:
                following.width = width

            options["logits_processor"] = followings

        # A long sound's logits would take gigabytes, so what is weighed of one is added up as it is decoded.
        scored = samples <= SHORT_SECONDS * HEAR_RATE

        with torch.inference_mode():
            heard = model.generate(**inputs, **options, output_logits=scored, return_dict_in_generate=True)

        return heard.sequences[:, width:].tolist(), heard.logits if scored else None

    def _words(self, answers: list[list[int]]) -> list[str]:
        # Each is decoded whole, so no space or character is lost where the answer goes on from a prefix.
        return [text.strip() for text in self.reader.decode(answers, return_format="transcription_only")]


class Likely:
    """What adds up, in a decoding of one row, the log probability of the likeliest token at each step, which is the
    one taken. The sum stays where the scores are until it is read."""

    def __init__(self) -> None:
        self.total = 0.0

    def __call__(self, ids, scores):
        self.total += scores[0].float().log_softmax(-1).max()

        return scores


class Following:
    """What picks the tokens of one language's three rows in a decoding, those from `first` on. The second row takes
    the third's scores, and the third ends once nothing lets it be taken any more: a recital of the context would
    otherwise go on far longer than the answer."""

    def __init__(self, ends: set[int], end: int, first: int) -> None:
        self.ends = ends
        self.end = end
        self.first = first
        self.width = 0
        # The log probabilities so far of the first two rows' words, and the last step's to add to them.
        self.totals = [0.0, 0.0]
        self.chances = None
        self.plain_ended = False

    def __call__(self, ids, scores):
        import torch

        rows = list(scores)
        plain, followed, after = rows[self.first:self.first + 3]

        if ids.shape[1] > self.width:
            first, second = int(ids[self.first][-1]), int(ids[self.first + 1][-1])
            self.totals[1] += float(self.chances[1][second])

            if not self.plain_ended:
                self.totals[0] += float(self.chances[0][first])
                self.plain_ended = first in self.ends

        self.chances = [plain.float().log_softmax(-1), followed.float().log_softmax(-1)]

        # An answer's log probability only falls, and no answer is taken past the widest shortfall.
        if self.plain_ended and self.totals[0] - self.totals[1] > NAMED_SHORT:
            after = torch.full_like(after, float("-inf"))
            after[self.end] = 0

        rows[self.first:self.first + 3] = plain, after, after

        return torch.stack(rows)


def same_words(first: str, second: str) -> bool:
    """Whether two answers differ at most in letter case, punctuation and spacing."""
    def bare(text: str) -> str:
        return "".join(mark for mark in text.casefold() if unicodedata.category(mark)[0] not in "PZ")

    return bare(first) == bare(second)


def most_short(plain: str, followed: str, names: list[str], after_lines: bool) -> float:
    """The most the followed answer may fall short of the plain one and still be taken: less than nothing where
    nothing it follows gives a reason to take it."""
    brought = names_heard(followed, names)

    if all(word in names_heard(plain, names) for word in brought):
        return LINES_SHORT if after_lines else -math.inf

    return NAMES_ALONE_SHORT if len(brought) == len(re.findall(r"\w+", followed)) else NAMED_SHORT


class Job:
    """One line on its way: the pieces still to be made, the one made and waiting for its answer, and what
    the first piece took."""

    def __init__(self, voice: Voice, pieces: list[str], lang: str, live: dict | None) -> None:
        self.voice = voice
        self.live = live
        # The language Supertonic reads the pieces in.
        self.lang = lang
        self.pieces = pieces
        self.at = time.monotonic()
        self.made_at = self.at
        self.made = 0
        self.started = False
        self.done = False
        self.canceled = False
        self.failure: Refused | None = None
        self.timing: dict = {}
        self.devices: list[str] = []
        self.read_devices: list[str] = []
        self.held: list = []
        self.ready = threading.Condition(threading.Lock())
        self.woken = None

    def deliver(self, audio, read_device: str, device: str, timing: dict | None) -> None:
        with self.ready:
            self.held.append(audio)
            self.started = True
            self.made += 1
            self.made_at = time.monotonic()
            self.devices.append(device)
            self.read_devices.append(read_device)

            if timing is not None:
                self.timing = timing

            self.ready.notify_all()

    def take(self, gone=None):
        """The next piece's audio, None where the line ended, or the failure raised that ended it. The
        maker is woken once the piece is off the line: a piece is made only for a line whose one before
        it has been handed on. `gone`, asked every `CALLER_POLL_S` while the piece is waited for, says
        whether the caller has left; when it does, `Gone` is raised."""
        with self.ready:
            while not self.held and not self.done and self.failure is None:
                self.ready.wait(CALLER_POLL_S)

                if gone is not None and gone():
                    raise Gone

            if self.held:
                audio = self.held.pop(0)

                if self.woken is not None:
                    self.woken()

                return audio

            if self.failure is not None:
                raise self.failure

            return None

    def finish(self, failure: Refused | None = None) -> None:
        with self.ready:
            self.done = True
            self.failure = failure
            self.ready.notify_all()

    def cancel(self) -> None:
        with self.ready:
            self.canceled = True
            self.ready.notify_all()


class Producer(threading.Thread):
    """The server's one maker of pieces: the lines in hand are served a piece at a time in the order
    `reading.Turns` gives, so no line's first sound waits behind another's length and a live talk's playing
    line stays ahead of its playing. Where the card is held, each piece asks the turn whether it carries on before it is made."""

    def __init__(self, service: "Service", lines_at_once: int) -> None:
        super().__init__(daemon=True, name="speech-producer")
        self.service = service
        self.cond = threading.Condition(threading.Lock())
        self.turns = Turns(lines_at_once)

    def submit(self, job: Job) -> None:
        job.woken = self.wake

        if self.service.card_allowed:
            self.service.card.want()

        with self.cond:
            self.turns.add(job, job.at, live=job.live)
            self.cond.notify()

    def wake(self) -> None:
        with self.cond:
            self.cond.notify_all()

    def drop(self, job: Job) -> None:
        with self.cond:
            self.turns.drop(job)

    def run(self) -> None:
        while True:
            with self.cond:
                while True:
                    job = self._pick()

                    if job is not None:
                        break

                    if self.service.narrating:
                        if not self.cond.wait(KEEP_S):
                            break
                    else:
                        self.service.card.rest()
                        self.cond.wait()

            if job is None:
                self.service.keep_narrating()
                continue

            try:
                self._make(job)
            except Exception as failure:
                journal(f"the maker faulted: {type(failure).__name__}: {failure}")
                job.finish(Refused(500, "speaking-failed", "the speech server faulted"))

    def _pick(self) -> Job | None:
        for job in [job for job in self.turns.lines if job.done or job.canceled]:
            self.turns.drop(job)

        # A job whose piece has not been taken waits, without giving up its turn.
        return self.turns.next(time.monotonic(), busy={job for job in self.turns.lines if job.held})

    def _make(self, job: Job) -> None:
        piece = job.pieces[job.made]
        waited_s = time.monotonic() - (job.at if job.made == 0 else job.made_at)
        def keep() -> bool:
            return self.service.card_allowed and self.service.card.keep(waited_s)

        on_card = keep()
        began = time.monotonic()

        try:
            audio, read_device, device, read_s, convert_s = self.service.make_piece(job.voice, piece, job.lang, on_card, keep)
        except Refused as refused:
            job.finish(refused)

            return
        except Exception as failure:
            journal(f"speaking failed: {type(failure).__name__}: {failure}")
            job.finish(Refused(500, "speaking-failed", f"speaking failed: {failure}"))

            return

        timing = None

        if job.made == 0:
            timing = {
                "queueMs": round((began - job.at) * 1000),
                "readMs": round(read_s * 1000),
                "convertMs": round(convert_s * 1000),
                "readDevice": read_device,
                "device": device,
            }

        job.deliver(audio, read_device, device, timing)

        with self.cond:
            pause = PIECE_PAUSE if job.made > 1 else 0.0
            self.turns.made(job, len(audio) / RATE + pause, time.monotonic())

        if job.made >= len(job.pieces):
            job.finish()


class Service:
    """What the server holds: where the voices and Applio stand, the token, the models that stay up, the
    card turn and the producer of pieces."""

    def __init__(self, args: argparse.Namespace, token: str) -> None:
        self.voices = Path(args.voices).resolve()
        self.applio = Path(args.applio).resolve()
        self.token = token
        self.work = Path(tempfile.mkdtemp(prefix="voice-speech."))
        self._styles: dict[str, object] = {}
        self.card_allowed = True
        self.card_converter = None
        # The card copy of the converter while the card is away, its models in host memory.
        self.parked_converter = None
        self.card_reader = None
        # Held while the card reader stands up, reads or is dropped.
        self.reader_lock = threading.Lock()
        # The one thread the card sessions are built, run and dropped on, since a new one at each handover grows the
        # process's memory. A task's failure goes to its caller and the thread serves the next; no task takes a lock.
        self.card_thread = ThreadPoolExecutor(max_workers=1, thread_name_prefix="card-sessions")
        self.tts = None
        self.processor = None
        self._kept = None
        self._converter_class = None
        # The intonation of the conversion each thread has in hand: the maker and the turn's warming convert at once.
        self._converting = threading.local()
        self.card = CardTurn(
            os.environ.get("BMO_CARD_SERVICE", "voice"), Path(args.gpu_lock).expanduser(),
            on_ready=self.card_ready, on_yield=self.card_yield, log=journal,
            loading=lambda: self.narrator is not None and self.narrator.loading(),
        )
        self.hearer = Hearer(self.card)
        self.aligner = Aligner([sys.executable, str(Path(__file__).with_name("voice-aligner.py"))],
                               float(os.environ["ALIGNER_WORD_CONFIDENCE"]),
                               float(os.environ["ALIGNER_LINE_CONFIDENCE"]), journal)
        self.producer = Producer(self, args.lines_at_once)
        # The reader's process, None where the server is given no reader.
        self.narrator = None
        self.narrating: list[Waiting] = []
        self.narrating_lock = threading.Lock()
        self.default_voice = args.default_voice
        self.default_voice_after = args.default_voice_after
        # When the last line of the reader was done, and the voices it was last told there are.
        self.quiet_since = time.monotonic()
        self.reader_offered: list = []

        if args.reader is not None:
            fish = Path(args.reader).resolve()
            self.narrator = Narrator(
                [str(fish / ".venv/bin/python"), str(Path(__file__).resolve().parent / "voice-reader.py"),
                 "--fish", str(fish), "--base", str(Path(args.weights).resolve()),
                 "--compiled", str(Path(args.compiled).resolve()), "--lines-at-once", str(args.lines_at_once),
                 "--voices-ready", str(args.voices_ready)],
                on_ready=self.narrator_stands, on_lost=self.narrator_lost, log=journal,
            )

    def load(self) -> None:
        """The models stand up once, before the server answers anything: Supertonic on the processor and the
        converter's processor copy, both warmed onto the first installed voice so no first line pays their
        reading. Applio is a checkout and no installed package: it is imported, and finds its models, from the
        folder `--applio` names, which becomes the working folder of the whole server."""
        os.chdir(self.applio)
        sys.path.insert(0, str(self.applio))
        from rvc.configs.config import inference_config
        from rvc.infer.infer import VoiceConverter
        from rvc.lib.predictors.f0 import RMVPE
        from supertonic import TTS, config

        self.supported_languages = config.SUPPORTED_LANGUAGES
        self.unknown_language = config.UNKNOWN_LANGUAGE

        class Kept(VoiceConverter):
            # `convert_audio` lets its models go after every file; the server keeps them, and ends the card
            # copy itself once the turn is let go.
            def cleanup_model(self) -> None:
                pass

        self._widen(RMVPE)
        self._converter_class = VoiceConverter
        self._kept = Kept
        self.tts = TTS(intra_op_num_threads=SUPERTONIC_THREADS)
        cpu = inference_config()
        cpu.device = "cpu"
        cpu.gpu_name = None
        self.processor = Kept(cpu)
        self.hearer.load()
        warm = self._warm_voice()

        if warm is not None:
            self._convert(self.processor, warm, self._silence(), self.work / "warm-processor.wav")

        self.producer.start()
        self.card.start()

        if self.narrator is not None:
            threading.Thread(target=self._keep_default, daemon=True, name="reader-default").start()

    def _widen(self, predictor) -> None:
        """Applio takes no intonation of its own, so the curve its pitch reader answers is widened before Applio
        shifts it. The class is wrapped, since a converter that changes voices makes its readers anew."""
        read, converting = predictor.get_f0, self._converting

        def get_f0(reader, *args, **kwargs):
            return widened(read(reader, *args, **kwargs), converting.intonation)

        predictor.get_f0 = get_f0

    def _installed_voices(self, told=journal) -> list[Voice]:
        return [voice_at(self.voices / name) for name in installed(self.voices, told)]

    def _reading_voices(self, told=journal) -> list[Voice]:
        """The installed voices the reader speaks, the default first: the one named for it, and where none of them is,
        one of the engine `supertonic-rvc` ahead of one of `s2-pro`."""
        return sorted((voice for voice in self._installed_voices(told) if voice.reading is not None),
                      key=lambda voice: (voice.folder.name != self.default_voice, voice.engine == READ_ENGINE))

    def _warm_voice(self) -> Voice | None:
        return next((voice for voice in self._installed_voices() if voice.conversion is not None), None)

    def _silence(self) -> Path:
        path = self.work / "silence.wav"

        if not path.is_file():
            sf.write(path, np.zeros(self.tts.sample_rate // 10, dtype=np.float32), self.tts.sample_rate)

        return path

    def card_ready(self) -> None:
        """The turn's weights go on the card: where a voice is converted, the parked converter moves back, or one stands
        up, warmed onto the first such voice so no line pays its reading while the card is held. The card reader and the
        card hearer then stand up on threads of their own, so no piece waits for them."""
        warm = self._warm_voice()

        if warm is not None:
            converter, self.parked_converter = self.parked_converter, None

            if converter is None:
                converter = self._kept()
                self._convert(converter, warm, self._silence(), self.work / "warm-card.wav")
            else:
                move_converter(converter, converter.config.device)

            self.card_converter = converter

        voice = None if self.narrator is None else self._reading_voice()

        if voice is None:
            threading.Thread(target=self._stand_reader, daemon=True, name="card-reader").start()
        else:
            self._load_narrator(voice)

        threading.Thread(target=self.hearer.stand, daemon=True, name="card-hearer").start()

    def card_yield(self) -> None:
        """Everything of the server comes off the card before its lock is let go: a reader standing up or reading is
        waited for and dropped, then the hearer's card copy and the converter are parked."""
        if self.narrator is not None:
            self.narrator.leave()

        with self.reader_lock:
            self._drop_reader()
            self.hearer.park()
            self._park_converter()

    def _park_converter(self) -> None:
        import torch

        if self.card_converter is not None:
            move_converter(self.card_converter, "cpu")
            self.parked_converter, self.card_converter = self.card_converter, None

        gc.collect()
        torch.cuda.empty_cache()

    def _load_narrator(self, voice: Voice) -> None:
        """Called with the card lock held. The reader takes the room Supertonic's sessions would; the converter stays
        until it stands."""
        with self.reader_lock:
            self._drop_reader()

        voices = self._reading_voices()

        if self.narrator.load(narrated(voice), [narrated(one) for one in voices]):
            self.reader_offered = offered(voices)

    def _load_narrator_where_held(self, voice: Voice) -> None:
        with self.card.card_lock:
            if self.card.ready():
                self._load_narrator(voice)

    def _reading_voice(self) -> Voice | None:
        """The voice the reader is put up for: that of the longest waiting line, and with no line the default."""
        with self.narrating_lock:
            if self.narrating:
                return self.narrating[0].voice

        return next(iter(self._reading_voices()), None)

    def _keep_default(self) -> None:
        while True:
            time.sleep(LOOK_S)

            try:
                self._turn_to_default()
            except Exception as failure:
                journal(f"the return to the default voice faulted: {type(failure).__name__}: {failure}")

    def _turn_to_default(self) -> None:
        """A reader that stands with no line in hand is turned to the default voice: after a quiet spell where another
        voice may stand, and at once where the voices or their adapters are not those it was told of."""
        with self.card.card_lock:
            if not (self.card.ready() and self.narrator.ready()):
                return

            with self.narrating_lock:
                if self.narrating:
                    return

                quiet = time.monotonic() - self.quiet_since >= self.default_voice_after

            # A folder that is no voice is journalled where a line or the card asks, not at every look.
            voices = self._reading_voices(told=lambda _: None)

            if not voices:
                return

            now = offered(voices)
            strayed = self.narrator.voiced != {str(voices[0].folder)}

            if now == self.reader_offered and not (quiet and strayed):
                return

            if self.narrator.turn_to(narrated(voices[0]), [narrated(one) for one in voices]):
                self.reader_offered = now

    def narrator_stands(self) -> None:
        """The reader is on the card: the converter leaves it to make the room."""
        journal("the reader stands")

        with self.card.card_lock:
            if self.narrator.ready():
                with self.reader_lock:
                    self._drop_reader()
                    self._park_converter()

        # Outside the card lock: the maker rests the turn under its own, which may wait for the card's.
        self.producer.wake()

    def narrator_lost(self) -> None:
        """The reader ended: where the turn holds the card and a voice is converted, the converter and Supertonic go
        back on it."""
        journal("the reader has ended")

        with self.card.card_lock:
            held = self.card.ready()

            if held and self.card_converter is None and self.parked_converter is not None \
                    and self._warm_voice() is not None:
                self.card_converter, self.parked_converter = self.parked_converter, None
                move_converter(self.card_converter, self.card_converter.config.device)

        if held:
            self._stand_reader()

        self.producer.wake()

    def narrate(self, voice: Voice, asked_at: float) -> Waiting:
        """A line for the reader is in hand: the turn is asked for, and a reader that does not stand is put up where
        the card is already held."""
        waiting = Waiting(voice, asked_at)

        with self.narrating_lock:
            self.narrating.append(waiting)

        self.card.want()

        # On its own thread: a live line never waits for whatever holds the card lock.
        if not self.narrator.ready():
            threading.Thread(target=self._load_narrator_where_held, args=(voice,), daemon=True,
                             name="reader-load").start()

        self.producer.wake()

        return waiting

    def narrated_line_sounds(self, waiting: Waiting) -> None:
        with self.narrating_lock:
            waiting.silent_since = None

    def narrated_line_done(self, waiting: Waiting) -> None:
        with self.narrating_lock:
            self.narrating.remove(waiting)
            self.quiet_since = time.monotonic()

        self.producer.wake()

    def keep_narrating(self) -> None:
        """The turn asked, between the reader's blocks, whether it carries on: by the longest wait of a line that has
        made no sound."""
        if not self.card_allowed:
            return

        now = time.monotonic()

        with self.narrating_lock:
            waited_s = max((now - one.silent_since for one in self.narrating if one.silent_since is not None),
                           default=0.0)

        self.card.want(waited_s)

        if self.card.ready():
            self.card.keep(waited_s)

    def _stand_reader(self) -> None:
        with self.reader_lock:
            # A card let go since the thread was started has no converter on it.
            if self.card_reader is not None or self.card_converter is None:
                return

            if self.narrator is not None and self.narrator.holds_card():
                return

            self.card_thread.submit(self._build_reader).result()

    def _build_reader(self) -> None:
        """On the card thread, so what a failed build had made is let go there too."""
        try:
            reader = self._new_reader()
            warm = self._warm_voice()

            if warm is not None:
                reader.synthesize("Ready.", voice_style=self.style(warm), lang=warm.conversion.language,
                                  speed=warm.conversion.speed)

            self.card_reader = reader
            journal("the card reader stands")
        except Exception as failure:
            journal(f"the card reader did not stand up, so lines are read on the processor: "
                    f"{type(failure).__name__}: {failure}")

    def _drop_reader(self) -> None:
        """Called with the reader lock held."""
        self.card_thread.submit(setattr, self, "card_reader", None).result()

    def _new_reader(self):
        """Supertonic as `tts` is, its four models in sessions on the card."""
        # torch loads the CUDA libraries the sessions stand on.
        import torch  # noqa: F401
        import onnxruntime
        from supertonic import config
        from supertonic.core import Supertonic

        options = onnxruntime.SessionOptions()
        options.intra_op_num_threads = SUPERTONIC_THREADS
        sessions = []

        for path in (config.DP_ONNX_REL_PATH, config.TEXT_ENC_ONNX_REL_PATH,
                     config.VECTOR_EST_ONNX_REL_PATH, config.VOCODER_ONNX_REL_PATH):
            session = onnxruntime.InferenceSession(Path(self.tts.model_dir) / path, sess_options=options,
                                                   providers=[CARD_PROVIDER, "CPUExecutionProvider"])

            if session.get_providers()[0] != CARD_PROVIDER[0]:
                raise RuntimeError("onnxruntime opened no session on the card")

            sessions.append(session)

        reader = copy.copy(self.tts)
        reader.model = Supertonic(self.tts.model.cfgs, self.tts.model.text_processor, *sessions)

        return reader

    def style(self, voice: Voice):
        name = voice.conversion.base_voice

        if name not in self._styles:
            self._styles[name] = self.tts.get_voice_style(voice_name=name)

        return self._styles[name]

    def unsayable(self, text: str) -> None:
        """The whole line read through before its first byte: characters Supertonic reads none of are a refusal,
        never a stream cut short."""
        readable, chars = self.tts.model.text_processor.validate_text(text)

        if not readable:
            raise Refused(400, "unsayable-input", f"Found {len(chars)} unsupported character(s): {chars}")

    def supertonic_language(self, voice: Voice, language: str | None) -> str | None:
        """The language Supertonic reads a converted voice's line in: the voice's own where the line names none; None
        where Supertonic does not read the line's."""
        if language is None:
            return voice.conversion.language

        if language == "und":
            return self.unknown_language

        return language if language in self.supported_languages else None

    def make_piece(self, voice: Voice, piece: str, lang: str, on_card: bool, keep):
        """One piece read by Supertonic and given the voice's timbre, each on the card where the turn holds it ready
        and on the processor otherwise, cut of its silent start and end and brought to one level on its own, since the
        pieces leave as they are made. Where the turn was not held before the read, `keep` is asked again before the
        conversion, so a card that came meanwhile is used."""
        read_path, made_path = self.work / "read.wav", self.work / "made.wav"

        began = time.monotonic()

        try:
            wav = self._read_on_card(voice, piece, lang) if on_card else None
            read_device = "card"

            if wav is None:
                wav, _ = self.tts.synthesize(piece, voice_style=self.style(voice), lang=lang,
                                             speed=voice.conversion.speed)
                read_device = "processor"
        except ValueError as why:
            raise Refused(400, "unsayable-input", str(why)) from None

        sf.write(read_path, wav.squeeze(), self.tts.sample_rate)
        read_s = time.monotonic() - began
        on_card = on_card or keep()

        began = time.monotonic()

        if on_card and self._convert_on_card(voice, read_path, made_path):
            device = "card"
        else:
            self._convert(self.processor, voice, read_path, made_path)
            device = "processor"

        convert_s = time.monotonic() - began
        audio, rate = sf.read(made_path, dtype="float32")
        audio = levelled(trimmed(soxr.resample(audio, rate, RATE).astype(np.float32)), RATE)

        return audio, read_device, device, read_s, convert_s

    def _read_on_card(self, voice: Voice, piece: str, lang: str):
        """The piece's sound read on the card, or None where the reader does not stand ready or the card has no
        room left for it."""
        if not self.card.ready() or not self.reader_lock.acquire(blocking=False):
            return None

        try:
            if self.card_reader is None or not self.card.ready():
                return None

            return self.card_thread.submit(self.card_reader.synthesize, piece, voice_style=self.style(voice),
                                           lang=lang, speed=voice.conversion.speed).result()[0]
        except Exception as failure:
            if not out_of_card_memory(failure):
                raise

            journal("the card has no room; this piece is read on the processor")

            return None
        finally:
            self.reader_lock.release()

    def _convert_on_card(self, voice: Voice, read_path: Path, made_path: Path) -> bool:
        """The piece given to the card where the turn is held, waited for while its weights are on their way; the
        processor answers for this one piece where the turn is not held or the card has no room left for it."""
        if not self.card.held():
            return False

        self.card.card_lock.acquire()

        try:
            converter = self.card_converter

            if converter is None or not self.card.ready():
                return False

            self._convert(converter, voice, read_path, made_path)

            return True
        except Exception as failure:
            if type(failure).__name__ != "OutOfMemoryError":
                raise

            journal("the card has no room; this piece goes to the processor")

            return False
        finally:
            self.card.card_lock.release()

    def _convert(self, converter, voice: Voice, read_path: Path, made_path: Path) -> None:
        conversion = voice.conversion
        self._converting.intonation = conversion.intonation
        converter.convert_audio(
            audio_input_path=str(read_path),
            audio_output_path=str(made_path),
            model_path=str(voice.folder / "model.pth"),
            index_path=str(self.index_of(voice)),
            # The semitones that bring this piece's median f0 to the voice's own.
            proposed_pitch=True,
            proposed_pitch_threshold=conversion.f0_median_hz,
            index_rate=conversion.index_rate,
            protect=conversion.protect,
            f0_method="rmvpe",
            embedder_model="contentvec",
        )

    def index_of(self, voice: Voice) -> Path:
        """The voice's index under a name Applio will take: it rewrites `trained` in an index's path to `added`,
        which a voice's name may hold."""
        link = self.work / f"{voice.folder.name}.index"

        if not link.is_symlink():
            try:
                link.symlink_to(voice.folder / "model.index")
            except FileExistsError:
                # The maker and the turn's warming can reach the same voice at the same moment.
                pass

        return link

    def set_card(self, use: bool) -> None:
        """The card policy: a ban empties the card before it is answered, an allowance comes back to the seat."""
        self.card_allowed = use

        if use:
            self.card.allow()
        else:
            self.card.forbid()

    def card_barred(self) -> bool:
        return not self.card_allowed or not self.card.usable()

    def reader_state(self) -> str | None:
        """Where the reader stands (`Narrator.standing`), None where none is to stand."""
        if (self.narrator is None or self.card_barred()
                or all(voice.reading is None for voice in self._installed_voices())):
            return None

        return self.narrator.standing()

    def hear(self, raw: bytes, query: str, kind: str) -> dict:
        fields = urllib.parse.parse_qs(query, keep_blank_values=True)

        if set(fields) - {"language", "prefix", "heard", "names", "spoken"}:
            raise Refused(400, "bad-request", "a hearing's query names its language, its prefix, the language heard, "
                                              "its names and the language spoken alone")

        language = fields.get("language", [None])[0]
        prefix = fields.get("prefix", [None])[0]
        heard = fields.get("heard", [None])[0]
        names = [name.strip() for name in fields.get("names", [""])[0].split(",") if name.strip()]
        spoken = fields.get("spoken", [None])[0]

        if spoken is not None and language is not None:
            raise Refused(400, "bad-request", "spoken is told where the hearing names no language")

        if heard is not None and (prefix is None or language is not None):
            raise Refused(400, "bad-request", "heard is the language of a prefix, where the hearing names none")

        if prefix is not None and language is None and heard is None:
            raise Refused(400, "bad-request", "a hearing with a prefix names its language or the one it was heard in")

        raw, lines, before = heard_body(raw) if kind == "application/json" else (raw, [], None)

        if before is not None and spoken is None:
            raise Refused(400, "bad-request", "what was said before goes with the language spoken")

        unread = Refused(400, "bad-request", "a sound to hear is a WAV")
        sound = mono_sound(raw, ("WAV", "WAVEX"), unread)

        if before is not None:
            before = mono_sound(before[0], ("WAV", "WAVEX"), unread), before[1]

            if len(before[0]) > MOST_BEFORE_SECONDS * HEAR_RATE:
                raise Refused(400, "bad-request", f"what was said before holds at most {MOST_BEFORE_SECONDS} s")

        text, name, sure, likely, clear, device, began = "", None, False, None, None, "none", time.monotonic()

        if not silent(sound):
            if self.card_allowed:
                self.card.want()

            try:
                text, name, sure, likely, clear, device = self.hearer.hear(
                    sound, language, prefix, names, lines, heard, spoken, before)
            except ValueError as why:
                raise Refused(400, "bad-request", str(why)) from None
            except Exception as failure:
                journal(f"hearing failed: {type(failure).__name__}: {failure}")
                raise Refused(500, "hearing-failed", "the sound could not be heard") from None
            finally:
                # The maker alone rests the turn, and it is woken to do so where no line is in hand.
                self.producer.wake()

        hear_ms = round((time.monotonic() - began) * 1000)
        journal(f"heard {len(sound) / HEAR_RATE:.2f}s of sound in {hear_ms} ms on {device}")

        return {"text": text, "seconds": round(len(sound) / HEAR_RATE, 3),
                **({"language": name, "languageSure": sure} if name else {}),
                **({} if likely is None else {"wordsLikely": likely}),
                **({} if clear is None else {"languageClear": clear}),
                "timings": {"hearMs": hear_ms, "device": device}}

    def align(self, raw: bytes) -> dict:
        audio, units = aligned_body(raw)
        unreadable = Refused(422, "unreadable-sound", "a sound to align is a WAV or an OGG with samples in it")
        sound = mono_sound(audio, ("WAV", "WAVEX", "OGG"), unreadable)

        if not len(sound):
            raise unreadable

        began = time.monotonic()

        try:
            marks = self.aligner.marks(sound, units)
        except Away as away:
            raise Refused(503, "aligner-away", str(away)) from None

        journal(f"aligned {len(sound) / HEAR_RATE:.2f}s of sound in {round((time.monotonic() - began) * 1000)} ms")

        return {"marks": marks}

    def asked(self, request) -> Asked:
        if not isinstance(request, dict) or set(request) - FIELDS:
            raise Refused(400, "bad-request", f"a request is a JSON object of {', '.join(sorted(FIELDS))}")

        for field in ("model", "voice", "input"):
            if not isinstance(request.get(field), str) or not request[field].strip():
                raise Refused(400, "bad-request", f"a request names its {field}")

        if request["model"] != MODEL:
            raise Refused(400, "unknown-model", f"there is no model {request['model']}; the model is {MODEL}")

        if request.get("response_format") not in (None, "opus", "pcm"):
            raise Refused(400, "unsupported-format", "the speech server answers opus or pcm")

        passage = request.get("passage")

        if passage is not None and (not isinstance(passage, str) or not 1 <= len(passage) <= MOST_PASSAGE):
            raise Refused(400, "bad-request", f"a passage is 1 to {MOST_PASSAGE} characters")

        language = request.get("language")

        if language is not None and (not isinstance(language, str) or not re.fullmatch(r"[a-z]{2,3}", language)):
            raise Refused(400, "bad-request", "a language is two or three lower-case letters")

        live = request.get("live")

        if live is not None and not is_live(live):
            raise Refused(400, "bad-request", f"live is a talk, a line and the lines it is ahead_of, each named in 1 to "
                                              f"{MOST_LIVE_NAME} characters")

        return Asked(voice_named(self.voices, request["voice"]), request["input"],
                     request.get("response_format") or "opus", passage, language, live)


def is_live(said) -> bool:
    def named(name) -> bool:
        return isinstance(name, str) and 1 <= len(name) <= MOST_LIVE_NAME

    return (isinstance(said, dict) and set(said) == LIVE_FIELDS and named(said["talk"]) and named(said["line"])
            and isinstance(said["ahead_of"], list) and all(map(named, said["ahead_of"])))


def narrated(voice: Voice) -> dict:
    """The voice as the reader is told it for a line."""
    reading = voice.reading

    return {"folder": str(voice.folder), "adapter": str(voice.adapter), "reference_words": reading.reference_words,
            "temperature": reading.temperature, "top_p": reading.top_p, "breaths": reading.breaths,
            "names": list(reading.names), "speed": reading.speed, "pauses": reading.pauses}


def offered(voices: list[Voice]) -> list:
    """What tells one set of the reader's voices from another: each one's folder, words and adapter file."""
    return [(voice.folder, voice.reading.reference_words,
             voice.adapter.stat().st_mtime_ns if voice.adapter.is_file() else None) for voice in voices]


class OggWriter:
    """One unbroken OGG/Opus stream written as HTTP chunks: libsndfile's pages are pushed out as they are made,
    held `PAGE_LATENCY_MS` at most, and each burst of bytes goes as one chunk. The stream is only ever written
    forward; a rewrite would break the chunk framing, so it is refused."""

    # The rate of the samples `piece` takes and of those written.
    rate = RATE

    def __init__(self, out) -> None:
        self.out = out
        self.buffer = bytearray()
        self.position = 0
        self.length = 0
        self.file = sf.SoundFile(self, "w", RATE, 1, format="OGG", subtype="OPUS")
        latency = sf._ffi.new("double *", PAGE_LATENCY_MS)
        sf._snd.sf_command(self.file._file, 0x1302, latency, 8)

    def writable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def readable(self) -> bool:
        return False

    def write(self, data) -> int:
        data = bytes(data)

        if self.position != self.length:
            raise OSError("the OGG stream was asked to rewrite what it had written")

        self.buffer += data
        self.position = self.length = self.length + len(data)

        return len(data)

    def tell(self) -> int:
        return self.position

    def seek(self, offset: int, whence: int = 0) -> int:
        self.position = {0: offset, 1: self.position + offset, 2: self.length + offset}[whence]

        return self.position

    def read(self, size: int = -1) -> bytes:
        return b""

    def piece(self, audio) -> None:
        self.file.write(audio)
        self.file.flush()
        self._chunk()

    def sound(self, samples) -> None:
        """Samples at the writer's own `rate`."""
        self.piece(samples)

    def finish(self) -> None:
        self.file.close()
        self._chunk()
        end_chunks(self.out)

    def _chunk(self) -> None:
        if not self.buffer:
            return

        chunk = bytes(self.buffer)
        self.buffer.clear()
        send_chunk(self.out, chunk)


class PcmWriter:
    """The line's sound as bare 16-bit little-endian mono samples at `PCM_RATE`, a chunk a piece."""

    rate = PCM_RATE

    def __init__(self, out) -> None:
        self.out = out

    def piece(self, audio) -> None:
        self.sound(soxr.resample(audio, RATE, PCM_RATE))

    def sound(self, samples) -> None:
        if len(samples):
            send_chunk(self.out, (np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())

    def finish(self) -> None:
        end_chunks(self.out)


def send_chunk(out, data: bytes) -> None:
    out.write(b"%X\r\n" % len(data) + data + b"\r\n")
    out.flush()


def end_chunks(out) -> None:
    out.write(b"0\r\n\r\n")
    out.flush()


# What each `response_format` is written with and answered as.
FORMATS = {"opus": (OggWriter, "audio/ogg"), "pcm": (PcmWriter, "audio/pcm")}


def handler(service: Service):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *values) -> None:
            # A line's words are never logged, and a hearing's prefix and names are in its query; the path and the status are
            # enough.
            path = urllib.parse.urlsplit(self.path).path
            journal(f"{self.command} {path} {values[1] if len(values) > 1 else ''}")

        def answer(self, status: int, body: bytes, kind: str) -> None:
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def answer_json(self, status: int, said: dict) -> None:
            self.answer(status, json.dumps(said, ensure_ascii=False).encode(), "application/json")

        def refuse(self, refused: Refused) -> None:
            self.answer_json(refused.status, {"error": {"code": refused.code, "message": str(refused)}})

        def allowed(self) -> bool:
            given = self.headers.get("Authorization", "")

            if hmac.compare_digest(given.encode(), f"Bearer {service.token}".encode()):
                return True

            self.refuse(Refused(401, "unauthorized", "a call carries the speech server's token"))

            return False

        def do_GET(self) -> None:
            if not self.allowed():
                return

            if self.path == "/v1/models":
                data = [{"id": MODEL, "object": "model", "owned_by": "bmo-voice"}]
                self.answer_json(200, {"object": "list", "data": data})
            elif self.path == "/v1/voices":
                self.answer_json(200, {"voices": installed(service.voices)})
            elif self.path == "/v1/card":
                self.answer_json(200, {"use": service.card_allowed, "reader": service.reader_state()})
            else:
                self.refuse(Refused(404, "not-found", "GET /v1/models, /v1/voices or /v1/card"))

        def do_POST(self) -> None:
            url = urllib.parse.urlsplit(self.path)
            hearing = url.path == "/v1/audio/transcriptions"
            aligning = url.path == "/v1/audio/alignments"
            most = MOST_SOUND if hearing else MOST_ALIGNMENT if aligning else MOST_BODY
            size = int(self.headers.get("Content-Length") or 0)

            if size <= 0 or size > most:
                # The unread body would stand in front of the next request on this connection.
                self.close_connection = True
                return self.refuse(Refused(400, "bad-request", f"a request body is at most {most} bytes"))

            # Read whole before anything is answered: a reply sent while the caller is still writing resets the
            # connection.
            raw = self.rfile.read(size)

            if not self.allowed():
                return

            if hearing:
                try:
                    return self.answer_json(200, service.hear(raw, url.query, self.headers.get_content_type()))
                except Refused as refused:
                    return self.refuse(refused)

            if aligning:
                try:
                    return self.answer_json(200, service.align(raw))
                except Refused as refused:
                    return self.refuse(refused)

            try:
                request = json.loads(raw)
            except ValueError:
                return self.refuse(Refused(400, "bad-request", "a request body is JSON"))

            if self.path == "/v1/card":
                return self.card_policy(request)

            if self.path != "/v1/audio/speech":
                return self.refuse(Refused(404, "not-found", "POST /v1/audio/speech, /v1/audio/transcriptions, "
                                                          "/v1/audio/alignments or /v1/card"))

            try:
                line = service.asked(request)
            except Refused as refused:
                return self.refuse(refused)

            voice = line.voice

            if voice.reading is not None:
                if service.narrator is not None and self.read(line):
                    return

                return self.refuse(Refused(503, "reader-away", "the reader that speaks this line is away"))

            if line.text == LAUGH:
                return self.refuse(Refused(503, "reader-away", "the reader that laughs this line is away"))

            lang = service.supertonic_language(voice, line.language)

            if lang is None:
                return self.refuse(Refused(400, "unspoken-language",
                                           f"this voice has no engine that reads the language {line.language}"))

            try:
                service.unsayable(line.text)
            except Refused as refused:
                return self.refuse(refused)

            self.speak(line, lang)

        def card_policy(self, request) -> None:
            if not isinstance(request, dict) or set(request) - CARD_FIELDS or not isinstance(request.get("use"), bool):
                return self.refuse(Refused(400, "bad-request", f"a card request is a JSON object of {', '.join(sorted(CARD_FIELDS))}"))

            service.set_card(request["use"])
            self.answer_json(200, {"use": service.card_allowed})

        def read(self, asked: Asked) -> bool:
            """The line answered by the reader as one stream; False where the reader makes nothing of it, nothing of an
            answer sent yet."""
            voice, format = asked.voice, asked.format

            if service.card_barred():
                return False

            began = time.monotonic()
            deadline = began + READER_WAIT_S
            losses = service.narrator.losses
            waiting = service.narrate(voice, began)

            try:
                line = None

                # The card can be left between the reader standing and the line reaching it: then it is waited for again.
                while line is None and service.narrator.wait_ready(
                        losses, deadline, lambda: service.card_barred() or self.caller_gone()):
                    line = service.narrator.say(asked.text, narrated(voice), asked.passage, asked.live)

                if line is None:
                    if self.caller_gone():
                        self.close_connection = True

                        return True

                    return False

                try:
                    return self.stream(line, waiting, format, began, deadline)
                finally:
                    service.narrator.drop(line)
            finally:
                service.narrated_line_done(waiting)

        def stream(self, line, waiting: Waiting, format: str, began: float, deadline: float) -> bool:
            voice = waiting.voice
            asked = time.monotonic()

            def waited_out() -> bool:
                # Before its first sound a line is not held for a reader that left the card.
                away = not service.narrator.ready() and time.monotonic() >= deadline

                return away or service.card_barred() or self.caller_gone()

            event = line.take(waited_out)

            if event is None or event[0] == "failed":
                if self.caller_gone():
                    self.close_connection = True

                    return True

                journal(f"the reader made nothing of a line ({'it was away' if event is None else event[1]})")

                return False

            if event[0] == "end":
                self.refuse(Refused(500, "speaking-failed", "the line made no sound"))

                return True

            service.narrated_line_sounds(waiting)
            now = time.monotonic()
            timing = {"queueMs": round((asked - began) * 1000), "readMs": round((now - asked) * 1000), "convertMs": 0,
                      "readDevice": "card", "device": "card", "firstMs": round((now - began) * 1000)}
            writer_class, kind = FORMATS[format]
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Speech-Timing", json.dumps(timing))
            self.end_headers()

            cut, blocks = False, 0
            speaker = None
            leveller = Leveller(voice.reading.gain_db, READ_RATE)
            writer = writer_class(self.wfile)
            resampled = soxr.ResampleStream(READ_RATE, writer.rate, 1, dtype="float32")

            try:
                if voice.effect is not None:
                    speaker = Speaker(READ_RATE, **asdict(voice.effect))

                while event is not None and event[0] == "block":
                    samples = np.frombuffer(event[1], dtype="<f4")

                    if speaker is not None:
                        samples = speaker.feed(samples)

                    writer.sound(resampled.resample_chunk(leveller.feed(samples)))
                    blocks += 1
                    # A card given up for good would leave the line waiting with no end.
                    event = line.take(lambda: not service.card_allowed or self.caller_gone())

                if event is not None and event[0] == "end":
                    if speaker is not None:
                        writer.sound(resampled.resample_chunk(leveller.feed(speaker.finish())))

                    writer.sound(resampled.resample_chunk(leveller.finish(), last=True))
                    writer.finish()
                else:
                    cut = True
            except OSError as failure:
                journal(f"a read line broke: {failure}")
                cut = True
            finally:
                if speaker is not None:
                    speaker.close()

            if cut:
                self.close_connection = True

            journal(f"line {'cut' if cut else 'read'} in {time.monotonic() - began:.2f}s · blocks {blocks}")

            return True

        def speak(self, asked: Asked, lang: str) -> None:
            """The line answered as one stream: the first piece waits for the whole line to be read through,
            every piece after it goes out as it is made, and a failure or a caller that goes away after the
            first byte leaves the stream unterminated."""
            job = Job(asked.voice, pieces_of(asked.text), lang, asked.live)
            began = time.monotonic()
            journal(f"line asked · pieces {len(job.pieces)}")
            service.producer.submit(job)

            try:
                first = job.take(self.caller_gone)
            except Gone:
                job.cancel()
                service.producer.drop(job)
                self.close_connection = True

                return
            except Refused as refused:
                service.producer.drop(job)

                return self.refuse(refused)

            if first is None:
                service.producer.drop(job)

                return self.refuse(Refused(500, "speaking-failed", "the line made no sound"))

            timing = dict(job.timing)
            timing["firstMs"] = round((time.monotonic() - began) * 1000)
            self.send_response(200)
            writer_class, kind = FORMATS[asked.format]
            self.send_header("Content-Type", kind)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Speech-Timing", json.dumps(timing))
            self.end_headers()

            cut = False
            writer = writer_class(self.wfile)

            try:
                writer.piece(first)

                while True:
                    audio = job.take(self.caller_gone)

                    if audio is None:
                        break

                    writer.piece(np.concatenate((PAUSE, audio)))

                writer.finish()
            except (OSError, Refused, Gone):
                cut = True

            job.cancel()
            service.producer.drop(job)

            if cut:
                self.close_connection = True

            devices = job.devices
            journal(f"line {'cut' if cut else 'spoken'} in {time.monotonic() - began:.2f}s"
                    f" · pieces {len(devices)} · card {devices.count('card')} · processor {devices.count('processor')}"
                    f" · read on card {job.read_devices.count('card')}")

        def caller_gone(self) -> bool:
            """Whether the caller closed its end: readable with nothing to peek at means it is gone."""
            readable, _, _ = select.select([self.connection], [], [], 0)

            return bool(readable) and self.connection.recv(1, socket.MSG_PEEK) == b""

    return Handler


def give_card_back_on_stop(card: CardTurn) -> None:
    """SIGTERM empties the card and gives the ticket back, then ends the process, after `STOP_WAIT_S` at most."""

    def leave() -> None:
        emptying = threading.Thread(target=card.forbid, daemon=True, name="card-leave")
        emptying.start()
        emptying.join(STOP_WAIT_S)
        # An ordinary exit would wait for the card's thread and the piece being made.
        os._exit(0)

    def stop(*_) -> None:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        threading.Thread(target=leave, name="leaving").start()

    signal.signal(signal.SIGTERM, stop)


def serve(args: argparse.Namespace) -> int:
    token_file = Path(args.token_file)

    if not token_file.is_file() or token_file.stat().st_mode & 0o777 != 0o600:
        journal(f"the token file must exist and be 0600: {token_file}")
        return 1

    token = token_file.read_text(encoding="utf-8").strip()

    if token == "":
        journal(f"the token file is empty: {token_file}")
        return 1

    service = Service(args, token)
    # Before the load, which asks the first ticket.
    give_card_back_on_stop(service.card)
    service.load()
    service.aligner.stand()
    server = ThreadingHTTPServer((args.listen, args.port), handler(service))
    server.daemon_threads = True
    host, port = server.server_address[:2]
    journal(f"serving on {host}:{port} · voices {args.voices}")
    server.serve_forever()

    return 0


def one_or_more(said: str) -> int:
    number = int(said)

    if number < 1:
        raise argparse.ArgumentTypeError(f"{number} is below 1")

    return number


def above_zero(said: str) -> float:
    number = float(said)

    if not number > 0:
        raise argparse.ArgumentTypeError(f"{number} is not above 0")

    return number


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--voices")
    parser.add_argument("--applio")
    parser.add_argument("--token-file")
    parser.add_argument("--listen")
    parser.add_argument("--port", type=int)
    parser.add_argument("--gpu-lock", default="~/.gpu.lock")
    parser.add_argument("--reader")
    parser.add_argument("--weights")
    parser.add_argument("--compiled")
    parser.add_argument("--lines-at-once", type=one_or_more, default=1)
    parser.add_argument("--voices-ready", type=one_or_more, default=1)
    parser.add_argument("--default-voice")
    parser.add_argument("--default-voice-after", type=above_zero, default=20)
    args = parser.parse_args()

    if None in (args.voices, args.applio, args.token_file, args.listen, args.port):
        parser.error("the server takes --voices, --applio, --token-file, --listen and --port")

    if args.reader is not None and None in (args.weights, args.compiled):
        parser.error("--reader takes --weights and --compiled with it")

    return serve(args)


if __name__ == "__main__":
    raise SystemExit(main())
