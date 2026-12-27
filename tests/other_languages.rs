//! A line in a language with no reading rules (`docs/boundary-api.md`, 「The spoken words」): every road takes it with
//! the words its caller wrote out, refuses by name what must be written out where there are none, and puts no word of
//! its own into its script.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::http::header;
use bmo_voice::context::Clocks;
use bmo_voice::http::router;
use bmo_voice::script::reading::Language;
use bmo_voice::script::spoken::script_in;
use bmo_voice::script::unconverted::{Finding, found};
use serde_json::{Value, json};
use sqlx::postgres::PgConnection;
use sqlx::{Connection, Executor};

use super::briefings::served_with;
use super::scratch::{Scratch, address_of};
use super::speech_api::{body_of, code, posted, speech_server};
use super::speech_road::{declaration, voice};
use super::spoken_words::{call, engine};

/// The lines of the languages tried, and the other texts these tests read.
pub(crate) fn lines() -> Value {
  serde_json::from_str(include_str!("other_languages.json")).expect("the lines read")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
  value[key].as_str().expect("a text")
}

fn parts(line: &Value) -> Vec<String> {
  serde_json::from_value(line["parts"].clone()).expect("the parts to write out")
}

fn names_every_part(refused: &Value, line: &Value) {
  let error = text(refused, "error");

  for part in parts(line) {
    assert!(error.contains(&format!("\"{part}\"")), "{error}");
  }
}

#[test]
fn what_no_voice_reads_is_found_part_by_part_and_written_out_words_pass() {
  let data = lines();

  for line in data["lines"].as_array().expect("lines") {
    let language = Language::parse(text(line, "language")).expect("a language");
    let written = text(line, "text");

    assert_eq!(found(written, text(line, "spoken"), language).expect("no template"), None);
    assert_eq!(
      found(written, written, language).expect("no template"),
      Some(Finding::Unwritten(parts(line)))
    );
  }

  let japanese = Language::parse("ja").expect("a language");
  let numerals = text(&data, "numerals");

  assert_eq!(found(numerals, numerals, japanese).expect("no template"), None);
}

#[test]
fn the_script_of_a_language_with_no_rules_keeps_what_the_line_wrote_and_adds_nothing() {
  let data = lines();
  let markdown = text(&data, "markdown");

  assert_eq!(script_in(markdown, None, Some(Language::Ko)), markdown);
}

#[tokio::test]
async fn every_road_takes_a_line_with_its_spoken_words_and_refuses_it_by_name_without_them() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  // A language with no reading rules has no names to read, so it does not wait on the table.
  store
    .execute(r#"ALTER TABLE "voice_names" RENAME TO "voice_names_away""#)
    .await
    .expect("the table is away");
  store.close().await.expect("the store connection closes");

  let roads = [
    ("/spoken-conversions", json!({}), StatusCode::OK),
    ("/syntheses", json!({ "voiceName": "voice-a" }), StatusCode::CREATED),
    (
      "/briefings",
      json!({ "voiceName": "voice-a", "chatId": 1, "kind": "summary" }),
      StatusCode::CREATED,
    ),
  ];

  let unnamed = json!({ "text": lines()["lines"][0]["text"] });
  let (_, refused) = call(&engine, "POST", "/spoken-conversions", Some(unnamed)).await;

  assert_eq!(refused["code"], "spoken-needed", "{refused}");
  assert!(text(&refused, "error").contains("name it in language"), "{refused}");

  for line in lines()["lines"].as_array().expect("lines") {
    for (road, body, taken) in &roads {
      let mut body = body.clone();

      body["text"] = line["text"].clone();
      body["language"] = line["language"].clone();

      let (status, refused) = call(&engine, "POST", road, Some(body.clone())).await;

      assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{road}: {refused}");
      assert_eq!(refused["code"], "spoken-needed", "{road}");
      names_every_part(&refused, line);

      body["spoken"] = line["text"].clone();

      let (_, refused) = call(&engine, "POST", road, Some(body.clone())).await;

      assert_eq!(refused["code"], "unconverted-run", "{road}: {refused}");
      names_every_part(&refused, line);

      body["spoken"] = line["spoken"].clone();

      let (status, made) = call(&engine, "POST", road, Some(body)).await;

      assert_eq!(status, *taken, "{road}: {made}");

      if *road != "/briefings" {
        assert_eq!(made["spoken"], line["spoken"], "{road}");
      }
    }
  }
}

#[tokio::test]
async fn a_speech_stream_says_a_line_of_any_language_and_refuses_what_must_be_written_out() {
  let scratch = Scratch::new().await;
  let server = Arc::default();
  let at = speech_server(Arc::clone(&server)).await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;

  voice(&served.context, "talker", &declaration(at, "model = \"model-a\"\nvoice = \"pieces\"\n")).await;

  let engine = router(served);

  for line in lines()["lines"].as_array().expect("lines") {
    let asked = |key: &str| {
      json!({ "voiceName": "talker", "text": line[key], "language": line["language"] })
        .to_string()
        .into_bytes()
    };
    let refused = posted(&engine, "/speech-streams", "application/json", asked("text")).await;

    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code(&body_of(refused).await), "spoken-needed");

    let said = posted(&engine, "/speech-streams", "application/json", asked("plain")).await;

    assert_eq!(said.status(), StatusCode::OK);
    assert_eq!(said.headers()[header::CONTENT_TYPE], "audio/pcm");
  }
}

#[tokio::test]
async fn a_language_no_engine_of_the_voice_can_sound_is_refused_before_the_line_is_taken_in() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let at = SocketAddr::from(([127, 0, 0, 1], 9));

  voice(
    &served.context,
    "talker",
    &declaration(at, "model = \"supertonic-rvc\"\nvoice = \"reads\"\n"),
  )
  .await;

  // The speech server's copy of the voice: one with a reader beside its converter.
  let copy = served.context.settings.voice_folder().join("speech-voices").join("reads");

  std::fs::create_dir_all(&copy).expect("the server's copy is made");
  std::fs::write(copy.join("voice.toml"), "engine = \"supertonic-rvc\"\n\n[reading]\n")
    .expect("it is declared");

  let engine = router(served);
  let roads = [
    ("/syntheses", json!({}), StatusCode::CREATED),
    ("/briefings", json!({ "chatId": 1, "kind": "summary" }), StatusCode::CREATED),
    ("/spoken-conversions", json!({}), StatusCode::OK),
    ("/speech-streams", json!({}), StatusCode::INTERNAL_SERVER_ERROR),
  ];

  for (road, body, taken) in roads {
    let mut body = body.clone();

    body["voiceName"] = json!("talker");
    body["text"] = json!("Alles ist fertig.");
    body["language"] = json!("chr");

    let (status, refused) = call(&engine, "POST", road, Some(body.clone())).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{road}: {refused}");
    assert_eq!(refused["code"], "unspoken-language", "{road}");

    // German is read by both engines, so the line goes on: the speech API here is out of reach.
    body["language"] = json!("de");

    let (status, made) = call(&engine, "POST", road, Some(body)).await;

    assert_eq!(status, taken, "{road}: {made}");
  }
}
