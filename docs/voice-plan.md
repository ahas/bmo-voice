# The voice

How a text becomes sound: the synthesiser, the speech API a line is asked of, how a written
line is made a script for speaking, the voices and their table, and the speech server on the voice nodes. What a
caller does with the sound is the caller's.

## The synthesiser

- **Supertonic 3 with an RVC voice over it is the one synthesiser the voice nodes run,** behind the speech server
  (「The speech server」), as the model `supertonic-rvc`. A voice of a speech API is spoken by that API's own model
  (「Which road speaks a line」).
- **Where a line's voice cannot speak it, nothing is said.** There is no other synthesiser to fall back on.
- **Fish S2-Pro and VoxCPM2 are retired.** Their voices stay under the voices folder as data, a VoxCPM2 one known
  by holding no `voice.toml` (「The voices」), and none of them is served: a synthesis or a briefing naming one is
  refused 422 `retired-voice` (`docs/boundary-api.md`, 「Errors」). The engine a voice must name to be spoken is one of
  the policy's `engines` (`policy/voice.toml`): `openai-speech`.

## The environments

- **Two interpreters, outside the repository,** each under `bmo-voice/` in the account's home:
  - **the voice environment,** `bmo-voice/.venv` on the operations machine: the OGG/Opus encoder every road ends
    in, and Whisper, for the transcriber and for measuring a voice. Its package list is
    `synth/voice-node-requirements.txt`, a full freeze, installed there as it stands without resolving dependencies,
    the CUDA build of torch from its own index;
  - **the speech environment,** `bmo-voice/applio/.venv` on each voice node, which the speech server runs on
    (「The speech server」).
- **`BMO_VOICE_PYTHON` and `BMO_ASR_PYTHON`** name the encoder's and the recogniser's interpreter, for a process
  that runs the tool entry itself, a run by hand or a test; a call through the tool host carries none of its caller's
  variables, and each runs on the voice environment under the call's home.
- **No interpreter at all** is a failure.

## Which road speaks a line

- **Every line is spoken in a voice,** one row of the voices table, named by the synthesis itself. The engine its
  folder's `voice.toml` names picks the road, never the voice's name.
- **An `openai-speech` voice is spoken by a speech API:** the engine asks `POST /v1/audio/speech` of the API its
  `[speech]` table names, for its model and voice, with the line's spoken words and `response_format` `opus`, and
  keeps the OGG/Opus sound answered as it stands. The synthesis asks no card and reaches no node; the style, the
  seed and the emotion are not sent. An API that refuses, answers no OGG/Opus sound or does not answer within the speech
  answer's clock fails the synthesis, naming its address, and a stopped line's call is closed.
- **A line with alerts is joined by the engine** (`docs/boundary-api.md`, 「Briefings」): its spoken words are cut only
  where an alert is heard, each part is asked of the same API in turn as `pcm`, bare 24 kHz mono 16-bit samples, and
  the alerts and the parts are written one after another into one sound, which the encoder writes as OGG/Opus. A part
  is asked for on its own, so its intonation begins anew and the next part may come a moment late. Where a part after
  the first cannot be had, the rest of the line goes on in the same sound as one part without alerts.
- **The engine is a speech API itself** (`docs/boundary-api.md`, 「The speech API」): every model is forwarded to the
  speech server on the voice node of a card the master grants the line. That server resolves a voice in its own list
  alone, never in the engine's table, so no call comes back round.
- **A voice the table does not hold and a speech API that does not answer** leave the synthesis `failed`; nothing is
  spoken and the failure is the member's state.
- **A session kept off the engine's port, the chat agent among them,** reads which nodes are listed and whether
  their speech servers answer through the hosted tool `voice/servers` (`docs/boundary-api.md`, 「The hosted tool」).
- **`synth/voice-encode.py`** is the encoder: it loads no model, takes a reference recording's wav and writes it as
  OGG/Opus, with nothing laid over the voice (`docs/boundary-api.md`, 「Encodings」).
- **No formatting gate:** sound has no markup. The line is made a script for speaking instead (「A line is spoken
  as a script」).

## The voice as a tool

- **`synth/tool.toml` declares the voice's entries,** two of the `voice` namespace, each for the system alone:
  never shown to a session, called through the tool host's control socket.
  - **`voice/encoder`** writes a wav as OGG/Opus, in no line, since the card is not touched.
  - **`voice/transcriber`** takes spoken files down, in the language named or the one the model hears, each answered
    with what was heard, in the order given, on the card where it is free and on the processor otherwise (「Where a transcription runs」).
- **Its executable is `synth/voice-tool.py`,** on the system's `python3` and the standard library alone, placed
  with the encoder and the transcriber it runs and the tool host's Python helper; each file it runs runs on the voice
  environment's interpreter.
- **No clock bounds a call:** the manifest declares no span and the tool host keeps none, so a call ends when its
  work ends, fails, or its caller stops it.

## Where a transcription runs

- **On the operations machine's card only while the card is free,** and on its processor otherwise. The
  transcriber tries the card lock (「How it holds the card」) once, without waiting: where it gets it, Whisper runs
  on the card in half precision and the lock is held until the last file is heard and the model is off the card;
  where another occupant holds it, a model resting there or a claim, Whisper runs on the processor in full
  precision. A machine with no CUDA runs it on the processor.
- **On the processor it hears on four threads.**
- **The service runs one transcription at a time** (`docs/boundary-api.md`, 「Transcriptions」).
- **It asks the card master for no turn.** A transcription is short work the processor carries as well, so it
  never makes a model resting on the card give way for it and never waits in the card's line behind other work.
  While it holds the lock it is the card's one occupant as the card master's rules require, and a claim that comes
  meanwhile waits for it to end.
- **A card that runs out of memory hands the work to the processor:** where loading the model or hearing a file
  fails for want of the card's memory, the model is let go off the card, the allocator's cache emptied and the lock
  given back, and that file and every one after it are heard on the processor. The files are answered in the order
  given either way.

## A hearing is put right by what was learned

A live hearing (`POST /hearings`) is corrected by the hearing corrections (`docs/store.md`,
`voice_hearing_corrections`), read anew for each hearing, so a row written or removed takes effect on the next one.

- A row matches whatever the case, only where a word begins, over any spacing between its words. What is left of the
  word stays, a Korean particle on it fitted to the new words.
- The longer row wins, and what is written in is not matched again.
- A word heard right that is a row's `heard`, or begins with it, is rewritten too, until the row is removed.
- A transcription of a file (`POST /transcriptions`) is not corrected, since it checks spoken lines against their
  text.

## Encoding

- **A voice message is OGG/Opus.** libsndfile writes it directly, so the encoder and the speech server write that
  format with `soundfile`, and neither needs ffmpeg or sox.

## Language settings

A language's own reading rules run only where its pack is on; the packs, the files laid over them, the values of who is
speaking and where they stand are `docs/languages.md`. The script rules that put Korean words into a line run where the
Korean pack is on; elsewhere only its markup is taken off. A deployment that has no `settings.yaml` is given one
(`docs/deploy.md`, 「What a deployment does」).

## A line is spoken as a script

- **A line written for a room is markdown, and a voice reads its marks.** The engine makes the line a script for
  speaking first, mechanically; no model rewrites its words here.
  - A list item whose head is a bold title, or a title closed by a colon, is joined to what follows it as one
    sentence, the title taking its topic particle by its last syllable.
  - An item's other lines are joined to it with a space, so one item is one sentence.
  - A numbered item opens with its ordinal said as a word, as the language's reading table gives it, and a comma.
  - A paragraph opening with a line wholly in bold is joined to the lines under it the same way.
  - A table row is its cells joined by commas, its separator row dropped.
  - Bullets, heading marks, quote marks, rules, bold, italics, strike-through and link targets are dropped and their
    words kept; a picture is its description.
  - A fenced code block is not spoken at all; inline code is kept as code.
  - In a language with no reading rules only markup is taken off and no word is put in, neither an ordinal, a topic
    particle nor a line about an address: a title joins what follows it by a comma, and list numbers, inline code and
    addresses stay as written.
- **A web address is said to be attached,** never read out:
  - an address is found by the web address rule of bmo-text: it runs to the next space, Korean letter or letter of a
    writing system that parts no words with spaces (Han, kana, Thai, Lao, Khmer, Myanmar), and the
    punctuation after it and a closing bracket it did not open are the sentence's;
  - a bare address, one in angle brackets and inline code holding only an address are taken out; a link's words
    are said and its address is not; an address in brackets goes with its brackets;
  - an address a Korean particle or word is written onto is said as the reading table's word for an address, the
    particle fitted to it;
  - a colon left at the end of a line by the address after it is dropped, and a line left with no words is not
    said;
  - one sentence closes the script, however many addresses were taken out, in the line's language and politeness,
    as the reading table words it.
- **The particle after a title** is settled last, once the title's reading stands.
- **The script is a briefing's written words and what `POST /script-readings` answers,** and it is the words the
  mechanical conversion works on. The synthesiser is handed a line's spoken words, never the script itself
  (`docs/boundary-api.md`, 「The spoken words」).

### Which language a line is said in

- **A line is said in one language, whole,** and its spoken words are made and checked in it
  (`docs/boundary-api.md`, 「The spoken words」). A line is handed to its voice whole.
- **A caller that names the language decides it.** Where none is named the line's written words do, and its voice's
  language where they show none (`docs/boundary-api.md`, 「The spoken words」).
- **Where the Korean or the English pack is on, the words are counted:** each word between spaces that holds a Hangul
  letter is a Korean word, and each other word holding a Latin letter an English one. A name an item number is written
  onto (`Job#5650`, `PR#12`), and one the reading table's `item_names` lists standing a space before the number
  (`Job #5650`), counts as neither. More English words than Korean make an English line: its spoken words are English
  words, with no Korean reading of them. As many Korean words or more make a Korean line, so a Korean sentence carrying
  English names, terms or code stays Korean, its particles written onto them counting each such word as Korean.

## How names are said

- **A name's reading is one per spelling and language.** The voice name table holds a row for each (`docs/store.md`,
  `voice_name_readings`), and the packs' and files' `names` (`docs/languages.md`) stand beneath it, matched whatever
  the spelling's case. An empty reading leaves the spelling as written.
- **These are the agreed readings every line's spoken words are made with** (`docs/boundary-api.md`, 「The spoken
  words」): the mechanical conversion puts a reading into a line wherever the line's own words hold its spelling and the
  reading says the whole word (`「The mechanical conversion」`), and what it leaves is read by the caller, who writes the
  words the voice says. A spelling is held where nothing that is a letter or a figure stands before it, save a Korean
  syllable before a spelling that opens on a roman letter, and no roman letter or figure follows it, so a Korean
  particle may be written onto one; where two stand at one place the longer is taken. A spelling the line does not hold
  stands out of the line, and a reading the check refuses for its own spelling, a figure in it not said as written, is
  put into no line.
- **A reading a caller sets for a word nothing held is a row,** for the spelling the word is written with, so the same
  name is read the same way next time, by the conversion and with no model asked. What a caller writes for one line's
  context alone is its own `spoken` and writes no row. A row suits a name; a word of one character, an
  address, a path or code, an identifier, a commit hash or a digest is better left unkeyed.
- **A row is the owner's and the caller's to set:** `scripts/voice-names.ts` lists the table,
  `--set <spelling> <language>=<reading>...` writes a spelling's readings, `--remove <spelling>` takes it off, and the
  engine's routes and the hosted tool's `voice/reading_set` do the same (`docs/boundary-api.md`, 「The conversion and
  the name table」). Where the Korean pack is on a Korean reading carries no roman letter, and where the English one is,
  an English reading no Hangul.
- **A live talk listens for a name** as written and as every language says it.

## How figures are said

- **These rules say a word of figures whole, or not at all.** The mechanical conversion puts what they say into a
  line's words (`「The mechanical conversion」`); a word they cannot say whole is left for the caller to read, and never
  half-said. The check holds a line's spoken words to these rules, so a number they do not give a reading of is
  refused (`docs/boundary-api.md`, 「The spoken words」). The rules are the reading table's, kept with it.
- **The check reads the figures with the same words.** Every number of the written words is looked for in the
  spoken words in each reading the language's words give it: Sino-Korean; figure by figure, zero said either way,
  or as a name's figures are said in English; native, as a count alone; an hour on a twelve-hour clock; a decimal
  with its point said plain or tensed and carried. A number before a counter that asks a reading of its own is
  looked for in that reading alone: a native count, an hour, a month by its own word. Spoken words that say it in
  none are refused, naming the reading these rules give it where it stands. An English line's numbers are read the
  same way in English words.
- **A figure's reading the model writes wrongly is settled the way a name's is:** a row of the voice name table holds the
  spelling and its reading in a language, and every derivation applies it as it stands (`docs/store.md`). The Korean
  pack's `names` hold the months and days of a date, so a month and its counter are read as one word every time.
- **What it reads:** a figure with the marks it is written with (`#`, a thousands comma, a decimal point, a colon, a
  slash, a tilde, `%`, a currency sign), not a figure written together with roman letters, which is the name's, and
  not a figure inside code. A point, comma or colon closing a figure is the sentence's.
- **A figure nothing asks a reading of is said in Sino-Korean,** the default reading: one of one or two digits with no
  counter or mark, and a figure only spaces away from a roman word with no counter. The check takes a caller's other
  right readings of it. Before the item word, a figure of one or two digits is a count of times or an item number as
  the sentence means: it is said as the item number and left too, with both readings.
- **How each is said** is the reading table's (`data/packs/ko.yaml`, `script`): whole numbers in Sino-Korean grouped by
  ten-thousands; an item number with its counter; a count before a native counter in native Korean up to 99; a
  day (`일` written onto its figure) in Sino-Korean; a month by its own words; a decimal as its whole part and its figures one by one, three parts or more as a version;
  a fraction; a date year first; an hour native from 1 to 12 and Sino-Korean otherwise; a clock time; a ratio; a
  range; percent, degrees, currency and a leading minus. A counter is a word of its own, and the particle after a
  figure follows its reading.
- **What is said in one breath is written as one word,** because a voice pauses at every space. A figure with its
  counter or its unit is one run, the counter written onto it with no space before it (`여섯건`, `육십일퍼센트`,
  `오천원`). A decimal and a version of two or three parts is one run, its point tensed and the final consonant of
  the tensed point carried onto the figure after it (`구십구쩌모`). Letter names of a run that is no word run
  together the same way, a final consonant carried onto the name after it (`브이에레렘`).
- **A number too long for one breath is broken,** and broken in one place only: a whole number of four digits or
  more stands as two runs with one space between them, its hundreds with what stands before them and its tens and
  ones after, the counter or unit written onto the last of them (`사천사백 이십구번`, `만이천삼백 사십오개`). A
  number of one group of four or fewer digits is one run. The parts of a date and of a clock time are each a run of
  their own with a space between them, as the reading table's templates write them, and are broken no further.
- **Every mark a figure is written with is said or left out, and never echoed.** A mark the reading table gives a
  word for is said in that word; a mark it gives none for makes the whole run one the rules cannot say, and the run
  is then left as written rather than said with the mark standing in it. `#` before a number is a mark with a
  reading of its own, as `%` is: its counter word is said once, and where the line already writes that counter
  after the number, or the word before it makes a second one wrong, it is not said twice. Nothing else is added by
  the mark.
- **The letter names a run that is no word is said by are the reading table's** (`data/packs/ko.yaml`), one
  for each roman letter; a figure in such a run is said by its own word. The table also shows the model the runs it
  is to write as they sound.
- **An identifier that is no word is said by its first four characters alone** — a run of hexadecimal characters as
  long as an abbreviated commit hash and holding a figure, which names one commit or one digest. The four are said
  as one run, each by its letter name or its figure word, and the rest of the run is left out; the word beside it
  that says what it is stays. In an English line an identifier is left for the caller, as its figures are.
- **One rule reads a figure where several readings are right** (the default reading above). A figure of three digits
  or more, or one a counter, a unit, a point, a colon, a slash, a tilde, a sign, a thousands comma or `#` decides, has
  one reading. A figure written onto a name belongs to that name and is left for the caller.

## The mechanical conversion

- **Its rules are Korean's and English's.** A line of any other language is read the one way of every language, and
  so are the numbers and replacements the English rules leave (`docs/boundary-api.md`, 「The reading of every
  language」).
- **It takes the line's laughter and crying out first** (「Written laughter and crying」), each a change that says
  nothing, told by its own rule, `laughter`.
- **What it takes and what it gives back:** the written words of a line, the language it is said in and the rows of
  the voice name table and the packs' names. It gives the converted line, every word it changed with the words it put in and the rule that said
  them, and every word it left with the reason it left it. Code does all of it; no model is asked, and nothing here
  speaks a line.
- **It is the second of the stages a line goes through on its way to a voice:** the words as they were written, this
  conversion, and the caller's own `spoken` where it writes one (`docs/boundary-api.md`, 「The spoken words」). Every
  road a line is spoken on runs it: a synthesis's and a briefing's, each on the words it takes in, a line an earlier
  process left, on the words its row keeps, and a caller's own `spoken`, which is held to the check against what the
  conversion made of its written words. The rows it
  reads are the whole table, read once for the line, and what it gave stands with the row
  (`docs/store.md`, `voice_syntheses`).
- **Where words part.** At white space; at round brackets, quotation marks and the middle dot; at a comma that is
  not between figures; at a dot that is not between roman letters or figures and opens no decimal; and where a roman
  letter or `#` is written straight onto a Korean syllable. A pair of square brackets parts words and is left out of
  the converted line where nothing, a Korean word or a mark of the sentence stands outside it. What lies between two
  spaces is never parted where it holds a slash, a backslash, a backtick, `_`, `=`, `@`, `<`, `>`, `{`, `}`, `|`, a
  call's empty brackets or code the script marks. A figure and the counter after it, and a name's figures, are read
  across none of these marks, and a particle left alone behind a closing mark follows the reading before it.
- **A row is put in only where it says a whole word.** A word is what stands of the line between two such partings,
  and every run of them one spelling runs across, since a row is keyed to a spelling that may itself hold a space. The
  spelling must fill the word, matched without regard to case as the table is keyed, the longer spelling winning where
  two stand at one place; the sentence's own punctuation at either end is not the word's to say, and the line's own
  letters written onto the word stand on as written, a particle among them. Where a row says only part of a word
  nothing is put in there and the word is left: the conversion never writes a reading into half a word, and never
  leaves a mark of the word it broke standing between the parts of what it said.
- **An item number written onto a name is a word of its own:** two or more roman letters, then `#` and figures that
  no roman letter or slash follows. A number read is said one space after the name; one left stays attached. A table
  spelling running across the `#` makes the two one word again.
- **The name before an item number is said by the reading table's `item_names`** in a Korean line, ahead of any row
  for the same spelling; anywhere else the row says it.
- **A reading is put in as the row writes it,** spaces and all, so a name the table says in two runs is said in two
  runs with the pause where the row has it. The owner's row is the first word (`scripts/voice-names.ts`), and a row
  whose reading the check refuses for its own spelling is no reading to put in.
- **The particle after a name follows the reading put in,** not the spelling it replaced: the form that fits the
  reading's last syllable stands in place of the one the line wrote, of each pair the reading table gives
  (`data/packs/ko.yaml`). It is a change of its own, told by its own rule.
- **A word of figures the engine's rules settle is said by them,** in the runs one breath asks, and an identifier
  that is no word is said by its first four characters (`「How figures are said」`). What they do not settle they leave
  as written: a figure written onto a name belongs to that name. In an English line the table's English readings are put in
  and its figures are left for the caller to read in English, save an item number written onto a name or following a
  word of `item_names`: it is said in English words without its `#`, and the name before it as its row says it, or as
  written where no English reading is given.
- **Where more than one reading is right, the word is left and none is guessed.** Two rows keyed to one spelling with
  different readings give more than one reading at that place, and the conversion takes neither: which is right is
  the line's to say, and a row is read the same way in every line.
- **Every word it leaves stays in the converted line exactly as the line wrote it,** once, and is named once in the
  list of what was left, save a figure left with two readings (`「How figures are said」`). Nothing is copied, nothing is said twice, and nothing left is answered with a part of itself.
- **What it leaves, and why,** is one of: no row of the table and no rule here says how the word is read; the row
  that holds it says nothing in the language the line is said in; the row's own reading is one the check refuses;
  more than one reading is right; a row says only part of the word; or the word holds a mark nothing here says how to
  read, which is one of an address, a path, code or markup written with, one written between the parts of a word
  where a voice would pause, or the script's own mark of code, since code is said for what it names and never letter
  by letter. The reason is what a caller reads a line's conversion by, so a word the code settled is never opened again.
- **A line is spoken on the converted words** whatever the conversion left: where the caller wrote no `spoken`, no model
  is asked and nothing is held for the line (`docs/boundary-api.md`, 「How the engine derives the spoken words」). A
  line it changed nothing in and left nothing in reaches its voice saying its written words as they stand. What it left
  stands in the line as written, and the caller that reads the conversion (`POST /spoken-conversions`, the hosted
  tool's `voice/convert`) writes those words as the ear says them in `spoken` before it sends.
- **A word of two or more capital roman letters the table holds no row for is said by the names of its letters** in a
  Korean line, with a particle written directly after it fitted to the last letter's reading: `PR을` is said 피알을.
  A row of the table wins over the rule, so `BMO` is 비모 and never the letters' names. A word with a small letter, a
  figure or a mark inside it, or a mark between the letters and a particle, is no such abbreviation and is left as
  written. The change is told by its own rule, `letters`.

## Written laughter and crying

Laughter and crying written in a line are read by people and never said by a voice. The line's `text` keeps them; the
words the voice is handed, a caller's own `spoken` among them, do not.

- **Where the caller names them** (`laughs`, `cries`, either one, empty too), exactly the named words are taken out,
  the longest first. A named word that is part of a longer word of a script that parts its words with spaces stays. A
  run of one Korean letter is taken whole.
- **Where the caller names none,** only a shape tells them, in any language: one Korean letter twice or more in a
  row, and a word of letters, not all capitals, that is a unit of one to three letters three times or more.
- **What held them is tidied:** the spaces, commas and brackets around them, and a sentence left with no letter or
  figure goes whole.
- **A line of which nothing is left is not said** (`docs/boundary-api.md`, 「The spoken words」), except that a voice
  that laughs (「The voices」) laughs one whose caller named laughter in it: its spoken words are the mark of laughter,
  the private-use character `U+E020`. A line of crying alone, a line a registered service says and a speech stream are
  never laughed, and a laughed line is heard with no alert. The mark in a line's own words is taken out as laughter is.

## The voices

- **A speech API's voice is a declaration.** Its folder under the voices folder holds `voice.toml` and no weights, with
  `engine = "openai-speech"` and a `[speech]` table: `address`, the API's base address, `model` and `voice`, as the
  API knows them, `key_file?`, the file under the data root's `env/` whose key is sent as the bearer, and `laughs?`,
  false where absent: whether the voice laughs where its API is handed the mark of laughter (「Written laughter and
  crying」).
- **A speech API's voice may name alert sounds** in an `[alerts]` table of its `voice.toml`: each a name of the user's
  choosing with a WAV file, a path from the folder, as `done = "alerts/done.wav"`. A file is read for every line that
  asks it, at 8 to 192 kHz, and lasts 2 seconds and holds 4 MiB at most. It is a regular file inside the folder: a
  path that is absolute or holds `..`, and a link that leads out of the folder, give none. The engine ships none, and
  `scripts/voice-install.ts` carries `voice.toml` alone, so the user puts the files into the voice's folder under the
  voices folder. A file that is missing, does not read, is silent or breaks these bounds is left out and told in the
  journal. A voice with no such table gives no alert and tells nothing.
- **A voice may name waiting sounds** in a `[waiting]` table of its `voice.toml`, each a name with a WAV file, under
  the bounds of an alert's file. They are handed out as they are (`docs/boundary-api.md`, 「Voices」) and never joined
  into a line. The engine ships none, and the user puts them into the voice's folder.
- **The voices table says which one speaks** (`docs/store.md`): one row per voice, at most one current. The current
  voice is the chat agent's where its registration names none.
- **No served voice takes a continuation prompt.** The prompt columns stand only on the retired VoxCPM2 rows.
- **A voice joins by name:** `scripts/voice-install.ts --add <name> --checkpoint <dir>` copies its folder's
  `voice.toml` under the voices folder and adds a row, the current one where the table held none and not current
  otherwise. A folder whose `voice.toml` names an engine the policy does not is refused, as is one whose `[speech]`
  table names no `address`, `model` or `voice`. Listed with no flag, the script shows every voice, marks the current
  one and says which are retired. **Switching is one command:** `--use <name>` makes that row the one current, and a
  retired row is refused.

## Where the weights live

- **The voices stand under the data root's `voice/voices/`** (`weights/checkpoints.toml`), outside every checkout and
  carried by the deployment's backup. A speech API's voice is its `voice.toml` and its alert sounds; a retired voice keeps what it
  was installed with.
- **The speech server's voices stand under `voice/speech-voices/`** there, the record every voice node's copy is
  pushed from (「The speech server」).
- **The models the speech server reads and converts with** are fetched on each node by its `setup`.

## The voice nodes

### Where they run

- **On every node of the voice node list,** `voice_nodes` (`docs/store.md`), as the user unit
  `bmo-voice-speech.service` with the same voices, so any of them speaks a line exactly as another would
  (「The speech server」). Lingering is on for the account, so the unit starts with the machine.
- **`voice` stands on as many nodes as its placement names:** its declaration, `weights/voice.card.toml`, spreads it
  over several (`spread` `many`). It does not stand alone, and its priority, 40, is below every service that does on
  the lab's GPU nodes, so it joins the reservation of whatever node it is placed on, named there after the services
  that reserve it, and shares the card with them by its tier (「Which node speaks a line」). The nodes themselves are
  named only in the card master's placement, never here.
- **The list is the card master's to change,** through the voice's adapter: the card master's `place voice --to <node>`
  and `remove voice --from <node>`. A node taken off keeps its installation, its server stopped; putting it
  back is all it takes to speak there again. An empty list places `voice` nowhere, and a forwarded line fails.
- **A node whose reservation does not name `voice` is never a voice node:** named on the list all the same, it is
  out of reach.

### Which node speaks a line

- **The card master says which node speaks a line** (`docs/boundary-api.md`, 「The voice servers and the
  card」): every line the speech API forwards asks it for one card of `voice`, naming no node, and is spoken by the
  speech server on the node of the card granted. The master grants a card where `voice` stands with no demand on it
  and holds one demand on a card at a time, so lines set off together are spoken side by side where `voice` stands on
  several nodes, and one after another where it stands on one.
- **The card is held for the whole of the line** and given back as the line ends, spoken or failed, or as its caller
  goes.
- **Waiting for a card has no end but its grant or the caller going:** in the line behind the demands asked before it,
  while every card of `voice` is in use or held by a claim or a lower tier, or while the master is not reached.
- **The node is reached through its own shell,** `ssh` for an ssh node and the hub's exec for a hub node, as the node
  service's target gives it (`docs/boundary-api.md`, 「The speech API」).
- **A granted node out of reach fails the line at once,** naming the node and what it met. It is not spoken elsewhere
  instead: a line quietly spoken elsewhere would hide the fault.

## The speech server

- **It is a speech API in the shape of OpenAI's,** `synth/voice-speech.py`, whose one speaking model is
  `supertonic-rvc`: Supertonic 3 reads the line in one of its built-in voices and Applio's RVC v2 converter gives it an
  installed voice's timbre, and a voice with a `[reading]` table is spoken by the reader alone (「A reading voice」). It
  also hears a spoken utterance with Qwen3-ASR-1.7B. The engine's speech API forwards every model to it
  (`docs/boundary-api.md`, 「The speech API」), and any
  client of that shape may call it.
- **It listens on the address `[speech_server]` names,** on each voice node's loopback, over plain HTTP, and is
  reached only through that node's shell: the engine and the scripts ask it from the node. Every call
  carries its token as the bearer: the one in `voice/speech.token` under the data root, made the first time the
  scripts want it, of which `push` leaves the node its own copy, `~/.config/bmo-voice/speech.token`.

| Route | What it answers |
|---|---|
| `POST /v1/audio/speech` with `model`, `voice`, `input`, `response_format?`, `passage?`, `language?`, `live?` | the line as one chunked stream, each piece out as it is made: `opus`, the default, an unbroken OGG/Opus stream at 48 kHz (`audio/ogg`); `pcm` mono 16-bit little-endian samples at 24 kHz (`audio/pcm`); the `Speech-Timing` header carries the first piece's stage times and device as JSON |
| `POST /v1/audio/transcriptions?language=<code>&prefix=<text>&heard=<code>&names=<name,...>&spoken=<code>` with a body of at most 10 MiB: a WAV, or as `application/json` `{audio, lines, before?}` | `{text, seconds, language?, languageSure?, wordsLikely?, languageClear?, timings: {hearMs, device}}`: what was heard, the sound's length, the English name of the language it was heard in, whether that name can be relied on and what the hearing took; `language` left out is named by the model; a sound none of whose 30 ms frames is louder than -55 dBFS answers an empty `text` with no model asked (`device` `none`) |
| `POST /v1/audio/alignments` with `audio`, a WAV or an OGG/Opus in base64, and `units`, the words said in it | `{marks: [{text, start_ms, end_ms}]}`, a mark a unit; 422 `unreadable-sound` or 503 `aligner-away` |
| `GET /v1/models` | the list, `supertonic-rvc` alone |
| `GET /v1/voices` | `voices`, the installed voices' names |
| `GET` and `POST /v1/card` with `use` | whether the card may be used, read and set; a ban is answered once the card stands empty. The `GET` also answers `reader`: `preparing` while the reader gets onto the card or a line waits for a voice's weights to be made, `prepared`, `failed`, or null where no reader is to stand |

- **Words are timed by Qwen3-ForcedAligner on the processor** (`synth/aligner.py`, its model in the child
  `synth/voice-aligner.py` at the lowest priority), so no hearing or line waits on it. The child stands from the
  server's start with its libraries loaded (about 0.9 GB); the model is loaded at the first alignment, and a child
  left alone for 10 minutes is ended and replaced, which gives the model's memory back. The model computes in bfloat16
  where the processor has its instructions and in float32 elsewhere; in float32 a loaded child holds about 4.5 to 5
  GB, and up to 9 GB for a sound near 5 minutes. Where memory runs out, the child is the first ended and the server
  stands on, the request answered `aligner-away`. Where the model is unsure of a word, the time is shared over the
  sounding stretches between the sure ones by count of characters, so a pause holds no word; where it is unsure of the
  line, or the sound is over 5 minutes, every word is shared so. The two thresholds stand in `synth/speech.toml`.
- **Without a `language` the model names the one it hears** at the start of its answer, so words are written in the
  language spoken, any it can name. A sound it names none for, heard alone, answers an empty `text`. A `language` given
  fixes it.
- **A short sound's language is weighed against what was said before.** Where the lines and names name another than
  the sound alone does, a sound under 1.6 s is written in theirs, and a longer one in its own where that name stands
  clearly above the next. A sound over 3 s takes its own. Where `spoken`, the language the speaker was last surely
  heard in, is given, it is written in before theirs, and in theirs' place where they name none. `spoken` beside a
  `language` is refused.
- **`languageClear` is told of a short sound heard after lines or names that is surely in another language than
  `spoken`:** whether its name's log probability after that context stands 2.0 above `spoken`'s.
- **What the speaker last said may keep a short sound in `spoken`.** The body's `before` is `{audio, text}`, a WAV of up
  to 5 s and the up to 200 characters said in it, taken with `spoken` alone, kept and journalled nowhere. Where both
  hearings name one other language than `spoken`, not clearly, the sound is written in `spoken` too, and that answer is
  taken, as `spoken` and sure, where the two sounds heard as one give it at least even odds, its end included, of being
  what goes on from `text`, written on with a space or without. An answer that differs from it in letter case,
  punctuation and spacing alone stands as it is.
- **`wordsLikely` is told of a sound of up to 3 s heard after lines or names whose language is unsure:** whether the
  answer made without them is likely token for token, its end included, by the threshold of `synth/speech.toml`, and
  the answer made after them holds the same words, letter case, punctuation and spacing aside. A likely one is the
  text.
- **`languageSure` is true** where the query named the language, where the sound alone and after the context name the
  same one, and otherwise only where the sound's own naming is strong, its seconds counted as 4 at most. A sound over
  3 s is sure as well where the naming is fair and the answered words are likely.
- **A sound of up to 3 s is heard from its start.** A longer one goes on from its `prefix`: given `language`, always;
  given `heard`, unless another language's name now stands clearly above the rest, and then from its start. A caller
  that keeps what it heard of a sound's start sends back the answer's `language` as `heard`. A `prefix` with neither,
  and a `heard` without a `prefix` or beside a `language`, are refused.
- **A sound of up to 3 s is heard after what was said before it.** The JSON body carries the WAV in base64 as
  `audio` and up to 3 lines of up to 200 characters as `lines`, kept and journalled nowhere. The model's answer after
  them, and after the `names` asked for, is taken only where the sound bears it: its answer without them is weighed
  against it.
- **A sound of up to 3 s with no words in it answers an empty `text`:** the model makes its answer hardly likelier
  than ending at once, weighed from where the words start.
- **A refusal is `{"error": {"code", "message"}}`:** `unauthorized` (401), `bad-request` (400), `unknown-model`
  (400), `unsupported-format` (400), `unsayable-input` (400, characters Supertonic reads none of), `unspoken-language` (400, a language no engine of the voice reads),
  `voice-not-installed` (404), `speaking-failed` (500), `hearing-failed` (500) and `reader-away` (503, the reader made
  nothing of a line that only it can speak).
- **`language`** is two or three letters, or `und`, sent with every line. A converted voice's line is read by Supertonic where its package lists the language, `und`
  as an unknown language, and is `unspoken-language` otherwise; a voice with a `[reading]` table hands any line to the
  reader. The languages of both engines are listed in `synth/speech.toml`.
- **A voice the reader alone speaks** is a folder whose `voice.toml` names `engine = "s2-pro"` and holds a
  `[reading]` table, beside `reference.wav` and, where it has an adapter, `adapter.safetensors`. It has no converter's
  model and takes no `[effect]`.
- **A converted voice is installed by name,** a folder holding the RVC `model.pth`, its `model.index` and `voice.toml`:
  `engine = "supertonic-rvc"`, `base_voice` (the Supertonic voice that reads), `language` (the language Supertonic
  reads in), `f0_median_hz` (the median pitch of the voice), `index_rate` and `protect` (RVC's own), and optionally `speed`
  (Supertonic's reading speed, 0.7 to 2.0, 1.05 where left out) and `intonation` (the factor the read's pitch movement
  is widened by, above 0 and 3 at most, 1 where left out). The folders are
  read at every call, so an installed or replaced voice is spoken in from the next line on.
- **A voice with a `[reading]` table is never spoken in another voice** (「A reading voice」): it takes no converter,
  whatever its folder holds.
- **A voice's `voice.toml` may hold two more tables,** each given whole; a value out of its range leaves the folder
  no voice. `[reading]` is how Fish S2-Pro reads after the folder's `reference.wav`, with the adapter `lora.pt` where
  one stands: `reference_words` (what the clip says), `temperature` and `top_p` (0.1 to 1.0), `breaths` (true or false),
  `gain_db` (-24 to 24), and optionally `speed` (0.7 to 1.5) and `pauses` (0.1 to 1.0), the line's pace, each 1 where
  left out (「The reader」), and `names`, a list of `{written, latin, other, address}` respelling a name
  for the reading only (`latin` in a sentence of Latin letters, `other` elsewhere; `address` only where punctuation sets
  the name off). `[effect]` is a filter laid over the speech: `filter` (an ffmpeg filter graph),
  `delay_ms` and `hold_ms` (0 to 500), `gain_db` (-24 to 24), and `low_db` below `high_db` (-90 to 0). The present
  keys and both `model` files stay required.
- **The data root's `voice/speech-voices/` is the record of the voices** (`weights/checkpoints.toml`), and each voice
  node's `bmo-voice/speech-voices/` a copy of it: a push packs the folder whole and unpacks it beside the node's,
  which then takes the directory's place, so a voice the data root no longer holds is gone from the node. A pack that
  does not unpack leaves the node's voices as they stood.
- **A line is read in pieces of whole sentences,** cut after its end marks (a full-width one with no space after it
  too) and line breaks, though not after a
  full stop the sentence carries on from (a letter with a case before it, then a small letter, or a capital after a
  letter that stands alone), and joined again with a space up to 60 characters in the first piece and 120 in each
  later one, since Supertonic ends every read on an abruptly cut syllable. A sentence longer than 120 characters is
  cut at its spaces into parts, and a first sentence past 60 characters is cut at its last comma within that, so the
  first sound waits on a short piece alone. Each piece is read at the voice's `speed`, its pitch movement is widened
  about its median by `intonation`, and it is then shifted by the whole semitones, an octave at most either way, that
  bring its median pitch to the voice's `f0_median_hz`. Each converted piece has its silent start and end cut, at 40
  dB below its own peak, is brought to one level on its own (「What the sound carries」), and the pieces are joined with
  a pause of a quarter of a second.
- **The models stand up once, when the server starts,** and stay: Supertonic on the processor at four threads, and
  the Applio converter's processor copy, both warmed onto the first installed voice that is converted, and the hearing
  model, Qwen3-ASR-1.7B, in two copies, the
  processor's and the card's, the latter with its copy in host memory. While the node's card turn is held
  the hearing model's card copy stands on the card, and beside it, where a voice is converted, a card copy of the
  converter and Supertonic's card sessions, which one long-lived thread builds, runs and drops at every handover: an
  utterance is heard there where that copy stands and on the processor otherwise, one the card has no room for among them. A piece
  is read and converted there where they stand ready and on the processor otherwise, a conversion alone waiting while a held card's weights get
  there, and a step the card runs out of
  memory over is done on the processor for that piece alone. The converter's and the hearing model's
  card copies each keep one copy in host memory, made once and held while they stand on the card too: a card let go drops
  what is on the card alone, so they come back without being read again and the process's memory does not grow with each
  handover. One piece is made at a time, the lines in hand taking turns as the reader's do
  (「The reader」), so a line's first sound waits on its own first piece. The line's words are never logged; its whole time,
  piece count and devices go to the journal.
- **The answer streams as it is made,** its OGG pages held 100 ms at most (libsndfile's OGG page latency). The
  whole line is read through before its first byte, so an unsayable line is a refusal and never a cut stream; a
  failure after the first byte, or a caller that goes away, leaves the stream unterminated.
- **The card turn** (`synth/card_turn.py`) asks the node's card queue over HTTP (its ticket routes, the port `CARD_TURN_PORT` names) and takes the lock (「How it holds the card」) only
  once a turn is given; it asks each piece, and each utterance heard on the card, whether the turn carries on, rests between lines with its weights on the
  card and one ask kept open, lets go when told, and comes back to the seat with a `rest: true` ticket. At the server's start it asks one normal ticket and rests once the
  weights stand. A ticket is
  asked without a `need` and names the server's process, so the queue ends it once that process is gone. Where no queue
  answers, the lock is taken as it comes. Asked to stop by `SIGTERM`, the server takes its weights off, gives its ticket
  back and ends, after 10 s at most.
- **Its environment** is `bmo-voice/applio/`, Applio checked out at the commit `synth/speech.toml` pins with its
  virtual environment inside, which also holds the Supertonic package that file pins and, in place of the runtime
  that package asks for, the `onnxruntime-gpu` it pins; Supertonic's model stands in
  `bmo-voice/supertonic/`. While a voice has a `[reading]` table the node also holds the reader's environment,
  fish-speech at the commit `synth/speech.toml` pins with torchao added, in `bmo-voice/fish-speech/`, and Fish
  S2-Pro's weights in `bmo-voice/s2-pro/`.
- **`scripts/voice-speech.ts` builds, feeds and places it,** each verb on every node of the voice node list side by
  side, or on the one `--node` names, each output line naming its node; a node that fails is said and the others
  finish.
  - `setup` builds the environment and fetches the models, apart on the node, its output in
    `bmo-voice/speech-setup.log`; the build is waited for until it writes its exit, or until its process has gone
    without one, which fails the setup. A setup that ended well leaves the digest of its steps in
    `bmo-voice/speech-environment` and empties the push stamp. The reader's environment is built after it the same way
    (`reader-setup.log`, `bmo-voice/reader-environment`), each weight file carried from this machine's Hugging Face
    cache where the node's copy is missing or differs.
  - `push` copies the server's files (`voice-speech.py`, the `card_turn.py`, `level.py` and `intonation.py` it
    imports and the reader's), the voices and the token, writes the unit, restarts it, waits until it answers on
    its node and leaves the stamp `bmo-voice/speech-pushed`.
  - `restart` restarts the unit and waits as `push` does; `stop` stops it. A stop of a running server may take up to
    10 s while the server empties the card.
  - The unit refuses a bare `systemctl restart` or `stop`; the script lifts that for its one command. Before it
    restarts or stops a running server (`restart`, `stop`, `push`, `sync`, `lay`, `install`, `adapter uninstall`) it
    asks the receiver whether a live talk stands, and refuses where one does or where that cannot be told. All but
    `adapter` take `--urgent '<why>'`, which goes ahead without asking and writes why into the node's journal.
  - `lay` builds each environment the node lacks, left half built or holds under another digest, then compares the
    stamp the node holds with what a push would leave, which counts the server's share and the voices apart: where the
    voices alone differ it replaces the node's voices folder and restarts nothing, and where anything of the server's
    differs it pushes.
  - `push`, `sync`, `lay` and `install` end a node's work only once its server's `GET /v1/card` says the reader is
    `prepared` or that none is to stand; a `failed` reader, or one `preparing` for 10 minutes, fails the node. The
    stamp is left as soon as the server answers. `adapter install` does not wait, nor does a verb given `--no-wait`, as
    the service gives the `lay` it runs for a changed voice.
  - `sync` first stops and disables a Fish S2-Pro server's unit `bmo-voice-server.service` where the node still
    carries one, its files left, then does as `lay`. Every deployment runs it once the service answers
    (`docs/deploy.md`).
  - `export <name> --to <folder>` writes a voice with a `[reading]` table as one a repository carries: its
    `reference.wav`, its `adapter.safetensors`, or its `lora.pt` turned into one in the Applio environment of a voice
    node (`synth/adapter_export.py`), and a `voice.toml` draft whose description, source and license its maker fills in.
  - `install <name> --from <folder>` keeps a voice's files in the data root's folder, a converted voice's or those of
    a voice the reader alone speaks (`voice.toml` with its `[reading]` table, `reference.wav`, and
    `adapter.safetensors` where it has one), builds on each node what it lacks as `sync` does, pushes and asks each server to list the name; `voices` and `health` ask the running servers;
    `nodes` shows the list.
  - `adapter` answers the card master: `install` puts the node last on the list, runs `sync` on it, enables its unit
    and asks the server for its models; `uninstall` takes it off the list and stops and disables its unit, keeping its
    installation; `start` brings the unit up and allows the card back, and `stop` bans the card and leaves the unit
    standing — the voice yields its card by its process (the card master's docs/placement.md, 「Yielding by the
    process」) — while `health` answers `stopped` as long as the card stands banned; `placed` reads the list.
- **The unit** declares the server to the node's card master as `BMO_CARD_SERVICE=voice`.
- **What it takes of a card:** the converter's copy and the card sessions take about 2.1 GB of the card together and
  stand there only while the turn is held; the hearing model's card copy adds about 3.9 GB. The hearing model's two copies take about
  12 GB of the node's memory, on the card or off it, and the converter's host copy is held beside them. The card
  declaration (`weights/voice.card.toml`) asks 1 MiB and yields by its `process`:
  the server hears, and speaks a converted voice, on the processor where no turn comes, so its demands are never queued
  behind the card's free memory, and the master stops and starts it through the adapter rather than unloading units it does not have.

### A reading voice

A voice with a `[reading]` table is spoken by the reader alone. The server puts the reader on the card with its turn
(through `synth/narrator.py`) and parks when the card is let go, the lines in hand going on when it returns. Each line is one
stream as the reader makes it. A line, `pcm` or `opus`, waits up to 600 s for the reader and is `reader-away` where
the reader makes nothing of it, at once where the card is banned, the node has no place for the server or the server has
no reader. A load under way is finished before the card is handed on, and ended after 300 s. While lines that have made
no sound wait, the card is asked about with the longest of their waits. The reader is put up with
the card for the voice of a waiting line, else for the default voice: the one `[speech_server].default_voice` names,
and where none of the reading voices is so named, one of the engine `supertonic-rvc` ahead of one of `s2-pro`. With no
line in hand the server returns the reader to the default voice `[speech_server].default_voice_after_seconds` seconds,
20 where none is named, after the last line, where another voice was said since it last stood; and at once where the
reading voices or their adapters on the node differ from those it was told of. The converter leaves the card once the reader stands, and the card hearer stays on it. A line that is the mark of
laughter (「Written laughter and crying」) is the reader's in the same way, and is `reader-away` for a voice with no
`[reading]` table.

### The reader

A request's `passage` names the answer its line is a sentence of. `synth/voice-reader.py` reads a voice's lines with Fish S2-Pro as a child of the speech server, in the reader's
environment, told over its standard input when it may use the card; its adapter is folded in, the slow model
quantized to int4 and the fast one to int8. An `adapter.safetensors` is read as safetensors alone and holds nothing
but `lora_A` and `lora_B` pairs of the slow model's layers, of rank 64 at most, with a finite `scale` in its metadata.
A change of voice keeps the model, the codec and the compiled frame step: where the two fold another adapter the new
one's weights are written into the standing model a layer at a time, and each voice's clip is encoded once. What it
works out without torch is `synth/reading.py`, and `synth/stray.py` judges its sound.

- **A line is read in bundles of whole sentences,** 600 characters at most, each carrying on from the last 10 s of the
  one before; a full stop the sentence carries on from ends none. With `breaths`, a sentence is breathed in before once 20
  characters (40 where its letters are mostly not full-width) have been said since the last breath. Square brackets in a line are taken out.
- **A line that is the mark of laughter** (`U+E020`, the whole line) is read as a laugh, `[laughing] 하하하하하`, carrying
  nothing of its passage on and with no breath.
- **The sound streams** in blocks of 4 frames (0.19 s) until a line has sent 0.5 s and of 11 (0.51 s) from then on, the
  codec decoding each on the 8 frames before it; the opening silence of a line that carries nothing on is cut and its
  first 0.2 s of audible sound leave together.
- **A bundle that ends with nothing audible is read again,** 3 times at most, its end barred until something is heard.
- **A voice's pace is laid on the sound last,** after it is judged and before its length counts for the lines' turns
  (`synth/pace.py`). Of each pause, a stretch 35 dB under the loudness speech is held against, the first 0.2 s stay
  and `pauses` of the rest, the 30 ms before the next sound whole; then the sound runs `speed` times as fast at the same
  pitch. Where both are 1 the sound goes out as it was made. Both shorten a line, and a voice whose two together
  shorten it more than about 1.8 times can run dry in a live talk.
- **No stray sound goes out.** Before the effect, the sound is judged against the pitch and loudness of the last 6 s of
  the answer's speech, the clip's until 0.5 s of it is heard, and a breath against the clip's pitch too: a breath that rings like a voice, a breath too long or too
  loud and a syllable far above the voice are held and their frames read again, three times at one place at most and
  fewer where the line would run dry meanwhile. A breath
  still stray then goes out as a pause of its length, and a syllable in the lowest of its readings. A laugh is not judged.
- **Lines take turns** a block at a time among those carried on (below), one with no sound yet first and then the one
  with the least sound ahead. A sentence of the same
  answer is a further turn of one conversation, read after the one before it; the last four answers are carried.
- **A live talk's playing line is made first.** A request's `live` is `{talk, line, ahead_of}`, each name 1 to 64
  characters: the talk plays its lines in the order their names first came, a new one going before those named in
  `ahead_of`, and the earliest line in hand has the talk's turn. A turn line with no sound goes first, then any line that
  has waited 10 s for its first sound, then a turn line less than 3 s ahead of its playing, unless the other lines have
  had nothing for 5 s. A speech stream that names a passage is such a line, the passage its talk (`docs/boundary-api.md`,
  「The speech API」).
- **Lines are made one at a time unless the settings say more.** `[speech_server].lines_at_once`, 1 where none is named
  and refused below 1, reaches each engine as `--lines-at-once`: the number of lines it carries on past their first
  sound, which every line gets as above. The talks' turn lines are carried on whatever their number, then the others in
  the order they came, a talk's in the order they are played; the rest stand in line, each getting sound again once it has
  had none for 180 s, so that no caller gives it up as silent. A line of no talk that turn lines keep standing gets
  sound every 5 s.
- **Voices' weights are kept ready in host memory,** pinned, for up to `[speech_server].voices_ready` adapters, 2
  where none is named and refused below 1: the default voice's first, then those used last. With one adapter or a
  number of 1 none is kept. They are made a layer at a time while no line or command waits. A voice with a copy changes
  in a few seconds at most; one without has its weights made from the checkpoint, the reader meanwhile answering
  `preparing`, so any number of voices is spoken.
- **6 GiB of the node's memory is left available** (`MemAvailable`): a copy is made only where that much stays after
  it, and the least recently used goes where less is left.
- **Leaving the card** keeps the weights and every line in host memory, and coming back refills the same storage, so the
  compiled frame step stands; compiled kernels are kept in `bmo-voice/compiled`.

### How it holds the card

- **The card lock is `~/.gpu.lock`,** held under `flock` by every service that puts work on the card; it goes with
  the process, so a process that falls over never leaves the card locked.

## What the sound carries

- **Nothing is laid over a voice but the effect it asks for itself** (a reading voice's `[effect]`, on its speech
  alone). Otherwise what changes is the rate and the level: a sentence converted at the RVC voice's own rate is resampled to 48 kHz, band-limited,
  since OGG/Opus is written at that rate, and a gain and a peak limiter set the level.
- **The speech server speaks every piece at one level** (`synth/level.py`): -16 LUFS integrated loudness
  (ITU-R BS.1770), raised by 24 dB at most, its sample peaks held at -2 dBFS by a look-ahead limiter.
- **An alert is as loud as the speech it is heard with** (`src/speech/alerts.rs`): the one opening a line as the
  speech after it, a later one as the last ten seconds before it, by the mean level of the 50 ms windows within 20 dB
  of the loudest, its peak kept at 0.9 at most. Where that speech is silent it stands at -20 dBFS.
- **An alert opening a line waits for as little speech as tells how loud the line is:** 0.4 s of those windows at
  -35 dBFS or louder, and a second of speech at most, which a line that opens quietly or late takes.
- **What is joined rises and falls over 5 ms at each join,** so no join clicks: an alert at both its ends, the speech
  where an alert stands before or after it. The line's length is its parts', and its own first and last samples stand
  as they were spoken where no alert opens it.
- **The encoder only lowers a level:** a recording whose peak stands over 0.95 is scaled down whole rather than
  clipped, and one under it is written as it arrived.
- **A read line has one gain for its whole length,** its `[reading]` `gain_db`, under the same limiter, on the stream
  (`synth/level.py`).
- **The effect** (`synth/effect.py`) is one ffmpeg process a line. Its output is moved back by `delay_ms`, brought to
  the original's level by `gain_db` and blended in by the level of the 100 to 1000 Hz band: the original under
  `low_db`, the effect over `high_db`, held `hold_ms` to each side.
- **Length is untouched** by any of these; a read voice's `speed` and `pauses` change it in the reader
  (「The reader」).
