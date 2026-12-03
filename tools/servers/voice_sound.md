# worker/voice_sound

Writes the sound of a finished synthesis to a file, as OGG/Opus. Only a synthesis taken in under your own `key`
is written.

    bmo use worker/voice_sound --json '{"synthesisId": <id>, "key": "<your key>", "path": "/absolute/path/narration.ogg"}'

- `synthesisId` (required): the synthesis id, an integer of 1 or more.
- `key` (required): the key you passed when you asked for the synthesis.
- `path` (required): an absolute path inside the folders that are yours to open. Missing folders are made and a
  file already there is replaced. The file is written whole or not at all.

The answer is one line: `wrote synthesis <id> to <path> (<n> bytes of OGG/Opus)`.

An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `... takes a synthesisId above zero`, `... the non-blank key`, `... an absolute path to write` | Fix that argument and call again. |
| `synthesis <id> was not taken in under a key` | Ask for the line again with a `key` of your own, then write that synthesis. |
| `synthesis <id> was taken in under another key` | Pass the key you asked for that synthesis with; another caller's line is not yours to write. |
| `synthesis <id> is waiting` (or `speaking`), `and its sound stands only once it is done` | Read the synthesis until it is `done`, then call again. |
| `synthesis <id> is failed` (or `stopped`) | It has no sound. Ask for the line again. |
| JSON with `"code": "not-found"` | No synthesis has that id. Check the id the synthesis answer gave you. |
| `<path> was not written: ...` | Pick a path you can write to and call again. |
| `path-outside: ...` | The path is outside the folders that are yours. Name one inside your own folders or your work folder. |
| `ground-unknown: ...` | Report it; the tool could not read which folders are yours, so it wrote nothing. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
