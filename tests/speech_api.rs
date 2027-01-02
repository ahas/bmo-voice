//! The speech API (`docs/boundary-api.md`, 「The speech API」): every model is forwarded to the speech server through
//! the shell of the node of a card the master grants, its refusal keeping its status, and the card is given back as
//! the line ends or its caller goes; the models are the server's, and the voice servers are listed with the voices
//! each has installed, both with no card; lines waiting for their cards share one read of the master; and a request
//! the API does not take is refused before anything is taken in.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Query, RawQuery, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bmo_voice::context::{Clock, Clocks};
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Settings;
use bmo_voice::speech::api::{self, SoundFormat};
use bmo_voice::speech::node::{WORK, node_shell};
use bmo_voice::store;
use futures_util::StreamExt;
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use tower::ServiceExt;

use super::briefings::{TOKEN, call, ended, served_with};
use super::demands::{self, Answer};
use super::other_languages::lines;
use super::scratch::Scratch;
use super::speech_road::{NAMED, declaration, sound, taken, voice};
use super::synthesis_clocks::{HandClock, hub_nodes, long_on};

const INPUT: &str = "3 backups finished.";

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

/// A stand-in speech server: each call's bearer and body. It refuses the voices `nobody`, `unsayable` and
/// `unsayable-relayed` and the model `nothing`, and never answers the voice `slow`. The voice `pieces` sends the
/// first half of the sound and the rest once the test lets it; `cut` sends the first half and breaks off.
#[derive(Default)]
pub(crate) struct Server {
  pub(crate) asked: Mutex<Vec<(Option<String>, Value)>>,
  release: tokio::sync::Notify,
  /// Set once a sound sent in halves is let go of.
  let_go: Arc<AtomicBool>,
  /// Each hearing's content type, query and sound.
  pub(crate) heard: Mutex<Vec<(String, String, Vec<u8>)>>,
  /// Where the reader stands as `GET /v1/card` says, and how often it was asked.
  reader: Mutex<Option<&'static str>>,
  card_asks: AtomicUsize,
  /// What the voice `pieces` sounds from its second call on, where not as at first.
  again: Mutex<Option<Vec<u8>>>,
  /// Set where the server is one that takes no `names`.
  pub(crate) takes_no_names: AtomicBool,
  /// Set where the server is one that takes a WAV alone, with no lines said before it.
  pub(crate) takes_no_lines: AtomicBool,
  /// Set where the server is one that takes no `before`.
  pub(crate) takes_no_before: AtomicBool,
  /// Set where the server is one that takes no `heard`.
  pub(crate) takes_no_heard: AtomicBool,
  /// Set where the server is one that takes no `spoken`.
  pub(crate) takes_no_spoken: AtomicBool,
  /// Whether a hearing's words are likely, where the server says.
  pub(crate) words_likely: Mutex<Option<bool>>,
  /// The language a hearing is answered in, where the server names one.
  pub(crate) names_language: Mutex<Option<String>>,
  /// Whether that language is sure, where the server says.
  pub(crate) language_sure: Mutex<Option<bool>>,
  /// Whether another language than the spoken one is clear, where the server says.
  pub(crate) language_clear: Mutex<Option<bool>>,
  /// What a hearing says of a WAV of at least so many bytes, the shortest first; "heard" where none is named.
  pub(crate) says: Mutex<Vec<(usize, &'static str)>>,
}

/// A stand-in hearing: the language `xx` is refused and `zz` is never answered.
async fn hearing(
  State(server): State<Arc<Server>>,
  headers: HeaderMap,
  RawQuery(query): RawQuery,
  sound: Bytes,
) -> Response {
  let kind = headers
    .get(header::CONTENT_TYPE)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default();
  let query = query.unwrap_or_default();

  server.heard.lock().unwrap().push((kind.to_owned(), query.clone(), sound.to_vec()));

  if query == "language=zz" {
    std::future::pending::<()>().await;
  }

  if server.takes_no_names.load(Ordering::SeqCst) && query.contains("names=") {
    return (StatusCode::BAD_REQUEST, "a hearing's query names its language and its prefix alone")
      .into_response();
  }

  if server.takes_no_heard.load(Ordering::SeqCst) && query.contains("heard=") {
    return (
      StatusCode::BAD_REQUEST,
      "a hearing's query names its language, its prefix and its names alone",
    )
      .into_response();
  }

  if server.takes_no_spoken.load(Ordering::SeqCst) && query.contains("spoken=") {
    return (StatusCode::BAD_REQUEST, "a hearing's query names no language spoken").into_response();
  }

  if server.takes_no_before.load(Ordering::SeqCst) && String::from_utf8_lossy(&sound).contains("\"before\"")
  {
    return (StatusCode::BAD_REQUEST, "a JSON hearing is {audio, lines}").into_response();
  }

  if server.takes_no_lines.load(Ordering::SeqCst) && kind == "application/json" {
    return (StatusCode::BAD_REQUEST, "a sound to hear is a WAV").into_response();
  }

  if query == "language=xx" {
    return (StatusCode::BAD_REQUEST, "Unsupported language: xx").into_response();
  }

  let said = server
    .says
    .lock()
    .unwrap()
    .iter()
    .rev()
    .find(|(least, _)| sound.len() >= *least)
    .map(|said| said.1);
  let mut heard = json!({ "text": said.unwrap_or("heard"), "seconds": 1.5, "timings": { "hearMs": 5, "device": "card" } });

  if let Some(language) = server.names_language.lock().unwrap().as_deref() {
    heard["language"] = language.into();
  }

  if let Some(sure) = *server.language_sure.lock().unwrap() {
    heard["languageSure"] = sure.into();
  }

  if let Some(clear) = *server.language_clear.lock().unwrap() {
    heard["languageClear"] = clear.into();
  }

  if let Some(likely) = *server.words_likely.lock().unwrap() {
    heard["wordsLikely"] = likely.into();
  }

  Json(heard).into_response()
}

const TIMING: &str = r#"{"firstMs":7,"devices":["card"]}"#;

struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
  fn drop(&mut self) {
    self.0.store(true, Ordering::SeqCst);
  }
}

fn in_thirds(server: &Arc<Server>) -> Response {
  let thirds: Vec<Bytes> = sound().chunks(sound().len().div_ceil(3)).map(Bytes::copy_from_slice).collect();
  let server = Arc::clone(server);
  let pieces = futures_util::stream::unfold((thirds.into_iter(), false), move |(mut thirds, begun)| {
    let server = Arc::clone(&server);

    async move {
      let third = thirds.next()?;

      if begun {
        server.release.notified().await;
      }

      Some((Ok::<_, std::io::Error>(third), (thirds, true)))
    }
  });

  ([(header::CONTENT_TYPE, "audio/ogg")], Body::from_stream(pieces)).into_response()
}

fn in_halves(server: &Arc<Server>, whole: bool) -> Response {
  let again = server.again.lock().unwrap().clone();
  let sound = again.filter(|_| server.asked.lock().unwrap().len() > 1).unwrap_or_else(sound);
  let half = sound.len() / 2;
  let server = Arc::clone(server);
  let guard = Arc::new(Dropped(Arc::clone(&server.let_go)));
  let pieces = futures_util::stream::unfold(0, move |step| {
    let sound = sound.clone();
    let server = Arc::clone(&server);
    let _held = Arc::clone(&guard);

    async move {
      match step {
        0 => Some((Ok(Bytes::from(sound[..half].to_vec())), 1)),
        1 if whole => {
          server.release.notified().await;

          Some((Ok(Bytes::from(sound[half..].to_vec())), 2))
        }
        1 => {
          server.release.notified().await;

          Some((Err(std::io::Error::other("the sound broke off")), 2))
        }
        _ => None,
      }
    }
  });

  (
    [
      (header::CONTENT_TYPE, "audio/ogg"),
      (header::HeaderName::from_static("speech-timing"), TIMING),
    ],
    Body::from_stream(pieces),
  )
    .into_response()
}

fn bearer(headers: &HeaderMap) -> Option<String> {
  headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .map(str::to_owned)
}

async fn speech(
  State(server): State<Arc<Server>>,
  headers: HeaderMap,
  Json(body): Json<Value>,
) -> Response {
  server.asked.lock().unwrap().push((bearer(&headers), body.clone()));

  if body["voice"] == "pieces" || body["voice"] == "cut" {
    return in_halves(&server, body["voice"] == "pieces");
  }

  if body["voice"] == "drips" {
    return in_thirds(&server);
  }

  if body["voice"] == "slow" {
    std::future::pending::<()>().await;
  }

  if body["voice"] == "nobody" {
    return (StatusCode::NOT_FOUND, "no voice nobody").into_response();
  }

  if body["model"] == "nothing" {
    return (StatusCode::BAD_REQUEST, "no model nothing").into_response();
  }

  if body["voice"] == "unsayable" {
    let refusal = json!({ "error": { "code": "unsayable-input", "message": "a sign" } });

    return (StatusCode::BAD_REQUEST, Json(refusal)).into_response();
  }

  // The same refusal as this service's own speech API words it.
  if body["voice"] == "unsayable-relayed" {
    let refusal = json!({ "code": "unsayable-input", "error": "a sign" });

    return (StatusCode::BAD_REQUEST, Json(refusal)).into_response();
  }

  if body["response_format"] == "pcm" || body["voice"] == "bare" {
    return vec![1_u8, 0, 2, 0].into_response();
  }

  sound().into_response()
}

async fn models(State(server): State<Arc<Server>>, headers: HeaderMap) -> Json<Value> {
  server.asked.lock().unwrap().push((bearer(&headers), Value::Null));

  Json(json!({ "object": "list", "data": [{ "id": "model-b", "object": "model", "created": 1 }] }))
}

async fn installed() -> Json<Value> {
  Json(json!({ "voices": ["voice-y", "voice-x"] }))
}

async fn card(State(server): State<Arc<Server>>) -> Json<Value> {
  server.card_asks.fetch_add(1, Ordering::SeqCst);

  Json(json!({ "use": true, "reader": *server.reader.lock().unwrap() }))
}

pub(crate) fn speech_routes(server: Arc<Server>) -> Router {
  Router::new()
    .route("/v1/audio/speech", post(speech))
    .route("/v1/audio/transcriptions", post(hearing).layer(DefaultBodyLimit::disable()))
    .route("/v1/models", get(models))
    .route("/v1/voices", get(installed))
    .route("/v1/card", get(card))
    .with_state(server)
}

pub(crate) async fn speech_server(server: Arc<Server>) -> SocketAddr {
  serve(speech_routes(server)).await
}

/// A port held bound with nobody listening, so a call to it is refused for as long as the tests run.
pub(crate) async fn nobody_at() -> SocketAddr {
  let socket = tokio::net::TcpSocket::new_v4().expect("a socket");

  socket.bind("127.0.0.1:0".parse().expect("an address")).expect("a port");

  let at = socket.local_addr().expect("its address");

  std::mem::forget(socket);

  at
}

/// The engine's settings read again with the speech server at `at`.
pub(crate) async fn name_server(scratch: &Scratch, served: &mut Served, at: SocketAddr) {
  let path = scratch.root.join("env").join("voice.toml");
  let text = std::fs::read_to_string(&path).expect("the settings stand");

  std::fs::write(&path, format!("{text}\n[speech_server]\naddress = \"http://{at}\"\n"))
    .expect("the settings are written");

  Arc::get_mut(&mut served.context).expect("nothing else holds the context yet").settings =
    Settings::read(&path).expect("the settings read");
}

/// `POST /v1/audio/speech`: the answer's status, content type and body.
pub(crate) async fn say(engine: &Router, key: Option<&str>, body: Value) -> (StatusCode, String, Vec<u8>) {
  let mut request = Request::builder()
    .method("POST")
    .uri("/v1/audio/speech")
    .header("content-type", "application/json");

  if let Some(key) = key {
    request = request.header("authorization", format!("Bearer {key}"));
  }

  let answer = engine
    .clone()
    .oneshot(request.body(Body::from(body.to_string())).expect("a request"))
    .await
    .expect("an answer");
  let status = answer.status();
  let kind = answer
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .to_owned();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, kind, bytes.to_vec())
}

pub(crate) fn asked_for(model: &str, voice: &str) -> Value {
  json!({ "model": model, "voice": voice, "input": INPUT })
}

pub(crate) fn code(body: &[u8]) -> String {
  serde_json::from_slice::<Value>(body).expect("an error body")["code"]
    .as_str()
    .unwrap_or_default()
    .to_owned()
}

#[tokio::test]
async fn a_request_the_speech_api_does_not_take_is_refused_and_nothing_taken_in() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let db = served.context.db.clone();
  let engine = router(served);
  let mut mp3 = asked_for("model-b", "tester");
  let mut unknown_field = asked_for("model-b", "tester");
  let mut empty = asked_for("model-b", "tester");

  mp3["response_format"] = json!("mp3");
  unknown_field["speed"] = json!(2);
  empty["input"] = json!(" ");
  let mut unnamed = asked_for("model-b", "tester");
  let mut long = asked_for("model-b", "tester");

  unnamed["passage"] = json!("");
  long["passage"] = json!("p".repeat(65));

  for (body, expected) in [
    (asked_for("model-b", "tester"), (StatusCode::BAD_REQUEST, "unknown-model")),
    // No model is the engine's own.
    (asked_for("fish-s2-pro", "voice-b"), (StatusCode::BAD_REQUEST, "unknown-model")),
    (mp3, (StatusCode::BAD_REQUEST, "unsupported-format")),
    (unknown_field, (StatusCode::BAD_REQUEST, "bad-request")),
    (empty, (StatusCode::BAD_REQUEST, "bad-request")),
    (unnamed, (StatusCode::BAD_REQUEST, "bad-request")),
    (long, (StatusCode::BAD_REQUEST, "bad-request")),
  ] {
    let (status, _, bytes) = say(&engine, Some(TOKEN), body.clone()).await;

    assert_eq!((status, code(&bytes).as_str()), expected, "{body}");
  }

  let (status, _, bytes) = say(&engine, None, asked_for("model-b", "tester")).await;

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::UNAUTHORIZED, "unauthorized"));
  assert!(store::syntheses::unfinished(&db).await.expect("the store answers").is_empty());
  assert!(store::syntheses::get(&db, 1).await.expect("the store answers").is_none());

  let (_, listed) = call(&engine, "GET", "/v1/models", None).await;

  assert_eq!(listed["data"], json!([]));
}

/// A stand-in hub whose nodes run every command in a real shell, their home a folder of the test's own, keeping each
/// command, the node it was for and what was handed to it. The node `node-down` is not attached to it.
pub(crate) struct ShellNode {
  pub(crate) home: PathBuf,
  commands: Mutex<Vec<(String, String)>>,
  inputs: Mutex<Vec<Vec<u8>>>,
  /// The paths written through the hub's upload.
  uploads: Mutex<Vec<String>>,
  /// Where set, a command removing a call's files never answers.
  holds_removals: AtomicBool,
  /// Set to drop the next stream once it has said sound, as a hub shutting down does, in the middle of a line.
  cuts: AtomicBool,
  /// How many commands and uploads are answered as to an agent not attached.
  away: AtomicUsize,
}

impl ShellNode {
  fn turns_away(&self) -> bool {
    self
      .away
      .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
      .is_ok()
  }
}

async fn hub_upload(
  State(node): State<Arc<ShellNode>>,
  Query(query): Query<HashMap<String, String>>,
  bytes: Bytes,
) -> Response {
  if node.turns_away() {
    return StatusCode::CONFLICT.into_response();
  }

  std::fs::write(&query["path"], &bytes).expect("the node takes the file");
  node.uploads.lock().unwrap().push(query["path"].clone());

  ([(header::CONTENT_TYPE, "text/event-stream")], "event: completed\ndata: {}\n\n").into_response()
}

const NODE_KEY: &str = "the-nodes-copy";

async fn shell_exec(
  State(node): State<Arc<ShellNode>>,
  Query(query): Query<HashMap<String, String>>,
  Json(asked): Json<Value>,
) -> Response {
  let agent = query["agent"].clone();

  if agent == "node-down" || node.turns_away() {
    return StatusCode::CONFLICT.into_response();
  }

  let command = asked["command"].as_str().expect("a command").to_owned();
  let mut shell = tokio::process::Command::new("bash");

  shell
    .arg("-c")
    .arg(&command)
    .env("HOME", &node.home)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);

  if let Some(input) = asked["env"]["BMO_NODE_INPUT"].as_str() {
    node.inputs.lock().unwrap().push(STANDARD.decode(input).expect("it decodes"));
    shell.env("BMO_NODE_INPUT", input);
  }

  let held = removes(&command) && node.holds_removals.load(Ordering::SeqCst);

  node.commands.lock().unwrap().push((agent, command));

  if held {
    std::future::pending::<()>().await;
  }

  let mut child = shell.spawn().expect("the shell runs");
  let stdout = child.stdout.take().expect("its output");
  let (said, hears) = mpsc::unbounded_channel::<String>();

  // Each line the command writes goes out as it is written, as a hub streams it.
  let node = Arc::clone(&node);

  tokio::spawn(async move {
    let mut lines = BufReader::new(stdout).lines();

    let stdout_event = |text: String| {
      let chunk = STANDARD.encode(text);

      format!("event: stdout\ndata: {}\n\n", json!({ "chunk": { "base64": chunk } }))
    };

    while let Ok(Some(line)) = lines.next_line().await {
      let _ = said.send(stdout_event(format!("{line}\n")));

      if line.starts_with("B ") && node.cuts.swap(false, Ordering::SeqCst) {
        let ended = json!({ "reason": "hub shutting down" });
        let _ = said.send(stdout_event(line[..line.len() / 2].to_owned()));
        let _ = said.send(format!("event: ended\ndata: {ended}\n\n"));

        // The command is ended with the connection; what it started apart goes on.
        return;
      }
    }

    let code = child.wait().await.ok().and_then(|status| status.code()).unwrap_or(1);

    let _ = said.send(format!("event: exit\ndata: {}\n\n", json!({ "code": code })));
  });

  (
    [(header::CONTENT_TYPE, "text/event-stream")],
    Body::from_stream(futures_util::stream::unfold(hears, |mut hears| async move {
      hears.recv().await.map(|event| (Ok::<_, std::convert::Infallible>(event), hears))
    })),
  )
    .into_response()
}

// Whether a command is the one that removes an ended call's files.
fn removes(command: &str) -> bool {
  command.lines().any(|line| line.starts_with(r#"rm -f "$d/""#) && line.ends_with(".*"))
}

/// What is left in the node's call folder.
fn left_on(node: &ShellNode) -> Vec<std::ffi::OsString> {
  std::fs::read_dir(node.home.join("bmo-voice/spoken"))
    .expect("the call folder stands")
    .map(|file| file.expect("a file").file_name())
    .collect()
}

/// The engine with the speech server at `at` standing on its voice nodes, the node list `nodes`, each node keeping
/// its own copy of the token, and the master at `master` where one is named.
pub(crate) async fn served_on_nodes(
  scratch: &Scratch,
  at: SocketAddr,
  master: Option<SocketAddr>,
  nodes: &[&str],
) -> (Served, Arc<ShellNode>) {
  served_on_nodes_with(scratch, at, master, nodes, Clocks::default()).await
}

pub(crate) async fn served_on_nodes_with(
  scratch: &Scratch,
  at: SocketAddr,
  master: Option<SocketAddr>,
  nodes: &[&str],
  clocks: Clocks,
) -> (Served, Arc<ShellNode>) {
  let home = scratch.root.join("node-home");

  std::fs::create_dir_all(home.join(".config/bmo-voice")).expect("the node's configuration folder is made");
  std::fs::write(home.join(".config/bmo-voice/speech.token"), format!("{NODE_KEY}\n"))
    .expect("the node's token is kept");

  let node = Arc::new(ShellNode {
    home,
    commands: Mutex::default(),
    inputs: Mutex::default(),
    uploads: Mutex::default(),
    holds_removals: AtomicBool::default(),
    cuts: AtomicBool::default(),
    away: AtomicUsize::default(),
  });
  let routes = Router::new()
    .route("/exec", post(shell_exec))
    .route("/upload", post(hub_upload).layer(DefaultBodyLimit::disable()));
  let hub = serve(routes.with_state(Arc::clone(&node))).await;
  let token_file = scratch.root.join("hub.env");

  std::fs::write(&token_file, "JAKE_CONTROL_TOKEN=a-hub-token\n").expect("the hub's token is written");

  let service = hub_nodes(hub, token_file).await;
  let mut served = served_with(scratch, master, Some(service), clocks).await;

  name_server(scratch, &mut served, at).await;

  for (position, name) in nodes.iter().enumerate() {
    list_node(&served, name, position).await;
  }

  (served, node)
}

async fn list_node(served: &Served, name: &str, position: usize) {
  served
    .context
    .db
    .execute_unprepared(&format!(
      r#"INSERT INTO "voice_nodes" ("name", "position", "added_at") VALUES ('{name}', {position}, 0)"#
    ))
    .await
    .expect("the node is listed");
}

#[tokio::test]
async fn every_other_model_is_forwarded_to_the_speech_server_on_the_node_of_the_card_granted() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let ledger = served.context.settings.demands_folder();
  let engine = router(served);
  let (status, kind, bytes) = say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await;

  assert_eq!(
    (status, kind.as_str()),
    (StatusCode::OK, "audio/ogg"),
    "{}",
    String::from_utf8_lossy(&bytes)
  );
  assert_eq!(bytes, sound());

  let forwarded =
    json!({ "model": "model-b", "voice": "tester", "input": INPUT, "response_format": "opus" });
  let handed: Value = serde_json::from_slice(&node.inputs.lock().unwrap()[0]).expect("it reads");

  assert_eq!(handed, forwarded);

  for (model, voice, expected, said) in [
    ("model-b", "nobody", (StatusCode::NOT_FOUND, "not-found"), "no voice nobody"),
    ("nothing", "tester", (StatusCode::BAD_REQUEST, "bad-request"), "no model nothing"),
    ("model-b", "unsayable", (StatusCode::BAD_REQUEST, "unsayable-input"), "a sign"),
  ] {
    let (status, _, bytes) = say(&engine, Some(TOKEN), asked_for(model, voice)).await;

    assert_eq!((status, code(&bytes).as_str()), expected, "{model} {voice}");
    assert!(String::from_utf8_lossy(&bytes).contains(said), "the server's own words are lost");
  }

  until("a line kept its card", async || {
    stand.given.lock().unwrap().len() == 4
      && std::fs::read_dir(&ledger).expect("the ledger stands").next().is_none()
  })
  .await;

  until("a call left its files on the node", async || left_on(&node).is_empty()).await;

  let asked = stand.asked.lock().unwrap().clone();
  let keys: BTreeSet<&str> = asked.iter().filter_map(|ask| ask["workKey"].as_str()).collect();

  assert_eq!(keys.len(), 4, "each line asks under a key of its own: {asked:?}");
  assert!(keys.iter().all(|key| key.starts_with(WORK)), "{keys:?}");
  assert_eq!(
    (&asked[0]["serviceName"], &asked[0]["count"], &asked[0]["ref"]),
    (&json!("voice"), &json!(1), &json!("voice speech in tester"))
  );
  assert!(
    asked.iter().all(|ask| ask["waitMs"] == json!(1000)),
    "a grant is answered as it is made: {asked:?}"
  );

  let heard = server.asked.lock().unwrap();
  let key = Some(format!("Bearer {NODE_KEY}"));

  assert_eq!(heard[0], (key.clone(), forwarded));
  assert!(heard.iter().all(|(bearer, _)| *bearer == key), "{heard:?}");

  let commands = node.commands.lock().unwrap();

  assert!(commands.iter().all(|(agent, _)| agent == "node-a"), "the granted node alone is called");
  assert!(
    commands.iter().all(|(_, command)| !command.contains(NODE_KEY)),
    "a token travelled with a call"
  );
}

/// Ends once `holds` does, looked at again for a bounded while.
pub(crate) async fn until(what: &str, mut holds: impl AsyncFnMut() -> bool) {
  for _ in 0..400 {
    if holds().await {
      return;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("{what}");
}

#[tokio::test]
async fn a_caller_that_goes_while_its_line_is_spoken_gives_the_card_back_and_ends_the_call_on_the_node() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let waiting = tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "slow")).await });

  until("the server was never asked", async || !server.asked.lock().unwrap().is_empty()).await;
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held while the line is spoken");

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the card outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its caller", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_caller_that_goes_while_its_line_waits_for_a_card_gives_the_demand_back() {
  let scratch = Scratch::new().await;
  let (stand, master) = demands::master(Answer::Waiting, vec![Answer::Waiting]).await;
  let (served, node) = served_on_nodes(&scratch, nobody_at().await, Some(master), &[]).await;
  let engine = router(served);
  let waiting =
    tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await });

  until("the card was never asked", async || !stand.asked.lock().unwrap().is_empty()).await;

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the demand outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  assert!(node.commands.lock().unwrap().is_empty(), "no node is called without a card");
}

#[tokio::test]
async fn a_briefing_cut_while_it_waits_for_a_card_gives_the_demand_back_and_says_what_it_waited_on() {
  let scratch = Scratch::new().await;
  let (stand, master) = demands::master(Answer::Waiting, vec![Answer::Waiting]).await;
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");
  let hand = HandClock::new();
  let clocks = Clocks {
    clock: Arc::clone(&hand) as Arc<dyn Clock>,
    ..Clocks::default()
  };
  let mut served = served_with(&scratch, Some(master), None, clocks).await;

  name_server(&scratch, &mut served, nobody_at().await).await;
  std::fs::write(scratch.root.join("env/speech.token"), TOKEN).expect("the key is kept");
  voice(
    &served.context,
    "voice-api",
    &declaration(at, &format!("{NAMED}key_file = \"speech.token\"\n")),
  )
  .await;

  // The voice's speech API is this engine's own.
  let engine = router(served);
  let serving = engine.clone();

  tokio::spawn(async move { axum::serve(listener, serving).await });

  let briefing = taken(&engine, "voice-api").await;

  until("the card was never waited for", async || stand.listed.load(Ordering::SeqCst) >= 1).await;
  hand.advance(Clocks::default().line_wait);

  let over = ended(&engine, briefing["id"].as_i64().expect("an id")).await;

  assert!(
    over["failure"]
      .as_str()
      .is_some_and(|why| why.ends_with(": Every card of voice is in use: song")),
    "{over}"
  );
  until("the demand outlived its line", async || *stand.given.lock().unwrap() == [101]).await;
}

#[tokio::test]
async fn three_hundred_lines_waiting_for_a_card_share_one_read_of_the_master() {
  let scratch = Scratch::new().await;
  let (stand, master) = demands::master(Answer::Waiting, vec![Answer::Waiting]).await;
  let (served, _) = served_on_nodes(&scratch, nobody_at().await, Some(master), &[]).await;
  let engine = router(served);
  let open_files = || std::fs::read_dir("/proc/self/fd").map_or(0, Iterator::count);
  let before = open_files();
  let waiting: Vec<_> = (0..300)
    .map(|_| {
      let engine = engine.clone();

      tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await })
    })
    .collect();

  until("some line never asked its card", async || stand.asked.lock().unwrap().len() == 300).await;

  // Two further reads of the master: every waiting line has been through one by then.
  let read = stand.listed.load(Ordering::SeqCst);

  until("the master was not read again", async || {
    stand.listed.load(Ordering::SeqCst) >= read + 2
  })
  .await;

  let during = open_files();

  eprintln!("open files: {before} before 300 waiting lines, {during} while they wait");
  assert!(waiting.iter().all(|line| !line.is_finished()), "a line ended with no card");
  assert!(
    during < before + 200,
    "300 waiting lines hold {} files beyond the {before} before them",
    during - before
  );

  waiting.iter().for_each(tokio::task::JoinHandle::abort);
}

#[tokio::test]
async fn a_card_the_master_refuses_fails_the_line() {
  let scratch = Scratch::new().await;
  let master = demands::turning_down().await;
  let (served, node) = served_on_nodes(&scratch, nobody_at().await, Some(master), &[]).await;
  let (status, _, bytes) = say(&router(served), Some(TOKEN), asked_for("model-b", "tester")).await;
  let said = String::from_utf8_lossy(&bytes);

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::INTERNAL_SERVER_ERROR, "failed"));
  assert!(said.contains("voice is placed on no node"), "{said}");
  assert!(node.commands.lock().unwrap().is_empty(), "no node is called without a card");
}

#[tokio::test]
async fn the_models_are_those_of_the_first_voice_node_whose_shell_answers_asked_with_no_card() {
  let scratch = Scratch::new().await;
  let at = speech_server(Arc::default()).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) =
    served_on_nodes(&scratch, at, Some(master), &["node-down", "node-b", "node-c"]).await;
  let (status, listed) = call(&router(served), "GET", "/v1/models", None).await;

  assert_eq!(status, StatusCode::OK, "{listed}");
  assert_eq!(
    listed,
    json!({ "object": "list", "data": [
      { "id": "model-b", "object": "model", "owned_by": "" },
    ] })
  );
  assert!(node.commands.lock().unwrap().iter().all(|(agent, _)| agent == "node-b"));
  assert!(stand.asked.lock().unwrap().is_empty(), "listing takes no card");
}

#[tokio::test]
async fn the_voice_servers_are_listed_with_the_voices_each_has_installed() {
  let scratch = Scratch::new().await;
  let at = speech_server(Arc::default()).await;
  let (served, _) = served_on_nodes(&scratch, at, None, &["node-a", "node-down"]).await;
  let (status, listed) = call(&router(served), "GET", "/voice-servers", None).await;

  assert_eq!(status, StatusCode::OK, "{listed}");
  assert_eq!(
    listed["items"],
    json!([
      { "nodeName": "node-a", "state": "running", "voiceNames": ["voice-x", "voice-y"] },
      { "nodeName": "node-down", "state": "absent", "voiceNames": [] },
    ])
  );
}

#[tokio::test]
async fn a_speech_server_that_is_down_fails_the_list_of_models_and_is_listed_absent() {
  let scratch = Scratch::new().await;
  let (served, _) = served_on_nodes(&scratch, nobody_at().await, None, &[]).await;
  let context = served.clone();
  let engine = router(served);
  let failed = async || {
    let (status, refused) = call(&engine, "GET", "/v1/models", None).await;

    assert_eq!(
      (status, &refused["code"]),
      (StatusCode::INTERNAL_SERVER_ERROR, &json!("failed")),
      "{refused}"
    );

    refused["error"].as_str().unwrap_or_default().to_owned()
  };

  assert!(failed().await.contains("no voice node is listed"));

  list_node(&context, "node-a", 0).await;

  let why = failed().await;

  assert!(why.starts_with("on node-a: ") && why.contains("curl on the node ended 7"), "{why}");

  let (_, listed) = call(&engine, "GET", "/voice-servers", None).await;

  assert_eq!(listed["items"], json!([{ "nodeName": "node-a", "state": "absent", "voiceNames": [] }]));
}

async fn say_streaming(engine: &Router, voice: &str) -> Response {
  let request = Request::builder()
    .method("POST")
    .uri("/v1/audio/speech")
    .header("content-type", "application/json")
    .header("authorization", format!("Bearer {TOKEN}"))
    .body(Body::from(asked_for("model-b", voice).to_string()))
    .expect("a request");

  tokio::time::timeout(Duration::from_secs(20), engine.clone().oneshot(request))
    .await
    .expect("the first sound never came")
    .expect("an answer")
}

#[tokio::test]
async fn the_first_sound_reaches_the_caller_before_the_line_is_spoken_to_its_end() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let answer = say_streaming(&engine, "pieces").await;

  assert_eq!(answer.status(), StatusCode::OK);

  let timing: Value = serde_json::from_str(
    answer
      .headers()
      .get("speech-timing")
      .and_then(|value| value.to_str().ok())
      .expect("a timing"),
  )
  .expect("it reads");

  assert_eq!(
    (&timing["firstMs"], &timing["devices"], &timing["node"]),
    (&json!(7), &json!(["card"]), &json!("node-a"))
  );
  assert!(timing["cardWaitMs"].is_u64() && timing["nodeMs"].is_u64(), "{timing}");

  let mut body = answer.into_body().into_data_stream();
  let first = tokio::time::timeout(Duration::from_secs(20), body.next())
    .await
    .expect("no sound came while the server held the rest back")
    .expect("a first piece")
    .expect("it reads");

  assert!(!first.is_empty() && first.len() < sound().len() && sound().starts_with(&first));
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held while the line is spoken");

  server.release.notify_one();

  let mut heard = first.to_vec();

  while let Some(piece) =
    tokio::time::timeout(Duration::from_secs(20), body.next()).await.expect("the rest came")
  {
    heard.extend_from_slice(&piece.expect("it reads"));
  }

  assert_eq!(heard, sound());
  until("the card was not given back", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its sound", async || left_on(&node).is_empty()).await;
  assert!(
    node.commands.lock().unwrap().len() >= 2,
    "the answer was followed a command after the first"
  );
}

#[tokio::test]
async fn a_sound_that_breaks_off_after_its_first_byte_is_a_failure_and_gives_the_card_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let answer = say_streaming(&engine, "cut").await;

  assert_eq!(answer.status(), StatusCode::OK);

  let mut body = answer.into_body().into_data_stream();

  assert!(body.next().await.expect("a first piece").is_ok());
  server.release.notify_one();

  let mut failed = false;

  while let Some(piece) =
    tokio::time::timeout(Duration::from_secs(20), body.next()).await.expect("it ended")
  {
    failed |= piece.is_err();
  }

  assert!(failed, "a broken sound ended as a whole one");
  until("the card was not given back", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its sound", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_caller_that_goes_after_the_first_sound_ends_the_call_and_gives_the_card_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let answer = say_streaming(&engine, "pieces").await;
  let mut body = answer.into_body().into_data_stream();

  assert!(body.next().await.expect("a first piece").is_ok());
  assert!(stand.given.lock().unwrap().is_empty());

  drop(body);

  until("the card outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its caller", async || left_on(&node).is_empty()).await;
  until("the server was not let go of", async || server.let_go.load(Ordering::SeqCst)).await;
}

#[tokio::test]
async fn a_line_asked_of_a_node_as_pcm_comes_as_bare_samples_where_opus_must_be_ogg() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (served, _node) = served_on_nodes(&scratch, at, None, &["node-a"]).await;
  let context = &served.context;
  let shell = node_shell(&context.units, "node-a".to_owned(), &context.clocks)
    .await
    .expect("the node's shell");
  let address = format!("http://{at}");
  let line = api::Line {
    model: "model-b",
    voice: "bare",
    input: INPUT,
    passage: None,
    language: None,
    live: None,
  };
  let asked = async |format| api::speak_stream(&address, &shell, &line, format).await;
  let sound = asked(SoundFormat::Pcm).await.unwrap_or_else(|why| panic!("{why}"));

  assert_eq!(sound.first, [1, 0, 2, 0]);
  assert!(sound.first_written.is_some(), "the node says when it wrote what it sends");
  assert_eq!(server.asked.lock().unwrap()[0].1["response_format"], "pcm");
  assert!(asked(SoundFormat::Opus).await.is_err());
}

#[tokio::test]
async fn a_call_on_a_node_is_bounded_by_its_silence_and_not_by_how_long_it_runs() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (served, node) = served_on_nodes(&scratch, at, None, &["node-a"]).await;
  let hand = HandClock::new();
  let clocks = Clocks {
    speech_answer: Duration::from_secs(100),
    ..long_on(&hand)
  };
  let shell = node_shell(&served.context.units, "node-a".to_owned(), &clocks)
    .await
    .expect("the node's shell");
  let address = format!("http://{at}");
  let line = api::Line {
    model: "model-b",
    voice: "drips",
    input: INPUT,
    passage: None,
    language: None,
    live: None,
  };
  let asked = async || {
    api::speak_stream(&address, &shell, &line, SoundFormat::Opus)
      .await
      .unwrap_or_else(|why| panic!("{why}"))
  };
  let mut sound = asked().await;

  for _ in 0..2 {
    hand.advance(Duration::from_secs(70));
    server.release.notify_one();
    sound.rest.recv().await.expect("more sound").expect("sound, 140 s into the call");
  }

  assert!(sound.rest.recv().await.is_none(), "the call ends whole");

  let mut silent = asked().await;

  hand.advance(Duration::from_secs(101));

  let Some(Err(why)) = silent.rest.recv().await else {
    panic!("the silent call ends in a failure");
  };

  assert_eq!(why, "it said nothing for 100 s");
  until("the silent call outlived its failure", async || left_on(&node).is_empty()).await;
}

/// `POST` of `body` under the service's token: the answer as it starts.
pub(crate) async fn posted(engine: &Router, path: &str, kind: &str, body: Vec<u8>) -> Response {
  let request = Request::builder()
    .method("POST")
    .uri(path)
    .header("content-type", kind)
    .header("authorization", format!("Bearer {TOKEN}"))
    .body(Body::from(body))
    .expect("a request");

  engine.clone().oneshot(request).await.expect("an answer")
}

pub(crate) async fn body_of(answer: Response) -> Vec<u8> {
  axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body").to_vec()
}

#[tokio::test]
async fn a_sound_is_heard_on_the_node_of_the_card_granted_however_large_it_is() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  // One that a command of the node carries, and one past it, which goes up as a file.
  let sounds = [vec![7_u8; 1_000], (0..3_000_000_u32).map(|byte| byte as u8).collect()];

  for sound in &sounds {
    let answer = posted(&engine, "/hearings?language=ko", "audio/wav", sound.clone()).await;

    let status = answer.status();
    let body = body_of(answer).await;

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let heard: Value = serde_json::from_slice(&body).expect("it reads");

    assert_eq!((&heard["text"], &heard["seconds"]), (&json!("heard"), &json!(1.5)), "{heard}");
    assert_eq!((&heard["timings"]["hearMs"], &heard["timings"]["node"]), (&json!(5), &json!("node-a")));
  }

  {
    let heard = server.heard.lock().unwrap();

    for (at, sound) in sounds.iter().enumerate() {
      assert_eq!((heard[at].0.as_str(), heard[at].1.as_str()), ("audio/wav", "language=ko"));
      assert!(&heard[at].2 == sound, "sound {at} did not arrive whole");
    }
  }

  assert_eq!(node.uploads.lock().unwrap().len(), 1, "the large sound alone goes up as a file");

  for (query, status, said) in [
    ("?language=xx", StatusCode::BAD_REQUEST, "Unsupported language"),
    ("?language=Korean", StatusCode::BAD_REQUEST, "letter code"),
    ("?prompt=a", StatusCode::BAD_REQUEST, "query"),
  ] {
    let answer = posted(&engine, &format!("/hearings{query}"), "audio/wav", vec![7]).await;

    assert_eq!(answer.status(), status, "{query}");
    assert!(String::from_utf8_lossy(&body_of(answer).await).contains(said), "{query}");
  }

  until("a hearing kept its card", async || stand.given.lock().unwrap().len() == 3).await;
  until("a hearing left its files", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_hearing_is_answered_without_waiting_for_its_calls_files_to_be_removed() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (_stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);

  node.holds_removals.store(true, Ordering::SeqCst);

  let hearing = posted(&engine, "/hearings?language=ko", "audio/wav", vec![7]);
  let answer = tokio::time::timeout(Duration::from_secs(10), hearing)
    .await
    .expect("the answer waited for the removal");

  assert_eq!(answer.status(), StatusCode::OK);

  let asked = || node.commands.lock().unwrap().iter().filter(|(_, command)| removes(command)).count();

  until("the call's files were never removed", async || asked() > 0).await;
  assert_eq!(asked(), 1, "the removal is asked once");
}

#[tokio::test]
async fn a_caller_that_goes_while_its_sound_is_heard_gives_the_card_back_and_ends_the_call_on_the_node() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let waiting = tokio::spawn(async move {
    posted(&engine, "/hearings?language=zz", "audio/wav", vec![7; 200_000]).await.status()
  });

  until("the server was never asked", async || !server.heard.lock().unwrap().is_empty()).await;
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held while the sound is heard");

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the card outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its caller", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_second_call_uses_the_held_card_with_no_demand_of_its_own_and_the_last_to_end_gives_it_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let held = engine.clone();
  let waiting =
    tokio::spawn(
      async move { posted(&held, "/hearings?language=zz", "audio/wav", vec![7]).await.status() },
    );

  until("the server was never asked", async || !server.heard.lock().unwrap().is_empty()).await;

  let answer = posted(&engine, "/hearings?language=ko", "audio/wav", vec![7]).await;

  assert_eq!(answer.status(), StatusCode::OK);
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "the second call asked the master nothing");
  assert!(stand.given.lock().unwrap().is_empty(), "the card is still held by the first call");

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the last call kept the card", async || *stand.given.lock().unwrap() == [101]).await;
}

#[tokio::test]
async fn a_line_is_said_by_its_voices_name_as_spoken_words_from_its_first_sound_on() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;

  for (name, theirs) in [("talker", "pieces"), ("plain", "tester")] {
    let named = format!("model = \"model-a\"\nvoice = \"{theirs}\"\n");

    voice(&served.context, name, &declaration(at, &named)).await;
  }

  let engine = router(served);
  let asked = |voice: &str, text: &str| {
    json!({ "voiceName": voice, "text": text, "language": "en" }).to_string().into_bytes()
  };
  let written = "## Done\n\n**Backups** finished, see [the notes](https://example.com/a).";
  let answer = posted(&engine, "/speech-streams", "application/json", asked("talker", written)).await;

  assert_eq!(answer.status(), StatusCode::OK);
  assert_eq!(answer.headers()[header::CONTENT_TYPE], "audio/pcm");
  assert_eq!(answer.headers()["speech-timing"], TIMING);

  // The answer stands while the API still holds the second half.
  let mut sound = answer.into_body().into_data_stream();
  let mut heard = sound.next().await.expect("a first piece").expect("it reads").to_vec();

  server.release.notify_one();

  while let Some(piece) = sound.next().await {
    heard.extend_from_slice(&piece.expect("it reads"));
  }

  assert_eq!(heard, self::sound());

  // A caller that goes after the first sound closes the call of the speech API.
  server.let_go.store(false, Ordering::SeqCst);

  let answer = posted(&engine, "/speech-streams", "application/json", asked("talker", "Again.")).await;
  let mut sound = answer.into_body().into_data_stream();

  sound.next().await.expect("a first piece").expect("it reads");
  assert!(!server.let_go.load(Ordering::SeqCst), "the call was closed while its caller listened");
  drop(sound);

  until("the call outlived its caller", async || server.let_go.load(Ordering::SeqCst)).await;

  {
    let asked = server.asked.lock().unwrap();
    let said = asked[0].1["input"].as_str().expect("words");

    assert_eq!(asked[0].1["response_format"], "pcm");
    assert!(said.contains("Backups finished, see the notes"), "{said}");
    assert!(!said.contains(['*', '#', '[']) && !said.contains("http"), "{said}");
  }

  let named =
    json!({ "voiceName": "talker", "text": "Once more.", "language": "en", "passage": "answer-2" })
      .to_string()
      .into_bytes();
  let answer = posted(&engine, "/speech-streams", "application/json", named).await;

  assert_eq!(answer.status(), StatusCode::OK);
  assert_eq!(server.asked.lock().unwrap().last().expect("a call").1["passage"], "answer-2");
  drop(answer);

  // A figure with no name beside it is said by the Korean rules the conversion holds.
  let figure = json!({ "voiceName": "plain", "text": "**40%**", "language": "ko" })
    .to_string()
    .into_bytes();
  let answer = posted(&engine, "/speech-streams", "application/json", figure).await;

  assert_eq!(answer.status(), StatusCode::OK);

  {
    let asked = server.asked.lock().unwrap();
    let said = asked.last().expect("a call").1["input"].as_str().expect("words");

    assert!(!said.is_empty() && !said.contains(['*', '4', '%']), "{said}");
  }

  for (voice, text, status) in
    [("nobody", "One.", StatusCode::NOT_FOUND), ("plain", "  ", StatusCode::BAD_REQUEST)]
  {
    let answer = posted(&engine, "/speech-streams", "application/json", asked(voice, text)).await;

    assert_eq!(answer.status(), status, "{voice} {text:?}");
  }
}

#[tokio::test]
async fn the_speech_api_forwards_a_line_asked_as_pcm() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (_stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let mut body = asked_for("model-b", "tester");

  body["response_format"] = json!("pcm");

  let (status, kind, bytes) = say(&engine, Some(TOKEN), body).await;

  assert_eq!((status, kind.as_str(), bytes), (StatusCode::OK, "audio/pcm", vec![1, 0, 2, 0]));
  assert_eq!(server.asked.lock().unwrap()[0].1["response_format"], "pcm");
  assert!(server.asked.lock().unwrap()[0].1.get("passage").is_none(), "a passage nobody named");

  let mut body = asked_for("model-b", "tester");

  body["response_format"] = json!("pcm");
  body["passage"] = json!("answer-1");
  say(&engine, Some(TOKEN), body).await;

  assert_eq!(server.asked.lock().unwrap()[1].1["passage"], "answer-1");
  assert!(server.asked.lock().unwrap()[1].1.get("live").is_none(), "a line of no live talk");

  let live = json!({ "talk": "talk-1", "line": "12", "ahead_of": ["11"] });
  let mut body = asked_for("model-b", "tester");

  body["live"] = live.clone();
  say(&engine, Some(TOKEN), body.clone()).await;

  assert_eq!(server.asked.lock().unwrap()[2].1["live"], live);

  body["live"]["ahead_of"] = json!(["l".repeat(65)]);

  assert_eq!(say(&engine, Some(TOKEN), body).await.0, StatusCode::BAD_REQUEST);

  // The voice reads Korean: a line in any language, its own among them, goes out under that language.
  for (named, told) in [("zh-CN", "zh"), ("und", "und"), ("ko", "ko"), ("en", "en")] {
    let mut body = asked_for("model-b", "tester");

    body["language"] = json!(named);
    say(&engine, Some(TOKEN), body).await;

    assert_eq!(server.asked.lock().unwrap().last().unwrap().1["language"], told, "{named}");
  }

  let mut body = asked_for("model-b", "tester");

  body["language"] = json!("japanese");

  let (status, _, _) = say(&engine, Some(TOKEN), body).await;

  assert_eq!((status, server.asked.lock().unwrap().len()), (StatusCode::BAD_REQUEST, 7));
}

#[tokio::test]
async fn a_speech_api_is_told_the_language_of_a_line_that_is_not_in_korean_or_english() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;

  voice(&served.context, "talker", &declaration(at, "model = \"model-a\"\nvoice = \"bare\"\n")).await;

  let engine = router(served);
  let japanese = lines()["lines"][0]["spoken"].clone();
  let asked = [
    (japanese, "ja", json!("ja")),
    (json!("Done."), "en", Value::Null),
    (json!("Done."), "ko", Value::Null),
  ];
  let mut told = Vec::new();

  // A line said as it comes and one kept each reach the speech API by their own road.
  for (text, language, expected) in &asked {
    let body = json!({ "voiceName": "talker", "text": text, "language": language });
    let stream =
      posted(&engine, "/speech-streams", "application/json", body.to_string().into_bytes()).await;

    assert_eq!(stream.status(), StatusCode::OK);

    let body = json!({ "voiceName": "talker", "text": text, "language": language });
    let kept = posted(&engine, "/syntheses", "application/json", body.to_string().into_bytes()).await;

    assert_eq!(kept.status(), StatusCode::CREATED);
    told.extend([expected.clone(), expected.clone()]);
    until("the line was not asked of the API", async || {
      server.asked.lock().unwrap().len() == told.len()
    })
    .await;
  }

  let heard: Vec<Value> =
    server.asked.lock().unwrap().iter().map(|(_, body)| body["language"].clone()).collect();

  assert_eq!(heard, told);
}

#[tokio::test]
async fn a_speech_streams_refusal_by_the_speech_api_is_the_callers_fault_only_where_its_words_are_unsayable()
 {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let refused = [
    (
      "gone",
      "model-a",
      "nobody",
      (StatusCode::INTERNAL_SERVER_ERROR, "failed"),
      "no voice nobody",
    ),
    (
      "unmodelled",
      "nothing",
      "tester",
      (StatusCode::INTERNAL_SERVER_ERROR, "failed"),
      "no model nothing",
    ),
    ("direct", "model-a", "unsayable", (StatusCode::BAD_REQUEST, "bad-request"), "a sign"),
    (
      "relayed",
      "model-a",
      "unsayable-relayed",
      (StatusCode::BAD_REQUEST, "bad-request"),
      "a sign",
    ),
  ];

  for (name, model, theirs, ..) in refused {
    let named = format!("model = \"{model}\"\nvoice = \"{theirs}\"\n");

    voice(&served.context, name, &declaration(at, &named)).await;
  }

  let engine = router(served);

  for (name, _, _, expected, said) in refused {
    let asked = json!({ "voiceName": name, "text": "One.", "language": "en" }).to_string().into_bytes();
    let answer = posted(&engine, "/speech-streams", "application/json", asked).await;
    let status = answer.status();
    let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

    assert_eq!((status, code(&body).as_str()), expected, "{name}");
    assert!(String::from_utf8_lossy(&body).contains(said), "{name}: the server's own words are lost");
  }
}

#[tokio::test]
async fn a_line_asked_while_the_speech_server_restarts_is_asked_again_until_it_listens() {
  let scratch = Scratch::new().await;
  let socket = tokio::net::TcpSocket::new_v4().expect("a socket");

  socket.bind("127.0.0.1:0".parse().expect("an address")).expect("a port");

  let at = socket.local_addr().expect("its address");
  let (_, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let waiting =
    tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await });
  let calls = node.home.join("bmo-voice/spoken");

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
  let routes = speech_routes(Arc::new(Server::default()));

  tokio::spawn(async move { axum::serve(listener, routes).await });

  let (status, _, bytes) = waiting.await.expect("the line is answered");

  assert_eq!((status, bytes), (StatusCode::OK, sound()));
}

#[tokio::test]
async fn a_speech_server_that_stays_away_past_its_restart_fails_the_line() {
  let scratch = Scratch::new().await;
  let (_, master) = demands::master(Answer::Granted, vec![]).await;
  let clocks = Clocks {
    server_restart: Duration::from_secs(1),
    ..Clocks::default()
  };
  let (served, _) = served_on_nodes_with(&scratch, nobody_at().await, Some(master), &[], clocks).await;
  let (status, _, bytes) = say(&router(served), Some(TOKEN), asked_for("model-b", "tester")).await;
  let said = String::from_utf8_lossy(&bytes);

  assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{said}");
  assert!(said.contains("curl on the node ended 7"), "{said}");
}

#[tokio::test]
async fn a_room_and_a_talk_are_not_given_up_while_the_reader_gets_ready() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  *server.reader.lock().unwrap() = Some("preparing");
  let at = speech_server(Arc::clone(&server)).await;
  let (_, master) = demands::master(Answer::Granted, vec![]).await;
  let hand = HandClock::new();
  let line_wait = Clocks::default().line_wait;
  let clocks = Clocks {
    line_wait,
    ..long_on(&hand)
  };
  let (served, _) = served_on_nodes_with(&scratch, at, Some(master), &[], clocks).await;
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let engine_at = listener.local_addr().expect("its address");

  std::fs::write(scratch.root.join("env/speech.token"), TOKEN).expect("the key is kept");
  voice(
    &served.context,
    "voice-api",
    &declaration(engine_at, "model = \"model-a\"\nvoice = \"slow\"\nkey_file = \"speech.token\"\n"),
  )
  .await;

  let away = served.context.away.clone();
  let engine = router(served);
  let serving = engine.clone();

  tokio::spawn(async move { axum::serve(listener, serving).await });

  let briefing = taken(&engine, "voice-api").await["id"].as_i64().expect("an id");
  let talking = engine.clone();
  let said = tokio::spawn(async move {
    let body = json!({ "voiceName": "voice-api", "text": "A line.", "language": "ko" });

    call(&talking, "POST", "/speech-streams", Some(body)).await
  });

  until("a line never reached the server", async || server.asked.lock().unwrap().len() == 2).await;

  for _ in 0..5 {
    hand.advance(Duration::from_secs(5));

    let now = hand.now();

    until("the reader was not heard getting ready", async || away.heard_preparing() == Some(now)).await;
  }

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{briefing}"), None).await;

  assert_eq!(read["state"], "speaking", "{read}");
  assert!(!said.is_finished(), "the talk's line was given up");

  *server.reader.lock().unwrap() = Some("prepared");

  let asks = server.card_asks.load(Ordering::SeqCst);

  hand.advance(Duration::from_secs(5));
  until("the node was not asked again", async || server.card_asks.load(Ordering::SeqCst) > asks).await;
  // An ask answered before the change may still start the clock once more, so it is run out until the line ends.
  until("the line was never given up", async || {
    hand.advance(line_wait);

    call(&engine, "GET", &format!("/syntheses/{briefing}"), None).await.1["state"] == "failed"
  })
  .await;

  let over = ended(&engine, briefing).await;

  assert!(
    over["failure"]
      .as_str()
      .is_some_and(|why| why.starts_with("no sound came within 20 s;")),
    "{over}"
  );

  let (status, refused) = said.await.expect("the stream is answered");

  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::SERVICE_UNAVAILABLE, &json!("reader-away")),
    "{refused}"
  );
}

// The sound under another stream serial number, as a speech server writes a line it is asked again.
fn sounded_again(serial: u32) -> Vec<u8> {
  let mut reader = ogg::PacketReader::new(std::io::Cursor::new(sound()));
  let mut bytes = Vec::new();
  let mut writer = ogg::PacketWriter::new(&mut bytes);

  while let Some(packet) = reader.read_packet().expect("the sound reads") {
    let end = if packet.last_in_stream() {
      ogg::PacketWriteEndInfo::EndStream
    } else {
      ogg::PacketWriteEndInfo::EndPage
    };
    let position = packet.absgp_page();

    writer.write_packet(packet.data, serial, end, position).expect("it is written");
  }

  drop(writer);
  bytes
}

// The process groups of the askers standing on the node, ended as an agent that restarts ends them.
fn kill_askers(node: &ShellNode) {
  for file in std::fs::read_dir(node.home.join("bmo-voice/spoken")).into_iter().flatten().flatten() {
    let path = file.path();

    if path.extension().is_some_and(|kind| kind == "pid") {
      let pid = std::fs::read_to_string(path).unwrap_or_default();
      let _ = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", pid.trim())])
        .status();
    }
  }
}

// The line `pieces` streamed with its first sound heard, what comes after it, and what stands behind it.
struct Streaming {
  server: Arc<Server>,
  node: Arc<ShellNode>,
  stand: Arc<demands::Stand>,
  body: axum::body::BodyDataStream,
  heard: Vec<u8>,
  _scratch: Scratch,
}

impl Streaming {
  async fn begun(clocks: Clocks, set: impl FnOnce(&Server, &ShellNode)) -> Self {
    let scratch = Scratch::new().await;
    let server = Arc::new(Server::default());
    let at = speech_server(Arc::clone(&server)).await;
    let (stand, master) = demands::master(Answer::Granted, vec![]).await;
    let (served, node) = served_on_nodes_with(&scratch, at, Some(master), &[], clocks).await;

    set(&server, &node);

    let mut body = say_streaming(&router(served), "pieces").await.into_body().into_data_stream();
    let heard = body.next().await.expect("a first piece").expect("it reads").to_vec();

    Self {
      server,
      node,
      stand,
      body,
      heard,
      _scratch: scratch,
    }
  }

  // Whether the sound came to a whole end, its rest added to what was heard.
  async fn hears_the_rest(&mut self) -> bool {
    loop {
      match tokio::time::timeout(Duration::from_secs(20), self.body.next()).await.expect("it ended") {
        Some(Ok(piece)) => self.heard.extend_from_slice(&piece),
        Some(Err(_)) => return false,
        None => return true,
      }
    }
  }
}

#[tokio::test]
async fn a_line_whose_connection_is_lost_is_followed_on_and_asked_of_the_server_once() {
  let mut line = Streaming::begun(Clocks::default(), |_, node| {
    node.cuts.store(true, Ordering::SeqCst);
  })
  .await;

  line.node.away.store(2, Ordering::SeqCst);
  line.server.release.notify_one();

  assert!(line.hears_the_rest().await, "the line broke off with its connection");
  assert_eq!(line.heard, sound());
  assert_eq!(line.server.asked.lock().unwrap().len(), 1);
  until("the call outlived its sound", async || left_on(&line.node).is_empty()).await;
}

#[tokio::test]
async fn a_connection_lost_past_the_restart_clock_fails_the_line_and_gives_the_card_back() {
  let clocks = Clocks {
    server_restart: Duration::from_secs(1),
    ..Clocks::default()
  };
  let mut line = Streaming::begun(clocks, |_, node| node.cuts.store(true, Ordering::SeqCst)).await;

  line.node.away.store(usize::MAX, Ordering::SeqCst);

  assert!(!line.hears_the_rest().await, "half a line ended as a whole one");
  until("the card was not given back", async || *line.stand.given.lock().unwrap() == [101]).await;
  kill_askers(&line.node);
}

#[tokio::test]
async fn an_asker_gone_after_the_first_sound_has_the_line_made_again_with_nothing_repeated() {
  let mut line = Streaming::begun(Clocks::default(), |server, _| {
    *server.again.lock().unwrap() = Some(sounded_again(2));
  })
  .await;

  kill_askers(&line.node);
  until("the first call was not let go of", async || line.server.let_go.load(Ordering::SeqCst)).await;
  until("the line was not asked again", async || line.server.asked.lock().unwrap().len() == 2).await;
  line.server.release.notify_one();

  assert!(line.hears_the_rest().await, "the line made again broke off");
  assert_eq!(line.heard, sound());
}

#[tokio::test]
async fn a_line_made_again_that_differs_from_what_was_heard_does_not_end_as_a_whole_one() {
  let mut other = sounded_again(2);
  // A byte of the first page's body, which was heard.
  other[30] ^= 1;
  let mut line = Streaming::begun(Clocks::default(), |server, _| {
    *server.again.lock().unwrap() = Some(other);
  })
  .await;

  kill_askers(&line.node);
  until("the line was not asked again", async || line.server.asked.lock().unwrap().len() == 2).await;
  line.server.release.notify_one();

  assert!(!line.hears_the_rest().await, "a differing sound ended as a whole one");
}

#[tokio::test]
async fn a_line_and_a_hearing_asked_while_the_node_is_away_are_made_once_it_is_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (_, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &["node-a"]).await;
  let context = &served.context;
  let shell = node_shell(&context.units, "node-a".to_owned(), &context.clocks)
    .await
    .expect("the node's shell");
  let address = format!("http://{at}");

  // Too large for a command's input, so it goes up ahead of its call.
  node.away.store(2, Ordering::SeqCst);

  let heard =
    api::hear(&context.clocks, &address, &shell, vec![0; 100 * 1024], api::Asked::default()).await;

  assert!(heard.is_ok(), "the hearing failed with the node's connection");
  assert_eq!(server.heard.lock().unwrap().len(), 1);

  // A list is not waited for.
  node.away.store(usize::MAX, Ordering::SeqCst);

  let listed =
    tokio::time::timeout(Duration::from_secs(10), api::models(&context.clocks, &address, &shell));

  assert!(listed.await.expect("the list was waited for").is_err());
  node.away.store(2, Ordering::SeqCst);

  let (status, _, bytes) = say(&router(served), Some(TOKEN), asked_for("model-b", "tester")).await;

  assert_eq!((status, bytes), (StatusCode::OK, sound()));
}
