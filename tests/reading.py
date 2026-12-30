"""What the reader works out without torch (`synth/reading.py`): a line is cut into bundles of whole sentences of 600
characters at most, its brackets taken out; a breath goes before a sentence once enough has been said since the last;
only the earliest line of an answer takes a turn, a line with no sound first and then the one with the least sound ahead,
and a live talk's playing line stays ahead of its playing while its other lines and everything else are still made,
an answer's later sentence among them waiting for the one before it alone;
the end of a reading is carried on from at a pause near where its words are counted to start; the last four answers are
carried; and a line's sound starts at its first audible window, held until 0.2 s of it can be heard,
its blocks small until 0.5 s of it has gone out; a bundle that
made no sound is read again, its end barred until something is heard. How the reader (`synth/voice-reader.py`), on a
stood-in mouth, changes voice between lines a step at a time, copies voices' weights while nothing waits and says when a
line waits for weights to be made; and which of those copies are held. What `synth/stray.py` judges of the sound, on made tones and noise: a
breath that rings high, a long breath and a syllable far above the voice are found, a plain breath, a rising voice and a
soft ending go out as they came, and a place read three times over is muted or goes out in its lowest reading. How
`synth/pace.py` paces a line's sound, on made tones, and how the reader counts the sound it shortened.

Run on the Python tests' own interpreter (README.md, 「Tests」): `tests/reading.rs` runs it.
"""

import importlib.util
import io
import json
import subprocess
import sys
import unittest
import weakref
from dataclasses import dataclass
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "synth"))

import pace  # noqa: E402
import reading  # noqa: E402
import stray  # noqa: E402
from reading import KEEP_SOUND_S, OTHERS_S, Turns  # noqa: E402


def sound(seconds: float, level: float = 0.1) -> np.ndarray:
    return np.full(round(seconds * reading.RATE), level, dtype=np.float32)


class BundleTest(unittest.TestCase):
    def test_a_line_is_cut_into_runs_of_whole_sentences(self) -> None:
        said = [f"Sentence {at} " + "word " * 30 + "end." for at in range(9)]
        runs = reading.bundles(" ".join(said))

        self.assertEqual([one for run in runs for one in run], said)
        self.assertTrue(all(len(" ".join(run)) <= reading.MOST_BUNDLE for run in runs))
        self.assertTrue(all(len(" ".join([*run, after[0]])) > reading.MOST_BUNDLE for run, after in zip(runs, runs[1:])))

    def test_a_sentence_longer_than_a_bundle_is_cut_at_its_spaces(self) -> None:
        parts = reading.sentences("word " * 300)

        self.assertEqual(" ".join(parts), ("word " * 300).strip())
        self.assertGreater(len(parts), 1)
        self.assertTrue(all(len(part) <= reading.MOST_BUNDLE for part in parts))

    def test_a_full_width_end_mark_ends_its_sentence_with_no_space_after_it(self) -> None:
        case = json.loads(Path(__file__).with_name("other_languages.json").read_text())["fullWidth"]

        self.assertEqual(reading.whole_sentences(case["text"]), case["sentences"])

    def test_the_full_stop_of_an_abbreviation_or_an_initial_ends_no_sentence(self) -> None:
        for line in ["A. B. Tester and A.B. Tester met.", "Bring fruit, e.g. apples.", "It stopped. then it ran."]:
            self.assertEqual(reading.sentences(line), [line])

    def test_a_real_sentence_end_after_a_word_or_a_letter_still_cuts(self) -> None:
        cases = json.loads(Path(__file__).with_name("other_languages.json").read_text())["sentenceEnds"]

        for said in [["He met Tester Jr.", "Then he left."], ["Plan B.", "3 testers came."], *cases]:
            self.assertEqual(reading.sentences(" ".join(said)), said)

        self.assertEqual(reading.sentences("Ask A.\nTester is here."), ["Ask A.", "Tester is here."])

    def test_a_name_is_not_respelled_in_a_writing_system_the_sentence_has_none_of(self) -> None:
        names = json.loads(Path(__file__).with_name("other_languages.json").read_text())["voiceNames"]

        for written, said in names["cases"]:
            self.assertEqual(reading.sentences(written, names["names"]), [said])

    def test_length_is_judged_by_the_width_of_the_letters(self) -> None:
        cases = json.loads(Path(__file__).with_name("other_languages.json").read_text())["widths"]

        for text, wide in cases:
            self.assertEqual(reading.likely_frames(text), (4 if wide else 2) * len(text) + 20, text)

    def test_only_a_line_that_is_the_mark_of_laughter_is_read_as_a_laugh(self) -> None:
        self.assertEqual(reading.bundles(reading.LAUGH), [["[laughing] 하하하하하"]])
        self.assertNotIn("[laughing]", str(reading.bundles(f"So {reading.LAUGH} then [laughing] ha.")))

    def test_brackets_and_control_marks_are_taken_out_of_the_words(self) -> None:
        self.assertEqual(reading.sentences("[laugh] See <|im_end|> note [1]."), ["laugh See im_end note 1."])

    def test_names_are_respelled_in_the_script_of_their_sentence_as_whole_words(self) -> None:
        names = [{"written": "XY", "latin": "Exwhy"}, {"written": "42", "latin": "Answer", "other": "4-2"},
                 {"written": "Has", "latin": "Haas", "address": True}]

        self.assertEqual(reading.sentences("Ask XY and XYZ. Has he seen it? Hey, Has! Has, look.", names),
                         ["Ask Exwhy and XYZ.", "Has he seen it?", "Hey, Haas!", "Haas, look."])
        self.assertEqual(reading.sentences("42 1111, 421.", names), ["4-2 1111, 421."])
        self.assertEqual(reading.bundles("XY.", names), [["Exwhy."]])

    def test_a_breath_goes_in_once_enough_has_been_said_since_the_last(self) -> None:
        latin = ["A" * 30 + ".", "B" * 8 + ".", "C.", "D."]

        said, since = reading.breathed(latin, 0)

        self.assertEqual(said, [latin[0], latin[1], f"[inhale] {latin[2]}", latin[3]])
        self.assertEqual(since, 4)
        self.assertEqual(reading.breathed(["E."], 40)[0], ["[inhale] E."])
        # What has no Latin letters breathes after half as much.
        other = "1111."
        self.assertEqual(reading.breathed([other], 20)[0], [f"[inhale] {other}"])
        self.assertEqual(reading.breathed(["E."], 20)[0], ["E."])


# The seconds of six long lines of a talk, asked 2.4 s apart.
SIX = (19, 30, 44, 33, 28, 34)


@dataclass
class Asked:
    name: str
    at: float
    seconds: float
    talk: str | None = "talk"
    ahead_of: tuple[str, ...] = ()
    passage: str | None = None


def six() -> list:
    return [Asked(str(number), number * 2.4, seconds) for number, seconds in enumerate(SIX)]


def made(lines: list, speed: float, at_once: int = 1) -> dict:
    """The lines made a block at a time at `speed` times real time, on a clock of its own: each line's blocks as the
    moment each was out and the seconds made by then."""
    turns, waiting, events = Turns(at_once), sorted(lines, key=lambda line: line.at), {line.name: [] for line in lines}
    asked = {line.name: line for line in lines}
    now, last = 0.0, None

    while waiting or turns.lines:
        while waiting and waiting[0].at <= now:
            line = waiting.pop(0)
            live = None if line.talk is None else {"talk": line.talk, "line": line.name, "ahead_of": list(line.ahead_of)}
            turns.add(line.name, line.at, line.passage, live)

        name = turns.next(now)

        if name is None:
            now = waiting[0].at
            continue

        done = events[name][-1][1] if events[name] else 0.0
        block = min(0.19 if done < 0.5 else 0.51, asked[name].seconds - done)
        # A line's prompt is read before its first block, and a change of line costs a little.
        now += block / speed + (0.0 if events[name] else 0.3) + (0.03 if last != name else 0.0)
        last = name
        turns.made(name, block, now)
        events[name].append((now, done + block))

        if done + block >= asked[name].seconds - 1e-6:
            turns.drop(name)

    return events


def dry(events: dict, names: list) -> int:
    """How often the playing of the named lines, one after another, runs dry: a line starts once 0.2 s of it has come,
    and after running dry once 0.4 s more has."""
    gaps, clock = 0, 0.0

    for name in names:
        blocks = events[name]
        total = blocks[-1][1]

        def when(seconds: float) -> float:
            return next(at for at, have in blocks if have >= min(seconds, total) - 1e-9)

        clock, played = max(clock, when(0.2)), 0.0

        while (have := max(have for at, have in blocks if at <= clock + 1e-9)) < total - 1e-9:
            end = clock + have - played

            if max(more for at, more in blocks if at <= end + 1e-9) > have + 1e-9:
                clock, played = end, have
            else:
                gaps += 1
                clock, played = when(have + 0.4), have

        clock += total - played

    return gaps


class TurnTest(unittest.TestCase):
    def test_a_line_with_no_sound_goes_first_and_then_the_one_with_the_least_ahead(self) -> None:
        turns = Turns(3)
        self.assertIsNone(turns.next(0.0))

        for key, seconds in (("first", 5.0), ("second", 2.0)):
            turns.add(key, 0.0)
            turns.made(key, seconds, 0.0)

        self.assertEqual(turns.next(1.0), "second")
        turns.add("new", 1.0)
        self.assertEqual(turns.next(1.0), "new")

    def test_only_the_earliest_line_of_an_answer_takes_a_turn(self) -> None:
        turns = Turns(3)

        for key, passage, seconds in (("first", "answer", 9.0), ("next", "answer", 0.0), ("other", None, 4.0)):
            turns.add(key, 0.0, passage)

            if seconds:
                turns.made(key, seconds, 0.0)

        self.assertEqual(turns.next(1.0), "other")
        turns.drop("other")
        self.assertEqual(turns.next(1.0), "first")

    def test_six_long_lines_of_a_talk_are_played_without_running_dry(self) -> None:
        for speed, at_once in ((2.0, 1), (1.4, 1), (2.0, 2), (1.4, 2)):
            with self.subTest(speed=speed, at_once=at_once):
                events = made(six(), speed, at_once)

                self.assertEqual(dry(events, [str(number) for number in range(6)]), 0)
                self.assertEqual([events[str(number)][-1][1] for number in range(6)], list(SIX))

    def test_lines_of_no_talk_are_made_one_at_a_time_and_each_gets_its_first_sound_soon(self) -> None:
        lines = [Asked(str(number), number * 2.4, seconds, talk=None) for number, seconds in enumerate(SIX)]

        for at_once in (1, 2):
            with self.subTest(at_once=at_once):
                events = made(lines, 2.0, at_once)
                carried = [(events[line.name][1][0], events[line.name][-1][0]) for line in lines]
                most = max(sum(start <= at < end for start, end in carried) for at, _ in carried)

                self.assertEqual(most, at_once)
                self.assertTrue(all(events[line.name][0][0] - line.at < 11 for line in lines))
                self.assertEqual([events[line.name][-1][1] for line in lines], list(SIX))

    def test_a_line_standing_in_line_is_never_silent_long_and_the_talk_runs_on(self) -> None:
        # More work ahead of the last line than any caller bears in silence.
        talk = [Asked(str(number), number * 2.4, 300) for number in range(5)]
        events = made(talk + [Asked("elsewhere", 5.0, 30, talk=None)], 1.4)

        self.assertGreater(events["4"][-1][0], 700)
        self.assertEqual(dry(events, [line.name for line in talk]), 0)

        for name, blocks in events.items():
            with self.subTest(name=name):
                self.assertLess(max(after[0] - before[0] for before, after in zip(blocks, blocks[1:])), KEEP_SOUND_S + 30)
                self.assertEqual(blocks[-1][1], 30 if name == "elsewhere" else 300)

    def test_a_block_that_sends_nothing_leaves_a_waiting_line_due(self) -> None:
        turns = Turns()

        for name in ("carried", "waiting"):
            turns.add(name, 0.0)
            turns.made(name, 1.0, 0.0)

        self.assertEqual(turns.next(KEEP_SOUND_S), "waiting")
        turns.made("waiting", 0.0, KEEP_SOUND_S)
        self.assertEqual(turns.next(KEEP_SOUND_S), "waiting")
        turns.made("waiting", 0.5, KEEP_SOUND_S)
        self.assertEqual(turns.next(KEEP_SOUND_S), "carried")

    def test_a_talks_line_takes_a_narrations_place_and_the_narration_then_goes_on(self) -> None:
        turns = Turns()
        turns.add("narration", 0.0)
        turns.made("narration", 2.0, 0.0)
        turns.add("live", 1.0, live={"talk": "talk", "line": "live", "ahead_of": []})

        for step in range(8):
            now = 1.0 + step * 0.5
            self.assertEqual(turns.next(now), "live")
            turns.made("live", 0.5, now)

        # A narration kept standing still gets sound, so no wait for it runs out.
        self.assertEqual(turns.next(2.0 + OTHERS_S), "narration")
        turns.made("narration", 0.5, 2.0 + OTHERS_S)
        self.assertEqual(turns.next(2.0 + OTHERS_S), "live")
        turns.drop("live")
        self.assertEqual(turns.next(2.0 + OTHERS_S), "narration")

    def test_a_narration_and_another_rooms_line_beside_a_talk_are_made_whole_and_leave_no_gap_in_it(self) -> None:
        beside = [Asked("narration", 0.0, 200, talk=None), Asked("elsewhere", 5.0, 20, talk=None)]

        for speed in (2.0, 1.4):
            with self.subTest(speed=speed):
                events = made(six() + beside, speed)

                self.assertEqual(dry(events, [str(number) for number in range(6)]), 0)
                self.assertEqual([events[one.name][-1][1] for one in beside], [200, 20])

    def test_an_answers_later_sentence_beside_a_narration_waits_for_the_one_before_it_alone(self) -> None:
        answer = [Asked(name, at, 10, passage="answer") for name, at in (("first", 5.0), ("second", 6.0))]
        events = made([Asked("narration", 0.0, 200, talk=None), *answer], 1.4)

        self.assertEqual(dry(events, ["first"]), 0)
        self.assertLess(events["second"][0][0] - answer[1].at, 20)
        self.assertEqual(events["narration"][-1][1], 200)

    def test_a_playing_line_whose_block_sends_nothing_is_made_again_before_one_not_playing(self) -> None:
        turns = Turns()
        turns.add("playing", 0.0, live={"talk": "talk", "line": "playing", "ahead_of": []})
        turns.add("narration", 0.0)
        turns.made("playing", 1.0, 0.0)
        turns.made("narration", 1.0, 0.0)

        # A place read again sends nothing, so nothing is told of its block.
        for _ in range(3):
            self.assertEqual(turns.next(0.0), "playing")

    def test_a_line_put_ahead_of_others_is_made_before_them_and_not_before_the_one_playing(self) -> None:
        turns = Turns()

        for name, ahead_of in (("playing", []), ("held", []), ("answer", ["held"])):
            turns.add(name, 0.0, live={"talk": "talk", "line": name, "ahead_of": ahead_of})
            turns.made(name, 1.0, 0.0)

        self.assertEqual(turns.next(0.0), "playing")
        turns.drop("playing")
        self.assertEqual(turns.next(0.0), "answer")

    def test_a_later_part_of_a_line_keeps_the_lines_place(self) -> None:
        turns = Turns()

        for key, name in (("first part", "cut in two"), ("after", "after")):
            turns.add(key, 0.0, live={"talk": "talk", "line": name, "ahead_of": []})
            turns.made(key, 1.0, 0.0)

        turns.drop("first part")
        turns.add("second part", 0.0, live={"talk": "talk", "line": "cut in two", "ahead_of": []})
        turns.made("second part", 1.0, 0.0)

        self.assertEqual(turns.next(0.0), "second part")

    def test_a_line_that_cannot_be_made_now_keeps_its_talks_turn(self) -> None:
        turns = Turns()

        for name in ("playing", "after"):
            turns.add(name, 0.0, live={"talk": "talk", "line": name, "ahead_of": []})
            turns.made(name, 1.0, 0.0)

        self.assertIsNone(turns.next(0.0, busy={"playing"}))
        # A line not among those named takes no turn, so the next one can be made.
        self.assertEqual(turns.next(0.0, among={"after"}), "after")


class CarryTest(unittest.TestCase):
    def test_a_short_reading_is_carried_whole(self) -> None:
        self.assertEqual(reading.carried(["One.", "Two."], np.ones(100)), (["One.", "Two."], 0))

    def test_the_last_sentences_are_carried_from_a_pause_near_where_they_start(self) -> None:
        said = ["a" * 100, "b" * 100, "c" * 50, "d" * 50]
        levels = np.ones(600)
        levels[405] = 0.0

        # The last two sentences are a third of the characters: 200 frames, counted to start at 400.
        self.assertEqual(reading.carried(said, levels), (said[2:], 405))

    def test_the_last_sentence_is_carried_however_long(self) -> None:
        self.assertEqual(reading.carried(["a.", "b" * 300], np.ones(600))[0], ["b" * 300])

    def test_the_first_difference_of_two_conversations(self) -> None:
        held = np.array([[1, 2, 3], [4, 5, 6]])

        self.assertEqual(reading.first_difference(held, np.array([[1, 2, 3, 7], [4, 0, 6, 7]])), 1)
        self.assertEqual(reading.first_difference(held, np.array([[1, 2], [4, 5]])), 2)

    def test_the_last_four_answers_are_carried(self) -> None:
        answers = reading.Answers()
        kept = [answers.of(f"answer {at}", list) for at in range(4)]

        self.assertIs(answers.of("answer 0", list), kept[0])
        answers.of("answer 4", list)

        self.assertEqual(list(answers.kept), ["answer 2", "answer 3", "answer 0", "answer 4"])


def pair(layer: str, a: list, b: list) -> dict:
    return {f"{layer}.lora_A": a, f"{layer}.lora_B": b}


class ReaderTest(unittest.TestCase):
    def test_the_reader_stands_up_from_its_command_line(self) -> None:
        script = Path(__file__).resolve().parent.parent / "synth" / "voice-reader.py"
        words = ["--fish", "fish", "--base", "base", "--compiled", "compiled", "--lines-at-once", "1"]
        # Its commands end at once, and it ends with them, before anything of the card is touched.
        ran = subprocess.run([sys.executable, str(script), *words], stdin=subprocess.DEVNULL, capture_output=True)

        self.assertEqual(ran.returncode, 0, ran.stderr.decode())


def reader_module():
    spec = importlib.util.spec_from_file_location("voice_reader", Path(__file__).resolve().parent.parent
                                                  / "synth" / "voice-reader.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)

    return module


class SteppedMouth:
    """A mouth that takes three steps to stand on a voice, told by its name."""

    def __init__(self, module) -> None:
        self.module = module
        self.key = "alder"
        self.owner = None
        self.steps: list = []
        # The copies still to be taken a step of, and the voices whose weights are held.
        self.left = 0
        self.copied: set = set()
        # The blocks of sound its lines are made of, none where a line ends silent.
        self.sounds: list = []

    def hold(self, voices: list) -> None:
        pass

    def turning(self, voice: dict) -> bool:
        return voice["name"] not in self.copied

    def prepare(self) -> bool:
        if not self.left:
            return False

        self.left -= 1
        self.steps.append(("copy", self.left))

        return True

    def key_of(self, voice: dict) -> str:
        return voice["name"]

    def check(self, voice: dict) -> None:
        pass

    def standing(self, voice: dict):
        if self.key == voice["name"]:
            return

        self.key = None

        for step in range(3):
            self.steps.append((voice["name"], step))
            yield

        self.key = voice["name"]

    def park(self, lines: list) -> None:
        pass

    def line(self, id: int, voice: dict, text: str, strand):
        return self.module.Line(id, voice, [[text]], strand, key=voice["name"], pace=self.module.pace_of(voice))

    def block(self, line, ahead_of_playing):
        # As the real one's opening of a bundle gives a new strand what its sound is held against.
        line.strand.reference = line.strand.reference or SimpleNamespace(level=-20.0)
        out = self.sounds.pop(0) if self.sounds else np.zeros(0, dtype=np.float32)

        return out, not self.sounds


class VoiceChangeTest(unittest.TestCase):
    def setUp(self) -> None:
        module = reader_module()
        self.mouth = SteppedMouth(module)
        self.out = io.BytesIO()
        self.reader = module.Reader(self.mouth, self.out, 1)
        self.reader.standing = True

    def say(self, id: int, name: str) -> None:
        self.reader.obey({"do": "say", "id": id, "text": "A grey heron waits.", "passage": None, "live": None,
                          "voice": {"name": name}})

    def read(self) -> None:
        for _ in range(20):
            if self.reader.lines:
                self.reader.read_one()

    def said(self) -> list:
        return [said["did"] for said in map(json.loads, self.out.getvalue().splitlines())]

    def ended(self) -> list:
        return [said["id"] for said in map(json.loads, self.out.getvalue().splitlines()) if said["did"] == "end"]

    def test_copies_are_taken_a_step_at_a_time_while_no_command_or_line_waits(self) -> None:
        self.mouth.left = 3
        self.reader.turn()
        self.reader.commands.put({"do": "say", "id": 1, "text": "A grey heron waits.", "passage": None, "live": None,
                                  "voice": {"name": "alder"}})
        self.reader.turn()
        self.reader.turn()
        self.reader.turn()

        self.assertEqual(self.mouth.steps, [("copy", 2), ("copy", 1)])
        self.assertEqual(self.ended(), [1])

    def test_weights_made_for_a_waiting_line_are_said_until_made_or_left(self) -> None:
        self.say(1, "birch")
        self.read()
        self.assertEqual(self.said(), ["building", "built", "end"])

        self.setUp()
        self.say(1, "birch")
        self.reader.read_one()
        self.reader.obey({"do": "drop", "id": 1})
        self.assertEqual(self.said(), ["building", "built"])

        self.setUp()
        self.mouth.copied = {"birch"}
        self.say(1, "birch")
        self.read()
        self.assertEqual(self.said(), ["end"])

    def test_a_voice_on_its_way_is_finished_before_a_line_of_another(self) -> None:
        self.say(1, "birch")
        self.reader.read_one()
        self.say(2, "alder")
        self.read()

        self.assertEqual(self.mouth.steps[:3], [("birch", 0), ("birch", 1), ("birch", 2)])
        self.assertEqual(self.ended(), [1, 2])

    def test_a_voice_left_halfway_starts_anew(self) -> None:
        for leaving in ({"do": "drop", "id": 1}, {"do": "park"}):
            with self.subTest(leaving=leaving):
                self.setUp()
                self.say(1, "birch")
                self.reader.read_one()
                self.reader.obey(leaving)
                self.reader.standing = True

                if not self.reader.lines:
                    self.say(2, "birch")

                self.read()

                self.assertEqual(self.mouth.steps, [("birch", 0), ("birch", 0), ("birch", 1), ("birch", 2)])


def spoken(seconds: float) -> np.ndarray:
    return (0.2 * np.sin(2 * np.pi * 200 * np.arange(round(seconds * reading.RATE)) / reading.RATE)).astype(np.float32)


def hushed(seconds: float) -> np.ndarray:
    return np.zeros(round(seconds * reading.RATE), dtype=np.float32)


def in_blocks(whole: np.ndarray, size: int, speed: float, pauses: float) -> np.ndarray:
    paced = pace.Pace(reading.RATE, speed, pauses)
    out = [paced.feed(whole[at:at + size], -55.0) for at in range(0, len(whole), size)]

    return np.concatenate((*out, paced.finish()))


def paced(whole: np.ndarray, speed: float, pauses: float) -> np.ndarray:
    return in_blocks(whole, max(1, len(whole)), speed, pauses)


class PaceTest(unittest.TestCase):
    def test_a_line_fed_in_blocks_comes_out_as_it_does_whole(self) -> None:
        line = np.concatenate((spoken(0.7), hushed(0.9), spoken(0.31), hushed(0.1), spoken(0.4)))
        whole = paced(line, 1.25, 0.3)

        for size in (101, 4411, 22_543):
            np.testing.assert_array_equal(in_blocks(line, size, 1.25, 0.3), whole)

    def test_speed_changes_the_length_by_its_ratio_and_leaves_the_pitch(self) -> None:
        line = spoken(2.0)

        for speed in (1.25, 0.8):
            out = paced(line, speed, 1)
            peak = np.argmax(np.abs(np.fft.rfft(out))) * reading.RATE / len(out)

            self.assertEqual(len(out), round(len(line) / speed))
            self.assertAlmostEqual(peak, 200, delta=1)

    def test_a_long_pause_is_shortened_and_the_sound_beside_it_stands(self) -> None:
        first, last = spoken(0.5), spoken(0.5)
        out = paced(np.concatenate((first, hushed(1.2), last)), 1, 0.4)

        # 0.2 s and the onset's 30 ms stay whole, 0.4 of the 0.97 s between them.
        self.assertAlmostEqual(len(out) / reading.RATE, 1.0 + 0.2 + 0.03 + 0.97 * 0.4, delta=0.015)
        np.testing.assert_array_equal(out[:len(first)], first)
        np.testing.assert_array_equal(out[-len(last):], last)

    def test_a_shortened_pause_that_is_not_silent_has_no_step_at_its_joins(self) -> None:
        first, last = spoken(0.5), spoken(0.5)
        hum = (0.001 * np.sin(2 * np.pi * 170 * np.arange(round(1.5 * reading.RATE)) / reading.RATE)).astype(np.float32)
        out = paced(np.concatenate((first, hum, last)), 1, 0.1)

        self.assertLess(np.abs(np.diff(out[len(first):-len(last)])).max(), 1.5 * np.abs(np.diff(hum)).max())

    def test_a_short_pause_is_kept_whole(self) -> None:
        line = np.concatenate((spoken(0.5), hushed(0.2), spoken(0.5)))

        np.testing.assert_array_equal(paced(line, 1, 0.1), line)

    def test_a_line_that_starts_and_ends_quiet_and_a_very_short_one_come_out_whole(self) -> None:
        line = np.concatenate((hushed(0.15), spoken(0.5), hushed(0.155)))

        np.testing.assert_array_equal(paced(line, 1, 0.1), line)

        for seconds in (0.005, 0.03):
            short = spoken(seconds)

            np.testing.assert_array_equal(paced(short, 1, 0.1), short)
            self.assertEqual(len(paced(short, 1.25, 0.1)), round(len(short) / 1.25))


class PacedLineTest(unittest.TestCase):
    def read(self, voice: dict, blocks: list, forgotten: int = 0) -> tuple[bytes, float, float]:
        """A line of these blocks read in the voice, all carried forgotten after `forgotten` of them: its sound, its
        length as the line counts it and as the turns do."""
        module = reader_module()
        mouth = SteppedMouth(module)
        out = io.BytesIO()
        reader = module.Reader(mouth, out, 1)
        reader.standing = True
        counted = []
        made = reader.turns.made

        def counting(key, seconds: float, now: float) -> None:
            counted.append(seconds)
            made(key, seconds, now)

        reader.turns.made = counting
        reader.obey({"do": "say", "id": 1, "text": "A grey heron waits.", "passage": None, "live": None,
                     "voice": {"name": "alder"} | voice})
        line = reader.lines[0]
        mouth.sounds = list(blocks)

        for _ in range(forgotten):
            reader.read_one()

        if forgotten:
            reader.forget()
            mouth.sounds = list(blocks)

        while reader.lines:
            reader.read_one()

        out.seek(0)
        sound = b""

        for head in iter(out.readline, b""):
            sound += out.read(json.loads(head).get("bytes", 0))

        return sound, line.made_s, sum(counted)

    def test_a_voice_with_no_pace_sends_its_sound_as_it_was_made(self) -> None:
        blocks = [spoken(0.3), hushed(0.8), spoken(0.3)]

        self.assertEqual(self.read({}, blocks)[0], np.concatenate(blocks).astype("<f4").tobytes())

    def test_a_paced_line_counts_the_shortened_sound_it_sends(self) -> None:
        blocks = [spoken(0.3), hushed(0.8), spoken(0.3)]
        sound, made_s, turns_s = self.read({"speed": 1.25, "pauses": 0.4}, blocks)

        self.assertEqual(sound, paced(np.concatenate(blocks), 1.25, 0.4).astype("<f4").tobytes())
        self.assertAlmostEqual(made_s, len(sound) / 4 / reading.RATE)
        self.assertAlmostEqual(turns_s, made_s)

    def test_a_line_started_afresh_keeps_nothing_of_its_pace(self) -> None:
        voice, blocks = {"speed": 1.25}, [spoken(0.005), spoken(0.3)]

        # The first block is shorter than the pace sends on, so the line has not sounded yet.
        self.assertEqual(self.read(voice, blocks, forgotten=1)[0], self.read(voice, blocks)[0])


class Layers:
    """What a change holds of the model while it writes it."""


class FailedChangeTest(unittest.TestCase):
    def test_after_a_failed_change_no_copy_is_made_and_the_voice_before_it_is_read(self) -> None:
        module = reader_module()
        mouth = module.Mouth(Path("base"), 2)
        out = io.BytesIO()
        reader = module.Reader(mouth, out, 1)
        reader.standing = True
        # The layers the failed change had in hand, and whether they were gone as the card was emptied.
        in_hand, freed = [], []
        torch = SimpleNamespace(cuda=SimpleNamespace(is_available=lambda: True,
                                                     empty_cache=lambda: freed.append(in_hand[0]() is None)))
        alder, birch = ({"name": name, "folder": name, "reference_words": "", "adapter": f"{name}/adapter"}
                        for name in ("alder", "birch"))

        def load(voice: dict) -> None:
            mouth.model = object()

        def change(voice: dict):
            layers = Layers()
            in_hand.append(weakref.ref(layers))
            raise RuntimeError("a layer of another size")
            yield

        def say(id: int, voice: dict) -> None:
            reader.obey({"do": "say", "id": id, "text": "A grey heron waits.", "passage": None, "live": None,
                         "voice": voice})

            while reader.lines:
                reader.read_one()

        mouth.step = SimpleNamespace(graph=object(), forget=lambda: None)

        with mock.patch.dict(sys.modules, {"torch": torch}), mock.patch.multiple(
                mouth, load=load, change=change, review=lambda: [(None, birch)],
                line=lambda id, voice, text, strand: module.Line(id, voice, [[text]], strand, key=mouth.key_of(voice)),
                block=lambda line, ahead_of_playing: (np.zeros(0, dtype=np.float32), True)):
            say(1, alder)
            say(2, birch)
            self.assertEqual(freed, [True])
            self.assertFalse(mouth.prepare())
            say(3, alder)

        said = [(one["did"], one.get("id")) for one in map(json.loads, out.getvalue().splitlines())]
        self.assertEqual([one for one in said if one[0] in ("end", "failed")],
                         [("end", 1), ("failed", 2), ("end", 3)])


class CopiesTest(unittest.TestCase):
    SIZE = 5 * 1024 ** 3
    ROOMY = reading.SPARE_BYTES + 4 * SIZE
    SHORT = reading.SPARE_BYTES - 1
    ORDER = ["alder", "birch", "cedar"]

    def held_after(self, held: set, number: int, available: int, order: list = ORDER) -> set:
        """The copies held once no more is let go or made, memory staying as given."""
        for _ in range(10):
            let_go, make = reading.copies(order, held, number, self.SIZE, available)

            if not let_go and not make:
                return held

            held = held - set(let_go) | set(make)

        self.fail("the copies never settle")

    def test_the_default_and_the_latest_used_are_held_up_to_the_number_asked(self) -> None:
        self.assertEqual(reading.copies(self.ORDER, set(), 2, self.SIZE, self.ROOMY), ([], ["alder"]))
        self.assertEqual(self.held_after(set(), 2, self.ROOMY), {"alder", "birch"})
        self.assertEqual(self.held_after({"alder", "birch"}, 2, self.ROOMY, ["alder", "cedar", "birch"]),
                         {"alder", "cedar"})

    def test_one_voice_or_a_number_of_one_holds_nothing(self) -> None:
        self.assertEqual(self.held_after(set(), 2, self.ROOMY, ["alder"]), set())
        self.assertEqual(self.held_after({"alder"}, 1, self.ROOMY), set())

    def test_memory_running_short_lets_the_least_recently_used_go_first_and_the_default_last(self) -> None:
        held = {"alder", "birch", "cedar"}

        for gone in ("cedar", "birch", "alder"):
            let_go, make = reading.copies(self.ORDER, held, 3, self.SIZE, self.SHORT)

            self.assertEqual((let_go, make), ([gone], []))
            held.remove(gone)

    def test_a_copy_is_made_only_where_room_stays_after_it(self) -> None:
        for available in (reading.SPARE_BYTES, reading.SPARE_BYTES + self.SIZE - 1):
            with self.subTest(available=available):
                self.assertEqual(reading.copies(self.ORDER, {"alder"}, 2, self.SIZE, available), ([], []))


class AdapterTest(unittest.TestCase):
    def test_an_adapter_of_pairs_of_the_slow_models_layers_answers_its_scale(self) -> None:
        shapes = pair("layers.0.attention.wo", [64, 8], [16, 64]) | pair("layers.1.feed_forward.w1", [2, 8], [16, 2])

        self.assertEqual(reading.adapter_scale(shapes, {"scale": "0.5"}), 0.5)

    def test_an_adapter_that_is_anything_else_is_refused(self) -> None:
        whole = pair("layers.0.wo", [4, 8], [16, 4])

        for shapes in (
            {}, pair("fast_layers.0.wo", [4, 8], [16, 4]), pair("embeddings", [4, 8], [16, 4]),
            whole | {"layers.0.wo.weight": [16, 8]}, {"layers.0.wo.lora_A": [4, 8]},
            pair("layers.0.wo", [4, 8], [16, 2]), pair("layers.0.wo", [65, 8], [16, 65]),
            pair("layers.0.wo", [4], [16, 4]),
        ):
            with self.subTest(shapes=shapes), self.assertRaises(ValueError):
                reading.adapter_scale(shapes, {"scale": "1.0"})

        for metadata in (None, {}, {"scale": "much"}, {"scale": "nan"}, {"scale": "inf"}):
            with self.subTest(metadata=metadata), self.assertRaises(ValueError):
                reading.adapter_scale(whole, metadata)


class OpeningTest(unittest.TestCase):
    def test_the_silence_before_a_line_is_cut_and_its_start_held_until_it_can_be_heard(self) -> None:
        opening = reading.Opening()

        self.assertEqual(opening.take(sound(1.0, 0.0)).size, 0)
        self.assertEqual(opening.take(sound(0.15)).size, 0)
        out = opening.take(sound(0.05))

        self.assertEqual(out.size, reading.LEAD + sound(0.2).size)
        self.assertEqual(float(out[:reading.LEAD].max()), 0.0)
        self.assertEqual(opening.take(sound(0.1, 0.0)).size, sound(0.1).size)

    def test_a_line_that_ends_before_that_is_sent_whole_and_a_silent_one_not_at_all(self) -> None:
        short, silent = reading.Opening(), reading.Opening()
        short.take(sound(0.1))
        silent.take(sound(1.0, 0.0))

        self.assertEqual(short.rest().size, sound(0.1).size)
        self.assertEqual(silent.rest().size, 0)

    def test_a_line_is_read_in_small_blocks_until_enough_of_it_has_gone_out(self) -> None:
        self.assertEqual([reading.block_frames(sent) for sent in (0.0, 0.49, 0.5, 3.0)], [4, 4, 11, 11])


class HearingTest(unittest.TestCase):
    def test_a_bundle_that_made_no_sound_is_read_again_three_times_and_given_up(self) -> None:
        for blocks in ([], [sound(1, 0.0), sound(1, 0.001)]):
            hearing = reading.Hearing()
            readings = []

            for _ in range(4):
                for block in blocks:
                    hearing.take(block)

                readings.append(hearing.reread())

            self.assertEqual(readings, [True, True, True, False])

    def test_a_bundle_that_sounded_is_never_read_again(self) -> None:
        hearing = reading.Hearing()
        hearing.take(sound(0.2))
        hearing.take(sound(1, 0.0))

        self.assertFalse(hearing.reread())

    def test_the_end_is_barred_only_in_a_rereading_until_something_is_heard(self) -> None:
        hearing = reading.Hearing()
        self.assertFalse(hearing.end_barred)
        hearing.take(sound(0.2, 0.0))
        self.assertFalse(hearing.end_barred)
        hearing.reread()
        self.assertTrue(hearing.end_barred)
        hearing.take(sound(0.2, 0.0))
        self.assertTrue(hearing.end_barred)
        hearing.take(sound(0.2))
        self.assertFalse(hearing.end_barred)

    def test_a_window_that_straddles_two_blocks_is_heard(self) -> None:
        hearing = reading.Hearing()
        whole = sound(3 * reading.WINDOW / reading.RATE, 0.0)
        whole[reading.WINDOW:2 * reading.WINDOW] = 0.007
        hearing.take(whole[:reading.WINDOW * 3 // 2])
        hearing.take(whole[reading.WINDOW * 3 // 2:])

        self.assertFalse(hearing.reread())


def tone(pitch, seconds: float, level_db: float = -18.0) -> np.ndarray:
    """A tone of one pitch, or gliding from the first to the second of two."""
    count = round(seconds * reading.RATE)
    pitches = np.linspace(*pitch, count) if isinstance(pitch, tuple) else np.full(count, pitch)

    return (np.sqrt(2) * 10 ** (level_db / 20) * np.sin(2 * np.pi * np.cumsum(pitches) / reading.RATE)).astype(np.float32)


def noise(seconds: float, level_db: float) -> np.ndarray:
    made = np.random.default_rng(1).standard_normal(round(seconds * reading.RATE))

    return (10 ** (level_db / 20) * made).astype(np.float32)


def quiet(seconds: float = 0.2) -> np.ndarray:
    return sound(seconds, 0.0)


def framed(*parts: np.ndarray) -> np.ndarray:
    whole = np.concatenate(parts)

    return np.pad(whole, (0, -len(whole) % reading.HOP))


def judge() -> stray.Judge:
    return stray.Judge(stray.Reference(250.0, -18.0))


def heard(judged: stray.Judge, whole: np.ndarray, frames: int) -> tuple[np.ndarray, stray.Flag | None]:
    """The sound given to the judge `frames` at a time, up to the first stray one."""
    out = []

    for at in range(0, len(whole), frames * reading.HOP):
        clear, flag = judged.take(whole[at:at + frames * reading.HOP])
        out.append(clear)

        if flag is not None:
            return np.concatenate(out), flag

    return np.concatenate([*out, judged.finish()]), None


class StrayTest(unittest.TestCase):
    def test_a_stray_sound_is_found_and_held_from_before_it_starts(self) -> None:
        for kind, stray_sound in [("breath", tone(530.0, 0.3, -30.0)), ("long", noise(0.9, -30.0)),
                                  ("loud", noise(0.3, -16.0)), ("jump", tone(650.0, 0.2))]:
            before = [tone(250.0, 1.0)] if kind == "jump" else [tone(250.0, 1.0), quiet()]
            whole = framed(*before, stray_sound, tone(250.0, 0.5))
            starts = sum(map(len, before))

            for frames in (1, 4, 11):
                with self.subTest(kind=kind, frames=frames):
                    out, flag = heard(judge(), whole, frames)

                    self.assertEqual(flag.kind, kind)
                    self.assertLessEqual(len(out), flag.frame * reading.HOP)

                    # The onset's first 40 ms may have gone out before it could be judged.
                    if kind != "long":
                        self.assertLessEqual(flag.frame * reading.HOP, starts + reading.HOP)

    def test_a_ringing_breath_is_found_after_lively_speech_has_raised_the_recent_pitch(self) -> None:
        whole = framed(tone(380.0, 1.0), quiet(), tone(500.0, 0.3, -30.0), tone(380.0, 0.5))

        self.assertEqual(heard(judge(), whole, 4)[1].kind, "breath")

    def test_a_plain_breath_a_rising_voice_and_a_soft_ending_go_out_as_they_came(self) -> None:
        whole = framed(tone(250.0, 1.0), quiet(), noise(0.35, -32.0), tone(250.0, 0.6), tone((250.0, 550.0), 1.5),
                       tone(250.0, 0.6), quiet(), tone(250.0, 0.5), tone(200.0, 0.3, -32.0), quiet(),
                       tone(650.0, 0.06), tone(250.0, 0.4))

        for frames in (1, 4, 11, 200):
            with self.subTest(frames=frames):
                out, flag = heard(judge(), whole, frames)

                self.assertIsNone(flag)
                np.testing.assert_array_equal(out, whole)

    def test_a_muted_breath_is_silence_as_long_as_it_was_and_the_speech_beside_it_stands(self) -> None:
        start, breath = tone(250.0, 1.0), tone(530.0, 0.4, -30.0)
        whole = framed(start, quiet(), breath, quiet(), tone(250.0, 0.5))
        judged = judge()
        out, _ = heard(judged, whole, 200)
        judged.settle("mute")
        rest, flag = judged.take(np.zeros(0, dtype=np.float32))
        out = np.concatenate((out, rest, judged.finish()))
        breath_at = len(start) + len(quiet())

        self.assertIsNone(flag)
        self.assertEqual(len(out), len(whole))
        self.assertEqual(float(np.abs(out[breath_at + 2000:breath_at + len(breath) - 2000]).max()), 0.0)
        np.testing.assert_array_equal(out[:len(start)], whole[:len(start)])
        np.testing.assert_array_equal(out[-len(tone(250.0, 0.4)):], whole[-len(tone(250.0, 0.4)):])

    def test_a_reading_taken_back_is_judged_as_if_the_stray_one_was_never_made(self) -> None:
        first = framed(tone(250.0, 1.0), tone(650.0, 0.2), tone(250.0, 0.5))
        again = framed(tone(250.0, 2.0))
        judged = judge()
        out, flag = heard(judged, first, 200)
        judged.rewind(flag.frame)
        rest, found = heard(judged, again[flag.frame * reading.HOP:], 4)

        self.assertIsNone(found)
        np.testing.assert_array_equal(np.concatenate((out, rest)),
                                      np.concatenate((first[:len(out)], again[len(out):])))

    def test_a_jump_let_pass_goes_out_as_it_came(self) -> None:
        whole = framed(tone(250.0, 1.0), tone(650.0, 0.2), tone(250.0, 0.5))
        judged = judge()
        out, _ = heard(judged, whole, 200)
        judged.settle("pass")
        rest, flag = judged.take(np.zeros(0, dtype=np.float32))

        self.assertIsNone(flag)
        np.testing.assert_array_equal(np.concatenate((out, rest, judged.finish())), whole)

    def test_a_place_given_up_holds_nothing_more(self) -> None:
        whole = framed(tone(250.0, 1.0), tone(650.0, 0.2), tone(250.0, 0.1))
        judged = judge()
        _, flag = heard(judged, whole, 200)
        judged.rewind(flag.frame)
        judged.settle("pass")
        out, _ = judged.take(whole[flag.frame * reading.HOP:])

        self.assertEqual(flag.frame * reading.HOP + len(out), len(whole))

    def test_a_place_is_read_three_times_over_then_muted_or_let_pass_in_its_lowest_reading(self) -> None:
        for kind in ("breath", "long", "loud", "jump"):
            for readings in (1, 2, 3):
                self.assertEqual(stray.settled(kind, [3.0] * readings, None, False), ("again", None))

        self.assertEqual(stray.settled("breath", [np.inf] * 4, None, False), ("mute", None))
        self.assertEqual(stray.settled("jump", [3.0, 2.6, 2.9, 2.7], None, False), ("pass", 1))
        self.assertEqual(stray.settled("jump", [3.0, 2.6, 2.9, 2.7, 3.1], None, True), ("pass", 4))

    def test_a_place_is_not_read_again_where_the_sound_still_to_play_would_run_out(self) -> None:
        self.assertEqual(stray.settled("breath", [np.inf], 0.1, False), ("mute", None))
        self.assertEqual(stray.settled("breath", [np.inf], 2.0, False), ("again", None))
        self.assertEqual(stray.settled("jump", [3.0], 0.1, False), ("pass", 0))
        self.assertEqual(stray.settled("jump", [2.6, 3.0], 0.1, False), ("pass", 0))


if __name__ == "__main__":
    unittest.main()
