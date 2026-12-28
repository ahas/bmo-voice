//! A talk's lines through a registered service and the test route (`docs/boundary-api.md`, 「Using a service」 and
//! 「Trying a service」): who may call which, what a line is handed to the service as, and what a try answers, over the
//! stand-in services of `speech_providers` and the stand-in account service of `speech_services`; and the words of a
//! sound timed on a node, over the stand-in speech server and hub of `speech_api`.

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bmo_voice::context::Clocks;
use bmo_voice::speech::services::Services;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::TOKEN;
use super::scratch::Scratch;
use super::speech_api::served_on_nodes;
use super::speech_providers::{Says, stand};
use super::speech_services::{Engine, engine, engine_of};
use super::voiceprints::sound;

const KEPT: &str = "kept-sentinel";
const TYPED: &str = "typed-sentinel";

/// Keeps `key` for the registration `id` among the secrets of `owner`, none being the platform.
fn keep(scratch: &Scratch, owner: Option<i64>, id: i64, key: &str) {
  let env = scratch.root.join("env");
  let folder = owner.map_or_else(|| env.clone(), |owner| env.join(format!("users/{owner}")));

  std::fs::create_dir_all(&folder).expect("the secrets' folder is made");
  std::fs::write(folder.join(format!("voice-service-{id}.key")), format!("{key}\n")).expect("kept");
}

fn form(label: &str, kind: &str, provider: &str, address: &str) -> Value {
  let mut body =
    json!({ "kind": kind, "provider": provider, "label": label, "address": address, "model": "model-a" });

  if kind == "speech" {
    body["voice"] = "voice-x".into();
  }

  body
}

/// A line asked of the service `id` for `person`: the status, and the sound or the refusal.
async fn said(engine: &Engine, person: Option<&str>, body: Value) -> (StatusCode, Result<Vec<u8>, Value>) {
  let mut request = Request::post("/speech-streams")
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("content-type", "application/json");

  if let Some(person) = person {
    request = request.header("owner-key", person);
  }

  let request = request.body(Body::from(body.to_string())).expect("a request");
  let answer = engine.routes.clone().oneshot(request).await.expect("an answer");
  let status = answer.status();
  let read = axum::body::to_bytes(answer.into_body(), 1 << 20).await;

  match (status, read) {
    (StatusCode::OK, Ok(sound)) => (status, Ok(sound.to_vec())),
    (StatusCode::OK, Err(broken)) => (status, Err(Value::String(broken.to_string()))),
    (_, read) => (status, Err(serde_json::from_slice(&read.expect("a body")).expect("a refusal"))),
  }
}

// The speech server stood in for: each unit marked at its place in the list. A first unit `unreadable` is refused as a
// sound it cannot read, and `absent` as by a server with no such route.
async fn marking(Json(asked): Json<Value>) -> Response {
  let units = asked["units"].as_array().expect("units");

  match units[0].as_str() {
    Some("unreadable") => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    Some("absent") => return StatusCode::NOT_FOUND.into_response(),
    _ => {}
  }

  let marks: Vec<Value> = units
    .iter()
    .enumerate()
    .map(|(at, unit)| json!({ "text": unit, "start_ms": at, "end_ms": at + 1 }))
    .collect();

  Json(json!({ "marks": marks })).into_response()
}

#[tokio::test]
async fn the_words_of_a_sound_are_timed_in_the_order_written_with_and_without_spaces() {
  let scratch = Scratch::new().await;
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = listener.local_addr().expect("its address");
  let server = axum::Router::new().route("/v1/audio/alignments", axum::routing::post(marking));
  tokio::spawn(async move { axum::serve(listener, server).await });
  let (served, _) = served_on_nodes(&scratch, address, None, &["node-a"]).await;
  let routes = bmo_voice::http::router(served);
  let sent = async |bearer: &str, audio: String, text: &str| {
    let body = json!({ "audio": audio, "text": text });
    let request = Request::post("/alignments")
      .header("authorization", format!("Bearer {bearer}"))
      .header("content-type", "application/json")
      .body(Body::from(body.to_string()))
      .expect("a request");
    let answer = routes.clone().oneshot(request).await.expect("an answer");
    let status = answer.status();
    let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

    (status, serde_json::from_slice::<Value>(&body).expect("it reads"))
  };
  let asked =
    async |bearer: &str, text: &str| sent(bearer, STANDARD.encode(sound(1.0, 16_000).0), text).await;
  let lines: Value = serde_json::from_str(include_str!("other_languages.json")).expect("the lines");
  let unspaced = lines["lines"][0]["spoken"].as_str().expect("a line");

  assert_eq!(asked("", "One, two.").await.0, StatusCode::UNAUTHORIZED);

  for text in ["One, two - three!", unspaced] {
    let (status, answer) = asked(TOKEN, text).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let words: Vec<&str> = answer["marks"]
      .as_array()
      .expect("marks")
      .iter()
      .map(|mark| mark["text"].as_str().expect("a word"))
      .collect();
    let mut rest = text;

    for word in &words {
      let at = rest.find(word).unwrap_or_else(|| panic!("{word} is not next in {rest}"));
      rest = &rest[at + word.len()..];
    }

    assert!(words.len() > 2, "{words:?}");
  }

  assert_eq!(asked(TOKEN, "...").await, (StatusCode::OK, json!({ "marks": [] })));

  // Only a sound that will never give times is refused for good; past the body's bound as past the sound's.
  let past_the_sound = STANDARD.encode(vec![0; 10 * 1024 * 1024 + 1]);
  let past_the_body = "A".repeat(15 * 1024 * 1024);
  let refused = [
    (asked(TOKEN, "unreadable").await, StatusCode::UNPROCESSABLE_ENTITY, "unreadable-sound"),
    (asked(TOKEN, "absent").await, StatusCode::SERVICE_UNAVAILABLE, "aligner-away"),
    (
      sent(TOKEN, past_the_sound, "one").await,
      StatusCode::UNPROCESSABLE_ENTITY,
      "unreadable-sound",
    ),
    (
      sent(TOKEN, past_the_body, "one").await,
      StatusCode::UNPROCESSABLE_ENTITY,
      "unreadable-sound",
    ),
  ];

  for ((status, answer), expected, code) in refused {
    assert_eq!((status, &answer["code"]), (expected, &json!(code)), "{answer}");
  }
}

#[tokio::test]
async fn a_talk_calls_only_a_service_its_person_may_use_and_of_the_kind_asked() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let address = "https://api.example.com";
  let own = engine.register(Some("7"), form("mine", "hearing", "both", address)).await;
  let mut allowed = form("chosen", "hearing", "both", address);
  allowed["people"] = json!(["user:7"]);
  let chosen = engine.register(None, allowed).await;
  let keyed = engine.register(None, form("keyed", "hearing", "ears", address)).await;
  let (wav, _) = sound(1.0, 16_000);
  let heard = async |person: Option<&str>, id: i64| {
    let mut request = Request::post(format!("/hearings?service={id}"))
      .header("authorization", format!("Bearer {TOKEN}"))
      .header("content-type", "audio/wav");

    if let Some(person) = person {
      request = request.header("owner-key", person);
    }

    let request = request.body(Body::from(wav.clone())).expect("a request");
    let answer = engine.routes.clone().oneshot(request).await.expect("an answer");
    let status = answer.status();
    let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");
    let body: Value = serde_json::from_slice(&body).expect("it reads");

    (status, body["code"].as_str().or(body["text"].as_str()).unwrap_or_default().to_owned())
  };
  let not_allowed = (StatusCode::CONFLICT, "service-not-allowed".to_owned());

  // A person's own is theirs alone, called with their own key.
  keep(&scratch, Some(7), own, KEPT);
  assert_eq!(heard(Some("7"), own).await, (StatusCode::OK, format!("model-a {KEPT}")));
  assert_eq!(heard(Some("8"), own).await, not_allowed);
  assert_eq!(heard(None, own).await, not_allowed);

  assert_eq!(heard(Some("7"), chosen).await, (StatusCode::OK, "model-a no key".to_owned()));
  assert_eq!(heard(Some("8"), chosen).await, not_allowed);
  assert_eq!(heard(None, chosen).await, not_allowed);
  assert_eq!(
    engine
      .ask("PATCH", &format!("/speech-services/{chosen}"), None, Some(json!({ "people": [] })))
      .await
      .0,
    StatusCode::OK
  );
  assert_eq!(heard(Some("7"), chosen).await, not_allowed);

  assert_eq!(
    engine
      .ask("PATCH", &format!("/speech-services/{keyed}"), None, Some(json!({ "everyone": true })))
      .await
      .0,
    StatusCode::OK
  );
  assert_eq!(
    heard(Some("8"), keyed).await,
    (StatusCode::BAD_GATEWAY, "service-key-refused".to_owned())
  );
  keep(&scratch, None, keyed, KEPT);
  assert_eq!(heard(Some("8"), keyed).await, (StatusCode::OK, format!("model-a {KEPT}")));

  assert_eq!(heard(Some("7"), 999).await, (StatusCode::NOT_FOUND, "service-gone".to_owned()));
  let (status, refused) = said(&engine, Some("7"), json!({ "text": "One.", "service": own })).await;
  assert_eq!(
    (status, &refused.expect_err("refused")["code"]),
    (StatusCode::BAD_REQUEST, &json!("bad-request"))
  );
  let (status, _) = said(&engine, None, json!({ "text": "One." })).await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_line_is_handed_to_the_service_as_spoken_words_and_its_failures_are_told() {
  let scratch = Scratch::new().await;
  let quick = Clocks {
    service_answer: Duration::from_millis(200),
    ..Clocks::default()
  };
  let engine = engine_of(&scratch, Services::default(), quick).await;
  let registered = async |label: &str, says: Says| {
    let (address, asked) = stand(says).await;
    let mut body = form(label, "speech", "openai-compatible", &address);
    body["everyone"] = true.into();

    (engine.register(None, body).await, asked)
  };
  let (id, asked) = registered("voice", Says::Body(StatusCode::OK, vec![1, 0, 2, 0])).await;
  let words = || asked.lock().expect("the ledger").as_ref().expect("asked").json()["input"].clone();
  let line = json!({ "text": "**Backups** finished.", "service": id });

  assert_eq!(said(&engine, None, line).await, (StatusCode::OK, Ok(vec![1, 0, 2, 0])));
  assert_eq!(words(), "Backups finished.");

  // Where nothing says the language, the script goes on unconverted; a named one converts it.
  assert_eq!(said(&engine, None, json!({ "text": "40%", "service": id })).await.0, StatusCode::OK);
  assert_eq!(words(), "40%");

  // A line of laughter alone is an empty sound, whether or not its language is told, and the service is not asked.
  for laughter in ["hahaha", "哈哈哈"] {
    assert_eq!(
      said(&engine, None, json!({ "text": laughter, "service": id })).await,
      (StatusCode::OK, Ok(vec![]))
    );
    assert_eq!(words(), "40%");
  }
  assert_eq!(
    said(&engine, None, json!({ "text": "40%", "language": "ko", "service": id })).await.0,
    StatusCode::OK
  );
  assert!(!words().as_str().expect("words").contains(['4', '%']), "{}", words());

  let (status, refused) =
    said(&engine, None, json!({ "voiceName": "nobody", "text": "One.", "service": id })).await;
  assert_eq!(
    (status, &refused.expect_err("refused")["code"]),
    (StatusCode::NOT_FOUND, &json!("not-found"))
  );

  let (limited, _) =
    registered("busy", Says::Body(StatusCode::TOO_MANY_REQUESTS, b"slow down".to_vec())).await;
  let (status, refused) = said(&engine, None, json!({ "text": "One.", "service": limited })).await;
  let refused = refused.expect_err("refused");
  assert_eq!((status, &refused["code"]), (StatusCode::BAD_GATEWAY, &json!("service-over-limit")));
  assert!(refused["error"].as_str().expect("why").starts_with("busy: 429"), "{refused}");

  let (stalls, _) = registered("stalls", Says::Stalls(vec![1, 0])).await;
  let (status, cut) = said(&engine, None, json!({ "text": "One.", "service": stalls })).await;
  assert!(status == StatusCode::OK && cut.is_err(), "{status} {cut:?}");
}

#[tokio::test]
async fn a_try_answers_the_words_or_the_sound_and_tries_a_kept_key_for_its_owner_alone() {
  let scratch = Scratch::new().await;
  let quick = Clocks {
    service_answer: Duration::from_millis(200),
    ..Clocks::default()
  };
  let engine = engine_of(&scratch, Services::default(), quick).await;
  let tried = async |person: Option<&str>, body: Value| {
    engine.ask("POST", "/speech-services/tests", person, Some(body)).await
  };
  let (hears, _) = stand(Says::Body(StatusCode::OK, br#"{"text":" heard "}"#.to_vec())).await;
  let (speaks, asked) = stand(Says::Body(StatusCode::OK, vec![1, 0, 2, 0])).await;
  let (wav, _) = sound(1.0, 16_000);
  let sound = STANDARD.encode(&wav);
  let bearer = || {
    asked
      .lock()
      .expect("the ledger")
      .as_ref()
      .expect("asked")
      .header("authorization")
      .to_owned()
  };

  let mut unsaved = form("unused", "hearing", "openai-compatible", &hears);
  unsaved.as_object_mut().expect("an object").remove("label");
  unsaved["sound"] = sound.clone().into();
  unsaved["key"] = TYPED.into();
  let (status, answer) = tried(None, unsaved.clone()).await;
  assert_eq!((status, &answer["text"]), (StatusCode::OK, &json!("heard")), "{answer}");
  assert!(answer["ms"].is_u64() && !answer.to_string().contains(TYPED));

  // A person's own reaches no address inside, tried or saved.
  let (status, refused) = tried(Some("7"), unsaved).await;
  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::BAD_REQUEST, &json!("bad-request")),
    "{refused}"
  );

  let mut platform = form("ours", "speech", "openai-compatible", &speaks);
  platform["people"] = json!(["user:7"]);
  let id = engine.register(None, platform).await;
  keep(&scratch, None, id, KEPT);

  let (status, answer) = tried(None, json!({ "id": id, "text": "One." })).await;
  assert_eq!(status, StatusCode::OK, "{answer}");
  let spoken = STANDARD.decode(answer["sound"].as_str().expect("sound")).expect("base64");
  assert_eq!((&spoken[..4], &spoken[spoken.len() - 4..]), (&b"RIFF"[..], &[1, 0, 2, 0][..]));
  assert_eq!(bearer(), format!("Bearer {KEPT}"));
  assert!(!answer.to_string().contains(KEPT));

  tried(None, json!({ "id": id, "text": "One.", "key": TYPED })).await;
  assert_eq!(bearer(), format!("Bearer {TYPED}"));

  // One who may use it is not one who may try it.
  let (status, refused) = tried(Some("7"), json!({ "id": id, "text": "One." })).await;
  assert_eq!((status, &refused["code"]), (StatusCode::NOT_FOUND, &json!("service-gone")));

  let (status, refused) = tried(None, json!({ "id": id, "kind": "hearing", "sound": sound })).await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

  for (says, code) in [
    (
      Says::Body(StatusCode::UNAUTHORIZED, format!("bad key {TYPED}").into_bytes()),
      "service-key-refused",
    ),
    (Says::Nothing, "service-slow"),
    (Says::Stalls(vec![1, 0]), "service-slow"),
  ] {
    let (address, _) = stand(says).await;
    let (status, refused) =
      tried(None, json!({ "id": id, "address": address, "text": "One.", "key": TYPED })).await;

    assert_eq!((status, &refused["code"]), (StatusCode::BAD_GATEWAY, &json!(code)), "{refused}");
    assert!(
      !refused.to_string().contains(TYPED) && !refused.to_string().contains("127.0.0.1"),
      "{refused}"
    );
  }
}
