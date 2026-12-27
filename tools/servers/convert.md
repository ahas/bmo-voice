# voice/convert

Shows what the engine's mechanical conversion makes of a line before it is spoken. It speaks nothing, asks no model
and keeps nothing.

**A line that is neither Korean nor English:** the engine has no reading rules for its language. Name the language
in `language`, and where the line holds figures, an item number, code, a path or an address, write the whole line in
`spoken` as a speaker of that language says it, in that language's own letters. A line without any of those is said as
written.

The engine converts every Korean and English line by code before it speaks, and no model reads it afterwards: a line sent with no
`spoken` is said as the conversion made it, left words and all. A word no rule reads (an English word, a code, an
address, a path) stays as written, and a Latin word left that way is read badly or not at all, so look here before you
send a line that holds one. Hangul words are never touched: do not rewrite one.

    bmo use voice/convert --json '{"text": "<the words as you would send them>"}'

- `text` (required): the words as written, for the eye.
- `spoken`: words you wrote for the ear; they are held to the check the engine holds every caller's spoken words to,
  and the checked words come back as `spoken`.
- `language`: a language tag such as `ko`, `en`, `ja`, `zh-CN` or `de`; default: the language the words are in. A
  line in another Latin-letter language with no `language` is read as English.

The conversion puts in every row of the voice name table (`BMO` is read `비모`, `ahas` `하스`, and a capital-letter
abbreviation the table has no row for, such as `PR`, by the names of its letters), says figures, dates and units, and
leaves what no rule says whole and as written. The answer is plain text:

    language: ko
    converted: <the line as the conversion gave it>
    changed: <written> -> <said> (<rule>); ...      or: nothing
    left: <word> (<reason>); ...                    or: nothing
    found: <what the check found in the converted words>   or: nothing
    spoken: <the words the voice would be handed>

For a language other than Korean or English nothing is changed; what no voice can read is refused as
`spoken-needed` unless you pass `spoken`. With your `spoken`, `left` lists what it had to write out: where the call is
not refused, send that `spoken` as it is.

In a Korean or English line, where `left` is nothing, send `text` alone. Where words are left, write only those words in Korean sounds (or the
English the line is said in), leave every other word of `converted` as it stands, and send the whole line as
`spoken`; call this entry again with `spoken` to see it pass the check before you send it.

Where a name comes up again and again, set its reading once with `voice/reading_set`, so no later line needs a
`spoken` for it.

Where your voice is held to one language and the written words are in another, `spoken` is the whole line said in that
language. It is not held against the written words and needs no look here.

An answer with `isError: true` is a refusal and its text says why.

| Refusal | What to do |
|---|---|
| `spoken-needed` | The line's language has no reading rules and `text` holds what must be written out; the sentence names each part. Write the whole line in `spoken` as it sounds in that language, naming `language` if the sentence says it was not. |
| `unconverted-run` in the JSON | Your `spoken` holds what cannot be read or a word the conversion's rules say otherwise; the sentence names it. Write it in words, as the conversion gave it or as it sounds in the language's own letters. |
| `nothing-said` | `text` or `spoken` holds only laughter or crying, which no voice says. Nothing is spoken: leave the line as text and do not call again. |
| `spoken-too-long` | The words run past 30,000 characters; shorten the line. |
| `... takes a text that holds something to say` | Fix the argument and call again. |
| `the voice's settings do not read` or `the voice's token does not read` | Report the sentence to the owner; do not read the settings or the token yourself. |
| JSON with `error` alone | The engine did not answer. Try once more; if it still fails, report that the voice service is down. |
