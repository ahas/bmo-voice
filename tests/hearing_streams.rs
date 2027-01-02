//! The socket a live talk is heard over (`docs/boundary-api.md`, 「Spoken talk」): parts opened and ended by who speaks,
//! the words so far while one is said, a pause ended by what it sounds like or by its length, and who may open one.
//! A sound here says who speaks by its amplitude, which the stand-in diarizer reads.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::languages::Languages;
use bmo_voice::speech::live_models::{CLASSES, Ears, FRAME_SAMPLES, LiveEars, VOICES};
use bmo_voice::speech::pauses;
use bmo_voice::speech::turn::{Judge, Turns};
use bmo_voice::speech::words_so_far::{PartStream, WordsEar, WordsSoFar};
use bmo_voice::store::voices;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use super::briefings::{TOKEN, call};
use super::demands::{self, Answer};
use super::scratch::Scratch;
use super::speech_api::{
  Server, asked_for, nobody_at, say, served_on_nodes, served_on_nodes_with, speech_routes, speech_server,
  until,
};
use super::speech_services::engine;
use super::support::lay_onnx_runtime;
use super::voiceprints::{KEY, keyed, learn, send};

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const STREAM: &str = "/hearing-streams?language=ko&talk=7-1&silenceMs=300&patienceMs=1200";
const UNNAMED: &str = "/hearing-streams?talk=7-1&silenceMs=300&patienceMs=1200";

/// Judges every pause `probability`, once `open` lets it.
#[derive(Debug)]
pub(crate) struct Stub {
  probability: f32,
  open: Semaphore,
  asked: Mutex<u32>,
}

impl Judge for Stub {
  fn judge(&self, _file: PathBuf, _samples: Vec<f32>) -> BoxFuture<'_, Result<f32, String>> {
    Box::pin(async move {
      *self.asked.lock().unwrap() += 1;
      drop(self.open.acquire().await.expect("the judge stands"));

      Ok(self.probability)
    })
  }
}

pub(crate) fn stub(probability: f32, open: bool) -> Arc<Stub> {
  Arc::new(Stub {
    probability,
    open: Semaphore::new(usize::from(open)),
    asked: Mutex::new(0),
  })
}

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

pub(crate) async fn open(
  at: SocketAddr,
  path: &str,
  token: &str,
  person: Option<&str>,
) -> Result<Socket, u16> {
  let mut request = format!("ws://{at}{path}").into_client_request().expect("a request");
  let headers = request.headers_mut();

  headers.insert("authorization", format!("Bearer {token}").parse().expect("a header"));

  if let Some(person) = person {
    headers.insert("owner-key", person.parse().expect("a header"));
  }

  match connect_async(request).await {
    Ok((socket, _)) => Ok(socket),
    Err(Error::Http(answer)) => Err(answer.status().as_u16()),
    Err(why) => panic!("{why}"),
  }
}

const NOBODY: i16 = 0;
// The two speakers' prints are as unlike as prints can be: the test speaker model answers a sound's first samples.
const FIRST: i16 = 1_000;
const SECOND: i16 = -1_000;
const BOTH: i16 = 3_000;
const DOG: i16 = 2_000;

/// Hears the first speaker in the first channel and the second in the second, by amplitude.
#[derive(Debug)]
struct Amplitudes;

impl Ears for Amplitudes {
  fn voices(
    &self,
    _file: PathBuf,
    samples: Vec<f32>,
  ) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>> {
    Box::pin(async move {
      Ok(
        samples
          .chunks(FRAME_SAMPLES)
          .map(|frame| {
            let said = (frame[0] * 32_768.0) as i16;

            std::array::from_fn(|channel| match channel {
              0 => said == FIRST || said == BOTH,
              1 => said == SECOND || said == BOTH,
              _ => false,
            })
          })
          .collect(),
      )
    })
  }

  fn sounds(&self, _file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>> {
    Box::pin(async move {
      let mut probabilities = vec![0.0; CLASSES];
      let says = |who| samples.iter().any(|&sample| (sample * 32_768.0) as i16 == who);

      // The first speaker's sound is surely speech to the tagger, the second's not surely enough.
      if says(FIRST) {
        probabilities[3] = 0.9;
      } else if says(SECOND) {
        probabilities[3] = 0.7;
      }

      if samples.iter().any(|&sample| (sample * 32_768.0) as i16 == DOG) {
        probabilities[74] = 0.9;
      }

      Ok(probabilities)
    })
  }
}

// The speaker model the test model and the diarizer a file the stand-in never reads.
fn place_models(context: &Context) {
  lay_onnx_runtime();

  let speaker = context.settings.speaker_model_file();
  let diarizer = context.settings.diarizer_file();

  let sounds = context.settings.sounds_file();

  for file in [&speaker, &diarizer, &sounds] {
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("the folder is made");
  }

  std::fs::write(diarizer, "a stand-in").expect("the file is placed");
  std::fs::write(sounds, "a stand-in").expect("the file is placed");
  std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/speaker-first-samples.onnx"), speaker)
    .expect("the model is placed");
}

/// `ms` of sound saying `who` speaks, sent whole.
async fn sound(socket: &mut Socket, ms: usize, who: i16) {
  let samples: Vec<u8> = std::iter::repeat_n(who.to_le_bytes(), ms * 16).flatten().collect();

  socket.send(Message::binary(samples)).await.expect("the sound goes");
}

async fn tell(socket: &mut Socket, kind: &str) {
  socket.send(Message::text(json!({ "type": kind }).to_string())).await.expect("it goes");
}

async fn event(socket: &mut Socket) -> Value {
  let read = async {
    loop {
      let message = socket.next().await.expect("the socket stands").expect("a message");

      if let Message::Text(said) = message {
        return serde_json::from_str(&said).expect("an event");
      }
    }
  };

  tokio::time::timeout(Duration::from_secs(20), read).await.expect("an event comes")
}

/// Every event up to the one that tells nobody speaks any more.
async fn until_silent(socket: &mut Socket) -> Vec<Value> {
  let mut events = Vec::new();

  loop {
    events.push(event(socket).await);

    if events.last() == Some(&json!({ "type": "speaking", "on": false })) {
      return events;
    }
  }
}

fn of<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
  events.iter().filter(|event| event["type"] == kind).collect()
}

/// The next event of the kind `kind`, those of other kinds passed over.
async fn next(socket: &mut Socket, kind: &str) -> Value {
  loop {
    let event = event(socket).await;

    if event["type"] == kind {
      return event;
    }
  }
}

// The WAV of a hearing's body, and the lines that came with it.
fn taken_apart(kind: &str, body: &[u8]) -> (Vec<u8>, Option<Value>) {
  if kind != "application/json" {
    return (body.to_vec(), None);
  }

  let mut body: Value = serde_json::from_slice(body).expect("a JSON hearing");
  let wav = STANDARD.decode(body["audio"].as_str().expect("its sound")).expect("in base64");

  (wav, Some(body["lines"].take()))
}

// The samples of each WAV the speech server was handed, and its query.
fn heard(server: &Server) -> Vec<(usize, String)> {
  server
    .heard
    .lock()
    .unwrap()
    .iter()
    .map(|(kind, query, body)| ((taken_apart(kind, body).0.len() - 44) / 2, query.clone()))
    .collect()
}

// The samples of each WAV the speech server was handed, and the lines that came with it.
fn heard_after(server: &Server) -> Vec<(usize, Option<Value>)> {
  server
    .heard
    .lock()
    .unwrap()
    .iter()
    .map(|(kind, _, body)| {
      let (wav, lines) = taken_apart(kind, body);

      ((wav.len() - 44) / 2, lines)
    })
    .collect()
}

// What the last hearing asked went with as said before: the samples of its WAV and its words.
fn went_before(server: &Server) -> Option<(usize, String)> {
  let heard = server.heard.lock().unwrap();
  let (kind, _, body) = heard.last().expect("something was heard");

  if kind != "application/json" {
    return None;
  }

  let body: Value = serde_json::from_slice(body).expect("a JSON hearing");
  let before = body.get("before")?;
  let wav = STANDARD.decode(before["audio"].as_str().expect("its sound")).expect("in base64");

  Some(((wav.len() - 44) / 2, before["text"].as_str().expect("its words").to_owned()))
}

async fn said_before(socket: &mut Socket, lines: &[&str]) {
  socket
    .send(Message::text(json!({ "lines": lines }).to_string()))
    .await
    .expect("it goes");
}

pub(crate) struct Stand {
  server: Arc<Server>,
  master: Arc<demands::Stand>,
  pub(crate) engine: SocketAddr,
  pub(crate) router: Router,
  pub(crate) db: sea_orm::DatabaseConnection,
  node: Arc<super::speech_api::ShellNode>,
}

/// The stand-in ears behind a gate, keeping the frames of each hearing asked and counting the taggings.
#[derive(Clone, Debug)]
struct Slow {
  open: Arc<Semaphore>,
  asked: Arc<Mutex<Vec<usize>>>,
  tagged: Arc<Mutex<usize>>,
}

fn slow(permits: usize) -> Slow {
  Slow {
    open: Arc::new(Semaphore::new(permits)),
    asked: Arc::default(),
    tagged: Arc::default(),
  }
}

impl Ears for Slow {
  fn voices(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>> {
    Box::pin(async move {
      self.asked.lock().unwrap().push(samples.len() / FRAME_SAMPLES);
      self.open.acquire().await.expect("the ears stand").forget();
      Amplitudes.voices(file, samples).await
    })
  }

  fn sounds(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>> {
    *self.tagged.lock().unwrap() += 1;
    Amplitudes.sounds(file, samples)
  }
}

// The engine with the stand-in ears, speech server and `judge`.
pub(crate) async fn stand(scratch: &Scratch, judge: Arc<Stub>) -> Stand {
  stand_hearing(scratch, judge, Arc::new(Amplitudes)).await
}

async fn stand_hearing(scratch: &Scratch, judge: Arc<Stub>, ears: Arc<dyn Ears>) -> Stand {
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;

  stand_at(scratch, judge, ears, server, at, Clocks::default(), WordsEar::default()).await
}

pub(crate) async fn stand_timed(scratch: &Scratch, clocks: Clocks) -> Stand {
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;

  stand_at(scratch, stub(0.95, true), Arc::new(Amplitudes), server, at, clocks, WordsEar::default()).await
}

// The same engine with the speech server at `at`, which `server` answers for where it listens.
async fn stand_at(
  scratch: &Scratch,
  judge: Arc<Stub>,
  ears: Arc<dyn Ears>,
  server: Arc<Server>,
  at: SocketAddr,
  clocks: Clocks,
  words: WordsEar,
) -> Stand {
  let (master, road) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes_with(scratch, at, Some(road), &[], clocks).await;
  // Voices are named only where their prints can be read.
  let mut served = keyed(served, Some(KEY), false);
  let context = Arc::get_mut(&mut served.context).expect("nothing else holds it yet");

  context.ears = LiveEars(ears);
  context.turns = Turns(judge);
  context.words = words;
  // The languages heard are told by their codes, which ICU knows.
  context.languages = Arc::new(Languages::shipped().spelled_by(Some(super::other_languages::icu())));
  place_models(context);

  let db = context.db.clone();
  let router = router(served);

  Stand {
    server,
    master,
    engine: serve(router.clone()).await,
    router,
    db,
    node,
  }
}

#[tokio::test]
async fn a_voice_opens_a_part_and_a_pause_judged_finished_ends_it() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  // Text says nothing the sound does not.
  tell(&mut socket, "pause").await;
  sound(&mut socket, 400, FIRST).await;
  assert_eq!(event(&mut socket).await, json!({ "type": "speaking", "on": true }));

  // The first two hearings of a part hear it afresh, the next goes on from its words.
  let partial = next(&mut socket, "partial").await;

  assert_eq!(
    (&partial["text"], &partial["speaker"]["number"]),
    (&json!("heard"), &json!(1)),
    "{partial}"
  );
  assert!(partial["speaker"]["utterance"].is_null(), "{partial}");

  for _ in 0..2 {
    sound(&mut socket, 400, FIRST).await;
    assert_eq!(next(&mut socket, "partial").await["text"], "heard");
  }

  let asked = heard(&stand.server);

  assert_eq!(asked.len(), 3, "{asked:?}");
  assert!(!asked[0].1.contains("prefix") && !asked[1].1.contains("prefix"), "{asked:?}");
  assert!(asked[2].1.contains("prefix=heard"), "{asked:?}");

  sound(&mut socket, 400, NOBODY).await;

  let events = until_silent(&mut socket).await;
  // Nobody speaks only once the part has been told.
  let part = &events[events.len() - 2];

  assert_eq!(part["type"], "part", "{events:?}");
  // Cut in the middle of the 400 ms the voice had stopped for.
  assert_eq!(
    (&part["from"], &part["to"], &part["more"]),
    (&json!(0), &json!(22_400), &json!(false)),
    "{part}"
  );
  assert_eq!(part["text"], "heard");
  assert!(part["quietMs"].as_u64().is_some_and(|quiet| quiet >= 400), "{part}");
  assert!(part.get("afterMs").is_none(), "{part}");
  assert_eq!(part["timings"]["node"], "node-a", "{part}");
  assert_eq!(stand.master.asked.lock().unwrap().len(), 1, "one card holds the whole talk");
  assert!(stand.master.given.lock().unwrap().is_empty(), "the card is held between hearings");

  drop(socket);
  until("the card went back with the socket", async || {
    !stand.master.given.lock().unwrap().is_empty()
  })
  .await;
}

// The samples of the WAVs handed to the speech server, once one of `samples` is among them.
async fn heard_at(server: &Server, samples: usize) -> Vec<usize> {
  until("the sound is heard", async || {
    heard(server).iter().any(|&(length, _)| length == samples)
  })
  .await;
  heard(server).into_iter().map(|(length, _)| length).collect()
}

#[tokio::test]
async fn words_nobody_goes_on_from_are_heard_once_before_their_pause_and_that_hearing_serves_the_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  heard_at(&stand.server, 6_400).await;
  // Silent for less than the 300 ms of a pause.
  sound(&mut socket, 200, NOBODY).await;

  let early = heard_at(&stand.server, 9_600).await;

  sound(&mut socket, 200, NOBODY).await;

  assert_eq!(next(&mut socket, "part").await["text"], "heard");
  assert_eq!(heard_at(&stand.server, 9_600).await, early);
}

#[tokio::test]
async fn words_gone_on_with_after_a_short_break_are_heard_again_with_the_rest() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 200, NOBODY).await;
  heard_at(&stand.server, 9_600).await;
  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 200, NOBODY).await;

  let asked = heard_at(&stand.server, 19_200).await;

  sound(&mut socket, 200, NOBODY).await;

  let part = next(&mut socket, "part").await;

  assert_eq!(asked.iter().max(), Some(&19_200), "{asked:?}");
  assert!(part["to"].as_u64() >= Some(16_000), "{part}");
}

#[tokio::test]
async fn a_part_ends_where_its_voice_stops_while_another_goes_on_in_a_part_of_its_own() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.1, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 800, BOTH).await;
  sound(&mut socket, 800, SECOND).await;
  sound(&mut socket, 1_200, NOBODY).await;

  let events = until_silent(&mut socket).await;
  let parts = of(&events, "part");

  assert_eq!(of(&events, "speaking").len(), 2, "speech goes on from one part to the next: {events:?}");
  assert_eq!(parts.len(), 2, "{events:?}");
  assert_eq!((&parts[0]["from"], &parts[0]["to"]), (&json!(0), &json!(25_600)), "{}", parts[0]);
  assert_eq!((&parts[1]["from"], &parts[1]["to"]), (&json!(25_600), &json!(48_000)), "{}", parts[1]);
  // Another voice speaking on says nothing of whether this one had finished.
  assert_eq!(parts[0]["more"], false);
  // Each voice keeps its own number in the talk, and is nobody's until someone is registered.
  let spoke = |part: &Value| (part["speaker"]["number"].clone(), part["speaker"]["unknown"].clone());

  assert_eq!(
    (spoke(parts[0]), spoke(parts[1])),
    ((json!(1), json!(1)), (json!(2), json!(2))),
    "{events:?}"
  );
  assert_eq!(parts[1]["afterMs"], 0);
  assert!(parts[1]["id"].as_i64() > parts[0]["id"].as_i64());

  // The first part is heard anew from its own sound, not on from the words heard while it was said.
  let asked = heard(&stand.server);

  assert!(
    asked.iter().any(|(samples, query)| *samples == 25_600 && !query.contains("prefix")),
    "{asked:?}"
  );
}

#[tokio::test]
async fn unbroken_speech_heard_as_another_voice_for_a_moment_stays_one_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.1, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 1_200, FIRST).await;
  sound(&mut socket, 400, SECOND).await;
  sound(&mut socket, 1_200, FIRST).await;
  sound(&mut socket, 1_200, NOBODY).await;

  let events = until_silent(&mut socket).await;
  let parts = of(&events, "part");

  assert_eq!(parts.len(), 1, "{events:?}");
  assert!(parts[0]["to"].as_u64() >= Some(44_800), "{}", parts[0]);
  assert_eq!(parts[0]["speaker"]["number"], 1);
}

#[tokio::test]
async fn another_voice_going_on_without_a_break_gets_a_part_of_its_own() {
  // Too short to cut speech that goes on, so parted at the pause; then long enough to cut while it is said.
  for (said, quiet) in [(800, 1_200), (1_600, 0)] {
    let scratch = Scratch::new().await;
    let stand = stand(&scratch, stub(0.1, true)).await;
    let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

    sound(&mut socket, 1_200, FIRST).await;
    sound(&mut socket, said, SECOND).await;
    sound(&mut socket, quiet, NOBODY).await;

    let first = next(&mut socket, "part").await;

    assert_eq!((&first["from"], &first["to"]), (&json!(0), &json!(19_200)), "{said} {first}");
    assert_eq!(first["speaker"]["number"], 1, "{said} {first}");

    sound(&mut socket, 1_200, NOBODY).await;

    let second = next(&mut socket, "part").await;

    assert_eq!(second["from"], 19_200, "{said} {second}");
    assert_eq!(second["speaker"]["number"], 2, "{said} {second}");
  }
}

// The names a hearing's query asked the speech server to listen for.
fn names_of(query: &str) -> Option<String> {
  let url = reqwest::Url::parse(&format!("http://server/?{query}")).expect("a query");

  url.query_pairs().find(|(name, _)| name == "names").map(|(_, said)| said.into_owned())
}

#[tokio::test]
async fn a_talks_names_reach_the_speech_server_as_written_and_as_every_language_says_them() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let bmo = voices::shipped_names()
    .into_iter()
    .find(|name| name.written == "BMO")
    .expect("a seeded name");
  // Two names of one spelling count once towards the four listened for.
  let given = format!("{STREAM}&names=BMO,{},one,two,three,four", bmo.readings["ko"]);
  let path = reqwest::Url::parse(&format!("ws://server{given}")).expect("a path");
  let path = format!("{}?{}", path.path(), path.query().expect("a query"));
  let mut socket = open(stand.engine, &path, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  next(&mut socket, "partial").await;
  sound(&mut socket, 400, NOBODY).await;
  next(&mut socket, "part").await;

  let asked = heard(&stand.server);
  // The written name, every reading of it, then what the ruled languages say for it and the other names.
  let listened = format!("BMO,{},{},one,two,three", bmo.readings["en"], bmo.readings["ko"]);

  assert!(!asked.is_empty());
  assert!(
    asked.iter().all(|(_, query)| names_of(query).as_deref() == Some(listened.as_str())),
    "{asked:?}"
  );
}

#[tokio::test]
async fn a_speech_server_that_takes_no_names_still_hears_the_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  stand.server.takes_no_names.store(true, Ordering::SeqCst);

  let mut socket = open(stand.engine, &format!("{STREAM}&names=one"), TOKEN, None)
    .await
    .expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;

  assert_eq!(next(&mut socket, "part").await["text"], "heard");

  let asked = heard(&stand.server);

  assert!(asked.iter().any(|(_, query)| names_of(query).is_none()), "{asked:?}");
}

#[tokio::test]
async fn the_latest_lines_said_before_go_with_a_part_while_it_is_short() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  said_before(&mut socket, &["The kettle is on."]).await;
  said_before(&mut socket, &["Bring the lantern.", "Close the gate."]).await;
  // Any other text leaves them standing.
  tell(&mut socket, "pause").await;
  sound(&mut socket, 400, FIRST).await;
  next(&mut socket, "partial").await;
  sound(&mut socket, 3_000, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;
  next(&mut socket, "part").await;

  let asked = heard_after(&stand.server);
  let latest = Some(json!(["Bring the lantern.", "Close the gate."]));
  let (short, long): (Vec<_>, Vec<_>) = asked.iter().partition(|(samples, _)| *samples <= 48_000);

  assert!(!short.is_empty() && !long.is_empty(), "{asked:?}");
  assert!(short.iter().all(|(_, lines)| *lines == latest), "{asked:?}");
  assert!(long.iter().all(|(_, lines)| lines.is_none()), "{asked:?}");
  assert!(
    stand
      .server
      .heard
      .lock()
      .unwrap()
      .iter()
      .all(|(_, query, _)| !query.contains("lantern")),
    "a line stood in a URL"
  );
}

#[tokio::test]
async fn a_speech_server_that_takes_no_lines_still_hears_the_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  stand.server.takes_no_lines.store(true, Ordering::SeqCst);

  let mut socket = open(stand.engine, &format!("{STREAM}&names=one"), TOKEN, None)
    .await
    .expect("the socket opens");

  said_before(&mut socket, &["Bring the lantern."]).await;
  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;

  assert_eq!(next(&mut socket, "part").await["text"], "heard");

  let asked = heard_after(&stand.server);

  assert!(asked.iter().any(|(_, lines)| lines.is_none()), "{asked:?}");

  // The names, which this server takes, still go.
  let asked = heard(&stand.server);

  assert!(asked.iter().all(|(_, query)| names_of(query).as_deref() == Some("one")), "{asked:?}");
}

#[tokio::test]
async fn sound_nobody_speaks_in_is_heard_by_no_transcriber_and_is_told_quiet() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 8_400, NOBODY).await;

  // Five seconds of it at least, and short of the three a sound still to be told may begin in.
  let quiet = event(&mut socket).await;

  assert_eq!(quiet["type"], "quiet", "{quiet}");
  assert!(quiet["to"].as_u64().is_some_and(|to| (80_000..=86_400).contains(&to)), "{quiet}");
  assert!(heard(&stand.server).is_empty());
}

#[tokio::test]
async fn a_sound_nobody_speaks_is_told_once_and_nothing_is_quiet_past_where_it_began() {
  let scratch = Scratch::new().await;
  let ears = slow(Semaphore::MAX_PERMITS);
  let stand = stand_hearing(&scratch, stub(0.95, true), Arc::new(ears.clone())).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  // A second at a time, each tagged before the next: sound that waits together is tagged at its end alone.
  let seconds = [(8, NOBODY), (4, DOG), (12, NOBODY)];
  let seconds = seconds.into_iter().flat_map(|(count, who)| std::iter::repeat_n(who, count));

  for (sent, who) in seconds.enumerate() {
    sound(&mut socket, 1_000, who).await;
    until("the second is tagged", async || *ears.tagged.lock().unwrap() > sent).await;
  }

  let mut events = Vec::new();

  // The quiet that reaches past the barking comes after it was told.
  while events
    .last()
    .is_none_or(|event: &Value| event["to"].as_u64() < Some(256_000) || event["type"] != "quiet")
  {
    events.push(event(&mut socket).await);
  }

  let told = of(&events, "sound");

  assert_eq!(told.len(), 1, "{events:?}");
  assert_eq!(told[0]["sounds"][0]["code"], "dog", "{events:?}");
  assert!(told[0]["beganMs"].as_u64() > told[0]["quietMs"].as_u64(), "{events:?}");

  let from = told[0]["from"].as_u64().expect("a place");
  let at = events.iter().position(|event| event["type"] == "sound").expect("told");

  // The barking begins at 128000, and what is asked about reaches three seconds back from it.
  assert!((80_000..=128_000).contains(&from), "{events:?}");
  assert!(told[0]["at"].as_u64() >= Some(from) && told[0]["atMs"].as_u64().is_some(), "{events:?}");
  assert!(events[..at].iter().all(|event| event["to"].as_u64() <= Some(from)), "{events:?}");
  assert!(heard(&stand.server).is_empty());
}

#[tokio::test]
async fn a_judgement_of_a_pause_the_speaker_ended_cuts_nothing() {
  let scratch = Scratch::new().await;
  let judge = stub(0.95, false);
  let stand = stand(&scratch, judge.clone()).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;
  until("the pause is judged", async || *judge.asked.lock().unwrap() == 1).await;
  sound(&mut socket, 400, FIRST).await;
  until("the speech after the pause is heard", async || {
    heard(&stand.server).iter().any(|(samples, _)| *samples == 19_200)
  })
  .await;
  judge.open.add_permits(1);
  sound(&mut socket, 400, NOBODY).await;

  let part = next(&mut socket, "part").await;

  // The second pause's own cut, not the first's.
  assert_eq!((&part["from"], &part["to"]), (&json!(0), &json!(22_400)), "{part}");
}

#[tokio::test]
async fn a_talk_is_refused_before_the_upgrade_where_the_diarizer_is_missing() {
  let scratch = Scratch::new().await;
  let at = speech_server(Arc::new(Server::default())).await;
  let (_master, road) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, at, Some(road), &[]).await;

  place_models(&served.context);
  std::fs::remove_file(served.context.settings.diarizer_file()).expect("the diarizer is taken away");

  let engine = serve(router(served)).await;

  assert_eq!(open(engine, STREAM, TOKEN, None).await.err(), Some(500));
}

#[tokio::test]
async fn a_socket_opens_only_for_the_token_and_a_service_the_person_may_use_and_a_service_hears_whole_parts()
 {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let own = engine
    .register(
      Some("7"),
      json!({ "kind": "hearing", "provider": "both", "label": "mine", "address": "https://api.example.com/",
              "model": "model-h" }),
    )
    .await;
  let mut context = (*engine.context).clone();

  context.ears = LiveEars(Arc::new(Amplitudes));
  place_models(&context);

  let served = Served {
    context: Arc::new(context),
    ..engine.served.clone()
  };
  let at = serve(router(served)).await;
  let path = format!("{STREAM}&service={own}");

  assert_eq!(open(at, &path, "", Some("7")).await.err(), Some(401));
  assert_eq!(open(at, &path, TOKEN, Some("8")).await.err(), Some(409));
  assert_eq!(
    open(at, &STREAM.replace("patienceMs=1200", "patienceMs=100"), TOKEN, None).await.err(),
    Some(400)
  );

  let mut socket = open(at, &path, TOKEN, Some("7")).await.expect("its owner opens it");

  // A service is handed the sound and its language alone.
  said_before(&mut socket, &["Bring the lantern."]).await;
  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;
  // With the service's own judge and no model installed, only the patience ends a part.
  assert_eq!(next(&mut socket, "failed").await["code"], "turn-unjudged");
  sound(&mut socket, 800, NOBODY).await;

  let events = until_silent(&mut socket).await;

  assert!(of(&events, "partial").is_empty(), "{events:?}");

  let part = of(&events, "part")[0];

  assert_eq!(
    (&part["text"], &part["more"]),
    (&json!("model-h no key in ko"), &json!(false)),
    "{part}"
  );
  assert_eq!(part["timings"]["service"], own, "{part}");

  let path = format!("{UNNAMED}&service={own}").replace("talk=7-1", "talk=7-2");
  let mut socket = open(at, &path, TOKEN, Some("7")).await.expect("its owner opens it");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 1_200, NOBODY).await;

  assert_eq!(next(&mut socket, "part").await["text"], "model-h no key");
}

// Speaks until a sound over 3 s is heard and another hearing follows it, and answers how many went before that one.
async fn past_a_long_sound(socket: &mut Socket, server: &Server) -> usize {
  for _ in 0..3 {
    sound(socket, 400, FIRST).await;
    next(socket, "partial").await;
  }

  sound(socket, 2_000, FIRST).await;

  while !heard(server).iter().any(|&(samples, _)| samples > 48_000) {
    next(socket, "partial").await;
  }

  let short_and_first_long = heard(server).len();

  sound(socket, 400, FIRST).await;
  until("a hearing follows the long one", async || heard(server).len() > short_and_first_long).await;

  heard(server).iter().position(|&(samples, _)| samples > 48_000).expect("a long sound") + 1
}

#[tokio::test]
async fn a_talk_that_names_no_language_carries_on_only_one_heard_in_a_long_sound() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  *stand.server.names_language.lock().unwrap() = Some("English".to_owned());

  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");
  let carried = past_a_long_sound(&mut socket, &stand.server).await;
  let asked = heard(&stand.server);

  assert!(
    asked[..carried]
      .iter()
      .all(|(_, query)| !query.contains("heard=") && !query.contains("prefix=")),
    "{asked:?}"
  );
  assert!(
    asked[carried..]
      .iter()
      .all(|(_, query)| query.contains("heard=English") && query.contains("prefix=heard")),
    "{asked:?}"
  );
  assert!(asked.iter().all(|(_, query)| !query.contains("language=")), "{asked:?}");
}

#[tokio::test]
async fn a_part_tells_the_code_of_the_language_it_was_heard_in_where_one_is_named() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  for (heard, sure, code) in [
    (Some("German"), Some(true), json!("de")),
    (None, None, Value::Null),
    (Some("Cantonese"), Some(false), json!("yue")),
  ] {
    *stand.server.names_language.lock().unwrap() = heard.map(str::to_owned);
    *stand.server.language_sure.lock().unwrap() = sure;
    sound(&mut socket, 400, FIRST).await;
    sound(&mut socket, 400, NOBODY).await;

    let part = next(&mut socket, "part").await;

    assert_eq!((&part["language"], &part["languageSure"]), (&code, &json!(sure)), "{part}");
  }
}

#[tokio::test]
async fn a_speech_server_that_takes_no_heard_still_hears_the_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  *stand.server.names_language.lock().unwrap() = Some("English".to_owned());
  stand.server.takes_no_heard.store(true, Ordering::SeqCst);

  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  past_a_long_sound(&mut socket, &stand.server).await;
  sound(&mut socket, 400, NOBODY).await;

  assert_eq!(next(&mut socket, "part").await["text"], "heard");

  let asked = heard(&stand.server);
  let carried: Vec<usize> = (0..asked.len()).filter(|&at| asked[at].1.contains("heard=")).collect();

  assert!(!carried.is_empty(), "the words are never carried: {asked:?}");
  assert!(
    carried.iter().all(|&at| {
      asked[at + 1..]
        .iter()
        .any(|(samples, query)| *samples == asked[at].0 && !query.contains("prefix="))
    }),
    "{asked:?}"
  );
}

#[tokio::test]
async fn a_short_sound_goes_after_its_own_voices_last_sure_line_alone() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");
  let told = ["The kettle is on.", "Bring the lantern.", "Close the gate."];
  let after = |own: &str| json!([own, told[1], told[2]]);

  // Who speaks, what is heard and whether its language is sure, the lines told, and the lines that go.
  for (who, says, sure, said, lines) in [
    (FIRST, "one", Some(true), &told[..], json!(told)),
    (FIRST, "two", Some(false), &told[..], after("one")),
    (SECOND, "three", None, &told[..], json!(told)),
    (FIRST, "four", Some(true), &[][..], json!(["one"])),
    (SECOND, "five", Some(true), &[][..], json!(["three"])),
  ] {
    let before = heard_after(&stand.server).len();

    *stand.server.says.lock().unwrap() = vec![(0, says)];
    *stand.server.language_sure.lock().unwrap() = sure;
    said_before(&mut socket, said).await;
    sound(&mut socket, 400, who).await;
    sound(&mut socket, 400, NOBODY).await;

    let part = next(&mut socket, "part").await;
    let asked = heard_after(&stand.server);

    let written = if sure == Some(false) { "" } else { says };

    assert_eq!((&part["text"], &part["languageSure"]), (&json!(written), &json!(sure)), "{part}");
    assert!(
      asked[before..].iter().all(|(_, sent)| sent.as_ref() == Some(&lines)),
      "{says} {asked:?}"
    );
  }

  assert!(
    stand
      .server
      .heard
      .lock()
      .unwrap()
      .iter()
      .all(|(_, query, _)| !query.contains("lantern")),
    "a line stood in a URL"
  );
}

// Says `ms` of the first voice and answers the events up to the silence after it.
async fn said_alone(socket: &mut Socket, ms: usize) -> Vec<Value> {
  sound(socket, ms, FIRST).await;
  sound(socket, 1_600, NOBODY).await;

  until_silent(socket).await
}

#[tokio::test]
async fn a_part_in_an_unsure_language_is_told_without_its_words() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  *stand.server.says.lock().unwrap() = vec![(0, "Maybe later.")];
  *stand.server.language_sure.lock().unwrap() = Some(false);
  said_before(&mut socket, &["The kettle is on."]).await;

  let events = said_alone(&mut socket, 400).await;
  let parts = of(&events, "part");

  assert_eq!(parts.len(), 1, "{events:?}");
  assert_eq!((&parts[0]["text"], &parts[0]["wordsSure"]), (&json!(""), &json!(false)), "{events:?}");
  assert!(parts[0].get("pauses").is_none(), "{events:?}");
  assert!(of(&events, "partial").is_empty(), "{events:?}");

  // A long one in no language heard surely before.
  let events = said_alone(&mut socket, 3_400).await;
  let part = of(&events, "part")[0];

  assert_eq!((&part["text"], &part["wordsSure"]), (&json!(""), &json!(false)), "{events:?}");

  // A sound the speech server hears no words in is still no part.
  *stand.server.says.lock().unwrap() = vec![(0, "")];

  let events = said_alone(&mut socket, 400).await;

  assert!(of(&events, "part").is_empty(), "{events:?}");
}

#[tokio::test]
async fn a_long_part_keeps_unsure_words_only_in_the_language_last_heard_surely() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  *stand.server.says.lock().unwrap() = vec![(0, "Maybe later.")];

  // Who speaks, the language heard, whether it is sure, and whether the words are passed on.
  for (who, language, sure, passed) in [
    // A first sentence surely in a language is passed on.
    (FIRST, "Korean", true, true),
    (FIRST, "Korean", false, true),
    // A voice not yet heard goes by the language last heard from anyone.
    (SECOND, "Korean", false, true),
    (SECOND, "German", false, false),
    (SECOND, "German", true, true),
    // A voice heard surely before goes by its own.
    (FIRST, "German", false, false),
    (FIRST, "Korean", false, true),
  ] {
    *stand.server.names_language.lock().unwrap() = Some(language.to_owned());
    *stand.server.language_sure.lock().unwrap() = Some(sure);
    said_before(&mut socket, &["The kettle is on."]).await;
    sound(&mut socket, 3_400, who).await;
    sound(&mut socket, 1_600, NOBODY).await;

    let events = until_silent(&mut socket).await;
    let part = of(&events, "part")[0];
    let (text, words_sure) = if passed { ("Maybe later.", None) } else { ("", Some(&json!(false))) };

    assert_eq!(
      (&part["text"], part.get("wordsSure"), &part["languageSure"]),
      (&json!(text), words_sure, &json!(sure)),
      "{who} {language} {events:?}"
    );

    // The hearings of its first 3 s have lines before them, and the whole is in doubt too.
    if !passed {
      assert!(of(&events, "partial").is_empty(), "{events:?}");
    }
  }
}

// Says `ms` of `who` after a line told, and answers the part and the queries and lines of its hearings.
async fn said_part(
  stand: &Stand,
  socket: &mut Socket,
  ms: usize,
  who: i16,
) -> (Value, Vec<(String, Option<Value>)>) {
  let before = heard(&stand.server).len();

  said_before(socket, &["The kettle is on."]).await;
  sound(socket, ms, who).await;
  sound(socket, 1_600, NOBODY).await;

  let events = until_silent(socket).await;
  let queries = heard(&stand.server).into_iter().map(|(_, query)| query);
  let lines = heard_after(&stand.server).into_iter().map(|(_, lines)| lines);

  (of(&events, "part")[0].clone(), queries.zip(lines).skip(before).collect())
}

#[tokio::test]
async fn a_short_sound_goes_with_the_language_its_voice_was_surely_heard_in() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  *stand.server.names_language.lock().unwrap() = Some("English".to_owned());
  *stand.server.language_sure.lock().unwrap() = Some(true);

  let (_, asked) = said_part(&stand, &mut socket, 400, FIRST).await;

  assert!(asked.iter().all(|(query, _)| !query.contains("spoken=")), "{asked:?}");

  let (_, asked) = said_part(&stand, &mut socket, 400, FIRST).await;

  assert!(asked.iter().all(|(query, _)| query.contains("spoken=English")), "{asked:?}");

  let (_, asked) = said_part(&stand, &mut socket, 3_400, FIRST).await;

  // The hearings of its first 3 s are of a short sound, and that of the whole is not.
  assert!(!asked.last().expect("it was heard").0.contains("spoken="), "{asked:?}");

  stand.server.takes_no_spoken.store(true, Ordering::SeqCst);

  let (part, asked) = said_part(&stand, &mut socket, 400, FIRST).await;

  assert_eq!(part["text"], "heard", "{part}");
  assert!(asked.iter().any(|(query, _)| !query.contains("spoken=")), "{asked:?}");
}

#[tokio::test]
async fn a_language_not_clearly_another_takes_over_only_where_the_next_part_is_in_it_too() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  *stand.server.language_sure.lock().unwrap() = Some(true);

  // What each part says, what it is heard in and whether clearly, and the language and own line it goes with.
  for (says, language, clear, spoken, own) in [
    ("one", "Korean", None, None, "The kettle is on."),
    ("two", "English", Some(false), Some("Korean"), "one"),
    ("three", "Korean", None, Some("Korean"), "one"),
    ("four", "English", Some(false), Some("Korean"), "three"),
    ("five", "English", Some(false), Some("Korean"), "three"),
    ("six", "Korean", Some(false), Some("English"), "five"),
    ("seven", "Korean", Some(true), Some("English"), "five"),
    ("eight", "English", None, Some("Korean"), "seven"),
    ("nine", "English", None, Some("English"), "eight"),
  ] {
    *stand.server.says.lock().unwrap() = vec![(0, says)];
    *stand.server.names_language.lock().unwrap() = Some(language.to_owned());
    *stand.server.language_clear.lock().unwrap() = clear;

    let (part, asked) = said_part(&stand, &mut socket, 400, FIRST).await;

    assert_eq!(part["text"], says, "{part}");

    for (query, lines) in asked {
      let first = lines.as_ref().and_then(|lines| lines[0].as_str());

      assert_eq!(first, Some(own), "{says} {lines:?}");
      assert!(
        spoken.is_none_or(|spoken| query.contains(&format!("spoken={spoken}"))),
        "{says} {query}"
      );
    }
  }
}

// Says `ms` of `who`, heard as `says`, and answers what its hearing went with as said before.
async fn said_as(
  stand: &Stand,
  socket: &mut Socket,
  ms: usize,
  who: i16,
  says: &'static str,
) -> Option<String> {
  *stand.server.says.lock().unwrap() = vec![(0, says)];

  let (part, _) = said_part(stand, socket, ms, who).await;

  assert_eq!(part["text"], says, "{part}");

  went_before(&stand.server).map(|(samples, text)| {
    assert!((25_600..=80_000).contains(&samples), "{text}: {samples}");

    text
  })
}

#[tokio::test]
async fn a_short_sound_goes_with_the_sound_its_own_voice_last_said_in_the_language_spoken() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");
  let spoken = |language: &str| *stand.server.names_language.lock().unwrap() = Some(language.to_owned());

  spoken("Korean");
  *stand.server.language_sure.lock().unwrap() = Some(true);

  assert_eq!(said_as(&stand, &mut socket, 2_000, FIRST, "a long one").await, None);
  assert_eq!(
    said_as(&stand, &mut socket, 400, FIRST, "a short one").await.as_deref(),
    Some("a long one")
  );
  // Neither a short part nor one too long takes the place of the one kept, and another voice has none of it.
  assert_eq!(said_as(&stand, &mut socket, 400, SECOND, "theirs").await, None);
  assert_eq!(said_as(&stand, &mut socket, 6_000, FIRST, "too long a one").await, None);
  assert_eq!(
    said_as(&stand, &mut socket, 400, FIRST, "short again").await.as_deref(),
    Some("a long one")
  );
  assert_eq!(said_as(&stand, &mut socket, 2_000, SECOND, "their long one").await, None);
  assert_eq!(
    said_as(&stand, &mut socket, 400, SECOND, "theirs again").await.as_deref(),
    Some("their long one")
  );
  assert_eq!(
    said_as(&stand, &mut socket, 400, FIRST, "first again").await.as_deref(),
    Some("a long one")
  );

  stand.server.takes_no_before.store(true, Ordering::SeqCst);
  said_as(&stand, &mut socket, 400, FIRST, "still heard").await;
  stand.server.takes_no_before.store(false, Ordering::SeqCst);

  // The voice's language changing lets its sound go.
  spoken("English");
  said_as(&stand, &mut socket, 400, FIRST, "in another").await;
  assert_eq!(said_as(&stand, &mut socket, 400, FIRST, "after it").await, None);

  // It goes with the talk's socket.
  let mut again = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  spoken("Korean");
  said_as(&stand, &mut again, 400, SECOND, "anew").await;
  assert_eq!(said_as(&stand, &mut again, 400, SECOND, "anew once more").await, None);
}

#[tokio::test]
async fn a_part_another_voice_speaks_in_is_never_kept_to_be_sent_again() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  *stand.server.names_language.lock().unwrap() = Some("Korean".to_owned());
  *stand.server.language_sure.lock().unwrap() = Some(true);
  sound(&mut socket, 1_000, FIRST).await;
  sound(&mut socket, 400, BOTH).await;
  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 1_600, NOBODY).await;
  until_silent(&mut socket).await;

  assert_eq!(said_as(&stand, &mut socket, 400, FIRST, "a short one").await, None);
}

#[tokio::test]
async fn an_unsure_short_part_is_passed_on_where_its_words_are_likely_and_it_sounds_of_speech() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");
  let heard_as = |says: &'static str, language: &str, sure: bool, likely: Option<bool>| {
    *stand.server.says.lock().unwrap() = vec![(0, says)];
    *stand.server.names_language.lock().unwrap() = Some(language.to_owned());
    *stand.server.language_sure.lock().unwrap() = Some(sure);
    *stand.server.words_likely.lock().unwrap() = likely;
  };

  heard_as("Close the gate.", "Korean", true, None);
  said_part(&stand, &mut socket, 400, FIRST).await;
  heard_as("Maybe later.", "English", false, Some(true));

  let (part, _) = said_part(&stand, &mut socket, 400, FIRST).await;

  assert_eq!(
    (&part["text"], part.get("wordsSure"), &part["languageSure"]),
    (&json!("Maybe later."), None, &json!(false)),
    "{part}"
  );

  // Who speaks and whether the words are likely: each leaves one of the two unmet.
  for (who, likely) in [(FIRST, Some(false)), (FIRST, None), (SECOND, Some(true))] {
    heard_as("Maybe later.", "English", false, likely);

    let (part, asked) = said_part(&stand, &mut socket, 400, who).await;

    assert_eq!(
      (&part["text"], &part["wordsSure"]),
      (&json!(""), &json!(false)),
      "{who} {likely:?} {part}"
    );

    // Words passed on in an unsure language lead no later hearing.
    if who == FIRST {
      let led = Some(json!(["Close the gate.", "The kettle is on."]));

      assert!(
        asked.iter().all(|(query, lines)| query.contains("spoken=Korean") && *lines == led),
        "{asked:?}"
      );
    }
  }
}

/// Gives a sound under 3 s too low a score for speech, whoever speaks in it.
#[derive(Debug)]
struct Unsteady;

impl Ears for Unsteady {
  fn voices(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>> {
    Amplitudes.voices(file, samples)
  }

  fn sounds(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>> {
    if samples.len() < 3 * 16_000 {
      Box::pin(async { Ok(vec![0.0; CLASSES]) })
    } else {
      Amplitudes.sounds(file, samples)
    }
  }
}

#[tokio::test]
async fn a_short_sound_is_asked_for_speech_with_silence_after_it() {
  let scratch = Scratch::new().await;
  let stand = stand_hearing(&scratch, stub(0.95, true), Arc::new(Unsteady)).await;
  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");

  *stand.server.says.lock().unwrap() = vec![(0, "Maybe later.")];
  *stand.server.language_sure.lock().unwrap() = Some(false);
  *stand.server.words_likely.lock().unwrap() = Some(true);

  // The silence adds no speech: the second speaker's sound stays short of it.
  for (who, text) in [(FIRST, "Maybe later."), (SECOND, "")] {
    let (part, _) = said_part(&stand, &mut socket, 400, who).await;

    assert_eq!((&part["text"], &part["languageSure"]), (&json!(text), &json!(false)), "{part}");
  }
}

#[tokio::test]
async fn a_short_part_heard_after_nothing_keeps_its_words_however_unsure() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  *stand.server.says.lock().unwrap() = vec![(0, "Maybe later.")];
  *stand.server.language_sure.lock().unwrap() = Some(false);

  // No lines told, then lines the speech server refuses, so none go with the part.
  for (talk, lines, refused) in [("7-1", &[][..], false), ("7-2", &["The kettle is on."][..], true)] {
    stand.server.takes_no_lines.store(refused, Ordering::SeqCst);

    let path = UNNAMED.replace("talk=7-1", &format!("talk={talk}"));
    let mut socket = open(stand.engine, &path, TOKEN, None).await.expect("the socket opens");

    said_before(&mut socket, lines).await;

    let events = said_alone(&mut socket, 400).await;
    let part = of(&events, "part")[0];

    assert_eq!((&part["text"], part.get("wordsSure")), (&json!("Maybe later."), None), "{events:?}");
  }
}

#[tokio::test]
async fn a_slow_diarizer_takes_more_of_the_sound_that_waited_in_one_hearing() {
  let scratch = Scratch::new().await;
  let ears = slow(0);
  let stand = stand_hearing(&scratch, stub(0.95, true), Arc::new(ears.clone())).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  for _ in 0..6 {
    sound(&mut socket, 200, NOBODY).await;
  }

  taken_in(&mut socket).await;
  ears.open.add_permits(1);
  until("the waiting sound is heard", async || ears.asked.lock().unwrap().len() == 2).await;

  // The second hearing is the first's 200 ms again with two steps of what waited.
  assert_eq!(*ears.asked.lock().unwrap(), [20, 120]);
}

#[tokio::test]
async fn two_voices_that_waited_in_one_hearing_are_told_as_two_parts_in_order() {
  let scratch = Scratch::new().await;
  let ears = slow(0);
  let stand = stand_hearing(&scratch, stub(0.95, true), Arc::new(ears.clone())).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 200, NOBODY).await;
  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 1_600, NOBODY).await;
  sound(&mut socket, 800, SECOND).await;
  sound(&mut socket, 1_600, NOBODY).await;
  taken_in(&mut socket).await;
  ears.open.add_permits(Semaphore::MAX_PERMITS);

  let first = next(&mut socket, "part").await;
  let second = next(&mut socket, "part").await;
  let place = |part: &Value| (part["from"].as_u64().unwrap(), part["to"].as_u64().unwrap());
  let ((from, to), (next_from, next_to)) = (place(&first), place(&second));

  assert!(from <= 3_200 && to >= 16_000 && to <= next_from, "{first} {second}");
  assert!(next_from <= 41_600 && next_to >= 54_400, "{second}");
  assert_eq!((&first["speaker"]["number"], &second["speaker"]["number"]), (&json!(1), &json!(2)));
  assert!(first["timings"]["behindMs"].as_u64().is_some_and(|behind| behind > 0), "{first}");
  assert!(second["timings"]["behindMs"].is_u64(), "{second}");
}

// Waits until the engine took in everything sent: a ping is answered only after it.
async fn taken_in(socket: &mut Socket) {
  socket.send(Message::Ping(Default::default())).await.expect("it goes");

  let pong = async { while !matches!(socket.next().await, Some(Ok(Message::Pong(_)))) {} };

  tokio::time::timeout(Duration::from_secs(20), pong)
    .await
    .expect("the sound is taken in");
}

// A part of the first voice, its pause judged not ended and then run out.
async fn left_unfinished(socket: &mut Socket, judge: &Stub) -> Value {
  sound(socket, 400, FIRST).await;
  sound(socket, 400, NOBODY).await;
  until("the pause is judged", async || *judge.asked.lock().unwrap() >= 1).await;
  sound(socket, 1_000, NOBODY).await;

  let part = next(socket, "part").await;

  assert_eq!((&part["more"], &part["speaksOn"]), (&json!(true), &json!(false)), "{part}");
  part
}

/// Every event up to the next that tells the sound quiet.
async fn until_quiet(socket: &mut Socket) -> Vec<Value> {
  let mut events = Vec::new();

  while events.last().is_none_or(|event: &Value| event["type"] != "quiet") {
    events.push(event(socket).await);
  }

  events
}

#[tokio::test]
async fn an_unfinished_part_nobody_speaks_after_is_told_rested_once() {
  let scratch = Scratch::new().await;
  let judge = stub(0.1, true);
  let stand = stand(&scratch, judge.clone()).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let part = left_unfinished(&mut socket, &judge).await;
  let (began, quiet) = (part["beganMs"].as_u64().unwrap(), part["quietMs"].as_u64().unwrap());

  assert!(quiet >= 1_400 && began >= quiet + 400, "{part}");

  // Two seconds from where the voice stopped, and then long past them.
  sound(&mut socket, 600, NOBODY).await;
  assert_eq!(next(&mut socket, "rested").await["part"], part["id"]);
  sound(&mut socket, 8_000, NOBODY).await;

  let events = until_quiet(&mut socket).await;

  assert!(of(&events, "rested").is_empty(), "{events:?}");
}

#[tokio::test]
async fn an_unfinished_part_another_voice_follows_is_not_told_rested() {
  let scratch = Scratch::new().await;
  let judge = stub(0.1, true);
  let stand = stand(&scratch, judge.clone()).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let first = left_unfinished(&mut socket, &judge).await;
  let judged = *judge.asked.lock().unwrap();

  sound(&mut socket, 400, SECOND).await;
  sound(&mut socket, 400, NOBODY).await;
  until("the second pause is judged", async || *judge.asked.lock().unwrap() > judged).await;
  sound(&mut socket, 1_000, NOBODY).await;

  let second = next(&mut socket, "part").await;

  sound(&mut socket, 8_000, NOBODY).await;

  let events = until_quiet(&mut socket).await;
  let rested: Vec<&Value> = of(&events, "rested").into_iter().map(|event| &event["part"]).collect();

  assert_ne!(first["id"], second["id"]);
  assert_eq!(rested, [&second["id"]], "{events:?}");
}

#[tokio::test]
async fn a_part_tells_where_in_its_words_its_speaker_paused() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  stand.server.says.lock().unwrap().extend([
    (0, "One"),
    (28_000, "One two"),
    (40_000, "One two. Three four."),
  ]);

  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 200, NOBODY).await;

  while next(&mut socket, "partial").await["text"] != "One two" {}

  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;

  let part = next(&mut socket, "part").await;

  assert_eq!(part["text"], "One two. Three four.");
  // The second sentence's first letter; the lull that ended the part is no pause in it.
  assert_eq!(part["pauses"], json!([{ "from": 12_800, "at": 9 }]), "{part}");
}

#[tokio::test]
async fn a_pause_and_a_sound_heard_in_sound_that_waited_keep_their_places() {
  let scratch = Scratch::new().await;
  let ears = slow(0);
  let stand = stand_hearing(&scratch, stub(0.95, false), Arc::new(ears.clone())).await;

  stand.server.says.lock().unwrap().extend([
    (0, "One"),
    (50_000, "One two"),
    (80_000, "One two. Three four."),
  ]);

  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 200, FIRST).await;
  until("the first step is heard", async || ears.asked.lock().unwrap().len() == 1).await;
  sound(&mut socket, 600, FIRST).await;
  sound(&mut socket, 1_000, DOG).await;
  taken_in(&mut socket).await;
  ears.open.add_permits(2);

  while next(&mut socket, "partial").await["text"] != "One two" {}

  // All that waited went in one hearing, walked in slices.
  assert!(ears.asked.lock().unwrap()[1] >= 160, "{:?}", ears.asked.lock().unwrap());
  ears.open.add_permits(Semaphore::MAX_PERMITS);
  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 1_400, NOBODY).await;

  for _ in 0..6 {
    let tagged = *ears.tagged.lock().unwrap();

    sound(&mut socket, 1_000, NOBODY).await;
    until("the second is tagged", async || *ears.tagged.lock().unwrap() > tagged).await;
  }

  // Either of the two may be told first.
  let (mut part, mut told) = (Value::Null, Value::Null);

  while part.is_null() || told.is_null() {
    let event = event(&mut socket).await;

    match event["type"].as_str() {
      Some("part") => part = event,
      Some("sound") => told = event,
      _ => {}
    }
  }

  assert_eq!(part["pauses"], json!([{ "from": 12_800, "at": 9 }]), "{part}");
  assert_eq!((&told["from"], &told["at"]), (&json!(12_800), &json!(12_800)), "{told}");
}

#[test]
fn a_pause_stands_between_words_however_the_part_was_put_right() {
  assert_eq!(pauses::place("One two. \"Three.\"", "one two"), Some(9));
  assert_eq!(pauses::place("\u{1f600} go. Now", "go"), Some(7));
  assert_eq!(pauses::place("the kitten sat down", "the cat sat"), Some(11));
  assert_eq!(pauses::place("the kittens sat", "the cats"), Some(12));
  assert_eq!(pauses::place("color is red", "colour is"), Some(9));
  assert_eq!(pauses::place("One two. Three four.", "one tw"), Some(9));
  assert_eq!(pauses::place("one\u{3002}two", "one"), Some(4));
  // Nothing said before it, or nothing after it.
  assert_eq!(pauses::place("One two.", "..."), None);
  assert_eq!(pauses::place("One two.", "one two"), None);
  assert_eq!(pauses::place("One", "one two"), None);
}

// Registers the first speaker as `tester`, from what a hearing heard of them.
async fn registered(stand: &Stand) {
  let spec = hound::WavSpec {
    channels: 1,
    sample_rate: 16_000,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut wav = std::io::Cursor::new(Vec::new());
  let mut writer = hound::WavWriter::new(&mut wav, spec).expect("a WAV");

  for _ in 0..48_000 {
    writer.write_sample(FIRST).expect("a sample");
  }

  writer.finalize().expect("the WAV ends");

  let (status, heard) = send(&stand.router, "POST", "/hearings?talk=enrol", wav.into_inner()).await;

  assert!(status.is_success(), "{heard}");

  let body = json!({ "talk": "enrol", "utterances": [heard["speaker"]["utterance"]], "consent": "v1" });
  let (status, learned) = learn(&stand.router, "tester", body).await;

  assert!(status.is_success(), "{learned}");
}

/// Every event up to the first `holds` admits.
async fn events_until(socket: &mut Socket, holds: impl Fn(&Value) -> bool) -> Vec<Value> {
  let mut events: Vec<Value> = Vec::new();

  while events.last().is_none_or(|event| !holds(event)) {
    events.push(event(socket).await);
  }

  events
}

#[tokio::test]
async fn a_devices_speech_is_told_as_a_sound_and_the_words_said_over_it_as_parts() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  registered(&stand).await;

  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 2_400, FIRST).await;
  sound(&mut socket, 1_600, NOBODY).await;
  assert_eq!(next(&mut socket, "part").await["speaker"]["key"], "tester");

  // The second voice goes on while the registered one speaks, four times over.
  for _ in 0..4 {
    sound(&mut socket, 4_000, SECOND).await;
    sound(&mut socket, 2_000, BOTH).await;
  }

  sound(&mut socket, 4_000, SECOND).await;
  sound(&mut socket, 9_000, NOBODY).await;
  // Nothing is quiet past a device's speech still to be told.
  events_until(&mut socket, |event| event["type"] == "quiet" && event["to"].as_u64() >= Some(512_000))
    .await;

  // Told as a device's from here on: no part and nobody said to speak.
  sound(&mut socket, 3_000, SECOND).await;
  sound(&mut socket, 9_000, NOBODY).await;

  let events =
    events_until(&mut socket, |event| event["type"] == "quiet" && event["to"].as_u64() >= Some(704_000))
      .await;
  let [told] = of(&events, "sound")[..] else {
    panic!("one sound: {events:?}");
  };

  assert_eq!(
    (&told["sounds"][0]["code"], &told["voice"]),
    (&json!("speech"), &json!(2)),
    "{events:?}"
  );
  for on in [true, false] {
    assert!(events.contains(&json!({ "type": "background", "on": on })), "{events:?}");
  }
  assert!(of(&events, "part").is_empty() && of(&events, "partial").is_empty(), "{events:?}");
  assert!(!events.contains(&json!({ "type": "speaking", "on": true })), "{events:?}");

  // Words said over it are a part all the same.
  sound(&mut socket, 1_000, SECOND).await;
  sound(&mut socket, 2_000, BOTH).await;
  sound(&mut socket, 1_000, SECOND).await;
  sound(&mut socket, 1_600, NOBODY).await;
  assert_eq!(next(&mut socket, "part").await["speaker"]["number"], 1);

  // A voice held a person's while it speaks is heard as one, its words from before that too.
  sound(&mut socket, 2_000, SECOND).await;
  taken_in(&mut socket).await;
  socket.send(Message::text(json!({ "person": 2 }).to_string())).await.expect("it goes");
  sound(&mut socket, 1_500, SECOND).await;
  sound(&mut socket, 9_000, NOBODY).await;

  let events =
    events_until(&mut socket, |event| event["type"] == "quiet" && event["to"].as_u64() >= Some(993_600))
      .await;
  let parts = of(&events, "part");

  assert!(of(&events, "sound").is_empty() && !parts.is_empty(), "{events:?}");
  assert!(parts.iter().all(|part| part["speaker"]["number"] == 2), "{events:?}");

  let length = |part: &&Value| part["to"].as_u64().unwrap() - part["from"].as_u64().unwrap();

  assert!(parts.iter().map(length).sum::<u64>() >= 56_000, "{events:?}");
}

// How long the drawing of the test below holds the card.
const DRAWING: Duration = Duration::from_secs(2);

// A stand whose one card a drawing holds from now on.
async fn drawing_stand(scratch: &Scratch) -> Stand {
  let stand = stand(scratch, stub(0.95, true)).await;

  stand.master.draws_for(DRAWING);

  stand
}

// How long a line asked during a drawing waits for its sound.
async fn said_after(body: Value) -> Duration {
  let scratch = Scratch::new().await;
  let stand = drawing_stand(&scratch).await;
  let asked = Instant::now();
  let (status, _, bytes) = say(&stand.router, Some(TOKEN), body).await;

  assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));

  asked.elapsed()
}

async fn heard_first_after() -> Duration {
  let scratch = Scratch::new().await;
  let stand = drawing_stand(&scratch).await;
  let asked = Instant::now();
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  next(&mut socket, "partial").await;

  asked.elapsed()
}

#[tokio::test]
async fn a_live_talk_takes_the_card_of_a_drawing_at_once_and_a_reading_waits_for_it() {
  let mut live = asked_for("model-b", "tester");

  live["live"] = json!({ "talk": "talk-1", "line": "1", "ahead_of": [] });

  let (heard, spoken, read) =
    tokio::join!(heard_first_after(), said_after(live), said_after(asked_for("model-b", "tester")));

  println!(
    "waited during a drawing of {DRAWING:?}: first hearing {heard:?}, live line {spoken:?}, reading {read:?}"
  );
  assert!(heard < DRAWING, "the talk's hearing waited for the drawing: {heard:?}");
  assert!(spoken < DRAWING, "the talk's line waited for the drawing: {spoken:?}");
  assert!(read >= DRAWING, "a reading took the drawing's card: {read:?}");
}

// Words begun on a new socket and heard so far, which a failed hearing never tells; then ended, every event of the
// whole kept. `meanwhile` is done before the words so far are waited for.
async fn said_through(socket: &mut Socket, meanwhile: impl Future<Output = ()>) -> Vec<Value> {
  sound(socket, 400, FIRST).await;
  meanwhile.await;

  let mut events = Vec::new();

  while events.last().is_none_or(|event: &Value| event["type"] != "partial") {
    events.push(event(socket).await);
  }

  sound(socket, 1_200, NOBODY).await;
  events.extend(until_silent(socket).await);
  events
}

fn assert_heard(events: &[Value]) {
  assert_eq!(of(events, "partial")[0]["text"], "heard", "{events:?}");
  assert_eq!(of(events, "part")[0]["text"], "heard", "{events:?}");
  assert!(of(events, "failed").is_empty(), "{events:?}");
}

#[tokio::test]
async fn words_said_while_the_speech_server_restarts_are_heard_once_it_listens() {
  let scratch = Scratch::new().await;
  let socket = tokio::net::TcpSocket::new_v4().expect("a socket");

  socket.bind("127.0.0.1:0".parse().expect("an address")).expect("a port");

  let at = socket.local_addr().expect("its address");
  let server = Arc::new(Server::default());
  let ears = Arc::new(Amplitudes);
  let stand = stand_at(
    &scratch,
    stub(0.95, true),
    ears,
    Arc::clone(&server),
    at,
    Clocks::default(),
    WordsEar::default(),
  )
  .await;
  let calls = stand.node.home.join("bmo-voice/spoken");
  let mut talk = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let restarted = async {
    until("the connection was never refused", async || {
      std::fs::read_dir(&calls).is_ok_and(|files| {
        files.flatten().any(|file| {
          file.path().extension().is_some_and(|kind| kind == "err")
            && file.metadata().is_ok_and(|found| found.len() > 0)
        })
      })
    })
    .await;

    let listener = socket.listen(16).expect("it listens");
    let routes = speech_routes(server);

    tokio::spawn(async move { axum::serve(listener, routes).await });
  };

  assert_heard(&said_through(&mut talk, restarted).await);
}

#[tokio::test]
async fn a_hearing_cut_before_its_answer_is_asked_again() {
  let scratch = Scratch::new().await;
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");
  let server = Arc::new(Server::default());
  let routes = speech_routes(Arc::clone(&server));
  let cut = tokio::spawn(async move {
    let (mut first, _) = listener.accept().await.expect("a call");
    let mut start = [0; 64];

    first.read_exact(&mut start).await.expect("its request line");
    drop(first);
    tokio::spawn(async move { axum::serve(listener, routes).await });

    String::from_utf8_lossy(&start).into_owned()
  });
  let ears = Arc::new(Amplitudes);
  let stand =
    stand_at(&scratch, stub(0.95, true), ears, server, at, Clocks::default(), WordsEar::default()).await;
  let mut talk = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  assert_heard(&said_through(&mut talk, async {}).await);

  let asked = cut.await.expect("the first call was cut");

  assert!(asked.starts_with("POST /v1/audio/transcriptions"), "{asked}");
}

#[tokio::test]
async fn a_talk_is_told_why_its_words_were_not_heard_once_the_server_stays_away() {
  let scratch = Scratch::new().await;
  let clocks = Clocks {
    server_restart: Duration::from_secs(1),
    ..Clocks::default()
  };
  let ears = Arc::new(Amplitudes);
  let at = nobody_at().await;
  let stand =
    stand_at(&scratch, stub(0.95, true), ears, Arc::default(), at, clocks, WordsEar::default()).await;
  let mut talk = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut talk, 400, FIRST).await;
  sound(&mut talk, 1_200, NOBODY).await;

  let failed = next(&mut talk, "failed").await;

  assert!(
    failed["reason"].as_str().is_some_and(|why| why.contains("curl on the node ended 7")),
    "{failed}"
  );
}

/// A stand-in for the model on the processor, taking `languages`: a letter for every 200 ms it has had, past the
/// first `silent` of them. One that `stalls` never answers.
#[derive(Debug)]
struct Lettered {
  languages: &'static [&'static str],
  silent: usize,
  stalls: bool,
}

#[derive(Debug)]
struct Letters {
  had: Mutex<usize>,
  silent: usize,
  stalls: bool,
}

impl WordsSoFar for Lettered {
  fn languages(&self, _folder: &std::path::Path) -> Option<Vec<String>> {
    Some(self.languages.iter().map(|&code| code.to_owned()).collect())
  }

  fn stream(&self, _folder: PathBuf) -> Arc<dyn PartStream> {
    Arc::new(Letters {
      had: Mutex::new(0),
      silent: self.silent,
      stalls: self.stalls,
    })
  }
}

impl PartStream for Letters {
  fn hear(&self, samples: Vec<f32>) -> BoxFuture<'static, Result<String, String>> {
    let mut had = self.had.lock().unwrap();

    *had += samples.len();

    let text = "x".repeat((*had / 3_200).saturating_sub(self.silent));
    let stalls = self.stalls;

    Box::pin(async move {
      if stalls {
        std::future::pending::<()>().await;
      }

      Ok(text)
    })
  }
}

async fn stand_worded(scratch: &Scratch, model: Lettered) -> Stand {
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let words = WordsEar(Arc::new(model));

  stand_at(scratch, stub(0.95, true), Arc::new(Amplitudes), server, at, Clocks::default(), words).await
}

fn model(languages: &'static [&'static str], silent: usize) -> Lettered {
  Lettered {
    languages,
    silent,
    stalls: false,
  }
}

/// Says `ms` of the first speaker a step at a time, each after the words the last one brought.
async fn said_on(socket: &mut Socket, ms: usize) -> Vec<String> {
  let mut told = Vec::new();

  for _ in 0..ms / 400 {
    sound(socket, 400, FIRST).await;

    let partial = next(socket, "partial").await;

    told.push(partial["text"].as_str().expect("its words").to_owned());
  }

  told
}

async fn partials_of_a_part(socket: &mut Socket) -> Vec<String> {
  sound(socket, 600, FIRST).await;

  let first = next(socket, "partial").await;

  sound(socket, 600, NOBODY).await;

  let events = until_silent(socket).await;

  assert_eq!(of(&events, "part").len(), 1, "{events:?}");

  std::iter::once(&first)
    .chain(of(&events, "partial"))
    .map(|event| event["text"].as_str().expect("its words").to_owned())
    .collect()
}

#[tokio::test]
async fn while_the_model_tells_the_words_the_card_hears_no_more_often_than_it_is_told_to() {
  let scratch = Scratch::new().await;
  let stand = stand_worded(&scratch, model(&["ko"], 0)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let told = said_on(&mut socket, 8_000).await;

  assert!(told.last().is_some_and(|text| text.starts_with('x')), "{told:?}");
  until("the card never heard the part again", async || heard(&stand.server).len() >= 2).await;

  let asked: Vec<usize> = heard(&stand.server).iter().map(|(samples, _)| *samples).collect();
  let carry_on = 3_000 * 16;

  assert!(asked.len() <= 3, "{asked:?}");
  assert!(asked.windows(2).all(|pair| pair[1] - pair[0] >= carry_on), "{asked:?}");
}

#[tokio::test]
async fn a_model_that_never_answers_or_hears_nothing_leaves_the_cards_words_and_holds_no_part_back() {
  for (stalls, silent) in [(true, 0), (false, 1_000)] {
    let scratch = Scratch::new().await;
    let stand = stand_worded(
      &scratch,
      Lettered {
        languages: &["ko"],
        silent,
        stalls,
      },
    )
    .await;
    let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
    let told = partials_of_a_part(&mut socket).await;

    assert!(told.iter().all(|text| text == "heard"), "{told:?}");
  }
}

#[tokio::test]
async fn a_language_the_model_does_not_take_and_one_not_known_yet_are_told_by_the_card() {
  for path in [STREAM, UNNAMED] {
    let scratch = Scratch::new().await;
    let stand = stand_worded(&scratch, model(&["en"], 0)).await;
    let mut socket = open(stand.engine, path, TOKEN, None).await.expect("the socket opens");
    let told = partials_of_a_part(&mut socket).await;

    assert!(told.iter().all(|text| text == "heard"), "{path}: {told:?}");
  }
}

#[tokio::test]
async fn the_models_words_are_told_once_the_card_has_surely_heard_a_language_it_takes() {
  let scratch = Scratch::new().await;
  let stand = stand_worded(&scratch, model(&["en"], 0)).await;

  *stand.server.names_language.lock().unwrap() = Some("English".to_owned());
  *stand.server.language_sure.lock().unwrap() = Some(true);
  *stand.server.says.lock().unwrap() = vec![(0, "an")];

  let mut socket = open(stand.engine, UNNAMED, TOKEN, None).await.expect("the socket opens");
  let told = said_on(&mut socket, 2_000).await;

  assert!(told.last().is_some_and(|text| text.starts_with('x')), "{told:?}");
}

#[tokio::test]
async fn the_models_words_take_over_only_once_no_shorter_than_the_cards() {
  let scratch = Scratch::new().await;
  let stand = stand_worded(&scratch, model(&["ko"], 3)).await;

  *stand.server.says.lock().unwrap() = vec![(0, "abcdefghij")];

  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let mut told: Vec<String> = Vec::new();

  while !told.last().is_some_and(|text| text.starts_with('x')) {
    assert!(told.len() < 20, "{told:?}");
    told.extend(said_on(&mut socket, 400).await);
  }

  assert_eq!(told[0], "abcdefghij", "{told:?}");
  assert!(told.windows(2).all(|pair| pair[0].len() <= pair[1].len()), "{told:?}");
}

#[tokio::test]
async fn words_the_card_doubts_are_not_told_by_the_model_either_until_it_is_sure() {
  let scratch = Scratch::new().await;
  // Nothing for its first second, so the card has answered before the model has a word.
  let stand = stand_worded(&scratch, model(&["ko"], 5)).await;

  *stand.server.language_sure.lock().unwrap() = Some(false);

  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  said_before(&mut socket, &["The kettle is on."]).await;
  sound(&mut socket, 600, FIRST).await;
  until("the card never heard the part", async || !heard(&stand.server).is_empty()).await;
  sound(&mut socket, 400, FIRST).await;
  // A second hearing goes out only once the doubtful first one is taken in.
  until("the card never heard it again", async || heard(&stand.server).len() >= 2).await;
  sound(&mut socket, 800, FIRST).await;
  until("the card never heard it a third time", async || heard(&stand.server).len() >= 3).await;
  *stand.server.language_sure.lock().unwrap() = Some(true);
  sound(&mut socket, 600, FIRST).await;

  // Words told while doubted would be the four letters the model had then.
  let partial = next(&mut socket, "partial").await;

  assert!(
    partial["text"].as_str().is_some_and(|text| text.len() >= 7 && text.starts_with('x')),
    "{partial}"
  );
}

#[tokio::test]
async fn a_talk_stands_from_its_first_socket_to_its_last_with_the_agents_its_sockets_name() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let talk = |agents: &str| format!("{STREAM}&agents={agents}");
  let standing = async |agents: Value| {
    until("the talk stands so", async || {
      let (_, answered) = call(&stand.router, "GET", "/live-talks", None).await;

      answered["talks"] == agents
    })
    .await;
  };
  let one = json!([{ "talk": "7-1", "account": 7, "agents": ["tester"] }]);
  let both = json!([{ "talk": "7-1", "account": 7, "agents": ["helper", "tester"] }]);

  let mut first = open(stand.engine, &talk("tester"), TOKEN, Some("7")).await.expect("the socket opens");
  standing(one.clone()).await;
  let mut again = open(stand.engine, &talk("tester"), TOKEN, Some("7")).await.expect("the socket opens");
  let mut other = open(stand.engine, &talk("helper"), TOKEN, Some("7")).await.expect("the socket opens");
  standing(both).await;
  other.close(None).await.expect("it closes");
  standing(one).await;
  again.close(None).await.expect("it closes");
  first.close(None).await.expect("it closes");
  standing(json!([])).await;

  let (_, page) = call(&stand.router, "GET", "/events?kinds=live-talk.opened,live-talk.closed", None).await;
  let told: Vec<(&Value, &Value)> = page["items"]
    .as_array()
    .expect("the events")
    .iter()
    .map(|event| (&event["kind"], &event["data"]["agents"]))
    .collect();

  assert_eq!(
    told,
    [
      (&json!("live-talk.opened"), &json!(["tester"])),
      (&json!("live-talk.opened"), &json!(["helper", "tester"])),
      (&json!("live-talk.opened"), &json!(["tester"])),
      (&json!("live-talk.closed"), &json!(["tester"])),
    ]
  );
}
