//! A line spoken by a speech API in the shape of OpenAI's `POST /v1/audio/speech` (`docs/voice-plan.md`, 「Which
//! road speaks a line」): the API, the model and the voice of it a voice folder's `voice.toml` names, the call that
//! answers a line's sound and the calls that list the models and the voices of a speech server on a node.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::StreamExt;
use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::context::Clocks;
use crate::script::reading::Language;
use crate::settings::{Settings, Unread};
use crate::speech::alerts;
use crate::speech::node::{self, NodeShell, Piece, Pieces};
use crate::store::voices::VoiceRow;
use crate::units::road_client;
use crate::wire::{Live, Model};

/// The engine a voice folder names for its lines to be spoken by a speech API.
pub const ENGINE: &str = "openai-speech";

// The most characters of a refusal's body its sentence carries.
const MOST_SAID: usize = 300;

// How many of an answer's first bytes tell whether they are bare samples.
const TELLING: usize = 16;

// The bytes of bare samples a part of a line is had with: 50 ms, in which no word can be heard, so a part that ends or
// breaks off before them may be asked again.
const HAD: usize = alerts::RATE as usize / 20 * 2;

// What the content types of texts and of encoded sounds open with. Bare samples have no one type of their own, so a type
// that is none of these tells nothing.
const NO_SAMPLES: [&str; 11] = [
  "text/",
  "application/json",
  "application/problem+json",
  "audio/mpeg",
  "audio/mp3",
  "audio/aac",
  "audio/mp4",
  "audio/webm",
  "audio/ogg",
  "audio/opus",
  "audio/flac",
];

// The curl exits a call is made again on while the speech server starts again. A line is asked again where the
// connection was refused (7); a hearing also where it ended before any answer (52, 55, 56), since its sound can be
// sent again whole.
const SPEAKING_AGAIN: &[u8] = &[7];
const HEARING_AGAIN: &[u8] = &[7, 52, 55, 56];

/// The `[speech]` table of a voice folder's `voice.toml`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
  /// The API's base address, which `/v1/audio/speech` stands under.
  pub address: String,
  /// The model the API is asked for.
  pub model: String,
  /// The voice's name as the API knows it.
  pub voice: String,
  /// The file under the data root's `env/` holding the API's key, where it wants one.
  pub key_file: Option<String>,
  /// Whether the voice laughs where it is handed the mark of a line of laughter alone.
  #[serde(default)]
  pub laughs: bool,
}

impl Speech {
  /// The key the API is asked with, none where the voice names no file of one.
  pub fn key(&self, settings: &Settings) -> Result<Option<String>, Unread> {
    match &self.key_file {
      Some(name) => settings.token(name),
      None => Ok(None),
    }
  }
}

#[derive(Deserialize)]
struct Declared {
  speech: Speech,
}

/// The `[speech]` table of a voice a speech API speaks, or why there is none: its engine is another, or its folder
/// does not say.
pub fn of(voice: &VoiceRow) -> Result<Speech, String> {
  let engine = voice.engine()?;

  if engine != ENGINE {
    return Err(format!("{} is a {engine} voice, which no speech API speaks", voice.name));
  }

  let file = Path::new(&voice.checkpoint).join("voice.toml");
  let text =
    std::fs::read_to_string(&file).map_err(|why| format!("{} cannot be read: {why}", file.display()))?;

  toml::from_str::<Declared>(&text)
    .map(|declared| declared.speech)
    .map_err(|why| format!("{} does not read: {why}", file.display()))
}

/// The code a speech server refuses a line it cannot read with.
pub const UNSAYABLE: &str = "unsayable-input";

/// A call of a speech API that came to nothing: the status and the error code it refused with, none where no refusal
/// of it stands, and the sentence saying what happened.
#[derive(Debug)]
pub struct Unspoken {
  pub status: Option<StatusCode>,
  pub code: Option<String>,
  pub why: String,
}

impl Unspoken {
  /// Whether the refusal is of the line's own words.
  pub fn unsayable(&self) -> bool {
    self.status == Some(StatusCode::BAD_REQUEST) && self.code.as_deref() == Some(UNSAYABLE)
  }
}

impl std::fmt::Display for Unspoken {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.why)
  }
}

fn unanswered(why: String) -> Unspoken {
  Unspoken {
    status: None,
    code: None,
    why,
  }
}

/// Whether the speech API at `address` is this service's own.
pub fn own(settings: &Settings, address: &str) -> bool {
  address.trim_end_matches('/') == settings.address.trim_end_matches('/')
}

/// The word the speech API at `address` is told a line's language by: always, where the API is this service's own;
/// another, which may refuse a field it does not know, is told of a language with no reading rules alone.
pub fn told<'a>(settings: &Settings, address: &str, language: &'a Language) -> Option<&'a str> {
  if own(settings, address) { Some(language.code()) } else { language.unruled_code() }
}

/// A line as the speech API is asked it: its words, who says them, the passage it is a sentence of, where its caller
/// names one, its language, and its place in a live talk.
pub struct Line<'a> {
  pub model: &'a str,
  pub voice: &'a str,
  pub input: &'a str,
  pub passage: Option<&'a str>,
  pub language: Option<&'a str>,
  pub live: Option<&'a Live>,
}

impl Line<'_> {
  fn body(&self, format: SoundFormat) -> Value {
    let mut body = json!({
      "model": self.model, "voice": self.voice, "input": self.input, "response_format": format.asked()
    });

    // Each left out where there is none: a speech API that knows no such field refuses it.
    if let Some(passage) = self.passage {
      body["passage"] = json!(passage);
    }

    if let Some(language) = self.language {
      body["language"] = json!(language);
    }

    if let Some(live) = self.live {
      body["live"] = json!(live);
    }

    body
  }
}

/// A line asked of the speech API at `address`, answered as soon as its first sound is there: where the API refuses
/// it, answers Opus asked of it with no Ogg sound, or does not answer within the speech answer's clock, that is the failure, and
/// otherwise the sound comes on as it is made.
pub async fn speak(
  clocks: &Clocks,
  address: &str,
  key: Option<&str>,
  line: &Line<'_>,
  format: SoundFormat,
) -> Result<Answering, Unspoken> {
  let opened = async {
    let answer = accepted(address, key, line, format).await?;
    let status = answer.status();
    let answering = sounding(address, answer).await?;

    held_to_ogg(address, format, &answering.first, Some(status))?;

    Ok(answering)
  };

  in_time(clocks, address, opened).await
}

/// A line asked of the speech API at `address` as bare samples: the answer, and the first 50 ms or more of its sound,
/// taken from it. An answer whose type or first bytes are a sound file's, or a text's, is the failure, since its bytes
/// taken for samples would be heard as noise: told by its type once its head came, and by its bytes once 16 did, so one
/// that then stands open is not waited for. So is one that ends or breaks off before those 50 ms, since the words asked
/// are not in it.
pub async fn speak_samples(
  clocks: &Clocks,
  address: &str,
  key: Option<&str>,
  line: &Line<'_>,
) -> Result<(Answering, Vec<u8>), Unspoken> {
  let no_samples = || unanswered(format!("the speech API at {address} answered no bare samples"));
  let opened = async {
    let answer = accepted(address, key, line, SoundFormat::Pcm).await?;
    let kind = answer.headers().get("content-type").and_then(|kind| kind.to_str().ok());

    if kind.is_some_and(names_no_samples) {
      return Err(no_samples());
    }

    sounding(address, answer).await
  };
  let mut answering = in_time(clocks, address, opened).await?;
  let mut opening = std::mem::take(&mut answering.first);

  answering.fill(&mut opening, TELLING, clocks).await?;

  let told = &opening[..opening.len().min(TELLING)];

  if is_sound_file(told) || is_text(told) {
    return Err(no_samples());
  }

  answering.fill(&mut opening, HAD, clocks).await?;

  if opening.len() < HAD {
    return Err(unanswered(format!(
      "the speech API at {address} ended its sound after {} bytes, too few to hold a word",
      opening.len()
    )));
  }

  Ok((answering, opening))
}

// The answer to a line asked of the speech API, once its head came with no refusal.
async fn accepted(
  address: &str,
  key: Option<&str>,
  line: &Line<'_>,
  format: SoundFormat,
) -> Result<reqwest::Response, Unspoken> {
  let client = road_client(address).map_err(|why| unanswered(why.to_string()))?;
  let mut request = client.post(speech_url(address, "/v1/audio/speech")).json(&line.body(format));

  if let Some(key) = key {
    request = request.bearer_auth(key);
  }

  let answer = request.send().await.map_err(|why| silent(address, why))?;
  let status = answer.status();

  if !status.is_success() {
    return Err(refusal(address, status, &answer.text().await.unwrap_or_default()));
  }

  Ok(answer)
}

// `begun`, its failure said.
async fn sounding(address: &str, answer: reqwest::Response) -> Result<Answering, Unspoken> {
  begun(address, answer).await.map_err(|why| match why {
    NotBegun::BrokeOff(why) => {
      unanswered(format!("the speech API at {address} broke off its answer: {why}"))
    }
    NotBegun::NoSound => no_sound(address),
  })
}

/// Why an answer never came to its first sound.
pub(crate) enum NotBegun {
  BrokeOff(reqwest::Error),
  NoSound,
}

/// The answer a speech API began, held once its first bytes of sound are there.
pub(crate) async fn begun(address: &str, answer: reqwest::Response) -> Result<Answering, NotBegun> {
  let timing = answer
    .headers()
    .get("speech-timing")
    .and_then(|said| said.to_str().ok())
    .map(str::to_owned);
  let mut rest = answer.bytes_stream().fuse().boxed();
  let first = loop {
    match rest.next().await {
      Some(Ok(bytes)) if bytes.is_empty() => {}
      Some(Ok(bytes)) => break bytes.to_vec(),
      Some(Err(why)) => return Err(NotBegun::BrokeOff(why)),
      None => return Err(NotBegun::NoSound),
    }
  };

  Ok(Answering {
    timing,
    first,
    rest,
    address: address.to_owned(),
  })
}

/// A speech API's answer whose first sound is there: the server's own timing header where it sent one, the first bytes,
/// which are checked to be Ogg where Opus was asked, and the rest as it comes.
pub struct Answering {
  pub timing: Option<String>,
  pub first: Vec<u8>,
  rest: futures_util::stream::BoxStream<'static, Result<axum::body::Bytes, reqwest::Error>>,
  address: String,
}

/// Why a sound stopped before its end.
pub(crate) enum Stopped {
  StoodStill,
  BrokeOff(reqwest::Error),
}

impl Answering {
  // `opening` grown by the sound as it comes until it holds `least` bytes or the sound ended.
  async fn fill(&mut self, opening: &mut Vec<u8>, least: usize, clocks: &Clocks) -> Result<(), Unspoken> {
    while opening.len() < least {
      let Some(bytes) = self.next(clocks).await? else { break };

      opening.extend_from_slice(&bytes);
    }

    Ok(())
  }

  /// The next bytes of the sound, none once it ended; a sound the API does not go on with within the speech answer's
  /// clock, or breaks off, is the failure.
  pub async fn next(&mut self, clocks: &Clocks) -> Result<Option<axum::body::Bytes>, Unspoken> {
    self.piece(clocks).await.map_err(|why| {
      let address = &self.address;

      unanswered(match why {
        Stopped::StoodStill => format!(
          "the speech API at {address} stood still for {} in its sound",
          node::span(clocks.speech_answer)
        ),
        Stopped::BrokeOff(why) => format!("the speech API at {address} broke off its sound: {why}"),
      })
    })
  }

  /// `next`, its failure told apart.
  pub(crate) async fn piece(&mut self, clocks: &Clocks) -> Result<Option<axum::body::Bytes>, Stopped> {
    match clocks.within(clocks.speech_answer, self.rest.next()).await {
      None => Err(Stopped::StoodStill),
      Some(piece) => piece.transpose().map_err(Stopped::BrokeOff),
    }
  }
}

/// A line's sound as the speech server on a node makes it: the server's own timing of the stages up to its first sound,
/// the first bytes of the stream, which are checked to be Ogg, and the rest of it as it comes.
pub struct Sound {
  pub timing: Option<String>,
  pub first: Vec<u8>,
  /// When the node wrote `first` (Unix ms), where it said.
  pub first_written: Option<u64>,
  pub rest: Pieces,
}

/// The sound a line is asked in of the speech server on a node: OGG/Opus, or bare 16-bit mono samples at 24 kHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundFormat {
  Opus,
  Pcm,
}

impl SoundFormat {
  fn asked(self) -> &'static str {
    match self {
      Self::Opus => "opus",
      Self::Pcm => "pcm",
    }
  }
}

/// A line asked of the speech server on a node, answered as soon as its first sound is there: where the server
/// refuses it, answers Opus asked of it with no Ogg sound, or does not answer within the speech answer's clock, that is the failure, and
/// otherwise the sound comes on as it is made. The node call is ended as `rest` is let go of.
pub async fn speak_stream(
  address: &str,
  node: &NodeShell,
  line: &Line<'_>,
  format: SoundFormat,
) -> Result<Sound, Unspoken> {
  let body = line.body(format);
  let url = speech_url(address, "/v1/audio/speech");
  let mut rest = node::speech_stream(node, "POST", &url, Some(node::Sent::json(&body)), SPEAKING_AGAIN);
  let mut timing = None;

  let (first, first_written) = loop {
    match rest.recv().await {
      Some(Ok(Piece::Timing(said))) => timing = Some(said),
      Some(Ok(Piece::Data(bytes, written))) => break (bytes, written),
      Some(Ok(Piece::Refused { status, said })) => {
        let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;

        return Err(refusal(address, status, &said));
      }
      Some(Err(why)) => return Err(silent(address, why)),
      None => return Err(no_sound(address)),
    }
  };

  held_to_ogg(address, format, &first, None)?;

  Ok(Sound {
    timing,
    first,
    first_written,
    rest,
  })
}

#[derive(Deserialize)]
struct Card {
  reader: Option<String>,
}

/// Whether the speech server at `address` on a node says its reader is still getting ready, as its `GET /v1/card` does.
pub async fn reader_preparing(clocks: &Clocks, address: &str, node: &NodeShell) -> Result<bool, Unspoken> {
  let (_, body) = answered(clocks, address, node, "/v1/card").await?;

  Ok(serde_json::from_slice::<Card>(&body).is_ok_and(|card| card.reader.as_deref() == Some("preparing")))
}

#[derive(Deserialize)]
struct Listed {
  data: Vec<Model>,
}

#[derive(Deserialize)]
struct Installed {
  voices: Vec<String>,
}

/// What a sound is heard by beside itself. A `prefix` is taken with a `language`, or with `heard`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Asked<'a> {
  pub language: Option<&'a str>,
  /// What was already heard of the sound's start, which the words go on from.
  pub prefix: Option<&'a str>,
  /// The language the prefix was heard in, where `language` names none; the server drops a prefix of another language
  /// than the one it then hears.
  pub heard: Option<&'a str>,
  /// Names to listen for.
  pub names: &'a [String],
  /// The lines said just before the sound.
  pub lines: &'a [String],
  /// The language the speaker was last surely heard in, where `language` names none.
  pub spoken: Option<&'a str>,
  /// What the speaker last said in it, taken with `spoken` alone.
  pub before: Option<&'a Before>,
}

/// A sound a voice said and the words heard in it, which a short sound of the voice may be heard to go on from.
#[derive(Debug)]
pub struct Before {
  pub wav: Vec<u8>,
  pub text: String,
}

/// What the speech server at `address` on a node hears in a WAV, its JSON answer as it wrote it, within the speech
/// answer's clock. What was said before makes the body JSON, so it stands in no URL.
pub async fn hear(
  clocks: &Clocks,
  address: &str,
  node: &NodeShell,
  sound: Vec<u8>,
  asked: Asked<'_>,
) -> Result<Vec<u8>, Unspoken> {
  let Asked {
    language,
    prefix,
    heard,
    names,
    lines,
    spoken,
    before,
  } = asked;
  let url = speech_url(address, "/v1/audio/transcriptions");
  let mut url = reqwest::Url::parse(&url).map_err(|why| silent(address, why))?;

  let names = (!names.is_empty()).then(|| names.join(","));

  if language.is_some() || prefix.is_some() || names.is_some() || spoken.is_some() {
    let asked = [
      ("language", language),
      ("prefix", prefix),
      ("heard", heard),
      ("names", names.as_deref()),
      ("spoken", spoken),
    ];

    url
      .query_pairs_mut()
      .extend_pairs(asked.into_iter().filter_map(|(name, said)| Some((name, said?))));
  }
  let body = if lines.is_empty() && before.is_none() {
    node::Sent {
      kind: "audio/wav",
      bytes: sound,
    }
  } else {
    let mut body = json!({ "audio": BASE64.encode(sound), "lines": lines });

    if let Some(before) = before {
      body["before"] = json!({ "audio": BASE64.encode(&before.wav), "text": before.text });
    }

    node::Sent::json(&body)
  };
  let asked = async {
    let (status, body) = node::speech_on_node(node, "POST", url.as_str(), Some(body), HEARING_AGAIN)
      .await
      .map_err(|why| silent(address, why))?;
    let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;

    said_well(address, status, body)
  };

  in_time(clocks, address, asked).await
}

/// When each of `units` is said in a sound, as the speech server at `address` on a node answers it, its JSON answer
/// as it wrote it, within the speech answer's clock.
pub async fn align(
  clocks: &Clocks,
  address: &str,
  node: &NodeShell,
  sound: &[u8],
  units: &[&str],
) -> Result<Vec<u8>, Unspoken> {
  let url = speech_url(address, "/v1/audio/alignments");
  let body = node::Sent::json(&json!({ "audio": BASE64.encode(sound), "units": units }));
  let asked = async {
    let (status, body) = node::speech_on_node(node, "POST", &url, Some(body), &[])
      .await
      .map_err(|why| silent(address, why))?;
    let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;

    said_well(address, status, body)
  };

  in_time(clocks, address, asked).await
}

// A 2xx answer's body, any other status being the refusal it is.
fn said_well(address: &str, status: StatusCode, body: Vec<u8>) -> Result<Vec<u8>, Unspoken> {
  if status.is_success() {
    return Ok(body);
  }

  Err(refusal(address, status, &String::from_utf8_lossy(&body)))
}

/// The models the speech server at `address` on a node names, as its `GET /v1/models` lists them.
pub async fn models(clocks: &Clocks, address: &str, node: &NodeShell) -> Result<Vec<Model>, Unspoken> {
  list::<Listed>(clocks, address, node, "/v1/models", "models")
    .await
    .map(|listed| listed.data)
}

/// The voices installed on the speech server at `address` on a node, as its `GET /v1/voices` lists them.
pub async fn voices(clocks: &Clocks, address: &str, node: &NodeShell) -> Result<Vec<String>, Unspoken> {
  list::<Installed>(clocks, address, node, "/v1/voices", "voices")
    .await
    .map(|installed| installed.voices)
}

async fn list<T: DeserializeOwned>(
  clocks: &Clocks,
  address: &str,
  node: &NodeShell,
  path: &str,
  what: &str,
) -> Result<T, Unspoken> {
  let (status, body) = answered(clocks, address, node, path).await?;

  serde_json::from_slice(&body).map_err(|why| {
    unanswered(format!("the speech API at {address} answered {status} with no list of {what}: {why}"))
  })
}

// The status and the body of the 2xx answer of the server on a node to one read, within the speech answer's clock.
async fn answered(
  clocks: &Clocks,
  address: &str,
  node: &NodeShell,
  path: &str,
) -> Result<(StatusCode, Vec<u8>), Unspoken> {
  let url = speech_url(address, path);
  let asked = async {
    let (status, body) = node::speech_on_node(node, "GET", &url, None, &[])
      .await
      .map_err(|why| silent(address, why))?;
    let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;

    Ok((status, said_well(address, status, body)?))
  };

  in_time(clocks, address, asked).await
}

fn silent(address: &str, why: impl std::fmt::Display) -> Unspoken {
  unanswered(format!("the speech API at {address} did not answer: {why}"))
}

fn speech_url(address: &str, path: &str) -> String {
  format!("{}{path}", address.trim_end_matches('/'))
}

// A speech server names its code at `error.code`, this service's own speech API at `code`.
fn refusal_code(said: &str) -> Option<String> {
  let said: serde_json::Value = serde_json::from_str(said).ok()?;

  said["error"]["code"].as_str().or_else(|| said["code"].as_str()).map(str::to_owned)
}

fn refusal(address: &str, status: StatusCode, said: &str) -> Unspoken {
  let code = refusal_code(said);
  let said: String = said.trim().chars().take(MOST_SAID).collect();

  Unspoken {
    status: Some(status),
    code,
    why: format!("the speech API at {address} answered {status}: {said}"),
  }
}

fn no_sound(address: &str) -> Unspoken {
  unanswered(format!("the speech API at {address} answered with no sound"))
}

fn names_no_samples(content_type: &str) -> bool {
  NO_SAMPLES
    .iter()
    .any(|kind| content_type.get(..kind.len()).is_some_and(|opening| opening.eq_ignore_ascii_case(kind)))
}

// Whether bytes open a sound file: one of Ogg, WAV, FLAC, WebM, MP4, MP3 or AAC, MP3 with its tags or with its first
// frame and AAC with an ADTS one.
fn is_sound_file(bytes: &[u8]) -> bool {
  [&b"OggS"[..], b"RIFF", b"ID3", b"fLaC", b"\x1a\x45\xdf\xa3"]
    .iter()
    .any(|start| bytes.starts_with(start))
    || bytes.get(4..8) == Some(b"ftyp")
    || opens_mp3_frame(bytes)
    || opens_adts_frame(bytes)
}

// Whether bytes open an MPEG Layer III frame: its sync, a version, the layer, a bit rate and a sample rate that stand in
// the format's tables. The sync alone also opens samples just under silence.
fn opens_mp3_frame(bytes: &[u8]) -> bool {
  let &[sync, kind, rates, ..] = bytes else { return false };
  let (version, layer) = (kind >> 3 & 0b11, kind >> 1 & 0b11);
  let (bit_rate, sample_rate) = (rates >> 4, rates >> 2 & 0b11);

  sync == 0xff
    && kind >> 5 == 0b111
    && version != 0b01
    && layer == 0b01
    && (1..15).contains(&bit_rate)
    && sample_rate != 0b11
}

// Whether bytes open an ADTS frame of one or two channels, however it is marked: its sync and a sample rate that stands
// in the format's table. Taken for samples, one or two channels leap past 16,000 at the second sample, which speech
// opening as near silence as the first does not. A frame that leaves its channels to its data does not leap so, and
// speech may open as it does.
fn opens_adts_frame(bytes: &[u8]) -> bool {
  let &[sync, kind, rates, marks, ..] = bytes else { return false };
  let (sample_rate, channels) = (rates >> 2 & 0b1111, (rates & 0b1) << 2 | marks >> 6);

  sync == 0xff && kind & 0xf6 == 0xf0 && sample_rate < 13 && (1..=2).contains(&channels)
}

// Whether bytes are UTF-8 text, its last letter whole or cut. Samples near silence are UTF-8 too, of control characters.
fn is_text(bytes: &[u8]) -> bool {
  let whole = match std::str::from_utf8(bytes) {
    Ok(_) => bytes.len(),
    Err(why) if why.error_len().is_none() => why.valid_up_to(),
    Err(_) => return false,
  };
  let text = String::from_utf8_lossy(&bytes[..whole]);

  !text.is_empty()
    && text.chars().all(|letter| !letter.is_control() || matches!(letter, '\t' | '\n' | '\r'))
}

// A sound asked as Opus opens on an Ogg page; `status` is named where the call saw it.
fn held_to_ogg(
  address: &str,
  format: SoundFormat,
  first: &[u8],
  status: Option<StatusCode>,
) -> Result<(), Unspoken> {
  if format != SoundFormat::Opus || first.starts_with(b"OggS") {
    return Ok(());
  }

  let status = status.map(|status| format!("{status} ")).unwrap_or_default();

  Err(unanswered(format!(
    "the speech API at {address} answered {status}with no Ogg/Opus sound"
  )))
}

// What a call of the speech API came to within the speech answer's clock.
async fn in_time<T>(
  clocks: &Clocks,
  address: &str,
  call: impl Future<Output = Result<T, Unspoken>>,
) -> Result<T, Unspoken> {
  clocks.within(clocks.speech_answer, call).await.unwrap_or_else(|| {
    Err(unanswered(format!(
      "the speech API at {address} did not answer within {}",
      node::span(clocks.speech_answer)
    )))
  })
}
