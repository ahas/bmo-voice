//! The conversion and reading entries (docs/boundary-api.md, 「The hosted tool」): their arguments, the conversion
//! said as text from the engine's answer, a reading written to the name table, and the engine's refusal said as the
//! call's own.

use std::sync::{Arc, Mutex};

use axum::extract::{Path as RoutePath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use voice_servers_tool::{convert, read_convert_arguments, read_reading_arguments, reading_set};

use crate::stand::settings_at;

const NEEDED: &str = "write the whole line in spoken as it sounds in that language";

/// What the stand-in engine was asked.
#[derive(Default)]
struct Engine {
  converted: Mutex<Vec<Value>>,
  named: Mutex<Vec<(String, Value)>>,
}

async fn conversion(State(engine): State<Arc<Engine>>, Json(body): Json<Value>) -> Response {
  engine.converted.lock().unwrap().push(body.clone());

  if body["language"] == "ja" {
    let refused = json!({ "code": "spoken-needed", "error": NEEDED });

    return (StatusCode::UNPROCESSABLE_ENTITY, Json(refused)).into_response();
  }

  (
    StatusCode::OK,
    Json(json!({
      "language": "ko",
      "converted": "비모가 피알을 열었다",
      "changed": [
        { "written": "BMO가", "said": "비모가", "rule": "name" },
        { "written": "PR", "said": "피알", "rule": "letters" },
        { "written": "hehehe", "said": "", "rule": "laughter" },
      ],
      "left": [{ "written": "Kubernetes", "reason": "no_rule" }],
      "found": null,
      "spoken": "비모가 피알을 열었다",
    })),
  )
    .into_response()
}

async fn name(
  State(engine): State<Arc<Engine>>,
  RoutePath(written): RoutePath<String>,
  Json(body): Json<Value>,
) -> impl IntoResponse {
  if body["readings"]["ko"]
    .as_str()
    .is_some_and(|ko| ko.chars().any(|letter| letter.is_ascii_alphabetic()))
  {
    return (
      StatusCode::UNPROCESSABLE_ENTITY,
      Json(json!({ "code": "invalid", "error": "the Korean reading holds a roman letter" })),
    );
  }

  engine.named.lock().unwrap().push((written.clone(), body.clone()));

  (
    StatusCode::OK,
    Json(json!({
      "written": written,
      "readings": body["readings"],
    })),
  )
}

async fn engine() -> (Arc<Engine>, String) {
  let engine = Arc::new(Engine::default());
  let app = Router::new()
    .route("/spoken-conversions", post(conversion))
    .route("/voice-names/{written}", put(name))
    .with_state(Arc::clone(&engine));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let at = listener.local_addr().unwrap().to_string();

  tokio::spawn(async move { axum::serve(listener, app).await });

  (engine, at)
}

// "the conversion takes words that hold something with an optional spoken line and language, and the reading takes a
// spelling that holds something with its readings"
#[test]
fn the_arguments_are_read() {
  let asked = read_convert_arguments(&json!({ "text": "hi", "language": "en" })).unwrap();

  assert_eq!(asked.text, "hi");
  assert_eq!(asked.spoken, None);
  assert_eq!(asked.language.as_deref(), Some("en"));

  let reading = read_reading_arguments(&json!({ "written": "BMO", "readings": { "ko": "비모" } })).unwrap();

  assert_eq!(reading.written, "BMO");
  assert_eq!(reading.readings["ko"], "비모");

  for (arguments, said) in [
    (json!({ "spoken": "hi" }), "text to convert"),
    (json!({ "text": " " }), "something to say"),
    (json!({ "text": "hi", "path": "a" }), "path"),
  ] {
    let refusal = read_convert_arguments(&arguments).unwrap_err();

    assert!(refusal.contains(said), "{refusal}");
  }

  for (arguments, said) in [
    (json!({ "readings": { "ko": "x" } }), "spelling"),
    (json!({ "written": " ", "readings": {} }), "spelling to set"),
    (json!({ "written": "BMO", "readings": {}, "id": 1 }), "id"),
  ] {
    let refusal = read_reading_arguments(&arguments).unwrap_err();

    assert!(refusal.contains(said), "{refusal}");
  }
}

// "the engine's conversion is said as text: the language, the converted words, each change with its rule, each left
// word with its reason, what the check found, and the spoken words"
#[tokio::test]
async fn a_conversion_is_said_as_text() {
  let (engine, at) = engine().await;
  let (root, settings) = settings_at("convert", &at);
  let asked = read_convert_arguments(&json!({ "text": "BMO가 PR을 열었다 Kubernetes" })).unwrap();
  let answer = convert(&settings, &asked).await;
  let said = answer.plain();

  assert!(!answer.is_error, "{said}");
  assert_eq!(
    said,
    "language: ko\nconverted: 비모가 피알을 열었다\nchanged: BMO가 -> 비모가 (name); PR -> 피알 (letters); hehehe -> not said (laughter)\n\
     left: Kubernetes (no_rule)\nfound: nothing\nspoken: 비모가 피알을 열었다"
  );
  assert_eq!(
    engine.converted.lock().unwrap().clone(),
    [json!({ "text": "BMO가 PR을 열었다 Kubernetes", "spoken": null, "language": null })]
  );

  std::fs::remove_dir_all(&root).unwrap();
}

// "a line in another language reaches the engine with its language, and the engine's sentence on what to write out
// comes back"
#[tokio::test]
async fn a_line_that_must_be_written_out_is_said_back_to_its_caller() {
  let (engine, at) = engine().await;
  let (root, settings) = settings_at("needed", &at);
  let asked = read_convert_arguments(&json!({ "text": "Job#5683", "language": "ja" })).unwrap();
  let answer = convert(&settings, &asked).await;

  assert!(answer.is_error);
  assert!(answer.plain().contains(NEEDED), "{}", answer.plain());
  assert_eq!(engine.converted.lock().unwrap()[0]["language"], "ja");

  std::fs::remove_dir_all(&root).unwrap();
}

// "a reading is written under its spelling and said back, and the engine's refusal is the call's own"
#[tokio::test]
async fn a_reading_is_written_or_refused() {
  let (engine, at) = engine().await;
  let (root, settings) = settings_at("reading", &at);
  let set = |arguments: Value| {
    let asked = read_reading_arguments(&arguments).unwrap();
    let settings = settings.clone();

    async move { reading_set(&settings, &asked).await }
  };

  let answer = set(json!({ "written": "BMO", "readings": { "ko": "비모", "en": "Beemo" } })).await;

  assert!(!answer.is_error, "{}", answer.plain());
  assert_eq!(answer.plain(), "set BMO: en Beemo, ko 비모");
  assert_eq!(
    engine.named.lock().unwrap().clone(),
    [("BMO".to_owned(), json!({ "readings": { "ko": "비모", "en": "Beemo" } }))]
  );

  let answer = set(json!({ "written": "ahas", "readings": { "ko": "하스", "en": "" } })).await;

  assert_eq!(answer.plain(), "set ahas: en (as written), ko 하스");

  let refused = set(json!({ "written": "PR", "readings": { "ko": "PR" } })).await;

  assert!(refused.is_error);
  assert!(refused.plain().contains("holds a roman letter"), "{}", refused.plain());
  assert_eq!(engine.named.lock().unwrap().len(), 2);

  std::fs::remove_dir_all(&root).unwrap();
}
