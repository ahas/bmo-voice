//! An account's voice (`docs/boundary-api.md`, 「Account voices」) over a stand-in repository, speech API and lay: who
//! reaches it, what a fetch that goes wrong leaves behind, and what removing it takes.

use std::collections::HashMap;
use std::io::Cursor;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use bmo_voice::context::{Clocks, Context, Retries};
use bmo_voice::http::{Served, router};
use bmo_voice::settings::{Settings, SpeechServer};
use bmo_voice::speech::fetched::Lay;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tower::ServiceExt;

use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;

const VOICE: &str = "i-0123456789abcdef";
const OTHER: &str = "o-fedcba9876543210";
const OWNER: i64 = 7;
const STRANGER: i64 = 8;
const COMMIT: &str = "0123456789012345678901234567890123456789";
/// How many times a state is looked for before a test gives up on it.
const LOOKS: usize = 1_000;

/// What the stand-in repository answers a path with.
#[derive(Clone)]
enum Answer {
  File(Vec<u8>),
  Redirect,
  Status(StatusCode),
  Busy(Arc<AtomicUsize>, Vec<u8>),
  /// Answered once the gate lets it.
  Gated(Arc<Semaphore>, Vec<u8>),
}

#[derive(Clone, Default)]
struct Repository {
  paths: Arc<Mutex<HashMap<String, Answer>>>,
  asked: Arc<Mutex<Vec<String>>>,
}

impl Repository {
  fn holds(&self, path: &str, answer: Answer) {
    self.paths.lock().expect("the paths").insert(path.to_owned(), answer);
  }

  fn asked(&self) -> Vec<String> {
    self.asked.lock().expect("what was asked").clone()
  }
}

async fn raw(State(repository): State<Repository>, Path(path): Path<String>) -> Response {
  repository.asked.lock().expect("what was asked").push(path.clone());

  let answer = repository.paths.lock().expect("the paths").get(&path).cloned();

  match answer {
    None => StatusCode::NOT_FOUND.into_response(),
    Some(Answer::File(bytes)) => bytes.into_response(),
    Some(Answer::Status(status)) => status.into_response(),
    Some(Answer::Redirect) => {
      (StatusCode::FOUND, [("location", "/owner/name/elsewhere/reference.wav")]).into_response()
    }
    Some(Answer::Busy(left, bytes)) => {
      if left.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok() {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
      } else {
        bytes.into_response()
      }
    }
    Some(Answer::Gated(gate, bytes)) => {
      let _ = gate.acquire().await;

      bytes.into_response()
    }
  }
}

/// A lay that records what stood as each was made, failing the first `failing` of them.
#[derive(Debug)]
struct Laid {
  voices: PathBuf,
  failing: AtomicUsize,
  /// Of each lay: whether the voice's files stood and whether it was yet declared.
  saw: Mutex<Vec<(bool, bool)>>,
}

#[derive(Debug, Clone)]
struct Layer(Arc<Laid>);

impl Lay for Layer {
  fn lay(&self, _settings: &Settings) -> BoxFuture<'static, Result<(), String>> {
    let laid = Arc::clone(&self.0);

    Box::pin(async move {
      let stands = laid.voices.join("speech-voices").join(VOICE).join("reference.wav").is_file();
      let declared = laid.voices.join("voices").join(VOICE).join("voice.toml").is_file();

      laid.saw.lock().expect("the lays").push((stands, declared));

      if laid
        .failing
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
        .is_ok()
      {
        return Err("a node did not answer".to_owned());
      }

      Ok(())
    })
  }
}

struct Engine {
  router: Router,
  context: Arc<Context>,
  repository: Repository,
  laid: Arc<Laid>,
  spoken: Arc<AtomicUsize>,
}

async fn bound(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

async fn engine(scratch: &Scratch) -> Engine {
  let repository = Repository::default();
  let raw_at = bound(Router::new().route("/{*path}", get(raw)).with_state(repository.clone())).await;
  let spoken = Arc::new(AtomicUsize::new(0));
  let speaking = Arc::clone(&spoken);
  let speech_at = bound(Router::new().route(
    "/v1/audio/speech",
    post(move || {
      let said = speaking.fetch_add(1, Ordering::SeqCst);

      async move { format!("OggS sample {said}").into_bytes() }
    }),
  ))
  .await;
  let served = served_with(scratch, None, None, Clocks::default()).await;
  let mut context = Context::clone(&served.context);
  let laid = Arc::new(Laid {
    voices: context.settings.voice_folder(),
    failing: AtomicUsize::new(0),
    saw: Mutex::new(Vec::new()),
  });

  std::fs::write(scratch.root.join("env/voice.token"), "key-voice").expect("the token is kept");
  context.settings.voice_source = Some(format!("http://{raw_at}"));
  context.settings.address = format!("http://{speech_at}");
  context.settings.speech_server = Some(SpeechServer {
    lines_at_once: None,
    voices_ready: None,
    default_voice: None,
    default_voice_after_seconds: None,
    address: "http://127.0.0.1:9".to_owned(),
  });
  context.shelf.lay = Arc::new(Layer(Arc::clone(&laid)));
  context.clocks.fetches = Retries {
    first_wait: Duration::from_millis(1),
    longest_wait: Duration::from_millis(1),
    tries: u32::MAX,
  };

  let context = Arc::new(context);
  let router = router(Served {
    context: Arc::clone(&context),
    ..served
  });

  Engine {
    router,
    context,
    repository,
    laid,
    spoken,
  }
}

impl Engine {
  async fn call(
    &self,
    method: &str,
    path: &str,
    owner: Option<i64>,
    body: Option<&Value>,
  ) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
      .method(method)
      .uri(path)
      .header("authorization", format!("Bearer {TOKEN}"));

    if let Some(owner) = owner {
      request = request.header("owner-key", owner);
    }

    if body.is_some() {
      request = request.header("content-type", "application/json");
    }

    let request = request.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())));
    let answer = self.router.clone().oneshot(request.expect("a request")).await.expect("an answer");
    let status = answer.status();
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.expect("its body");

    (status, body.to_vec())
  }

  async fn json(
    &self,
    method: &str,
    path: &str,
    owner: Option<i64>,
    body: Option<&Value>,
  ) -> (StatusCode, Value) {
    let (status, body) = self.call(method, path, owner, body).await;

    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
  }

  async fn put(&self, name: &str, asked: &Value) {
    let (status, answer) = self.json("PUT", &format!("/voices/{name}"), Some(OWNER), Some(asked)).await;

    assert_eq!(status, StatusCode::OK, "{answer}");
  }

  /// The voice once it stands no longer being fetched.
  async fn settled(&self, name: &str) -> Value {
    for _ in 0..LOOKS {
      let (_, voice) = self.json("GET", &format!("/voices/{name}"), Some(OWNER), None).await;

      if voice["kept"]["state"] != "fetching" {
        return voice;
      }

      tokio::time::sleep(Duration::from_millis(5)).await;
    }

    panic!("the voice {name} is still being fetched");
  }

  fn folder(&self, kind: &str, name: &str) -> PathBuf {
    self.context.settings.voice_folder().join(kind).join(name)
  }

  fn files_in(&self, kind: &str) -> usize {
    std::fs::read_dir(self.context.settings.voice_folder().join(kind)).map_or(0, Iterator::count)
  }
}

/// A silent WAV of `seconds`.
fn clip(seconds: u32) -> Vec<u8> {
  let spec = hound::WavSpec {
    channels: 1,
    sample_rate: 8_000,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut bytes = Cursor::new(Vec::new());
  let mut writer = hound::WavWriter::new(&mut bytes, spec).expect("a WAV");

  for _ in 0..seconds * spec.sample_rate {
    writer.write_sample(0_i16).expect("a sample");
  }

  writer.finalize().expect("the WAV ends");

  bytes.into_inner()
}

/// The voice asked with one file at `path`, with the digest and length of `named` where it names them.
fn asked(path: &str, named: Option<&[u8]>) -> Value {
  let mut file = json!({ "name": "reference.wav", "path": path });

  if let Some(bytes) = named {
    file["sha256"] = json!(format!("{:x}", Sha256::digest(bytes)));
    file["bytes"] = json!(bytes.len());
  }

  json!({
    "item": "tester-voice",
    "title": "Tester",
    "speaks": "en-US",
    "source": "recorded by a tester",
    "license": "free to use",
    "repository": "https://github.com/owner/name",
    "commit": COMMIT,
    "reading": { "referenceWords": "hello there", "names": [{ "written": "BMO", "latin": "bee mo" }] },
    "files": [file],
  })
}

fn at(path: &str) -> String {
  format!("owner/name/{COMMIT}/{path}")
}

#[tokio::test]
async fn a_voice_is_fetched_laid_and_only_then_declared() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let sound = clip(4);

  engine
    .repository
    .holds(&at("v/reference.wav"), Answer::Busy(Arc::new(AtomicUsize::new(2)), sound.clone()));
  engine.laid.failing.store(1, Ordering::SeqCst);
  // As an account's own voice is asked: with no digest.
  engine.put(VOICE, &asked("v/reference.wav", None)).await;

  let voice = engine.settled(VOICE).await;

  assert_eq!(voice["kept"]["state"], "ready", "{voice}");
  assert_eq!(voice["served"], true);
  assert_eq!(voice["language"], "en");
  assert_eq!(
    voice["kept"]["asked"]["files"][0]["sha256"],
    format!("{:x}", Sha256::digest(&sound)),
    "{voice}"
  );
  assert_eq!(*engine.laid.saw.lock().unwrap(), [(true, false), (true, false)]);

  let read = std::fs::read_to_string(engine.folder("speech-voices", VOICE).join("voice.toml")).unwrap();
  let read: toml::Value = toml::from_str(&read).unwrap();

  assert_eq!(read["engine"].as_str(), Some("s2-pro"));
  assert_eq!(read["reading"]["reference_words"].as_str(), Some("hello there"));
  assert_eq!(read["reading"]["temperature"].as_float(), Some(0.7));
  assert_eq!(read["reading"]["names"][0]["latin"].as_str(), Some("bee mo"));
  // A pace not asked is not written, so the speech server keeps the usual one.
  assert!(
    read["reading"].get("speed").is_none() && read["reading"].get("pauses").is_none(),
    "{read}"
  );

  let declared = std::fs::read_to_string(engine.folder("voices", VOICE).join("voice.toml")).unwrap();
  let declared: toml::Value = toml::from_str(&declared).unwrap();

  assert_eq!(declared["speech"]["model"].as_str(), Some("supertonic-rvc"));
  assert_eq!(declared["speech"]["voice"].as_str(), Some(VOICE));

  // The same asked again fetches nothing.
  let asks = engine.repository.asked().len();

  engine.put(VOICE, &asked("v/reference.wav", None)).await;
  assert_eq!(engine.settled(VOICE).await["kept"]["state"], "ready");
  assert_eq!(engine.repository.asked().len(), asks);
}

#[tokio::test]
async fn a_pace_asked_is_written_for_the_speech_server_and_one_out_of_range_refused() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  engine.repository.holds(&at("v.wav"), Answer::File(clip(4)));

  let paced = |key: &str, value: f64| {
    let mut paced = asked("v.wav", None);

    paced["reading"][key] = json!(value);
    paced
  };

  for (key, value) in [("speed", 0.6), ("speed", 1.6), ("pauses", 0.05), ("pauses", 1.1)] {
    let path = format!("/voices/{VOICE}");
    let (status, answer) = engine.json("PUT", &path, Some(OWNER), Some(&paced(key, value))).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{key} {value}: {answer}");
  }

  let mut both = paced("speed", 1.25);

  both["reading"]["pauses"] = json!(0.8);
  engine.put(VOICE, &both).await;
  assert_eq!(engine.settled(VOICE).await["kept"]["state"], "ready");

  let read = std::fs::read_to_string(engine.folder("speech-voices", VOICE).join("voice.toml")).unwrap();
  let read: toml::Value = toml::from_str(&read).unwrap();

  assert_eq!(read["reading"]["speed"].as_float(), Some(1.25));
  assert_eq!(read["reading"]["pauses"].as_float(), Some(0.8));
}

#[tokio::test]
async fn a_file_that_is_not_what_was_named_leaves_nothing() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let sound = clip(4);
  let pointer = b"version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 9\n".to_vec();
  let mut longer = sound.clone();

  longer.push(0);

  // The same length, so only the hash tells it apart.
  let mut altered = sound.clone();

  *altered.last_mut().expect("a sample") ^= 1;

  for (path, answer, named, told) in [
    ("changed.wav", Answer::File(altered), Some(sound.clone()), "sha256"),
    ("longer.wav", Answer::File(longer), Some(sound.clone()), "more than"),
    ("redirect.wav", Answer::Redirect, None, "302"),
    ("pointer.wav", Answer::File(pointer), Some(sound.clone()), "Git LFS"),
    ("short.wav", Answer::File(clip(2)), None, "shorter"),
    ("gone.wav", Answer::Status(StatusCode::NOT_FOUND), None, "404"),
  ] {
    engine.repository.holds(&at(path), answer);
    engine.put(VOICE, &asked(path, named.as_deref())).await;

    let voice = engine.settled(VOICE).await;

    assert_eq!(voice["kept"]["state"], "failed", "{path}: {voice}");
    assert!(
      voice["kept"]["failure"].as_str().is_some_and(|why| why.contains(told)),
      "{path}: {voice}"
    );
    assert_eq!(voice["served"], false);
    assert!(!engine.folder("speech-voices", VOICE).exists(), "{path}");
    assert!(!engine.folder("voices", VOICE).exists(), "{path}");
    assert_eq!(engine.files_in("fetching"), 0, "{path}");
  }

  assert!(!engine.repository.asked().iter().any(|asked| asked.contains("elsewhere")));
  // A path is read as segments of the repository alone, whatever it spells.
  engine.put(VOICE, &asked("%2e%2e/%2e%2e/climbed.wav", None)).await;
  engine.settled(VOICE).await;
  assert_eq!(engine.repository.asked().last().unwrap(), &at("%2e%2e/%2e%2e/climbed.wav"));
}

#[tokio::test]
async fn a_replacement_that_fails_leaves_the_old_voice_speaking() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let old = clip(4);

  engine.repository.holds(&at("old.wav"), Answer::File(old.clone()));
  engine.repository.holds(&at("new.wav"), Answer::File(clip(5)));
  engine.put(VOICE, &asked("old.wav", None)).await;
  engine.settled(VOICE).await;
  engine.put(VOICE, &asked("new.wav", Some(&old))).await;

  let voice = engine.settled(VOICE).await;

  assert_eq!(voice["kept"]["state"], "failed", "{voice}");
  assert_eq!(voice["served"], true);
  // The files of the voice that stood are not told as this request's.
  assert_eq!(voice["kept"]["asked"]["files"], asked("new.wav", Some(&old))["files"]);
  assert_eq!(std::fs::read(engine.folder("speech-voices", VOICE).join("reference.wav")).unwrap(), old);
}

#[tokio::test]
async fn another_account_neither_sees_nor_changes_nor_removes_a_voice() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  engine.repository.holds(&at("v.wav"), Answer::File(clip(4)));
  engine.put(VOICE, &asked("v.wav", None)).await;
  engine.settled(VOICE).await;

  let path = format!("/voices/{VOICE}");
  let sample = format!("{path}/sample");
  let other = asked("other.wav", None);

  for owner in [Some(STRANGER), None] {
    for (method, path) in [("GET", &path), ("GET", &sample)] {
      assert_eq!(
        engine.call(method, path, owner, None).await.0,
        StatusCode::NOT_FOUND,
        "{owner:?} {path}"
      );
    }

    let (_, listed) = engine.json("GET", "/voices", owner, None).await;

    assert!(!listed.to_string().contains(VOICE), "{owner:?}: {listed}");
  }

  assert_eq!(engine.call("PUT", &path, Some(STRANGER), Some(&other)).await.0, StatusCode::NOT_FOUND);
  assert_eq!(engine.call("DELETE", &path, Some(STRANGER), None).await.0, StatusCode::NOT_FOUND);
  assert_eq!(engine.call("PUT", &path, None, Some(&other)).await.0, StatusCode::BAD_REQUEST);
  assert_eq!(engine.call("DELETE", &path, None, None).await.0, StatusCode::BAD_REQUEST);
  // A voice everyone speaks in is nobody's to change.
  assert_eq!(
    engine.call("PUT", "/voices/voice-a", Some(OWNER), Some(&other)).await.0,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    engine.call("DELETE", "/voices/voice-a", Some(OWNER), None).await.0,
    StatusCode::NOT_FOUND
  );

  for name in ["bmo", "i-0123456789abcde", "i-..%2F..%2Fvoice-b"] {
    let (status, answer) = engine.json("PUT", &format!("/voices/{name}"), Some(OWNER), Some(&other)).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {answer}");
  }

  let (_, mine) = engine.json("GET", "/voices", Some(OWNER), None).await;

  assert_eq!(mine["items"].as_array().map(Vec::len), Some(1), "{mine}");
  assert_eq!(mine["items"][0]["name"], VOICE);
  assert!(engine.folder("speech-voices", VOICE).is_dir());
}

#[tokio::test]
async fn a_voice_removed_or_asked_anew_while_fetched_stays_so() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let gate = Arc::new(Semaphore::new(0));

  engine.repository.holds(&at("slow.wav"), Answer::Gated(Arc::clone(&gate), clip(4)));
  engine.repository.holds(&at("quick.wav"), Answer::File(clip(5)));
  engine.put(VOICE, &asked("slow.wav", None)).await;
  engine.put(VOICE, &asked("quick.wav", None)).await;
  engine.put(OTHER, &asked("slow.wav", None)).await;

  let (status, _) = engine.call("DELETE", &format!("/voices/{OTHER}"), Some(OWNER), None).await;

  assert_eq!(status, StatusCode::NO_CONTENT);
  gate.add_permits(8);
  assert_eq!(engine.settled(VOICE).await["kept"]["asked"]["files"][0]["path"], "quick.wav");
  assert!(!engine.folder("speech-voices", OTHER).exists());
  assert!(!engine.folder("voices", OTHER).exists());
  assert_eq!(
    engine.call("GET", &format!("/voices/{OTHER}"), Some(OWNER), None).await.0,
    StatusCode::NOT_FOUND
  );
}

#[tokio::test]
async fn a_sample_is_made_once_for_a_ready_voice_and_goes_with_it() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let gate = Arc::new(Semaphore::new(0));
  let sample = format!("/voices/{VOICE}/sample");

  engine.repository.holds(&at("v.wav"), Answer::Gated(Arc::clone(&gate), clip(4)));
  engine.repository.holds(&at("new.wav"), Answer::File(clip(5)));
  engine.put(VOICE, &asked("v.wav", None)).await;

  let (status, refused) = engine.json("GET", &sample, Some(OWNER), None).await;

  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::CONFLICT, &json!("voice-not-ready")),
    "{refused}"
  );
  gate.add_permits(1);
  engine.settled(VOICE).await;

  let (status, first) = engine.call("GET", &sample, Some(OWNER), None).await;

  assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&first));
  assert_eq!(engine.call("GET", &sample, Some(OWNER), None).await.1, first);
  assert_eq!(engine.spoken.load(Ordering::SeqCst), 1);

  engine.put(VOICE, &asked("new.wav", None)).await;
  engine.settled(VOICE).await;
  assert_ne!(engine.call("GET", &sample, Some(OWNER), None).await.1, first);
  assert_eq!(engine.files_in("samples"), 1);

  // The same files read another way sound another way.
  let second = engine.call("GET", &sample, Some(OWNER), None).await.1;
  let mut reread = asked("new.wav", None);

  reread["reading"]["gainDb"] = json!(3.0);
  engine.put(VOICE, &reread).await;
  engine.settled(VOICE).await;
  assert_ne!(engine.call("GET", &sample, Some(OWNER), None).await.1, second);

  let (status, _) = engine.call("DELETE", &format!("/voices/{VOICE}"), Some(OWNER), None).await;

  assert_eq!(status, StatusCode::NO_CONTENT);

  for kind in ["voices", "speech-voices"] {
    assert!(!engine.folder(kind, VOICE).exists(), "{kind}");
  }

  assert_eq!(engine.files_in("samples"), 0);
}

#[tokio::test]
async fn an_account_removed_takes_its_voices_and_their_files() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let account = format!("/accounts/{OWNER}");

  engine.repository.holds(&at("v.wav"), Answer::File(clip(4)));
  engine.put(VOICE, &asked("v.wav", None)).await;
  engine.settled(VOICE).await;
  engine.call("GET", &format!("/voices/{VOICE}/sample"), Some(OWNER), None).await;

  let (_, held) = engine.json("GET", &format!("{account}/removal"), None, None).await;

  assert_eq!(held["counts"]["voices"], 1, "{held}");

  let (_, removed) = engine.json("DELETE", &account, None, None).await;

  assert_eq!(removed["removed"]["voices"], 1, "{removed}");

  for kind in ["voices", "speech-voices"] {
    assert!(!engine.folder(kind, VOICE).exists(), "{kind}");
  }

  assert_eq!(engine.files_in("samples"), 0);
  assert_eq!(engine.json("GET", "/voices", Some(OWNER), None).await.1["items"], json!([]));
}

#[tokio::test]
async fn a_folder_that_cannot_be_made_is_tried_again() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let blocked = engine.context.settings.voice_folder().join("speech-voices");

  std::fs::create_dir_all(engine.context.settings.voice_folder()).unwrap();
  std::fs::write(&blocked, "").unwrap();
  engine.repository.holds(&at("v.wav"), Answer::File(clip(4)));
  engine.put(VOICE, &asked("v.wav", None)).await;

  for _ in 0..LOOKS {
    let (_, voice) = engine.json("GET", &format!("/voices/{VOICE}"), Some(OWNER), None).await;

    if voice["kept"]["failure"].is_string() {
      break;
    }

    tokio::time::sleep(Duration::from_millis(5)).await;
  }

  std::fs::remove_file(&blocked).unwrap();
  assert_eq!(engine.settled(VOICE).await["kept"]["state"], "ready");
}
