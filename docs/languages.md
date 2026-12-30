# Language settings

Every language is read one way: the line's numbers are said in its language's words and nothing else is changed. What
suits one language alone, its reading rules, its words and its values, is a setting of the deployment. No code is
changed for it and an update keeps it.

## Where the settings stand

`<data root>/voice/languages/` holds them.

- **`settings.yaml`** names the packs that are on, and may hold the values who is speaking is judged by.
- **`<language code>.yaml`** is laid over that language's pack, or stands alone where the pack is off: a table is merged
  key by key, a list or a value replaces the pack's.
- **The release carries the packs** `en`, `ja`, `ko` and `zh` (`data/packs/<language>.yaml`). A new installation has
  none on; `ko` turns on the Korean reading rules and `en` the English ones.
- **The folder is read as the service starts.** Restart the service after a change. A file that does not read stops the
  start, named with why.

`settings.yaml`:

```yaml
packs: [ko]
speakers:
  threshold: 0.75
```

`speakers` takes `threshold`, `talk_threshold`, `margin`, `min_seconds`, `part_min_seconds`, `expected_threshold`,
`expected_margin`, `settle_seconds` and `sure_threshold`; what each decides and its value where none is set stand in `policy/voice.toml`.

## What a language's file holds

| Key | What it is |
|---|---|
| `names` | a spelling to what a line of the language says in its place; an empty one keeps the spelling as written |
| `replacements` | `written` and `said`, put in in this order |
| `sample` | the line a voice of the language is heard with before it is chosen |
| `check_lines` | the lines `bmo-voice speech-check` has a voice speak, each a `size` and a `text` |
| `script` | over the Korean pack, the words of its reading rules |

`de.yaml`, a language with no pack:

```yaml
names:
  "Orbit": "Orbitt"
replacements:
  - written: "z.B."
    said: "zum Beispiel"
sample: "Hallo, so klinge ich."
check_lines:
  - size: short
    text: "Die Sicherung ist fertig."
```

A language with no `sample` or `check_lines` is heard and checked with numbers alone, said in that language.

## A name's reading without a file

A row of the voice name table (`PUT /voice-names/{written}`, `voice/reading_set`, `scripts/voice-names.ts`) applies
from the next line, with no restart, and stands over what a pack or file names for the spelling, language by language.
Taking the row off leaves the pack's or file's reading.
