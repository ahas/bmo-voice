# The briefing's player

The console bundle plays voice briefings in a small player (`docs/boundary-api.md`, 「The console face」). This page
states how the tabs of one browser share one voice, and what becomes of a briefing that waits.

## What comes to the player

- **None comes where an app plays them.** A console that sets `bmo-briefing-host` (`docs/boundary-api.md`,
  「The console face」) takes the briefings itself, and the player plays the trial voice alone.
- **A briefing plays by itself** where it is a `summary` or a `speech` whose `plays` holds: from its first sound, or
  once it has ended done where the tab hears of it only then.
- **One more than half an hour old** does not come from the stream. Its age counts from its first sound, or from its end
  where the engine tells no first sound.
- **It is heard once in a browser.** The tabs agree which of them plays it, and the browser remembers for seven days,
  the newest 2,000, what it has played.
- **The stream resumes after the last event read.** Where the engine no longer keeps that place, it goes on from what
  is new, and what passed meanwhile does not come.

## One voice in one browser

Briefings standing in several tabs are heard one at a time, in the order their tabs asked. Each takes the browser's
one turn, a Web Lock, before it starts.

- **One without the turn** shows that it waits, and starts as the turn comes. A muted one takes no turn and waits for
  none. The page's own sounds and a live talk take no turn.
- **The turn goes on** 600 ms after a briefing ends, fails or is stopped, and at once where it is paused, muted or
  refused by the browser. In its own tab one played to its end stands in the player a second and a half more, and
  the next follows 600 ms after that.
- **A sound that makes no progress for five seconds gives its turn up,** and so does one whose data comes but that has
  not played on for thirty. It asks again once it can play: one ready but standing still at once where it had played
  on in that turn, and otherwise once each time its tab is shown.
- **One that has played all its data** does not start over, though its response stays open; a press plays it anew.
- **A sound that fails unpressed** ends its briefing with a notice. One that a freeze, another tab or a live talk
  delayed stays paused instead, and a press loads it again.
- **A sound cut off before its briefing's end was told,** as by an engine that starts again and speaks the line anew,
  stands paused behind whatever else waits, without a notice. Once the end is told done it plays by itself, whole and
  from its start, in the same tab. One that was paused as it was cut, one whose end is told during a live talk, and one
  more than half an hour old by then stay for a press instead. Told failed it goes with a notice, told stopped without
  one, and where no end reaches the tab it stays for a press. Where such a press gives no sound, a notice says so and
  the briefing goes behind whatever else waits again, so each of those can be pressed.
- **A sound that breaks only after its briefing's end was told done** starts over once by itself, and ends with a
  notice where it breaks again. It stays paused for a press instead where, with no press since, it was paused, another
  tab or a player taken off its page handed it over, a freeze stopped it or a live talk left it paused. One the browser
  refused, or that gave its turn up after the five or the thirty seconds above, stays for a press too, unless it was
  pressed and has given no sound since that press: that one starts over.
- **Without Web Locks,** as on a page served without HTTPS, each tab orders its own briefings alone and the tabs may
  sound over each other. A sound a freeze stopped stands paused until it is pressed.

## One tab plays

- **For a new briefing the tabs rank so:** the tab in a live talk, a tab that has a briefing of the same room, the tab
  looked at, one shown, a hidden one that has sounded, those whose briefing has stopped, hidden ones that never
  sounded, frozen ones.
- **For one another tab offers,** the tab in a live talk comes last.
- **A paused, refused or cut briefing keeps no room.** What waits behind it is offered to the other tabs, in order,
  and what none takes keeps its place. It is offered again as a tab opens, or as a free one is shown or thaws.
- **A tab that offers a briefing keeps it until another says it took it.** Where the winning tab goes, or says nothing
  for two seconds, the offering tab claims it anew.
- **A tab that freezes** gives up its turn and offers what nobody has heard. Once it thaws, what it had begun goes on
  in its turn and what no tab took plays there.
- **A tab that closes** offers what nobody has heard to the tabs left.
- **A briefing more than half an hour old,** counted the same way, is not heard by itself in a tab it is handed to: it
  stands paused behind every newer one. On a device that muted the briefings it goes by there without a sound instead,
  as its place comes up.

## The player taken off its page

The console takes the player off its page and puts it back where it finds a new release of the bundle.

- **What nobody has heard is kept on the page** for thirty seconds, where the next player claims it. The one playing
  ends.
- **With Web Locks it is offered to the other tabs as well,** and the next player claims it under the same offer.
  Without them it is kept on the page alone.
- **Both are done only for the account the player was made for,** as `bmo-console-people` names it: a console changes
  its login without loading its page again.

## A live talk

- **A briefing that comes new during a talk** goes to the tab that talks and passes there without a sound, and so does
  the rest of one that had begun.
- **One that has not begun and that the other tabs or a freeze delayed,** and what stands behind such a one, is kept
  paused until it is pressed.
- **What a line of the talk sounds here** is told to the account's other tabs as it changes; while it plays, with the
  second it stands at and the console server's time for that second.
- **A room talked in on this browser** has its spoken lines sounded by the talking page alone, a page that frames
  another among them: no tab's player starts one, and as the talk begins, those waiting go and so does the one
  standing, unless it waits for a press. One cut off stays for a press. Its summaries, and other rooms' briefings, come
  as ever.
- **A talking page holds a Web Lock of its room** until the talk is off and says the lock's name over a channel, so a
  talk is over once that name is free, also where its page went without a word. Without Web Locks no room is known as
  talked in.
- **A line of the talk itself** heard in another tab has no player. It is dropped after three seconds of waiting for
  another tab's voice, or where its sound stays away for fifteen, and an engine starting again ends it.

## Beside another app's sound

A phone stops another app's music for a sound element that plays unmuted and lasts over five seconds. A briefing is
heard by one of three ways, chosen by what the browser gives. A file a person presses to play, and a voice message,
sound on their own elements and stop the other app's sound.

| The browser | How a briefing is heard | Another app's music |
|---|---|---|
| Chromium 135 or newer on Android | the element stays muted, and a copy of its output sounds through an audio context | plays on, lower while the briefing speaks |
| One with an audio session (`navigator.audioSession`, as Safari) | the element, under a `transient` session | mixes with the briefing |
| Any other | the element by itself | as the browser does; on a phone it stops |

- **The copy** is started only once the audio context runs. Where it does not within a second, the briefing stands
  refused and waits for a press. A device that muted the briefings plays the muted element alone.
- **Android 17 or newer silences the copy of a hidden page,** as no media service stands behind it. As such a page
  hides, or where it is hidden as the briefing starts, the element is unmuted and sounds by itself to the briefing's
  end: the briefing plays on, the music stops then and does not come back by itself. An Android whose version is not
  yet known counts as such.
- **A new briefing on a page already hidden** may be refused by Android 17 or newer, as any sound of a hidden page. It
  stays handed to the element, so a later press plays it there and the music stops.
- **An element loaded again,** as after a freeze or a failure, sounds by itself: its copy carries no sound.
- **Beside the copy a silent sound of four seconds loops** in an element that is never heard, held while the copy is
  heard. For an element that short Chrome asks the phone to lower other sound, not to stop it. It is given up as the
  briefing pauses, ends, fails, is muted, is loaded again or is handed to its element, and the music comes back. Where
  the browser refuses that element, the briefing plays without it.
- **The copy gives way as the phone asks.** Where another app, as navigation, asks other sound to lower, the briefing
  drops to about a fifth until it is done. Where one asks it to pause, the briefing stands still, keeps its turn and
  goes on once that sound is done. It stands paused instead, for a press, after thirty seconds, or where another player
  of the page starts meanwhile. A press to pause or play comes first. On a hidden page, where Android refuses a new
  request, the one held is kept, so music the phone had paused stays paused until the briefing ends; where a first
  request is refused there, the briefing sounds without lowering the music.
- **The session is `transient` only while a briefing is heard on a page in sight,** and `auto` again once it pauses,
  ends, fails, is muted or the page hides. A live talk's session is left as it is.

What is lost beside the music:

- **On Android** a copied briefing has no notification and no lock screen controls; one handed to the element has
  them again.
- **Android 17 or newer with the page hidden,** as with a navigation app in front or the screen off, the briefing is
  heard and gives way to navigation, and the music stops and does not come back by itself.
- **A briefing that starts on a page already hidden on Android 16 or older** may not start, as Chrome holds back a
  muted element there.
- **Navigation already speaking as a briefing starts** is asked to lower like any other sound, and the briefing starts
  at full volume: a page cannot tell that another app is sounding. How much the navigation lowers itself is its own.
- **A beep that asks the phone for nothing** sounds over the briefing, which is not lowered.
- **Below Chromium 135 and in other browsers on Android** the briefing stops the music.
- **On an iPhone** the music is not lowered: WebKit turns a `transient` session into mixing alone. A live talk stops
  the music there, as its microphone is open. A briefing is expected to follow the silent switch while the page is in
  sight; whether it goes on as the phone locks is not confirmed on a device.
- **A console installed as an app** runs on the same browser engine and is expected to do the same.

The Android rows rest on emulators (Android 16 and 17 with Chrome 145) and the Safari row on Apple's documents; none was
measured on a phone.

## A stop

`briefings.stopped` ends every briefing of its room, or of every room, that began to sound at or before it by the
engine's clock, wherever it stands, and none of those comes afterwards. Where the engine tells no first sound, the
briefing's end counts instead. One that began to sound after the stop is left alone, also where the stop is heard late;
one that began before it and ended after it is not. The `kind` a stop names is not read: a stop of one kind silences
the room's others too.

## The names the tabs share

Every release of the bundle uses these names alike, since tabs of different releases stand in one browser:

| Name | What |
|---|---|
| `bmo-one-voice` | the Web Lock that is the turn, and the channel the offers go over |
| `bmo-briefing` | the channel the tabs claim a briefing over |
| `bmo-live-talk:<chatId>:<random id>` | the Web Lock a talking page holds, exclusive, while its talk in the room is on |
| `bmo-live-talk` | the channel over which the holder says `{ lock }`, the lock's name, once it has it |
| `bmo-briefings-heard` | the browser's record of what was played, in its local storage |
