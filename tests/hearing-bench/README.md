# Hearing bench

Times the words a talk is heard into, with invented sentences read by built-in voices. It is run by hand, and what it
measures is kept outside the repository.

## Running it

The bench has its own Python environment, made in a folder outside the repository:

```
uv venv --python 3.12 <env>
uv pip install --python <env>/bin/python numpy soundfile soxr websockets supertonic==1.3.1 sherpa-onnx==2.0.4
```

- `make.py <sounds folder>` makes the sounds and `sounds.json`, which says where the speech lies in each. The folder
  stands already.
- `stream.py <engine ws address> <token file> <sounds folder> <out.json>` says each sound to the engine's
  `/hearing-streams`. `--at-once N` says N sounds in as many talks at once, and `--repeat N` goes over the sounds N
  times (2). `--silence` and `--patience` are the stream's `silenceMs` (300) and `patienceMs` (1200).
- `stream.py ... --after` measures a talk whose language is known: each talk first says a sentence of the same
  language, and the measured sound begins once that sentence is confirmed in every talk said at once.
- `incremental.py <model folder> <sounds folder> <out.json>` puts the sounds through an incremental model alone, on the
  processor, `--at-once N` over one loaded model with `--threads N` (2) each. Its times hold no diarizer, no node and
  no pause judging.

## Conditions

- Nobody else is talking: a live talk shares the node and its card.
- The node that hears is idle: a busy processor can about double a hearing's time. Its load is noted with each run,
  as is the engine machine's.
- A before and an after are taken with the same sounds, `--at-once`, `--repeat`, `--silence` and `--patience`.

## What is printed

Short sounds (under 3 s) and long ones apart, as median and 90th percentile in milliseconds:

| Name | From, to |
|---|---|
| `first_ms` | the voice's start, the first words |
| `gap_ms` | new words, the next new words, while the voice speaks |
| `still_ms` | the longest stretch of a voice with no new words |
| `final_ms` | the voice's end, the last part |
| `settledMs` | the cut of a part, the part |

`hearMs`, `nodeMs` and `speakerMs` are the part's own timings, `erased` the share of shown characters taken back,
and `cer` the character error rate of the parts against the sentence.
