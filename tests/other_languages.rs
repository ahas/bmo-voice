//! A line of any language: which language it is said in, how
//! its numbers, names and replacements are read, that no road refuses it, and that no word is put into its script.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::http::header;
use bmo_voice::context::Clocks;
use bmo_voice::http::router;
use bmo_voice::languages::Languages;
use bmo_voice::script::laughter::Noises;
use bmo_voice::script::plain::converted;
use bmo_voice::script::reading::Language;
use bmo_voice::script::spelling::Spelling;
use bmo_voice::script::spoken::script_in;
use bmo_voice::script::unconverted::{Finding, found};
use serde_json::{Value, json};

use super::briefings::served_with;
use super::scratch::Scratch;
use super::speech_api::{posted, speech_server};
use super::speech_road::{declaration, voice};
use super::spoken_words::call;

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

  assert_eq!(script_in(markdown, None, Some(Language::Ko), &Languages::shipped()), markdown);
}

// Each case of a table of the data file, three texts.
fn cases(table: &str) -> Vec<[String; 3]> {
  serde_json::from_value(lines()[table].clone()).expect("the cases read")
}

pub(crate) fn icu() -> Arc<Spelling> {
  let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.icu");

  Arc::new(Spelling::open(&folder).expect("ICU opens"))
}

// The service with ICU, its languages as `languages` has them.
async fn spelling_engine(scratch: &Scratch, at: SocketAddr, languages: Languages) -> axum::Router {
  let mut served = served_with(scratch, None, None, Clocks::default()).await;
  let context = Arc::get_mut(&mut served.context).expect("nothing else holds it yet");

  context.languages = Arc::new(languages.spelled_by(Some(icu())));
  voice(&served.context, "talker", &declaration(at, "model = \"model-a\"\nvoice = \"pieces\"\n")).await;

  router(served)
}

fn read(languages: &Languages, language: &str, line: &str) -> String {
  let language = languages.parse(language).expect("a code");

  converted(line, language, &languages.names(Vec::new()), &Noises::default(), languages)
    .expect("no template")
    .line
}

#[test]
fn with_no_pack_on_every_language_says_a_lines_numbers_in_its_own_words() {
  let languages = Languages::default().spelled_by(Some(icu()));

  for [language, written, said] in cases("numbered") {
    assert_eq!(read(&languages, &language, &written), said, "{language}: {written}");
  }
}

#[test]
fn a_languages_settings_give_its_names_and_replacements_before_its_numbers() {
  let folder = std::env::temp_dir().join(format!("bmo-voice-read-{}", std::process::id()));

  std::fs::create_dir_all(&folder).expect("the folder is made");
  std::fs::write(
    folder.join("de.yaml"),
    "names:\n  BMO: Bimo\nreplacements:\n  - { written: Nr., said: Nummer }\n",
  )
  .expect("the file is written");

  let languages = Languages::load(&folder).expect("the file reads").spelled_by(Some(icu()));

  std::fs::remove_dir_all(&folder).expect("the folder is taken down");

  assert_eq!(read(&languages, "de", "BMO ist Nr. 2"), "Bimo ist Nummer zwei");
}

#[test]
fn a_replacement_in_a_korean_line_keeps_the_two_readings_left_for_its_caller() {
  let folder = std::env::temp_dir().join(format!("bmo-voice-left-{}", std::process::id()));

  std::fs::create_dir_all(&folder).expect("the folder is made");
  std::fs::write(folder.join("settings.yaml"), "packs: [ko]\n").expect("the settings are written");
  std::fs::write(folder.join("ko.yaml"), "replacements:\n  - { written: etc., said: and so on }\n")
    .expect("the file is written");

  let languages = Languages::load(&folder).expect("the files read");

  std::fs::remove_dir_all(&folder).expect("the folder is taken down");

  let language = languages.parse("ko").expect("a code");
  let made = converted(text(&lines(), "countedItem"), language, &[], &Noises::default(), &languages)
    .expect("no template");

  assert!(made.line.ends_with("and so on"), "{}", made.line);
  assert!(made.left.iter().any(|left| left.readings.len() == 2), "{:?}", made.left);
}

#[test]
fn the_language_of_a_line_is_its_writing_systems_then_its_voices() {
  let off = Languages::default().spelled_by(Some(icu()));
  let on = Languages::shipped().spelled_by(Some(icu()));
  let code = |languages: &Languages, line: &str, voice: &str| {
    let language = languages.of_line(line, languages.parse(voice));

    language.map(|language| language.code().to_owned())
  };

  for [line, voice, said] in cases("ordered") {
    assert_eq!(
      code(&off, &line, &voice).as_deref(),
      Some(said.as_str()),
      "{line} in a voice of {voice}"
    );
  }

  let [japanese, voice, said] = &cases("ordered")[1];

  assert_eq!(
    code(&on, "Alles ist fertig.", "de").as_deref(),
    Some("en"),
    "the words are counted first"
  );
  assert_eq!(code(&on, japanese, voice).as_deref(), Some(said.as_str()));
  assert_eq!(code(&off, "12:30", "").as_deref(), None);
}

#[test]
fn a_figure_left_as_written_is_not_one_no_voice_reads() {
  let languages = Languages::shipped().spelled_by(Some(icu()));
  let unnamed = languages.parse("und").expect("a code");
  let made = converted("3 docs/plan", unnamed, &[], &Noises::default(), &languages).expect("no template");
  let left: Vec<_> = made.left.iter().map(|left| (left.written.as_str(), left.unread)).collect();

  assert_eq!(left, [("3", false), ("docs/plan", true)]);
}

#[test]
fn a_line_the_word_count_gives_to_neither_takes_no_rules_from_its_voice() {
  let languages = Languages::shipped().spelled_by(Some(icu()));
  let line = lines()["countedToNeither"].as_str().expect("a line").to_owned();
  let said = languages.of_line(&line, languages.parse("ko")).expect("a language");

  assert_eq!(said.code(), "und");
}

#[tokio::test]
async fn no_road_refuses_a_line_for_its_language() {
  let scratch = Scratch::new().await;
  let server = Arc::default();
  let at = speech_server(Arc::clone(&server)).await;
  let engine = spelling_engine(&scratch, at, Languages::shipped()).await;
  let roads = [
    ("/spoken-conversions", json!({}), StatusCode::OK),
    ("/syntheses", json!({ "voiceName": "talker" }), StatusCode::CREATED),
    (
      "/briefings",
      json!({ "voiceName": "talker", "chatId": 1, "kind": "summary" }),
      StatusCode::CREATED,
    ),
  ];

  for line in lines()["lines"].as_array().expect("lines") {
    for (road, body, taken) in &roads {
      let mut body = body.clone();

      body["text"] = line["text"].clone();
      body["language"] = line["language"].clone();

      let (status, made) = call(&engine, "POST", road, Some(body)).await;

      assert_eq!(status, *taken, "{road}: {made}");
    }

    let asked = json!({ "voiceName": "talker", "text": line["text"], "language": line["language"] });
    let said = posted(&engine, "/speech-streams", "application/json", asked.to_string().into_bytes()).await;

    assert_eq!(said.status(), StatusCode::OK);
    assert_eq!(said.headers()[header::CONTENT_TYPE], "audio/pcm");
  }
}

#[tokio::test]
async fn what_no_voice_reads_is_left_and_a_callers_numbers_are_said_and_checked() {
  let scratch = Scratch::new().await;
  let at = SocketAddr::from(([127, 0, 0, 1], 9));
  let engine = spelling_engine(&scratch, at, Languages::shipped()).await;
  let asked = |body: Value| call(&engine, "POST", "/spoken-conversions", Some(body));

  let (_, made) = asked(json!({ "text": "Siehe docs/plan, 3 Punkte.", "language": "de" })).await;

  assert_eq!(made["spoken"], "Siehe docs/plan, drei Punkte.");
  assert_eq!(
    made["left"],
    json!([{ "written": "docs/plan", "reason": "mark", "unread": true }]),
    "{made}"
  );

  let line =
    json!({ "text": "Job#5683 cost 12%.", "language": "en", "spoken": "Job 5683 cost 12 percent." });
  let (status, made) = asked(line).await;

  assert_eq!(status, StatusCode::OK, "{made}");
  assert_eq!(made["spoken"], "Job five thousand six hundred eighty-three cost twelve percent.");

  let wrong = json!({ "text": "We moved 24 boxes.", "language": "en", "spoken": "We moved 25 boxes." });
  let (status, refused) = asked(wrong).await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
  assert_eq!(refused["code"], "unconverted-run");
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
