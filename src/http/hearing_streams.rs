//! `GET /hearing-streams`, the socket a live talk is heard over (`docs/boundary-api.md`, 「Spoken talk」): sound comes
//! in as it is made, the words so far go out while it is said, and each part the speaker finishes goes out once it is
//! settled, in the order said. What a device's voice says goes out as a sound.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use futures_util::stream::{FuturesOrdered, FuturesUnordered, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::live_speech::{MOST_TALK, enrolled_people, language_code, print_of, put_right};
use super::speech_api::{self, Granted};
use super::speech_services::{self, Reached};
use super::talk_words::PartWords;
use super::{Refused, Served, query_of};
use crate::callers;
use crate::context::{Clocks, Context};
use crate::policy::{POLICY, TalkPolicy};
use crate::script::convert;
use crate::script::laughter::Noises;
use crate::script::reading::Language;
use crate::speech::api;
use crate::speech::parts::{Cut, Parts};
use crate::speech::pauses;
use crate::speech::proof::Proofs;
use crate::speech::sounds::{self, Sounds};
use crate::speech::speaker::{Named, Rules as Naming, Said as Spoken, Tracked, registered};
use crate::speech::tracker::{Cost, Heard as Voices, Rules};
use crate::speech::turn;
use crate::talk_heard::{self as heard, NotTaken, Sayer};
use crate::wire::{HeardPause, HeardSound, HeardWord, HearingEvent, LiveTalk, Speaker, SpeechKind};

/// The longest silence a talk may wait out before a part ends.
const MOST_PATIENCE_MS: u64 = 60_000;
/// The most one message of the socket holds.
const MOST_MESSAGE: usize = 1024 * 1024;
const PER_MS: u64 = turn::SAMPLE_RATE as u64 / 1_000;
/// The longest sound that is short: the lines said before go with such a one alone, and the language heard in it is
/// not carried to the next hearing.
const MOST_SHORT: u64 = 3_000 * PER_MS;
/// The most lines a short sound is heard after, and the most characters of a voice's own last line, as the speech
/// server takes them.
const MOST_LINES: usize = 3;
const MOST_LINE: usize = 200;
/// The sound between two tellings that no part holds any before it, while nobody speaks.
/// The sound of a part kept for its voice's next short ones to go on from: no shorter, and no longer than the
/// speech server takes.
const BEFORE_SOUND: std::ops::RangeInclusive<u64> = 1_600 * PER_MS..=5_000 * PER_MS;
const QUIET_EVERY: u64 = 5_000 * PER_MS;
/// The least between two lines the log is told of one lag.
const BEHIND_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StreamQuery {
  language: Option<String>,
  talk: String,
  silence_ms: u64,
  patience_ms: u64,
  service: Option<i64>,
  /// The keys of the voices the caller expects to hear, separated by commas.
  #[serde(default)]
  expected: String,
  /// The names the caller would have heard rightly, the most wanted first, separated by commas.
  #[serde(default)]
  names: String,
  /// The agents the talk is with, separated by commas.
  #[serde(default)]
  agents: String,
}

/// The most words of where a line is heard that may wait to be taken; one past them is let go.
const MOST_HEARD_WAITING: usize = 64;

/// The most names one hearing listens for; a longer list is apt to be read back from a short sound.
const MOST_NAMES: usize = 4;

/// A text message of the socket: the lines said just before what the talk hears next, the number of a voice to
/// hold a person's, or where a line of the talk is heard.
#[derive(Deserialize)]
struct Word {
  lines: Option<Vec<String>>,
  person: Option<u32>,
  heard: Option<HeardWord>,
}

// The names a talk listens for: each as written and as every language says it, since the one spoken is not known.
async fn listened_for(context: &Context, asked: &StreamQuery) -> Result<Vec<String>, Refused> {
  let given: Vec<&str> = asked.names.split(',').map(str::trim).filter(|name| !name.is_empty()).collect();

  if given.is_empty() {
    return Ok(Vec::new());
  }

  let rows = crate::speech::spoken::names(context).await?;
  let mut spellings: Vec<String> = Vec::new();
  let mut listened = 0;

  for name in given {
    if listened == MOST_NAMES {
      break;
    }

    let before = spellings.len();
    let mut ways = vec![name.to_owned()];
    let spelt = name.to_lowercase();

    ways.extend(
      rows
        .iter()
        .filter(|row| row.written.to_lowercase() == spelt)
        .flat_map(|row| row.readings.values().filter(|said| !said.is_empty()).cloned()),
    );

    // A name no row holds is still said in figures or letters by a language that has rules for them.
    for language in Language::RULED.map(|language| context.languages.gate(language)) {
      let said = convert::convert(name, language, &rows, &Noises::Named(vec![]))
        .map_err(|why| Refused::failed(format!("a name was not said: {why}")))?
        .line;

      ways.push(said);
    }

    for way in ways {
      if !spellings.contains(&way) {
        spellings.push(way);
      }
    }

    listened += usize::from(spellings.len() > before);
  }

  Ok(spellings)
}

/// `GET /hearing-streams`: refused before the upgrade where the talk could not be heard.
pub(super) async fn hearing_streams(
  State(served): State<Served>,
  headers: HeaderMap,
  query: Result<Query<StreamQuery>, QueryRejection>,
  upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, Refused> {
  let asked = query_of(query)?;

  if let Some(language) = &asked.language {
    language_code(language)?;
  }

  if !(1..=MOST_TALK).contains(&asked.talk.chars().count()) {
    return Err(Refused::bad_request(format!("a talk is named by 1 to {MOST_TALK} characters")));
  }

  if !(asked.silence_ms..=MOST_PATIENCE_MS).contains(&asked.patience_ms) {
    return Err(Refused::bad_request(format!(
      "patienceMs is at least silenceMs and at most {MOST_PATIENCE_MS}"
    )));
  }

  let person = callers::owner(&headers)?;

  match asked.service {
    Some(id) => drop(speech_services::used(&served, person, id, SpeechKind::Hearing).await?),
    None if served.context.settings.speech_server.is_none() => {
      return Err(Refused::failed("no speech server is named to hear with"));
    }
    None => {}
  }

  // A talk's parts are cut by who speaks and its other sounds named, which takes all three models.
  let settings = &served.context.settings;

  for (model, file) in [
    ("diarizer", settings.diarizer_file()),
    ("speaker", settings.speaker_model_file()),
    ("sound", settings.sounds_file()),
  ] {
    if !file.is_file() {
      return Err(Refused::failed(format!(
        "the {model} model is not installed: there is no {}",
        file.display()
      )));
    }
  }

  let upgrade = upgrade.map_err(|why| Refused::bad_request(why.body_text()))?;
  let names = listened_for(&served.context, &asked).await?;

  Ok(
    upgrade
      .max_message_size(MOST_MESSAGE)
      .on_upgrade(move |socket| held_talk(socket, served, person, asked, names)),
  )
}

// The talk heard over `socket`, standing for as long as it is, what it says of where its lines are heard taken
// beside the hearing so the sound never waits on it.
async fn held_talk(
  socket: WebSocket,
  served: Served,
  person: Option<i64>,
  asked: StreamQuery,
  names: Vec<String>,
) {
  let standing = LiveTalk {
    talk: asked.talk.clone(),
    account: person,
    agents: asked
      .agents
      .split(',')
      .map(str::trim)
      .filter(|agent| !agent.is_empty())
      .map(str::to_owned)
      .collect(),
  };
  let (context, events) = (Arc::clone(&served.context), served.events.clone());
  let number = context.heard.open(&events, standing).await;
  let (words, mut said) = mpsc::channel(MOST_HEARD_WAITING);
  let sayer = Sayer::Socket {
    socket: number,
    account: person,
  };
  let taken = async {
    while let Some(word) = said.recv().await {
      // Another account's line, and one that is no talk's, is passed over.
      if let Err(NotTaken::Store(why)) = context.heard.take(&context, &events, sayer, word).await {
        eprintln!("voice: where a talk's line is heard was not taken: {why}");
      }
    }
  };

  tokio::join!(talk(socket, served, person, asked, names, words), taken);
  context.heard.close(&events, number).await;
}

// Why a hearing gave nothing, kept so every waiter on it is told.
#[derive(Clone, Debug)]
struct Unheard {
  code: &'static str,
  reason: String,
}

impl From<Refused> for Unheard {
  fn from(why: Refused) -> Self {
    Self {
      code: why.code,
      reason: why.error,
    }
  }
}

// Whether the sound model hears speech in a WAV, asked of a short sound of an unsure language before its likely words
// are passed on. A sound shorter than its window is judged with silence after it.
async fn speech_heard(context: &Context, wav: &[u8]) -> bool {
  let tagged = async {
    let mut samples = turn::samples(wav)?;
    let window = (POLICY.live.sound_window_ms * PER_MS) as usize;

    samples.resize(samples.len().max(window), 0.0);

    context.ears.0.sounds(context.settings.sounds_file(), samples).await
  };

  match tagged.await {
    Ok(probabilities) => sounds::speech(&probabilities) >= POLICY.live.words_speech_at_least,
    Err(why) => {
      eprintln!(
        "voice: the sound model did not say whether a part holds speech, so its words are not passed on: {why}"
      );

      false
    }
  }
}

#[derive(Clone, Debug)]
struct Words {
  text: String,
  /// The language heard, where the ear names one.
  language: Option<String>,
  /// Whether that language can be relied on, where the ear says.
  language_sure: Option<bool>,
  /// Whether a short sound surely in another language than the one spoken is clearly so, where the ear says.
  language_clear: Option<bool>,
  /// Whether the words can be passed on. Not those in an unsure language of a short sound heard after lines or names,
  /// nor of a long one unless that language is the one last heard surely.
  words_sure: bool,
  timings: Value,
}

// What a hearing goes on from: the words so far of its part, and the language they were heard in where the talk names
// none.
struct Onward {
  heard: Option<String>,
  prefix: String,
}

// What the speech server on the node hears in a WAV. One not up to date refuses what it does not take, which is
// left out a part at a time so the sound is still heard; also answers whether lines or names went with the answer.
async fn heard_down(
  clocks: &Clocks,
  address: &str,
  granted: &Granted,
  wav: &[u8],
  mut beside: api::Asked<'_>,
) -> (Result<Vec<u8>, api::Unspoken>, bool) {
  let hear = async |beside| api::hear(clocks, address, &granted.shell, wav.to_vec(), beside).await;
  let mut heard = hear(beside).await;
  let refused = |heard: &Result<Vec<u8>, api::Unspoken>| {
    heard.as_ref().is_err_and(|why| why.status == Some(StatusCode::BAD_REQUEST))
  };
  let node = &granted.node;

  if beside.before.is_some() && refused(&heard) {
    eprintln!(
      "voice: the speech server on {node} refused what was said before, so none goes with the part"
    );
    beside.before = None;
    heard = hear(beside).await;
  }

  if beside.spoken.is_some() && refused(&heard) {
    eprintln!("voice: the speech server on {node} refused the language spoken, so none goes with the part");
    beside.spoken = None;
    heard = hear(beside).await;
  }

  if beside.heard.is_some() && refused(&heard) {
    eprintln!("voice: the speech server on {node} refused the language heard, so the part is heard afresh");
    (beside.prefix, beside.heard) = (None, None);
    heard = hear(beside).await;
  }

  if !beside.lines.is_empty() && refused(&heard) {
    eprintln!("voice: the speech server on {node} refused the lines, so none go with the part");
    beside.lines = &[];
    heard = hear(beside).await;
  }

  if !beside.names.is_empty() && refused(&heard) {
    eprintln!("voice: the speech server on {node} refused the names, so none are listened for");
    (beside.names, beside.lines) = (&[], &[]);
    heard = hear(beside).await;
  }

  (heard, !beside.names.is_empty() || !beside.lines.is_empty())
}

type Hearing<'a> = Shared<BoxFuture<'a, Result<Words, Unheard>>>;
type Card<'a> = Shared<BoxFuture<'a, Result<Arc<Granted>, Unheard>>>;

// A hearing answered: the part it heard, where its sound began and ended, what was heard, and who was then judged to
// say it.
type Heard<'a> = BoxFuture<'a, (u64, u64, u64, Result<Words, Unheard>, Option<Speaker>)>;
// Who spoke in a step of the talk, which of the voices are a device's, and what hearing that cost.
type Spoke = (Voices, BTreeSet<u32>, Option<Cost>);
// A step of the talk answered: its sound and who spoke in it.
type Diarized<'a> = BoxFuture<'a, (Vec<i16>, Result<Spoke, String>)>;
// A part of a device's voice, and whether its own sound is a registered person's.
type Sorted<'a> = BoxFuture<'a, (Cut, bool)>;
// A judging answered: its pause, where its sound ended, and the probability.
type Judging<'a> = BoxFuture<'a, (u64, u64, Result<f32, String>)>;
// The model's words of a part answered: the part, where its sound began, and what was heard.
type Worded<'a> = BoxFuture<'a, (u64, u64, Result<String, String>)>;

// Who hears the talk.
enum Ear<'a> {
  Node(&'a str),
  Service(i64, Arc<Reached<'a>>),
}

// What a part that was cut comes to.
struct Settled<'a> {
  from: u64,
  to: u64,
  unfinished: bool,
  words: Result<Words, Unheard>,
  /// The embedding of what its voice said, how long that ran, and how long embedding it took in milliseconds.
  print: Result<Option<Vec<f32>>, String>,
  seconds: f64,
  print_ms: u64,
  voice: Tracked,
  /// Where its voice began and ended speaking.
  began: u64,
  ended: u64,
  cut_at: Instant,
  /// The sound received that the parts had not yet taken in when it was cut, in milliseconds.
  behind_ms: u64,
  owner: u32,
  /// How many parts its voice had opened when it was cut.
  opening: u64,
  /// Where each lull its voice went on after began, and the hearing made at it.
  pauses: Vec<(u64, Hearing<'a>)>,
  /// Its sound, where it is its voice's alone and of a length to be kept.
  sound: Option<Vec<i16>>,
}

// What the part being said has had heard of it.
#[derive(Default)]
struct Said<'a> {
  /// The words last heard, and where the sound they were heard in ended.
  text: String,
  heard_to: u64,
  /// The language those words were heard in, where the sound was long enough to tell it.
  language: Option<String>,
  /// The hearings started, and those not yet answered.
  started: u32,
  running: u32,
  /// The hearing of the lull standing.
  last: Option<Hearing<'a>>,
  /// Where each lull of the part began, and the hearing made at it.
  pauses: Vec<(u64, Hearing<'a>)>,
  /// Who the part's voice was last judged to be.
  speaker: Option<Speaker>,
  /// What the model on the processor has of the part.
  words: PartWords,
}

// A lag of the diarizer standing: the most it reached, and when the log was last told of it.
struct Behind {
  most_ms: u64,
  told_at: Instant,
}

struct Talk<'a> {
  served: &'a Served,
  ear: Ear<'a>,
  asked: &'a StreamQuery,
  expected: Arc<Vec<String>>,
  /// The names listened for.
  names: Arc<Vec<String>>,
  /// The latest lines told as said before, held here alone.
  lines: Arc<Vec<String>>,
  /// The words of each voice's last part whose language was sure, as they were told, held here alone.
  last_lines: HashMap<Tracked, String>,
  /// The language each voice was last surely heard in, and the one last surely heard from anyone.
  last_languages: HashMap<Tracked, String>,
  last_language: Option<String>,
  /// The other language each voice's last part was surely but not clearly in, which its next one confirms.
  unconfirmed: HashMap<Tracked, String>,
  /// The latest such sound and words of each voice's language, held here alone and let go with the talk.
  last_said: HashMap<Tracked, Arc<api::Before>>,
  /// The tracker that numbers the voices heard.
  tracker: u64,
  /// The language codes the model that tells the words so far takes; none where the talk has no such model.
  word_languages: Option<Vec<String>>,
  policy: TalkPolicy,
  /// The parts of the people's voices, and those of the devices'.
  parts: Parts,
  device: Parts,
  /// The number of the part being said, another for each.
  part: u64,
  /// The voices the caller holds to be people's, and those of them the tracker has still to be told.
  restored: BTreeSet<u32>,
  restoring: Vec<u32>,
  /// Where a device's voice was last heard, and whether `background` was last told on.
  device_heard: Option<u64>,
  told_background: bool,
  /// The devices' parts whose speaker is being checked, and where each begins.
  sorting: FuturesOrdered<Sorted<'a>>,
  proofs: Proofs,
  /// Each check under way of whether a voice is a registered person's.
  proving: FuturesUnordered<BoxFuture<'a, (Tracked, bool)>>,
  sorting_from: VecDeque<u64>,
  /// The devices' parts to be told as sounds.
  device_told: VecDeque<Cut>,
  sounds: Sounds,
  said: Said<'a>,
  card: Option<Card<'a>>,
  /// Whether a card was asked at the talk's first sound.
  warmed: bool,
  /// When a voice was last heard.
  voiced: tokio::time::Instant,
  /// The sound still to be a step, and how much sound has come, and when the latest of it did.
  pending: Vec<i16>,
  received: u64,
  arrived: Instant,
  behind: Option<Behind>,
  /// The lull the part's words were last heard at.
  heard_lull: Option<u64>,
  /// Whether `speaking` was last told on, and the sound up to which no part holds any was last told.
  told_speaking: bool,
  told_quiet: u64,
  /// The part last told with more to come, by its number and where its voice stopped, until it is told rested.
  resting: Option<(i64, u64)>,
  /// The latest number given a part or a sound.
  numbered: i64,
  /// Whether a sound was not named, which is logged once.
  untagged: bool,
  tagging: FuturesUnordered<BoxFuture<'a, Result<Vec<f32>, String>>>,
  diarizing: FuturesUnordered<Diarized<'a>>,
  hearings: FuturesUnordered<Heard<'a>>,
  judgings: FuturesUnordered<Judging<'a>>,
  wordings: FuturesUnordered<Worded<'a>>,
  cards: FuturesUnordered<Card<'a>>,
  settling: FuturesOrdered<BoxFuture<'a, Settled<'a>>>,
}

impl<'a> Talk<'a> {
  // The card the talk holds, asked where it holds none.
  fn card(&mut self) -> Option<Card<'a>> {
    if !matches!(self.ear, Ear::Node(_)) {
      return None;
    }

    if let Some(card) = &self.card
      && !matches!(card.peek(), Some(Err(_)))
    {
      return Some(card.clone());
    }

    let context = &self.served.context;
    let card = async move {
      speech_api::granted(context, "voice hearing".to_owned(), true)
        .await
        .map(Arc::new)
        .map_err(Unheard::from)
    }
    .boxed()
    .shared();

    self.cards.push(card.clone());
    self.card = Some(card.clone());

    Some(card)
  }

  // A hearing of the part from its start to where the sound stands, going on from `onward`, its answer the part's
  // words so far.
  fn listen(&mut self, onward: Option<Onward>) -> Hearing<'a> {
    let samples = self.parts.samples();
    let hearing = self.hearing(samples.len(), turn::wav(&samples), self.parts.owner(), onward);
    let (part, from, to) = (self.part, self.parts.from(), self.parts.end());
    let answered = hearing.clone();
    let guessing = self.guessing();

    self.said.started += 1;
    self.said.running += 1;
    self.said.heard_to = to;
    self.hearings.push(
      async move {
        let (words, speaker) = tokio::join!(answered, guessing);

        (part, from, to, words, speaker)
      }
      .boxed(),
    );

    hearing
  }

  // Who the open part's voice seems to be by what it has said so far, asked until no more is to be told of it, and
  // by no one where the ear tells no words before a part ends.
  fn guessing(&self) -> BoxFuture<'a, Option<Speaker>> {
    let owner = self
      .parts
      .owner()
      .filter(|_| !matches!(&self.ear, Ear::Service(_, reached) if !reached.provider.hears_partials()));
    let Some(number) = owner else {
      return std::future::ready(None).boxed();
    };

    if self.said.speaker.as_ref().is_some_and(|speaker| speaker.settled) {
      return std::future::ready(self.said.speaker.clone()).boxed();
    }

    let spoken = self.parts.spoken(number, self.parts.end());
    let voice = Tracked {
      tracker: self.tracker,
      number,
    };
    let context = &self.served.context;
    let talk = self.asked.talk.clone();
    let expected = Arc::clone(&self.expected);

    async move {
      let enrolled = enrolled_people(context).await.ok()?;
      let print = print_of(context, &spoken).await.ok()?;
      let said = Spoken {
        enrolled: &enrolled,
        expected: &expected,
        print: print.as_deref(),
        seconds: seconds_of(&spoken),
      };
      let named =
        context
          .speakers
          .guess(&talk, voice, said, Naming::of(&context.languages.speakers), Instant::now());

      Some(speaker(named, number, None))
    }
    .boxed()
  }

  // What the next hearings go on from after a part of `voice`. A line whose language is in doubt would lead the next
  // short sound of its voice the same way, so nothing of it is carried; nor of one surely but not clearly in another
  // language than the voice spoke, unless its part before was in that language too.
  fn carry(&mut self, voice: Tracked, text: &str, words: &Words, sound: Option<&[i16]>) {
    let unconfirmed = self.unconfirmed.remove(&voice);

    if words.language_sure == Some(false) {
      return;
    }

    if let Some(language) = &words.language {
      let spoken = self.last_languages.get(&voice).or(self.last_language.as_ref());

      if words.language_clear == Some(false)
        && spoken != Some(language)
        && unconfirmed.as_ref() != Some(language)
      {
        self.unconfirmed.insert(voice, language.clone());

        return;
      }

      if self.last_languages.get(&voice) != Some(language) {
        self.last_said.remove(&voice);
      }

      // The words as heard, not as put right, are what the sound says to the ear.
      if let Some(sound) = sound
        && words.words_sure
        && words.text.chars().count() <= MOST_LINE
      {
        let (wav, text) = (turn::wav(sound), words.text.clone());

        self.last_said.insert(voice, Arc::new(api::Before { wav, text }));
      }

      self.last_languages.insert(voice, language.clone());
      self.last_language = Some(language.clone());
    }

    self.last_lines.insert(voice, text.chars().take(MOST_LINE).collect());
  }

  // The lines a sound of `samples` of the voice `number` is heard after: none for a long one, else that voice's last
  // line and as many of the latest lines told as there is room for.
  fn lines_for(&self, samples: usize, number: Option<u32>) -> Vec<String> {
    if samples as u64 > MOST_SHORT {
      return Vec::new();
    }

    let own = number.and_then(|number| {
      self.last_lines.get(&Tracked {
        tracker: self.tracker,
        number,
      })
    });
    let room = MOST_LINES - usize::from(own.is_some());
    let told = &self.lines[self.lines.len().saturating_sub(room)..];

    own.into_iter().chain(told).cloned().collect()
  }

  // The words of a WAV as the talk's ear hears them.
  fn hearing(
    &mut self,
    samples: usize,
    wav: Vec<u8>,
    number: Option<u32>,
    onward: Option<Onward>,
  ) -> Hearing<'a> {
    let card = self.card();
    let (served, asked) = (self.served, self.asked);
    match &self.ear {
      Ear::Node(address) => {
        let address = *address;
        let names = Arc::clone(&self.names);
        let lines = self.lines_for(samples, number);
        let spoken_before = number
          .and_then(|number| {
            self.last_languages.get(&Tracked {
              tracker: self.tracker,
              number,
            })
          })
          .or(self.last_language.as_ref())
          .cloned();
        let short = samples as u64 <= MOST_SHORT;
        let before = number.filter(|_| short).and_then(|number| {
          self.last_said.get(&Tracked {
            tracker: self.tracker,
            number,
          })
        });
        let before = before.cloned();

        async move {
          let waited = Instant::now();
          let granted = match card {
            Some(card) => card.await?,
            None => return Err(Unheard::from(Refused::failed("no card was asked"))),
          };
          let card_wait_ms = waited.elapsed().as_millis() as u64;
          let called = Instant::now();
          let spoken = spoken_before.as_deref().filter(|_| short && asked.language.is_none());
          let beside = api::Asked {
            language: asked.language.as_deref(),
            prefix: onward.as_ref().map(|onward| onward.prefix.as_str()),
            heard: onward.as_ref().and_then(|onward| onward.heard.as_deref()),
            names: &names,
            lines: &lines,
            spoken,
            before: before.as_deref().filter(|_| spoken.is_some()),
          };
          // Whether lines or names went with the hearing that answered is told beside it.
          let (heard, after_context) =
            heard_down(&served.context.clocks, address, &granted, &wav, beside).await;
          let heard = heard.map_err(|why| Unheard::from(speech_api::refused(&granted.node, why)))?;
          let mut heard: crate::wire::Hearing = serde_json::from_slice(&heard).map_err(|why| {
            Refused::failed(format!("on {}: the speech server answered no hearing: {why}", granted.node))
          })?;

          if let Value::Object(timings) = &mut heard.timings {
            timings.insert("cardWaitMs".to_owned(), json!(card_wait_ms));
            timings.insert("nodeMs".to_owned(), json!(called.elapsed().as_millis() as u64));
            timings.insert("node".to_owned(), json!(granted.node));
          }

          let unsure = heard.language_sure == Some(false);
          let mut doubted = unsure
            && if short {
              after_context
            } else {
              heard.language.is_none() || heard.language != spoken_before
            };

          if doubted && short && heard.words_likely == Some(true) {
            doubted = !speech_heard(&served.context, &wav).await;
          }

          Ok(Words {
            text: heard.text,
            language: heard.language,
            language_sure: heard.language_sure,
            language_clear: heard.language_clear,
            words_sure: !doubted,
            timings: heard.timings,
          })
        }
        .boxed()
      }
      Ear::Service(id, reached) => {
        let id = *id;
        let provider = reached.provider;
        let reached = Arc::clone(reached);
        let form = reached.form;

        async move {
          let called = Instant::now();
          let text = provider
            .hear(reached.call(), wav, asked.language.as_deref())
            .await
            .map_err(|why| Unheard::from(reached.failed(why)))?;

          Ok(Words {
            text: text.trim().to_owned(),
            language: None,
            language_sure: None,
            language_clear: None,
            words_sure: true,
            timings: json!({ "hearMs": called.elapsed().as_millis() as u64, "service": id, "provider": form }),
          })
        }
        .boxed()
      }
    }
    .shared()
  }

  // The words so far, to go on from: the first two hearings of a part hear it afresh, and so does one whose language
  // is neither asked for nor yet told.
  fn onward(&self) -> Option<Onward> {
    let heard = match self.asked.language {
      Some(_) => None,
      None => Some(self.said.language.clone()?),
    };

    (matches!(self.ear, Ear::Node(_)) && self.said.started >= 2 && !self.said.text.is_empty()).then(|| {
      Onward {
        heard,
        prefix: self.said.text.clone(),
      }
    })
  }

  // The code of the language the talk is in: the one it names, else the one last surely heard, the part's own first.
  fn spoken_code(&self) -> Option<&str> {
    if let Some(code) = &self.asked.language {
      return Some(code);
    }

    let name = self.said.words.language.as_ref().or(self.last_language.as_ref())?;

    self.served.context.languages.spelling()?.language_named(name)
  }

  // Whether the model that tells the words so far takes the talk's language.
  fn words_taken(&self) -> bool {
    match (&self.word_languages, self.spoken_code()) {
      (Some(taken), Some(code)) => taken.iter().any(|language| language == code),
      _ => false,
    }
  }

  // The part's new sound is handed to the model on the processor, unless the talk is known to be in a language it
  // does not take: while the language is unknown it hears along, to be shown once one is.
  fn feed_words(&mut self) {
    if self.word_languages.is_none()
      || !self.parts.open()
      || (self.spoken_code().is_some() && !self.words_taken())
    {
      return;
    }

    let (part, from) = (self.part, self.parts.from());
    let context = &self.served.context;
    let parts = &self.parts;
    let asked = self.said.words.feed(
      from,
      || parts.samples(),
      parts.end(),
      || context.words.0.stream(context.settings.words_folder()),
    );

    if let Some(heard) = asked {
      self.wordings.push(async move { (part, from, heard.await) }.boxed());
    }
  }

  // The model's words of the part, told where they are the ones to tell.
  fn worded(&mut self, part: u64, from: u64, heard: Result<String, String>) -> Option<HearingEvent> {
    if part != self.part || from != self.parts.from() {
      return None;
    }

    self.said.words.answered(heard);

    let takes = self.words_taken();
    let event = self.said.words.tell(takes).map(|text| self.partial(text));

    self.feed_words();
    event
  }

  fn partial(&self, text: String) -> HearingEvent {
    HearingEvent::Partial {
      text,
      speaker: self.said.speaker.clone(),
    }
  }

  // A hearing of the part being said answered: its words to go on from, and the words so far to tell, which are the
  // model's where those are being shown.
  fn heard_so_far(
    &mut self,
    (part, from, to, heard, speaker): (u64, u64, u64, Result<Words, Unheard>, Option<Speaker>),
  ) -> Option<HearingEvent> {
    if part != self.part || from != self.parts.from() {
      return None;
    }

    self.said.running = self.said.running.saturating_sub(1);
    self.said.speaker = speaker.or_else(|| self.said.speaker.take());

    let event = match heard {
      Ok(words) if to >= self.said.heard_to => {
        self.said.text = words.text.clone();
        self.said.words.doubt(!words.words_sure);

        if words.words_sure && words.language_sure != Some(false) && words.language.is_some() {
          self.said.words.language.clone_from(&words.language);
        }

        self.said.language = words.language.filter(|_| to - from > MOST_SHORT);

        let takes = self.words_taken();
        let partials = !matches!(&self.ear, Ear::Service(_, reached) if !reached.provider.hears_partials());

        if let Some(text) = self.said.words.tell(takes) {
          Some(self.partial(text))
        } else if words.words_sure && !words.text.is_empty() && partials && !self.said.words.shows(takes) {
          self.said.words.card_said(&words.text);
          Some(self.partial(words.text))
        } else {
          None
        }
      }
      Ok(_) => None,
      Err(why) => {
        eprintln!("voice: the words so far of a talk were not heard: {}", why.reason);
        None
      }
    };

    self.listen_on();
    event
  }

  // The words are asked again once enough new sound of a part being said is there and no hearing of it is out.
  fn listen_on(&mut self) {
    let goes_on = match &self.ear {
      Ear::Node(_) => true,
      Ear::Service(_, reached) => reached.provider.hears_partials(),
    };
    let new = self.parts.end().saturating_sub(self.said.heard_to.max(self.parts.from()));
    // While the model's words are shown, the card is needed for what it goes on from alone.
    let wait_ms = if self.said.started >= 1 && self.said.words.shows(self.words_taken()) {
      self.policy.carry_on_ms
    } else {
      self.policy.partial_new_ms
    };

    if goes_on && self.parts.speaking() && self.said.running == 0 && new >= wait_ms * PER_MS {
      let onward = self.onward();

      drop(self.listen(onward));
    }
  }

  fn judge(&mut self) {
    let Some((number, to)) = self.parts.due() else {
      return;
    };
    let samples = self.parts.samples().into_iter().map(|sample| f32::from(sample) / 32_768.0).collect();
    let context = &self.served.context;

    self.judgings.push(
      async move {
        let file = context.settings.turn_model_file();

        (number, to, context.turns.0.judge(file, samples).await)
      }
      .boxed(),
    );
  }

  fn receive(&mut self, samples: Vec<i16>) {
    self.received += samples.len() as u64;
    self.arrived = Instant::now();
    self.pending.extend(samples);

    // The card is asked at the first sound, so that the first part does not wait for it.
    if !std::mem::replace(&mut self.warmed, true) {
      self.voiced = tokio::time::Instant::now();
      self.card();
    }

    self.diarize();
  }

  // Who speaks is asked of the whole steps waiting, one asking at a time.
  fn diarize(&mut self) {
    let step = (POLICY.live.step_ms * PER_MS) as usize;
    let most = (POLICY.live.catch_up_ms * PER_MS) as usize;
    let whole = self.pending.len().min(most) / step * step;

    if !self.diarizing.is_empty() || whole == 0 {
      return;
    }

    let fresh: Vec<i16> = self.pending.drain(..whole).collect();
    let context = &self.served.context;
    let talk = self.asked.talk.clone();
    let restoring = std::mem::take(&mut self.restoring);

    self.diarizing.push(
      async move {
        let now = Instant::now();
        let tracker = context.trackers.of(&talk, Rules::policy(), now);
        let diarizer = context.settings.diarizer_file();
        let speaker = context.settings.speaker_model_file();
        let mut tracker = tracker.lock().await;

        for voice in restoring {
          tracker.tally().restore(voice);
        }

        let heard = tracker
          .hear(
            &fresh,
            now,
            |sound| context.ears.0.voices(diarizer, sound),
            |sound| context.speakers.embed(speaker.clone(), sound),
          )
          .await
          .map(|heard| {
            let people =
              context
                .speakers
                .proven(&talk, heard.tracker, Naming::of(&context.languages.speakers), now);
            let devices = tracker.tally().background(&people);

            (heard, devices, tracker.cost())
          });

        (fresh, heard)
      }
      .boxed(),
    );
  }

  fn hear(&mut self, sound: &[i16], heard: &Voices, mut devices: BTreeSet<u32>) {
    self.tracker = heard.tracker;

    for (voice, solo) in self.proofs.hear(heard.tracker, sound, &heard.frames[heard.before..]) {
      self.prove(voice, solo);
    }
    devices.retain(|voice| !self.restored.contains(voice));

    if heard.frames.iter().skip(heard.before).flatten().any(|voice| !devices.contains(voice)) {
      self.voiced = tokio::time::Instant::now();
      // A card let go, or refused, is asked again as a voice is heard.
      self.card();
    }

    // The parts see a pause only at the end of what they are handed, so a long answer is walked in slices.
    for (slice, voices) in heard.slices(sound, (POLICY.live.step_most_ms * PER_MS) as usize) {
      self.sounds.hear(slice, &voices);

      for cut in self.parts.hear(slice, &voices, |voice| !devices.contains(&voice)) {
        if cut.taken {
          self.forget_said();
          self.sort(cut);
        } else {
          self.settle(cut);
        }
      }

      for cut in self.device.hear(slice, &voices, |voice| devices.contains(&voice)) {
        // A voice no longer a device's said a person's words.
        if cut.taken {
          self.hear_part(cut);
        } else {
          self.sort(cut);
        }
      }

      if voices.frames.iter().skip(voices.before).flatten().any(|voice| devices.contains(voice)) {
        self.device_heard = Some(self.device.end());
      }
    }

    self.tag();
    self.go_on();
    self.diarize();
  }

  // Holds a voice to be a person's from here on.
  fn restore(&mut self, voice: u32) {
    if self.restored.insert(voice) {
      self.restoring.push(voice);
    }
  }

  // A text message of the socket; one of any other shape says nothing the sound does not.
  fn told(&mut self, said: &str, words: &mpsc::Sender<heard::Word>) {
    let Ok(word) = serde_json::from_str::<Word>(said) else {
      return;
    };

    if let Some(lines) = word.lines {
      self.lines = Arc::new(lines);
    }

    if let Some(person) = word.person {
      self.restore(person);
    }

    if let Some(said) = word.heard
      && let Some(word) = heard::Word::taken(said.briefing_id, said.said())
    {
      // One past what may wait is let go: a later word says where the line is.
      let _ = words.try_send(word);
    }
  }

  // What was heard of the part being said is of no part any more.
  fn forget_said(&mut self) {
    self.said = Said::default();
    self.heard_lull = None;
    self.part += 1;
  }

  // A device's part is checked for a registered person's voice, in what it said while nobody else did.
  fn sort(&mut self, cut: Cut) {
    let context = &self.served.context;

    self.sorting_from.push_back(cut.from);
    self.sorting.push_back(
      async move {
        let person = async {
          let enrolled = enrolled_people(context).await?;
          let print = print_of(context, &cut.alone).await?;

          Ok::<_, String>(
            print
              .is_some_and(|print| registered(&enrolled, &print, Naming::of(&context.languages.speakers))),
          )
        }
        .await;
        let person = person.unwrap_or_else(|why| {
          eprintln!("voice: who a device's speech is in a talk was not checked: {why}");
          false
        });

        (cut, person)
      }
      .boxed(),
    );
  }

  // Whether `solo`, what a voice said alone, is a registered person's.
  fn prove(&mut self, voice: Tracked, solo: Vec<i16>) {
    let context = &self.served.context;

    self.proving.push(
      async move {
        let person = async {
          let enrolled = enrolled_people(context).await?;
          let print = print_of(context, &solo).await?;

          Ok::<_, String>(
            print
              .is_some_and(|print| registered(&enrolled, &print, Naming::of(&context.languages.speakers))),
          )
        }
        .await;
        let person = person.unwrap_or_else(|why| {
          eprintln!("voice: whether a voice of a talk is a person's was not checked: {why}");
          false
        });

        (voice, person)
      }
      .boxed(),
    );
  }

  fn proved(&mut self, voice: Tracked) {
    self.proofs.proven(voice);
    self.served.context.speakers.prove(
      &self.asked.talk,
      voice,
      Naming::of(&self.served.context.languages.speakers),
      Instant::now(),
    );
  }

  // A registered person's words are heard as a part, anything else is told as a sound.
  fn sorted(&mut self, cut: Cut, person: bool) {
    self.sorting_from.pop_front();

    if !person && !self.restored.contains(&cut.owner) {
      self.device_told.push_back(cut);
      return;
    }

    self.restore(cut.owner);
    self.hear_part(cut);
  }

  // A part of a voice the people's parts did not hold, heard whole and told as one.
  fn hear_part(&mut self, mut cut: Cut) {
    cut.opening = self.parts.openings(cut.owner);

    let hearing = self.hearing(cut.samples.len(), turn::wav(&cut.samples), Some(cut.owner), None);

    self.queue(cut, hearing, Vec::new());
  }

  // Tells the log how far the sound waiting runs behind, and once that is caught up, how far it got.
  fn tell_behind(&mut self, heard: usize, cost: Option<Cost>) {
    let behind_ms = self.pending.len() as u64 / PER_MS;
    let talk = &self.asked.talk;
    let heard_ms = heard as u64 / PER_MS;

    if behind_ms > POLICY.live.behind_ms {
      let now = Instant::now();
      let most_ms = self.behind.as_ref().map_or(behind_ms, |behind| behind.most_ms.max(behind_ms));
      let due = self
        .behind
        .as_ref()
        .is_none_or(|behind| now.duration_since(behind.told_at) >= BEHIND_EVERY);

      if due {
        eprintln!(
          "voice: talk {talk:?} is {behind_ms} ms behind, {heard_ms} ms of new sound heard: {cost:?}"
        );
      }

      let told_at = self.behind.as_ref().filter(|_| !due).map_or(now, |behind| behind.told_at);

      self.behind = Some(Behind { most_ms, told_at });
    } else if let Some(Behind { most_ms, .. }) = self.behind.take() {
      eprintln!(
        "voice: talk {talk:?} caught up from {most_ms} ms behind, {behind_ms} ms waiting, {heard_ms} ms of new \
         sound heard: {cost:?}"
      );
    }
  }

  // What sounds where nobody speaks is asked of the tagger, one asking at a time.
  fn tag(&mut self) {
    if let Some(window) = self.sounds.window() {
      let context = &self.served.context;

      self.tagging.push(context.ears.0.sounds(context.settings.sounds_file(), window.samples));
    }
  }

  // A sound the tagger could not name is let go; the talk goes on.
  fn tagged(&mut self, heard: Result<Vec<f32>, String>) {
    match heard {
      Ok(probabilities) => self.sounds.answered(&probabilities),
      Err(why) => {
        self.sounds.unanswered();

        if !std::mem::replace(&mut self.untagged, true) {
          eprintln!("voice: what sounds in a talk was not heard: {why}");
        }
      }
    }
  }

  fn number(&mut self) -> i64 {
    self.numbered = crate::now_ms().max(self.numbered + 1);
    self.numbered
  }

  // Settles the parts a judgement cut, and goes on with the part now open.
  fn follow(&mut self, cuts: Vec<Cut>) {
    for cut in cuts {
      self.settle(cut);
    }

    self.go_on();
  }

  // Hears and judges what the part now open asks for.
  fn go_on(&mut self) {
    let lull = self.parts.lull();

    if lull != self.heard_lull {
      self.heard_lull = lull;
      self.said.last = None;

      if let Some(began) = lull {
        let onward = self.onward();
        let hearing = self.listen(onward);

        self.said.pauses.push((began, hearing.clone()));
        self.said.last = Some(hearing);
      }
    }

    self.judge();
    self.listen_on();
    self.feed_words();
  }

  // A part cut off is heard to its end and judged for its speaker, and goes out after the parts before it.
  fn settle(&mut self, cut: Cut) {
    // The hearing of its own lull serves, unless another voice's words may be in it.
    let hearing = match self.said.last.take() {
      Some(hearing) if !cut.mixed && cut.lull == self.heard_lull => hearing,
      _ => {
        let onward = if cut.mixed { None } else { self.onward() };

        self.hearing(cut.samples.len(), turn::wav(&cut.samples), Some(cut.owner), onward)
      }
    };
    let mut pauses = std::mem::take(&mut self.said.pauses);

    // The lull that ended the part is none within it.
    pauses.retain(|&(began, _)| began > cut.from && began < cut.ended);

    self.told_quiet = cut.to;
    self.forget_said();
    self.queue(cut, hearing, pauses);
  }

  // A part's words and speaker on their way, told after the parts queued before it.
  fn queue(&mut self, cut: Cut, hearing: Hearing<'a>, pauses: Vec<(u64, Hearing<'a>)>) {
    let cut_at = Instant::now();
    let behind_ms = self.received.saturating_sub(self.parts.end()) / PER_MS;
    let context = &self.served.context;
    let Cut {
      from,
      to,
      unfinished,
      spoken,
      owner,
      opening,
      began,
      ended,
      samples,
      shared,
      ..
    } = cut;
    let sound = (!shared && BEFORE_SOUND.contains(&(samples.len() as u64))).then_some(samples);
    let voice = Tracked {
      tracker: self.tracker,
      number: owner,
    };

    self.settling.push_back(
      async move {
        let printing = async {
          let called = Instant::now();
          let print = print_of(context, &spoken).await;
          (print, called.elapsed().as_millis() as u64)
        };
        let (words, (print, print_ms)) = tokio::join!(hearing, printing);

        Settled {
          from,
          to,
          unfinished,
          words,
          print,
          seconds: seconds_of(&spoken),
          print_ms,
          voice,
          began,
          ended,
          cut_at,
          behind_ms,
          owner,
          opening,
          pauses,
          sound,
        }
      }
      .boxed(),
    );
  }

  // How long ago the sample `at` of the sound sent was made, in milliseconds.
  fn ago(&self, at: u64) -> u64 {
    self.received.saturating_sub(at) / PER_MS + self.arrived.elapsed().as_millis() as u64
  }

  // What the talk's state has to tell that it has not: a sound heard, whether a part is being said, and while none is,
  // that an unfinished one was left there, and how far the sound holds no part and no sound still to be told.
  fn news(&mut self) -> Option<HearingEvent> {
    if let Some(told) = self.sounds.told() {
      return Some(HearingEvent::Sound {
        id: self.number(),
        from: told.from,
        to: told.to,
        began_ms: self.ago(told.from),
        quiet_ms: self.ago(told.to),
        sounds: told.sounds,
        at: Some(told.at),
        at_ms: Some(self.ago(told.at)),
        voice: None,
      });
    }

    let gone = POLICY.background.gone_ms * PER_MS;
    let heard = self.device_heard.is_some_and(|at| self.device.end() < at + gone);

    if heard != self.told_background {
      self.told_background = heard;

      return Some(HearingEvent::Background { on: heard });
    }

    if let Some(cut) = self.device_told.pop_front() {
      return Some(HearingEvent::Sound {
        id: self.number(),
        from: cut.from,
        to: cut.to,
        began_ms: self.ago(cut.from),
        quiet_ms: self.ago(cut.ended),
        sounds: vec![HeardSound {
          name: "Background speech".to_owned(),
          code: "speech".to_owned(),
          score: 1.0,
        }],
        at: None,
        at_ms: None,
        voice: Some(cut.owner),
      });
    }

    let on = self.parts.open() || !self.settling.is_empty() || (self.told_speaking && !self.parts.hushed());

    if on != self.told_speaking {
      self.told_speaking = on;

      return Some(HearingEvent::Speaking { on });
    }

    if !on
      && self.parts.hushed()
      && let Some((part, ended)) = self.resting
      && self.parts.end() >= ended + self.policy.rest_ms * PER_MS
    {
      self.resting = None;

      return Some(HearingEvent::Rested { part });
    }

    // Nor does a device's part still to be told begin before it.
    let device = self.sorting_from.iter().copied().chain([self.device.from()]).min();
    let to = self.parts.from().min(self.sounds.needed_from()).min(device.unwrap_or_default());

    if on || !self.parts.hushed() || to < self.told_quiet + QUIET_EVERY {
      return None;
    }

    self.told_quiet = to;

    Some(HearingEvent::Quiet {
      to: self.told_quiet,
    })
  }
}

// The pauses placed in a part's `text`, those whose hearing has not answered left out rather than waited for.
fn placed(text: &str, pauses: &[(u64, Hearing<'_>)]) -> Vec<HeardPause> {
  let mut placed: Vec<HeardPause> = Vec::new();

  for (from, hearing) in pauses {
    let Some(Ok(words)) = hearing.peek() else {
      continue;
    };
    let Some(at) = pauses::place(text, &words.text) else {
      continue;
    };

    if placed.last().is_none_or(|last| last.at != at) {
      placed.push(HeardPause { from: *from, at });
    }
  }

  placed
}

fn seconds_of(sound: &[i16]) -> f64 {
  sound.len() as f64 / f64::from(turn::SAMPLE_RATE)
}

// What an event says of the voice `number`.
fn speaker(named: Named, number: u32, utterance: Option<u64>) -> Speaker {
  Speaker {
    key: named.key,
    unknown: named.unknown,
    score: named.score,
    voices: named.voices as u32,
    utterance,
    number: Some(number),
    settled: named.settled,
    sure: named.sure,
  }
}

// Who spoke a part that is kept, written down in the talk.
async fn named(
  served: &Served,
  talk: &str,
  expected: &[String],
  settled: &Settled<'_>,
) -> Result<Speaker, String> {
  let context = &served.context;
  let print = settled.print.as_ref().map_err(Clone::clone)?;
  let enrolled = enrolled_people(context).await?;
  let said = Spoken {
    enrolled: &enrolled,
    expected,
    print: print.as_deref(),
    seconds: settled.seconds,
  };
  let named = context.speakers.name(
    talk,
    settled.voice,
    said,
    Naming::of(&context.languages.speakers),
    Instant::now(),
  );
  let utterance = named.utterance;

  Ok(speaker(named, settled.voice.number, utterance))
}

// The talk held over `socket` until it closes.
async fn talk(
  mut socket: WebSocket,
  served: Served,
  person: Option<i64>,
  asked: StreamQuery,
  names: Vec<String>,
  words: mpsc::Sender<heard::Word>,
) {
  let ear = match asked.service {
    Some(id) => match speech_services::used(&served, person, id, SpeechKind::Hearing).await {
      Ok(reached) => Ear::Service(id, Arc::new(reached)),
      Err(why) => {
        let _ = tell(&mut socket, &HearingEvent::failed(why.code, why.error)).await;

        return;
      }
    },
    None => match &served.context.settings.speech_server {
      Some(server) => Ear::Node(&server.address),
      None => return,
    },
  };
  let policy = POLICY.talk;
  let word_languages = match &ear {
    Ear::Node(_) => served.context.words.0.languages(&served.context.settings.words_folder()),
    Ear::Service(..) => None,
  };
  let mut talk = Talk {
    served: &served,
    ear,
    asked: &asked,
    names: Arc::new(names),
    lines: Arc::default(),
    last_lines: HashMap::new(),
    last_languages: HashMap::new(),
    last_language: None,
    unconfirmed: HashMap::new(),
    last_said: HashMap::new(),
    expected: Arc::new(
      asked.expected.split(',').filter(|key| !key.is_empty()).map(str::to_owned).collect(),
    ),
    tracker: 0,
    word_languages,
    policy,
    parts: Parts::new(policy, asked.silence_ms, asked.patience_ms)
      .taken_at(POLICY.background.sound_most_ms),
    device: Parts::new(policy, asked.silence_ms, asked.patience_ms).cut_at(POLICY.background.sound_most_ms),
    part: 0,
    restored: BTreeSet::new(),
    restoring: Vec::new(),
    device_heard: None,
    told_background: false,
    sorting: FuturesOrdered::new(),
    proofs: Proofs::new(POLICY.background),
    proving: FuturesUnordered::new(),
    sorting_from: VecDeque::new(),
    device_told: VecDeque::new(),
    sounds: Sounds::new(POLICY.live),
    said: Said::default(),
    card: None,
    warmed: false,
    voiced: tokio::time::Instant::now(),
    pending: Vec::new(),
    received: 0,
    arrived: Instant::now(),
    behind: None,
    heard_lull: None,
    told_speaking: false,
    told_quiet: 0,
    resting: None,
    numbered: 0,
    untagged: false,
    tagging: FuturesUnordered::new(),
    diarizing: FuturesUnordered::new(),
    hearings: FuturesUnordered::new(),
    judgings: FuturesUnordered::new(),
    wordings: FuturesUnordered::new(),
    cards: FuturesUnordered::new(),
    settling: FuturesOrdered::new(),
  };
  let held = Duration::from_secs(policy.card_hold_seconds);
  let mut sent_ended: Option<u64> = None;
  let mut unjudged = false;
  // The first byte of a sample whose second is still to come.
  let mut half: Option<u8> = None;

  loop {
    let event = tokio::select! {
      message = socket.recv() => {
        match message {
          Some(Ok(Message::Binary(bytes))) => {
            let mut sound = half.take().into_iter().collect::<Vec<u8>>();

            sound.extend_from_slice(&bytes);

            let (samples, rest) = sound.as_chunks::<2>();

            half = rest.first().copied();
            talk.receive(samples.iter().map(|&sample| i16::from_le_bytes(sample)).collect());
          }
          Some(Ok(Message::Text(said))) => talk.told(&said, &words),
          Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
          Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        }

        None
      }
      Some((sound, heard)) = talk.diarizing.next() => {
        match heard {
          Ok((heard, devices, cost)) => {
            talk.tell_behind(sound.len(), cost);
            talk.hear(&sound, &heard, devices);

            None
          }
          // Without who speaks no part can be told from the next.
          Err(why) => {
            eprintln!("voice: who speaks in a talk was not heard: {why}");
            let _ = tell(&mut socket, &HearingEvent::failed("failed", why)).await;

            break;
          }
        }
      }
      Some(heard) = talk.hearings.next() => talk.heard_so_far(heard),
      Some((part, from, heard)) = talk.wordings.next() => talk.worded(part, from, heard),
      Some((number, to, judged)) = talk.judgings.next() => {
        match judged {
          Ok(probability) => {
            let cuts = talk.parts.judged(number, to, probability);

            talk.follow(cuts);
            None
          }
          // Unjudged, a part ends at the patience; said once.
          Err(why) => {
            eprintln!("voice: a talk's pause was not judged: {why}");

            (!std::mem::replace(&mut unjudged, true)).then(|| HearingEvent::failed("turn-unjudged", why))
          }
        }
      }
      Some(heard) = talk.tagging.next() => {
        talk.tagged(heard);
        None
      }
      Some(_) = talk.cards.next() => None,
      Some((voice, person)) = talk.proving.next() => {
        if person {
          talk.proved(voice);
        }

        None
      }
      Some((cut, person)) = talk.sorting.next() => {
        talk.sorted(cut, person);
        None
      }
      Some(settled) = talk.settling.next() => {
        match settled.words.clone() {
          Err(why) => {
            talk.resting = None;
            Some(HearingEvent::failed(why.code, why.reason))
          }
          Ok(mut words) => match put_right(&served.context, &words.text).await {
            Err(why) => {
              talk.resting = None;
              Some(HearingEvent::failed(why.code, why.error))
            }
            Ok(text) if text.trim().is_empty() => None,
            Ok(text) => {
              let spoke = named(&served, &asked.talk, &talk.expected, &settled).await;
              let ms = settled.print_ms;

              if let Value::Object(timings) = &mut words.timings {
                match &spoke {
                  Ok(_) => timings.insert("speakerMs".to_owned(), json!(ms)),
                  Err(why) => timings.insert("speakerFailed".to_owned(), json!(why)),
                };
                timings.insert("settledMs".to_owned(), json!(settled.cut_at.elapsed().as_millis() as u64));
                timings.insert("behindMs".to_owned(), json!(settled.behind_ms));
              }

              let speaker = spoke.ok();

              let after_ms = sent_ended
                .replace(settled.ended)
                .map(|ended| settled.began.saturating_sub(ended) / PER_MS);

              let id = talk.number();
              let speaks_on = talk.parts.openings(settled.owner) > settled.opening;
              let more = settled.unfinished || speaks_on;
              // Doubted words are not passed on; the part still tells that something was said.
              let (text, pauses) = if words.words_sure {
                let pauses = placed(&text, &settled.pauses);

                (text, pauses)
              } else {
                (String::new(), Vec::new())
              };

              talk.resting = more.then_some((id, settled.ended));
              talk.carry(settled.voice, &text, &words, settled.sound.as_deref());

              let language = words
                .language
                .as_deref()
                .and_then(|name| served.context.languages.spelling()?.language_named(name))
                .map(str::to_owned);

              Some(HearingEvent::Part {
                id,
                text,
                from: settled.from,
                to: settled.to,
                more,
                speaks_on,
                after_ms,
                began_ms: talk.ago(settled.began),
                quiet_ms: talk.ago(settled.ended),
                language,
                language_sure: words.language_sure,
                words_sure: (!words.words_sure).then_some(false),
                timings: words.timings,
                speaker,
                pauses,
              })
            }
          },
        }
      }
      () = tokio::time::sleep_until(talk.voiced + held), if talk.card.is_some() => {
        // A hearing still out keeps its own hold to its end.
        talk.card = None;

        None
      }
    };

    for event in event.into_iter().chain(std::iter::from_fn(|| talk.news())) {
      if tell(&mut socket, &event).await.is_err() {
        return;
      }
    }
  }
}

async fn tell(socket: &mut WebSocket, event: &HearingEvent) -> Result<(), axum::Error> {
  let said = serde_json::to_string(event).map_err(axum::Error::new)?;

  socket.send(Message::Text(said.into())).await
}
