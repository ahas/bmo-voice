"""The pace of a read line: its pauses shortened, then its speech stretched in time with the pitch left as it is. Both
work on the samples as they come, and a line fed in blocks comes out as it would whole."""

import numpy as np

# The windows of 10 ms a pause keeps whole, and those before the next sound that are never dropped.
KEPT_WINDOWS, ONSET_WINDOWS = 20, 3
# The seconds of a stretched frame's step and of how far to each side the best matching one is looked for.
HOP_S, SEEK_S = 0.012, 0.008


def silence() -> np.ndarray:
    return np.zeros(0, dtype=np.float32)


def gathered(parts: list) -> np.ndarray:
    return np.concatenate(parts) if parts else silence()


class Pauses:
    """Of each pause, the part past its first `KEPT_WINDOWS` kept at the ratio `keep`, the windows before the next
    sound whole."""

    def __init__(self, rate: int, keep: float) -> None:
        self.window, self.fade, self.keep = rate // 100, rate // 200, keep
        self.rest = silence()
        # The windows of the pause so far, the latest held back until the next sound says whether they are its onset.
        self.run = 0
        self.held: list = []
        self.due = 0.0
        # The start of the first window dropped since the last one sent, which the next sent one is faded in from.
        self.lost: np.ndarray | None = None

    def feed(self, samples: np.ndarray, quiet_db: float) -> np.ndarray:
        samples = np.concatenate((self.rest, samples))
        whole = len(samples) // self.window * self.window
        self.rest = samples[whole:]
        out: list = []

        for window in samples[:whole].reshape(-1, self.window):
            if 10 * np.log10(np.mean(window.astype(np.float64) ** 2) + 1e-12) > quiet_db:
                out.extend(map(self.joined, [*self.held, window]))
                self.held, self.run, self.due = [], 0, 0.0

                continue

            self.run += 1

            if self.run <= KEPT_WINDOWS:
                out.append(window)

                continue

            self.held.append(window)

            if len(self.held) > ONSET_WINDOWS:
                first = self.held.pop(0)
                self.due += self.keep

                if self.due >= 1 - 1e-9:
                    self.due -= 1
                    out.append(self.joined(first))
                elif self.lost is None:
                    self.lost = first[:self.fade].copy()

        return gathered(out)

    def finish(self) -> np.ndarray:
        out = [*map(self.joined, self.held), self.rest]
        self.held, self.rest = [], silence()

        return gathered(out)

    def joined(self, window: np.ndarray) -> np.ndarray:
        """The window, faded over from what came next where windows before it were dropped."""
        if self.lost is None:
            return window

        ramp = np.linspace(0, 1, self.fade, dtype=np.float32)
        window = window.copy()
        window[:self.fade] = self.lost * (1 - ramp) + window[:self.fade] * ramp
        self.lost = None

        return window


class Stretch:
    """The sound `speed` times as fast at the same pitch (WSOLA): overlapping frames are taken `speed` steps apart,
    each moved to where it best carries on from the one before."""

    def __init__(self, rate: int, speed: float) -> None:
        self.hop, self.seek, self.speed = round(rate * HOP_S), round(rate * SEEK_S), speed
        self.size = 2 * self.hop
        self.window = np.hanning(self.size + 1)[:-1].astype(np.float32)
        # The sound still needed, where it starts in all that was fed, and the lengths fed and sent.
        self.buffer = silence()
        self.start = self.fed = self.sent = 0
        self.frames = 0
        # The fading half of the last frame, and the sound that would have carried on from its first.
        self.tail: np.ndarray | None = None
        self.follows: np.ndarray | None = None

    def feed(self, samples: np.ndarray) -> np.ndarray:
        self.buffer = np.concatenate((self.buffer, samples))
        self.fed += len(samples)

        return self.stretched(False)

    def finish(self) -> np.ndarray:
        self.buffer = np.concatenate((self.buffer, np.zeros(self.size + 2 * self.seek + self.hop, np.float32)))

        return self.stretched(True)

    def stretched(self, last: bool) -> np.ndarray:
        out: list = []

        while True:
            want = round(self.frames * self.hop * self.speed)

            if last and want >= self.fed or want + self.seek + self.size + self.hop > self.start + len(self.buffer):
                break

            at = 0 if self.follows is None else self.matching(want)
            frame = self.buffer[at - self.start:at - self.start + self.size]
            head = frame[:self.hop]
            out.append(head.copy() if self.tail is None else self.tail + head * self.window[:self.hop])
            self.tail = frame[self.hop:] * self.window[self.hop:]
            self.follows = self.buffer[at + self.hop - self.start:at + self.size - self.start].copy()
            self.frames += 1
            past = int(self.frames * self.hop * self.speed) - self.seek - self.start

            if past > 0:
                self.buffer, self.start = self.buffer[past:], self.start + past

        sound = gathered(out)

        if last:
            sound = sound[:max(0, round(self.fed / self.speed) - self.sent)]

        self.sent += len(sound)

        return sound

    def matching(self, want: int) -> int:
        """Where near `want` a frame starts most like the sound that carries on from the last one."""
        least = max(want - self.seek, self.start)
        near = self.buffer[least - self.start:want + self.seek + self.hop - self.start]
        likeness = np.correlate(near, self.follows, "valid")
        energy = np.convolve(near ** 2, np.ones(self.hop, np.float32), "valid")

        return least + int(np.argmax(likeness / np.sqrt(energy + 1e-6)))


class Pace:
    """A line's `speed`, and `pauses`, the ratio of its long pauses that is kept; 1 of either leaves that as it is."""

    def __init__(self, rate: int, speed: float, pauses: float) -> None:
        self.pauses = None if pauses == 1 else Pauses(rate, pauses)
        self.stretch = None if speed == 1 else Stretch(rate, speed)

    def feed(self, samples: np.ndarray, quiet_db: float) -> np.ndarray:
        """The sound that is ready, a window under `quiet_db` dBFS taken as quiet."""
        if self.pauses is not None:
            samples = self.pauses.feed(samples, quiet_db)

        return samples if self.stretch is None else self.stretch.feed(samples)

    def finish(self) -> np.ndarray:
        """What is left of the line."""
        rest = silence() if self.pauses is None else self.pauses.finish()

        if self.stretch is None:
            return rest

        return np.concatenate((self.stretch.feed(rest), self.stretch.finish()))
