# voice/reading_set

Sets how the voice reads a name, a row of the voice name table. The row applies from the next line any caller sends,
by the mechanical conversion, with no deploy and no model; it replaces the readings the spelling already has.

    bmo use voice/reading_set --json '{"written": "<spelling>", "readings": {"<language code>": "<its sounds>"}}'

- `written` (required): the spelling as lines write it; matched whatever its case.
- `readings` (required): what a line of each language says in its place, by the language's code; an empty string leaves
  the spelling as written in that language. Where the Korean language pack is on, the `ko` reading holds no roman
  letter; where the English one is, the `en` reading holds no Hangul.

Set a row for a name that comes up again and again, and never for one line's context. Check it with `voice/convert`.

The answer is `set <spelling>: <code> <reading>, ...`. An answer with `isError: true` is a refusal and
its text says why.

| Refusal | What to do |
|---|---|
| `refused-reading` in the JSON | A code is no language code, a `ko` reading holds a roman letter, an `en` one holds Hangul, or every reading is empty; fix the row. |
| `... takes the spelling to set a reading for` | Fix the argument and call again. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
