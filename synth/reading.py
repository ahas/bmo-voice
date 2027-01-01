"""What the reader (`voice-reader.py`) works out without torch: how a line is cut into the bundles read at once and
where it breathes in, whose turn a block is, what of a reading is carried into the next, where a line's sound
starts and whether a bundle that made none is read again."""

import collections
import math
import re
import textwrap
import unicodedata
from dataclasses import dataclass

import numpy as np
import regex

# The most rank a safetensors adapter's pairs may have.
MOST_RANK = 64
# The codec's rate and the samples one frame of it makes.
RATE = 44_100
HOP = 2048
# The frames a block is read in (0.51 s), fewer (0.19 s) until a line has sent `FIRST_S` of sound, and the frames before
# a block its decoding starts from.
BLOCK_FRAMES = 11
FIRST_FRAMES = 4
FIRST_S = 1.5
LEFT_FRAMES = 8
# About 10 s: what of a reading the next bundle carries on from.
CARRY_FRAMES = round(10 * RATE / HOP)
# How far from where the carried words are counted to start a pause is looked for: about a second.
CUT_REACH = round(RATE / HOP)
# The most characters read in one bundle.
MOST_BUNDLE = 600
# The most answers whose sentences are still carried on.
ANSWERS_KEPT = 4
# A live talk's turn line is made before the rest while less than this much sound ahead of its playing; the rest are
# never passed over for longer than `OTHERS_S`, and no line waits longer than `FIRST_WAIT_S` for its first sound.
AHEAD_S, OTHERS_S, FIRST_WAIT_S = 3.0, 5.0, 10.0
# The longest a line standing in line goes without sound, well inside what its callers bear of a silent line.
KEEP_SOUND_S = 180.0
# What stays free of the node's memory beside the copies of voices' weights.
SPARE_BYTES = 6 * 1024 ** 3
# A sentence is breathed in before once this many characters have been said since the last breath: the first where the
# sentence is written in full-width letters, each a syllable or more, the second where it is not.
BREATH_AFTER_WIDE, BREATH_AFTER = 20, 40
BREATH = "[inhale]"
# A sentence ends at a Unicode sentence end mark or an ellipsis before a space; a full-width one needs no space after
# it, the closing mark it stands in kept with it.
SENTENCE_END = regex.compile(
    r"(?<=[\p{Sentence_Terminal}…])\s+|(?<=[。！？])(?![。！？」』）”’])\s*|(?<=[。！？][」』）”’])\s*|\n+")
# The full stops that end no sentence, by the rule `src/script/sentences.rs` holds for a script, and the marks that may
# open a word.
OPENING = "\"'“‘([{"
# The mark the engine sends for a line of laughter alone, and what the model reads for it.
LAUGH = "\ue020"
LAUGHED = "[laughing] 하하하하하"
# What the model reads as a tag or a control token, never as words: its brackets are taken out of a line.
MARKS = re.compile(r"\[|\]|<\||\|>")
# A line's sound starts at the first 10 ms louder than -45 dBFS, kept with 20 ms before it, and is held until 0.2 s of
# such windows have gathered.
WINDOW = RATE // 100
AUDIBLE_RMS = 10 ** (-45 / 20)
LEAD = 2 * WINDOW
HELD_WINDOWS = 20
# The times a bundle that ends with nothing audible is read again.
REREADINGS = 3


def copies(order: list, held, number: int, size: int, available: int) -> tuple[list, list]:
    """Which of the `held` copies of adapters' weights to let go, or else the one to make next, as a list of one.
    `order` is every adapter, the default's first, then by last use, then as installed; `number` of them are held
    ready, `size` bytes each, and `available` bytes of memory are free, read anew once any is let go."""
    wanted = order[:number] if len(order) > 1 and number > 1 else []
    unwanted = [one for one in held if one not in wanted]

    if unwanted:
        return unwanted, []

    if available < SPARE_BYTES:
        return [one for one in wanted if one in held][-1:], []

    # Only with room to spare after it, so a copy let go is not made again at once.
    missing = [one for one in wanted if one not in held]

    return [], missing[:1] if available - size >= SPARE_BYTES else []


def adapter_scale(shapes: dict, metadata: dict | None) -> float:
    """The scale a safetensors adapter is folded in by; `ValueError` unless its tensors, told by their `shapes`, are
    `lora_A` and `lora_B` pairs of the slow model's layers, of one rank each, `MOST_RANK` at most, and its `metadata`
    gives a finite scale."""
    layers: dict[str, dict] = {}

    for name, shape in shapes.items():
        layer, _, part = name.rpartition(".")

        if not layer.startswith("layers.") or part not in ("lora_A", "lora_B"):
            raise ValueError(f"the adapter holds {name!r}, which is no pair of a layer")

        layers.setdefault(layer, {})[part] = shape

    if not layers:
        raise ValueError("the adapter holds no pair of a layer")

    for layer, parts in layers.items():
        a, b = parts.get("lora_A"), parts.get("lora_B")

        if a is None or b is None:
            raise ValueError(f"the adapter's {layer} is no pair")

        if len(a) != 2 or len(b) != 2 or a[0] != b[1] or not 1 <= a[0] <= MOST_RANK:
            raise ValueError(f"the adapter's {layer} has shapes that are no pair of a rank of 1 to {MOST_RANK}")

    try:
        scale = float((metadata or {})["scale"])
    except (KeyError, ValueError):
        raise ValueError("the adapter's metadata gives no scale") from None

    if not math.isfinite(scale):
        raise ValueError("the adapter's metadata gives a scale that is not finite")

    return scale


def named(text: str, names: list) -> str:
    """The text with each name respelled as the voice says it, in the reading of the text's script: `{written, latin?,
    other?, address?}`. Only a whole word is taken, so no Latin letter or digit stands against it, and a name marked
    `address` only where punctuation or the text's ends set it off, since the same letters are a word elsewhere. A
    reading in a writing system the text holds no letter of is left out, since the voice would read it as another
    language's word."""
    script = "latin" if latin(text) else "other"

    for name in names:
        said = name.get(script)

        if not said or writing(said) and not writing(said) & writing(text):
            continue

        word = rf"(?<![A-Za-z0-9]){re.escape(name['written'])}(?![A-Za-z0-9])"

        if name.get("address"):
            text = re.sub(rf"(^|[,.!?;:…]\s*){word}(?=\s*(?:[,.!?;:…]|$))", lambda found: found[1] + said, text)
        else:
            text = re.sub(word, lambda found: said, text)

    return text


def writing(text: str) -> set:
    """The writing systems the text's letters are of, each as the first word of a letter's Unicode name."""
    return {unicodedata.name(char, "").split(" ")[0] for char in text if char.isalpha()}


def goes_on(said: str, gap: str, rest: str) -> bool:
    """Whether the words said so far end on a full stop the rest carries on from, the gap between them holding no line
    break: one after a letter with a case, followed by a small letter, or by a capital where the letter stands alone as
    an initial or a short form does."""
    if "\n" in gap or not said.endswith("."):
        return False

    word = said[:-1].split()[-1].lstrip(OPENING).rsplit(".", 1)[-1] if said[:-1].strip() else ""
    after = rest.lstrip(OPENING)[:1]

    return cased(word[-1:]) and (after.islower() or len(word) == 1 and cased(after))


def cased(letter: str) -> bool:
    return letter.islower() or letter.isupper()


def whole_sentences(text: str) -> list[str]:
    """The text cut after its end marks and at its line breaks, but not after an abbreviation or an initial."""
    out, start = [], 0

    for end in SENTENCE_END.finditer(text):
        if not goes_on(text[start:end.start()], end[0], text[end.end():]):
            out.append(text[start:end.start()].strip())
            start = end.end()

    return [sentence for sentence in [*out, text[start:].strip()] if sentence]


def sentences(text: str, names: list = []) -> list[str]:
    """The line's sentences as they are read, names respelled, one longer than a bundle cut at its spaces."""
    return [part
            for sentence in whole_sentences(MARKS.sub("", text))
            for part in textwrap.wrap(named(sentence, names), MOST_BUNDLE, break_on_hyphens=False)]


def bundles(text: str, names: list = []) -> list[list[str]]:
    """The line's sentences in runs of whole sentences, each run `MOST_BUNDLE` characters at most once joined; a line
    that is the mark of laughter alone is the laugh."""
    if text == LAUGH:
        return [[LAUGHED]]

    runs: list[list[str]] = []
    length = 0

    for sentence in sentences(text, names):
        if runs and length + 1 + len(sentence) <= MOST_BUNDLE:
            runs[-1].append(sentence)
            length += 1 + len(sentence)
        else:
            runs.append([sentence])
            length = len(sentence)

    return runs


def latin(text: str) -> bool:
    """Whether most of the text's letters are Latin ones."""
    letters = [char for char in text if char.isalpha()]

    return 2 * sum(unicodedata.name(char, "").startswith("LATIN") for char in letters) > len(letters)


def wide(text: str) -> bool:
    """Whether at least half the text's letters are full-width ones; a text with no letter counts as one."""
    letters = [char for char in text if char.isalpha()]

    return 2 * sum(unicodedata.east_asian_width(char) in "WF" for char in letters) >= len(letters)


def breathed(said: list[str], since: int) -> tuple[list[str], int]:
    """The sentences with a breath in before each that enough has been said ahead of, `since` being the characters
    said since the last breath; answers them and that count after them."""
    out = []

    for sentence in said:
        if since >= (BREATH_AFTER_WIDE if wide(sentence) else BREATH_AFTER):
            out.append(f"{BREATH} {sentence}")
            since = 0
        else:
            out.append(sentence)

        since += len(sentence)

    return out, since


def likely_frames(text: str) -> int:
    """About the most frames the text is read in."""
    return (4 if wide(text) else 2) * len(text) + 20


def block_frames(sent_s: float) -> int:
    """The frames of the next block of a line that has sent `sent_s` seconds of sound."""
    return FIRST_FRAMES if sent_s < FIRST_S else BLOCK_FRAMES


def most_frames(text: str) -> int:
    """The frames past which a reading of the text has run away and is ended."""
    return 3 * likely_frames(text) + 100


def first_difference(held: np.ndarray, asked: np.ndarray) -> int:
    """The first position at which two conversations' tokens (rows of codebooks, one column a position) differ, or the
    shorter one's length."""
    length = min(held.shape[1], asked.shape[1])
    differs = np.flatnonzero((held[:, :length] != asked[:, :length]).any(axis=0))

    return int(differs[0]) if differs.size else length


def carried(said: list[str], levels: np.ndarray) -> tuple[list[str], int]:
    """The end of a reading to carry on from, about `CARRY_FRAMES` of it: its last sentences and the frame their sound
    starts at. `levels` is each frame's loudness. The words are counted to the frames by their share of the characters,
    and the cut falls on the quietest frame near there; the last sentence is carried however long."""
    if len(levels) <= CARRY_FRAMES:
        return said, 0

    total = sum(len(sentence) for sentence in said)
    first = len(said) - 1

    while first > 0 and sum(len(one) for one in said[first - 1:]) * len(levels) <= CARRY_FRAMES * total:
        first -= 1

    if first == 0:
        return said, 0

    counted = len(levels) - round(sum(len(one) for one in said[first:]) * len(levels) / total)
    low, high = max(0, counted - CUT_REACH), min(len(levels), counted + CUT_REACH + 1)

    return said[first:], low + int(np.argmin(levels[low:high]))


class Answers:
    """What is carried on of each of the last `ANSWERS_KEPT` answers, by the name its sentences give."""

    def __init__(self) -> None:
        self.kept: collections.OrderedDict = collections.OrderedDict()

    def of(self, name: str, new):
        """What is carried of the answer `name`, made by `new` where none is; it becomes the latest."""
        if name not in self.kept:
            self.kept[name] = new()

        self.kept.move_to_end(name)

        while len(self.kept) > ANSWERS_KEPT:
            self.kept.popitem(last=False)

        return self.kept[name]

    def clear(self) -> None:
        self.kept.clear()


@dataclass
class Standing:
    """How a line in hand stands: when it came, the answer it is a sentence of, its name in the live talk it is said in,
    the seconds of sound made for it, when its first and its last went out, since when it has been its talk's turn and how long it
    had been before it last lost it."""

    came: float
    passage: str | None = None
    talk: str | None = None
    name: str | None = None
    made_s: float = 0.0
    first_at: float | None = None
    heard_at: float | None = None
    turn_since: float | None = None
    turn_s: float = 0.0


class Turns:
    """Whose sound is made next of the lines in hand. A live talk plays its lines one after another, in the order their
    names first came, a line put ahead of others where it says so (`ahead_of`); the earliest in hand has the talk's
    turn. A turn line with no sound goes first, then a line that has waited `FIRST_WAIT_S` for its first, then a turn
    line less than `AHEAD_S` ahead of its playing, unless the rest have had nothing for `OTHERS_S`. Among the rest, one
    with no sound goes first and then the one with the least sound ahead. Only the earliest line of an answer takes a
    turn, since each carries on from the one before.

    No more than `at_once` lines are carried on past their first sound, which every line gets as above: the talks' turn
    lines whatever their number, then the others in the order they came, a talk's in the order they are played. The
    rest stand in line, each getting sound again once it has had none for `KEEP_SOUND_S`, so no caller gives one up
    as silent for its wait. A line of no talk that turn lines keep standing gets sound every `OTHERS_S`."""

    def __init__(self, at_once: int = 1) -> None:
        self.at_once = at_once
        # Since when lines of no talk have been kept standing by turn lines, or one of them last had sound.
        self.kept_at: float | None = None
        # The lines in hand by the caller's keys, in the order they came.
        self.lines: dict = {}
        # Each talk's line names in the order they are played, while any line of it is in hand.
        self.orders: dict[str, list[str]] = {}
        # When a line that is not an urgent turn line was last chosen or none was waiting.
        self.others_at: float | None = None

    def add(self, key, now: float, passage: str | None = None, live: dict | None = None) -> None:
        line = Standing(now, passage)

        if live is not None:
            line.talk, line.name = live["talk"], live["line"]
            order = self.orders.setdefault(line.talk, [])

            if line.name not in order:
                passed = [name for name in order if name in live["ahead_of"]]
                order[:] = [name for name in order if name not in passed] + [line.name, *passed]

        self.lines[key] = line

    def made(self, key, seconds: float, now: float) -> None:
        line = self.lines.get(key)

        if line is None:
            return

        if line.first_at is None:
            line.first_at = now

        if seconds or line.heard_at is None:
            line.heard_at = now

        line.made_s += seconds

    def drop(self, key) -> None:
        line = self.lines.pop(key, None)

        if line is not None and line.talk is not None and all(one.talk != line.talk for one in self.lines.values()):
            del self.orders[line.talk]

    def ahead(self, key, now: float) -> float | None:
        """The seconds of sound a line has that are not played yet, None where it has sent none. A talk's line plays only
        from its turn on."""
        line = self.lines.get(key)

        if line is None or line.first_at is None:
            return None

        if line.talk is not None and line.turn_since is None:
            return line.made_s - line.turn_s

        playing = line.first_at if line.turn_since is None else max(line.turn_since, line.first_at)

        return line.made_s - (now - playing)

    def next(self, now: float, among=None, busy=()):
        """The key of the line the next sound is made for, None where none may be. The turns are taken among the lines
        `among` names, all where none is named; a line in `busy` keeps its turn but cannot be made now."""
        answers: set[str] = set()
        eligible = {}

        for key, line in self.lines.items():
            if (among is not None and key not in among) or line.passage in answers:
                continue

            if line.passage is not None:
                answers.add(line.passage)

            eligible[key] = line

        turns = self._turns(eligible, now)
        free = [key for key in eligible if key not in busy]
        silent = [key for key in free if self.lines[key].first_at is None]
        opening = [key for key in silent if key in turns]

        if opening:
            return opening[0]

        late = [key for key in silent if now - self.lines[key].came >= FIRST_WAIT_S]

        if late:
            self.others_at = now

            return late[0]

        def turn_ahead(key) -> float:
            line = self.lines[key]

            return line.made_s - (now - line.turn_since)

        def ahead(key) -> float:
            line = self.lines[key]

            return turn_ahead(key) if key in turns else line.made_s - (now - line.first_at)

        making = self._making(eligible, turns)
        kept = [key for key in free if turns and key not in making and key not in silent and self.lines[key].talk is None]

        if not kept:
            self.kept_at = None
        elif self.kept_at is None:
            self.kept_at = now
        elif now - self.kept_at >= OTHERS_S:
            self.kept_at = now

            return kept[0]

        urgent = [key for key in free if key in turns and turn_ahead(key) < AHEAD_S]
        due = [key for key in free
               if key not in making and key not in silent and now - self.lines[key].heard_at >= KEEP_SOUND_S]
        rest = [key for key in free if key not in urgent and (key in making or key in silent or key in due)]

        if not rest or self.others_at is None:
            self.others_at = now

        if urgent and (not rest or now - self.others_at < OTHERS_S):
            return min(urgent, key=turn_ahead)

        if not rest:
            return None

        self.others_at = now

        first = next((key for key in rest if key in silent), None)

        if first is None:
            waited = [key for key in rest if key in due]
            first = min(waited, key=lambda key: self.lines[key].heard_at) if waited else min(rest, key=ahead)

        return first

    def _making(self, eligible: dict, turns: set) -> set:
        """The keys of the lines that may be carried on."""
        waiting = [key for key in eligible if key not in turns]
        talks: dict = {}

        for key in waiting:
            if eligible[key].talk is not None:
                talks.setdefault(eligible[key].talk, []).append(key)

        for talk, keys in talks.items():
            keys.sort(key=lambda key: self.orders[talk].index(eligible[key].name), reverse=True)

        queue = [key if eligible[key].talk is None else talks[eligible[key].talk].pop() for key in waiting]

        return turns | set(queue[:max(0, self.at_once - len(turns))])

    def _turns(self, eligible: dict, now: float) -> set:
        """The keys of the lines whose talk's turn it is, each one's time as such kept."""
        front: dict = {}

        for key, line in eligible.items():
            if line.talk is None:
                continue

            place = self.orders[line.talk].index(line.name)

            if line.talk not in front or place < front[line.talk][0]:
                front[line.talk] = (place, key)

        turns = {key for _, key in front.values()}

        for key, line in self.lines.items():
            if key in turns and line.turn_since is None:
                line.turn_since = now - line.turn_s
            elif key not in turns and line.turn_since is not None:
                line.turn_s, line.turn_since = now - line.turn_since, None

        return turns


def audible_windows(sound: np.ndarray) -> np.ndarray:
    """Which of the sound's whole 10 ms windows can be heard."""
    windows = sound[:len(sound) // WINDOW * WINDOW].reshape(-1, WINDOW)

    return np.flatnonzero(np.sqrt(np.mean(windows.astype(np.float64) ** 2, axis=1)) > AUDIBLE_RMS)


class Hearing:
    """Whether anything of one bundle could be heard, and so whether it is read again, its end barred until then."""

    def __init__(self) -> None:
        self.heard = False
        self.rereadings = 0
        # The samples short of a window, heard with the sound that follows.
        self.rest = np.zeros(0, dtype=np.float32)

    def take(self, sound: np.ndarray) -> None:
        """A block of the bundle's sound that may go out."""
        if self.heard:
            return

        sound = np.concatenate((self.rest, sound))
        self.heard = bool(audible_windows(sound).size)
        self.rest = sound[len(sound) // WINDOW * WINDOW:]

    def reread(self) -> bool:
        """Whether the bundle that has ended is to be read again, that reading counted."""
        if self.heard or self.rereadings >= REREADINGS:
            return False

        self.rereadings += 1
        self.rest = np.zeros(0, dtype=np.float32)

        return True

    @property
    def end_barred(self) -> bool:
        return self.rereadings > 0 and not self.heard


class Opening:
    """The start of a line's sound: the silence before it cut, and what follows held until enough of it can be heard
    that playing it does not run dry."""

    def __init__(self) -> None:
        self.held = np.zeros(0, dtype=np.float32)
        self.open = False

    def take(self, audio: np.ndarray) -> np.ndarray:
        """What of the sound so far may be sent on, empty while it is held."""
        if self.open:
            return audio

        self.held = np.concatenate((self.held, audio))
        audible = audible_windows(self.held)

        if audible.size == 0:
            self.held = self.held[max(0, len(self.held) // WINDOW * WINDOW - LEAD):]

            return np.zeros(0, dtype=np.float32)

        self.held = self.held[max(0, int(audible[0]) * WINDOW - LEAD):]

        if audible.size < HELD_WINDOWS:
            return np.zeros(0, dtype=np.float32)

        self.open = True
        out, self.held = self.held, np.zeros(0, dtype=np.float32)

        return out

    def rest(self) -> np.ndarray:
        """What is still held at the line's end: all of it where any of it can be heard."""
        out, self.held = self.held, np.zeros(0, dtype=np.float32)

        return out if self.open or audible_windows(out).size else np.zeros(0, dtype=np.float32)
