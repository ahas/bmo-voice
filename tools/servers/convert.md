# voice/convert

Shows what the engine's mechanical conversion makes of a line before it is spoken. It speaks nothing, asks no model
and keeps nothing.

The engine converts every line by code before it speaks, and no model reads it afterwards: a line sent with no
`spoken` is said as the conversion made it, left words and all. A word no rule reads (an English word, a code, an
address, a path) stays as written, and a Latin word left that way is read badly or not at all, so look here before you
send a line that holds one. Hangul words are never touched: do not rewrite one.

    bmo use voice/convert --json '{"text": "<the words as you would send them>"}'

- `text` (required): the words as written, for the eye.
- `spoken`: words you wrote for the ear; they are held to the check the engine holds every caller's spoken words to,
  and the checked words come back as `spoken`.
- `language`: `ko` or `en`; default: the language the words are in.

The conversion puts in every row of the voice name table (`BMO` is read `비모`, `ahas` `하스`, and a capital-letter
abbreviation the table has no row for, such as `PR`, by the names of its letters), says figures, dates and units, and
leaves what no rule says whole and as written. The answer is plain text:

    language: ko
    converted: <the line as the conversion gave it>
    changed: <written> -> <said> (<rule>); ...      or: nothing
    left: <word> (<reason>); ...                    or: nothing
    found: <what the check found in the converted words>   or: nothing
    spoken: <the words the voice would be handed>

Where `left` is nothing, send `text` alone. Where words are left, write only those words in Korean sounds (or the
English the line is said in), leave every other word of `converted` as it stands, and send the whole line as
`spoken`; call this entry again with `spoken` to see it pass the check before you send it.

Where a name comes up again and again, set its reading once with `voice/reading_set`, so no later line needs a
`spoken` for it.

Where your voice is held to one language and the written words are in another, `spoken` is the whole line said in that
language. It is not held against the written words and needs no look here.

An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `unconverted-run` in the JSON | Your `spoken` holds a word the conversion's rules say otherwise, or a word in another language's letters; the sentence names it. Write it as the conversion gave it or in the language's own letters. |
| `spoken-too-long` | The words run past 30,000 characters; shorten the line. |
| `... takes a text that holds something to say` | Fix the argument and call again. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
