# voice/convert

Shows what the engine's mechanical conversion makes of a line before it is spoken. It speaks nothing, asks no model
and keeps nothing.

How words are written to be said aloud is in the manual of `bmo/speak` (`bmo use bmo/speak --describe`).

    bmo use voice/convert --json '{"text": "<the words as you would send them>"}'

- `text` (required): the words as written, for the eye.
- `spoken`: words you wrote for the ear; they are held to the check the engine holds every caller's spoken words to,
  and the checked words come back as `spoken`.
- `language`: a language tag such as `ko`, `en`, `ja`, `zh-CN` or `de`; default: the language the words are in. Where the
  Korean or the English pack is on, a line in another Latin-letter language with no `language` is read as English.

The answer is plain text:

    language: ko
    converted: <the line as the conversion gave it>
    changed: <written> -> <said> (<rule>); ...      or: nothing
    left: <word> (<reason>); ...                    or: nothing
    found: <what the check found in the converted words>   or: nothing
    spoken: <the words the voice would be handed>

Every language has its names and numbers said; what no voice can read, a path or code among them, is named in `left`.

An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `unconverted-run` in the JSON | Your `spoken` holds what cannot be read or a word the conversion's rules say otherwise; the sentence names it. Write it in words, as the conversion gave it or as it sounds in the language's own letters. |
| `nothing-said` | `text` or `spoken` holds only laughter or crying, which no voice says. Nothing is spoken: leave the line as text and do not call again. |
| `spoken-too-long` | The words run past 30,000 characters; shorten the line. |
| `... takes a text that holds something to say` | Fix the argument and call again. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
