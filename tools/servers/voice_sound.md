# worker/voice_sound

Writes the sound of a finished synthesis to a file, as OGG/Opus. Only a synthesis taken in under your own `key`
is written.

## Narrating with it

The narration of a video is the platform's own voice. Ask the voice service for a synthesis (`POST /syntheses` with
`voiceName`, `text`, `spoken` and `language` where you give them, and `key`, your own name for the line), then write its finished sound with this entry. Never read the voice token or the engine's settings to fetch
the sound yourself, and never use a third party's text-to-speech.

A narration handed to the voice is two texts:

- **The written words** (`text`) are what people read, the captions and the transcript. They stay exactly as the
  script writes them, names and figures included.
- **The spoken words** (`spoken`) are what the voice says: the same words as a reader of the line's language says them
  aloud. Every foreign name, acronym, product name and model name is in that language's reading (in a Korean line the
  platform's name, BMO, is read `비모`);
  every number, date, time and unit is in the words a reader says wherever the digits leave the reading open; a web
  address, a file path, code and markup are said in a few words or left out; nothing else is added, dropped or moved.

Write the spoken words yourself, judging each reading from its context, and pass them beside the text, or pass the
text alone and the voice says it as its mechanical conversion reads it. The voice refuses spoken words you pass that
still hold what no voice reads, such as an address, a path or markup, and in a Korean line with its pack on a Latin
letter or a digit too, naming the first such run: correct that run and ask
again.

## The call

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
