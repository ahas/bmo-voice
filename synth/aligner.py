"""The speech server's side of the aligner: its process (`voice-aligner.py`), stood with its libraries loaded and replaced
once its model has been left alone, and the times of a sound's words worked out from what the model says of them and
from where the sound is heard (docs/voice-plan.md, 「The speech server」). Nothing here touches the card."""

import json
import subprocess
import threading

import numpy as np

# The rate the sound is handed in at.
RATE = 16_000
# A frame of 30 ms, the most a frame may fall below the loudest and still sound, and the frames of the shortest silence
# that is a pause: 150 ms, a shorter stop being part of speech.
FRAME = RATE * 30 // 1000
FRAME_S = FRAME / RATE
SOUNDING_DB = 35
PAUSE_FRAMES = 5
# The longest sound the model is asked about.
LONGEST_S = 300
# How long the model stays loaded with nothing asked of it, and how long it may take to answer, its load included.
IDLE_S = 600.0
ANSWER_S = 540.0


class Away(Exception):
    """The model could not be asked: nothing is made up in its place."""


def sounding_clock(sound) -> np.ndarray:
    """The seconds of sounding frames heard before each frame's edge."""
    frames = np.pad(sound, (0, -len(sound) % FRAME)).reshape(-1, FRAME)
    level = 20 * np.log10(np.sqrt((frames ** 2).mean(1)) + 1e-9)
    on = level > level.max() - SOUNDING_DB
    edges = np.flatnonzero(np.diff(np.concatenate([[True], on, [True]]).astype(np.int8)))

    for begins, ends in zip(edges[::2], edges[1::2]):
        if ends - begins < PAUSE_FRAMES:
            on[begins:ends] = True

    return np.concatenate([[0], np.cumsum(on)]) * FRAME_S


def timed(sound, units: list[str], times: np.ndarray, word_confidence: float, line_confidence: float) -> list[dict]:
    """The units' marks, in the order said. `times` is a row a unit of `start, end, start score, end score` in seconds.
    A time the model is sure of is taken as it is. The others share the sounding time between their sure neighbours by
    their count of characters, a start standing past a pause its place falls on and an end before it. Where the model is
    unsure of the line as a whole, every time is shared out so."""
    clock = sounding_clock(sound)
    grid = np.arange(len(clock)) * FRAME_S
    duration = len(sound) / RATE
    starts, ends, start_scores, end_scores = times.T

    if np.concatenate([start_scores, end_scores]).mean() < line_confidence:
        start_scores, end_scores = np.zeros(len(units)), np.zeros(len(units))

    start_sure, end_sure = start_scores >= word_confidence, end_scores >= word_confidence
    characters = np.concatenate([[0], np.cumsum([len(unit) for unit in units])]).astype(float)
    anchors = [(0.0, 0.0)]

    for at in range(len(units)):
        for character, time, sure in ((characters[at], starts[at], start_sure[at]),
                                      (characters[at + 1], ends[at], end_sure[at])):
            heard = float(np.interp(time, grid, clock))

            if sure and heard >= anchors[-1][1]:
                anchors.append((character, heard))

    anchors.append((characters[-1], clock[-1]))
    # Two anchors on one character are told apart so the places stay rising.
    places = np.array([character for character, _ in anchors]) + np.arange(len(anchors)) * 1e-9
    shared = np.interp(characters, places, [heard for _, heard in anchors])
    last = len(grid) - 1
    past_pause = grid[np.clip(np.searchsorted(clock, np.minimum(shared[:-1], clock[-1] - FRAME_S) + 1e-6,
                                              side="right") - 1, 0, last)]
    before_pause = grid[np.clip(np.searchsorted(clock, shared[1:] - 1e-6, side="left"), 0, last)]
    starts = np.maximum.accumulate(np.clip(np.where(start_sure, starts, past_pause), 0, duration))
    ends = np.clip(np.where(end_sure, ends, before_pause), 0, duration)
    ends = np.maximum(starts, np.minimum(ends, np.append(starts[1:], duration)))

    return [{"text": unit, "start_ms": round(start * 1000), "end_ms": round(end * 1000)}
            for unit, start, end in zip(units, starts.tolist(), ends.tolist())]


class Aligner:
    """The aligner's process, one at a time and one request at a time."""

    def __init__(self, command: list[str], word_confidence: float, line_confidence: float, log) -> None:
        self.command = command
        self.word_confidence = word_confidence
        self.line_confidence = line_confidence
        self.log = log
        self.lock = threading.Lock()
        self.process: subprocess.Popen | None = None
        self.idle: threading.Timer | None = None
        # How many requests the process has taken, so a timer armed before the latest one ends nothing.
        self.asked = 0

    def stand(self) -> None:
        """Start the process where none runs, so a request finds its libraries loaded."""
        with self.lock:
            self._start()

    def marks(self, sound, units: list[str]) -> list[dict]:
        """The units' times in the sound, mono float32 at `RATE`."""
        if len(sound) > LONGEST_S * RATE:
            times = np.zeros((len(units), 4))
        else:
            times = self._ask(sound, units)

        return timed(sound, units, times, self.word_confidence, self.line_confidence)

    def _ask(self, sound, units: list[str]) -> np.ndarray:
        with self.lock:
            self.asked += 1

            if self.idle is not None:
                self.idle.cancel()

            try:
                return self._answer(sound, units)
            finally:
                self.idle = threading.Timer(IDLE_S, self._rest, [self.asked])
                self.idle.daemon = True
                self.idle.start()

    def _answer(self, sound, units: list[str]) -> np.ndarray:
        try:
            self._start()
            overdue = threading.Timer(ANSWER_S, self.process.kill)
            overdue.start()

            try:
                head = json.dumps({"units": units, "samples": len(sound)})
                self.process.stdin.write(head.encode() + b"\n" + sound.astype("<f4").tobytes())
                self.process.stdin.flush()
                answer = json.loads(self.process.stdout.readline())
            finally:
                overdue.cancel()

            return np.array(answer["times"], dtype=float).reshape(len(units), 4)
        except (OSError, ValueError, KeyError) as failure:
            self._end()
            self.log(f"the aligner gave no times: {type(failure).__name__}: {failure}")

            raise Away("the aligner cannot be asked") from None

    def _rest(self, asked: int) -> None:
        with self.lock:
            if asked == self.asked:
                self._end()
                self._start()

    def _start(self) -> None:
        if self.process is None or self.process.poll() is not None:
            self.process = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def _end(self) -> None:
        if self.process is None:
            return

        self.process.kill()
        self.process.wait()

        for pipe in (self.process.stdin, self.process.stdout):
            try:
                pipe.close()
            except OSError:
                # What was still unsent to the ended process has nowhere to go.
                pass

        self.process = None
