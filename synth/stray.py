"""The reader's judge of a sound before it goes out (docs/voice-plan.md, 「The reader」): a breath that rings like a voice,
a breath too long or too loud, and a syllable far above the voice's pitch. It reads each 10 ms of the sound, holds what
is in doubt and tells the frame to read again from."""

from dataclasses import dataclass, field, replace

import numpy as np

import reading

# A window is 40 ms of sound, one every 10 ms, measured as 16 kHz sound would be: its content below 8 kHz.
WINDOW = reading.RATE // 25
STEP = reading.RATE // 100
RATE_HEARD = 16_000
WINDOW_HEARD = RATE_HEARD // 25
# The band the pitch is read in, and the pitches looked for.
BAND_LOW, BAND_HIGH = 70.0, 1500.0
PITCH_LOW, PITCH_HIGH = 90, 1000
# A window is voiced from this autocorrelation peak on and unvoiced under that one, and quiet at this loudness or under.
VOICED, UNVOICED = 0.8, 0.7
QUIET_DB = -50.0
# Windows of quiet that make a pause.
PAUSE = 12
# The voiced windows the reference is taken over, and those it takes to replace the clip's.
RECENT, ENOUGH = 600, 50
# A voiced breath is this many times the reference pitch, a jump that many, each for `RUN` windows, gaps of `GAP` bridged.
BREATH_PITCH, JUMP_PITCH = 1.8, 2.4
BREATH_UNDER_DB, JUMP_UNDER_DB = 6.0, 10.0
RUN, GAP = 10, 2
# An unvoiced breath is too long at `LONG` windows, and too loud from `LOUD` windows on where it passes the reference less
# `LOUD_UNDER_DB`.
LONG, LOUD = 60, 20
LOUD_UNDER_DB = 3.0
# How far under its clip's loudness a voice is read.
READ_UNDER_CLIP_DB = 5.0
# Frames kept back before where a doubt starts, the times one place is read again, and the fade at a mute's ends.
BACK = 3
TRIES = 3
# About what reading a place again takes, in seconds: with less sound than this still to play, it would break the line.
READING_S = 0.5
FADE = reading.RATE // 200
# How far past where a stray sound was found its place still reaches.
PAST = reading.RATE // 4


def measured(sound: np.ndarray) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """The loudness in dB, the pitch and its strength of every window of the sound."""
    count = max(0, (len(sound) - WINDOW) // STEP + 1)

    if not count:
        return np.zeros(0), np.zeros(0), np.zeros(0)

    windows = sound.astype(np.float64)[np.arange(WINDOW)[None] + STEP * np.arange(count)[:, None]]
    heard = np.fft.irfft(np.fft.rfft(windows)[:, :WINDOW_HEARD // 2 + 1], WINDOW_HEARD) * (WINDOW_HEARD / WINDOW)
    loudness = 10 * np.log10(np.mean(heard ** 2, axis=1) + 1e-12)
    taper = np.hanning(WINDOW_HEARD)
    frequencies = np.fft.rfftfreq(2048, 1 / RATE_HEARD)
    frequencies[0] = 1e-9
    band = 1 / (1 + ((frequencies ** 2 - BAND_LOW * BAND_HIGH) / (frequencies * (BAND_HIGH - BAND_LOW))) ** 4)
    correlated = np.fft.irfft(np.abs(np.fft.rfft(heard * taper, 2048)) ** 2 * band, 2048)[:, :WINDOW_HEARD]
    of_taper = np.fft.irfft(np.abs(np.fft.rfft(taper, 2048)) ** 2, 2048)[:WINDOW_HEARD]
    correlated /= (correlated[:, :1] + 1e-12) * (of_taper / of_taper[0] + 1e-6)
    low, high = RATE_HEARD // PITCH_HIGH, RATE_HEARD // PITCH_LOW
    lags = correlated[:, low:high + 1]
    inner = lags[:, 1:-1]
    peaks = np.where((inner >= lags[:, :-2]) & (inner >= lags[:, 2:]), inner, -1.0)
    first = np.argmax(peaks >= 0.9 * peaks.max(axis=1, keepdims=True), axis=1)

    return loudness, RATE_HEARD / (first + 1 + low), peaks[np.arange(count), first]


class Reference:
    """The pitch and loudness speech is held against: those of the voice's clip, and once enough has been heard those of
    the last of the voiced windows let through. The clip's pitch stays the voice's `usual` one."""

    def __init__(self, pitch: float, level: float) -> None:
        self.pitch, self.level = pitch, level
        self.usual = pitch
        self.heard: list[tuple[float, float]] = []

    @classmethod
    def of_clip(cls, sound: np.ndarray) -> "Reference":
        loudness, pitch, strength = measured(sound)
        voiced = (strength >= VOICED) & (loudness > QUIET_DB)

        if not voiced.any():
            raise ValueError("the voice's clip has no voiced sound")

        return cls(float(np.median(pitch[voiced])), float(np.percentile(loudness[voiced], 90)) - READ_UNDER_CLIP_DB)

    def afresh(self) -> "Reference":
        return Reference(self.pitch, self.level)

    def add(self, pitch: float, loudness: float) -> None:
        self.heard.append((pitch, loudness))

        if len(self.heard) >= ENOUGH:
            recent = np.array(self.heard[-RECENT:])
            self.pitch = float(np.median(recent[:, 0]))
            self.level = float(np.percentile(recent[:, 1], 90))

    def mark(self) -> tuple[int, float, float]:
        return len(self.heard), self.pitch, self.level

    def back(self, mark: tuple[int, float, float]) -> None:
        count, self.pitch, self.level = mark
        del self.heard[count:]


@dataclass(frozen=True)
class Flag:
    """A stray sound: `breath`, `long`, `loud` or `jump`, the frame to read again from, and how many times the pitch it
    is held against a breath or a jump stands, infinite for an unvoiced one."""

    kind: str
    frame: int
    ratio: float


@dataclass
class State:
    """Where the judging stands after a window: the quiet run, the unvoiced run since a pause and the run of high pitch,
    each run with what was settled for it (`mute` or `pass`)."""

    quiet: int = PAUSE
    after_pause: bool = True
    unvoiced: int = 0
    unvoiced_from: int = 0
    unvoiced_peak: float = -np.inf
    unvoiced_settled: str | None = None
    run: int = 0
    run_from: int = 0
    gap: int = 0
    kind: str = ""
    ratios: tuple = ()
    run_settled: str | None = None
    mark: tuple | None = None


class Judge:
    """The judge of one bundle's sound, taken a block at a time."""

    def __init__(self, reference: Reference) -> None:
        self.reference = reference
        self.sound = np.zeros(0, dtype=np.float32)
        self.windows: list[tuple[float, float, float]] = []
        self.states: list[State] = []
        self.first = State(mark=reference.mark())
        self.state = replace(self.first)
        self.muted: list[list[int]] = []
        self.settling: str | None = None
        self.sent = 0
        # Nothing from this sample on goes out until the judging has passed the other: a place being read again.
        self.kept_from, self.kept_until = 0, -1

    @property
    def passed(self) -> bool:
        """Whether the judging has gone past the place last read again."""
        return self._judged() > self.kept_until

    def take(self, sound: np.ndarray) -> tuple[np.ndarray, Flag | None]:
        """What may go out of the sound so far, and the stray one found, if any; the judging stops at it."""
        self.sound = np.concatenate((self.sound, sound.astype(np.float32)))
        self._measure()

        while len(self.states) < len(self.windows):
            self._step()
            flag = self._flag()

            if flag is not None:
                return self._release(flag.frame * reading.HOP), flag

        return self._release(self._clear_to()), None

    def finish(self) -> np.ndarray:
        """All that is still held, at the bundle's end."""
        return self._release(len(self.sound))

    def settle(self, how: str) -> None:
        """Let the stray sound at hand, or else the next one found, `pass` or go out as silence (`mute`). Nothing is
        held for its place any more."""
        self.settling = how
        self.kept_until = -1
        self._flag()

    def rewind(self, frame: int) -> None:
        """Forget the sound from `frame` on, and hold from there until the judging has passed where it had come to."""
        until = self._judged() + PAST
        cut = frame * reading.HOP
        count = max(0, (cut - WINDOW) // STEP + 1)
        del self.windows[count:]
        del self.states[count:]
        self.sound = self.sound[:cut]
        self.state = replace(self.states[-1] if self.states else self.first)
        self.reference.back(self.state.mark)
        self.muted = [[start, min(end, cut)] for start, end in self.muted if start < cut]
        self.kept_from, self.kept_until = cut, max(until, self.kept_until)

    def _judged(self) -> int:
        """The sample the last judged window ends at."""
        return (len(self.states) - 1) * STEP + WINDOW if self.states else 0

    def _measure(self) -> None:
        start = len(self.windows) * STEP
        self.windows.extend(zip(*measured(self.sound[start:])))

    def _step(self) -> None:
        at = len(self.states)
        loudness, pitch, strength = self.windows[at]
        state, reference = self.state, self.reference
        voiced = strength >= VOICED and loudness > QUIET_DB

        if loudness <= QUIET_DB:
            state.quiet += 1
        else:
            if state.quiet >= PAUSE:
                state.after_pause, state.unvoiced, state.unvoiced_peak = True, 0, -np.inf
                state.unvoiced_settled = None

            state.quiet = 0

        if state.after_pause and voiced and loudness >= reference.level - BREATH_UNDER_DB:
            state.after_pause = False

        if state.after_pause and loudness > QUIET_DB and strength < UNVOICED:
            if not state.unvoiced:
                state.unvoiced_from = at

            state.unvoiced += 1
            state.unvoiced_peak = max(state.unvoiced_peak, loudness)

            if state.unvoiced_settled == "mute":
                self._mute_to(at)
        elif not state.after_pause or loudness <= QUIET_DB:
            state.unvoiced, state.unvoiced_peak, state.unvoiced_settled = 0, -np.inf, None

        ratio = pitch / reference.pitch
        kind = None

        # A breath is held against the voice's usual pitch too, since lively speech before it raises the recent one.
        breath_pitch = min(reference.pitch, reference.usual)

        if (voiced and state.after_pause and loudness < reference.level - BREATH_UNDER_DB
                and pitch >= BREATH_PITCH * breath_pitch):
            kind, ratio = "breath", pitch / breath_pitch
        elif voiced and ratio >= JUMP_PITCH and loudness >= reference.level - JUMP_UNDER_DB:
            kind = "jump"

        if kind:
            if not state.run:
                state.run_from, state.kind, state.ratios = at, kind, ()

            state.run, state.gap = state.run + 1, 0
            state.ratios = (*state.ratios, ratio)

            if state.run_settled == "mute":
                self._mute_to(at)
        else:
            state.gap += 1

            if state.gap > GAP:
                state.run, state.run_settled = 0, None

        if voiced and not kind:
            reference.add(pitch, loudness)

        state.mark = reference.mark()
        self.states.append(replace(state))

    def _doubted(self) -> tuple[bool, bool]:
        """Whether the run of high pitch, and the unvoiced run, are stray ones nothing is settled for."""
        state = self.state
        high = state.run >= RUN and state.run_settled is None
        breathy = state.unvoiced_settled is None and (
            state.unvoiced >= LONG
            or state.unvoiced >= LOUD and state.unvoiced_peak > self.reference.level - LOUD_UNDER_DB)

        return high, breathy

    def _flag(self) -> Flag | None:
        state = self.state
        high, breathy = self._doubted()

        if not (high or breathy):
            return None

        if self.settling is not None:
            how, self.settling = self.settling, None

            if high:
                state.run_settled = how

            if breathy:
                state.unvoiced_settled = how

            if how == "mute":
                self._mute_from(state.run_from if high else state.unvoiced_from)

            if self.states:
                self.states[-1] = replace(state)

            return None

        if high:
            return Flag(state.kind, self._frame_before(state.run_from), float(np.median(state.ratios)))

        return Flag("long" if state.unvoiced >= LONG else "loud", self._frame_before(state.unvoiced_from), np.inf)

    def _frame_before(self, window: int) -> int:
        """The frame held from for a doubt starting at `window`, never one already sent."""
        return max(self.sent // reading.HOP, window * STEP // reading.HOP - BACK)

    def _mute_from(self, window: int) -> None:
        self.muted.append([window * STEP, window * STEP])
        self._mute_to(len(self.states) - 1)

    def _mute_to(self, window: int) -> None:
        self.muted[-1][1] = max(self.muted[-1][1], window * STEP + 3 * WINDOW // 4)

    def _clear_to(self) -> int:
        """The sample up to which the sound may go out while nothing is found."""
        state = self.state
        clear = len(self.sound)
        doubts = []

        if state.run and state.run_settled is None:
            doubts.append(state.run_from)

        if (state.unvoiced and state.unvoiced_settled is None
                and state.unvoiced_peak > self.reference.level - LOUD_UNDER_DB):
            doubts.append(state.unvoiced_from)

        if doubts:
            clear = self._frame_before(min(doubts)) * reading.HOP

        # A sound being muted goes out only as far as it has been judged.
        if state.run and state.run_settled == "mute" or state.unvoiced and state.unvoiced_settled == "mute":
            clear = min(clear, self.muted[-1][1])

        if not self.passed:
            clear = min(clear, self.kept_from)

        return clear

    def _release(self, to: int) -> np.ndarray:
        to = max(self.sent, to // reading.HOP * reading.HOP)
        out = self.sound[self.sent:to].copy()
        at = np.arange(self.sent, to)

        for start, end in self.muted:
            out *= np.clip(np.maximum(start - at, at - end) / FADE, 0, 1).astype(np.float32)

        self.sent = to

        return out


@dataclass
class Place:
    """A place being read again: the frame it is read from, each reading's pitch ratio and frames from there, and whether
    it has been given up on."""

    frame: int
    ratios: list = field(default_factory=list)
    takes: list = field(default_factory=list)
    given_up: bool = False


def settled(kind: str, ratios: list, ahead: float | None, given_up: bool) -> tuple[str, int | None]:
    """What is done with a place whose readings so far were all stray, `ratios` one a reading: read it `again`, `mute`
    its breath, or let the jump `pass` in the reading the answer names. It is read again `TRIES` times, but not where the
    `ahead` seconds of sound still to play (None before the line's first) would run out meanwhile; giving up, the jump's lowest reading passes, and afterwards the one at hand."""
    hurried = ahead is not None and ahead < READING_S

    if not (given_up or hurried or len(ratios) > TRIES):
        return "again", None

    if kind != "jump":
        return "mute", None

    return "pass", len(ratios) - 1 if given_up else int(np.argmin(ratios))
