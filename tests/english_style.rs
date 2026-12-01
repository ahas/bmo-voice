//! A voice's delivery instruction reaches the voice server in English (`docs/boundary-api.md`, 「bmo-gate」): one
//! written in another script is put into English through the gate's translations route before the node is asked,
//! the line's words staying as written; with no gate named it goes as written.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bmo_voice::script::reading::Language;
use bmo_voice::settings::Settings;
use bmo_voice::speech::node;
use bmo_voice::store::voices::VoiceRow;
use bmo_voice::units::Units;
use serde_json::{Value, json};

/// A delivery instruction in Korean, and the English the stand-in gate reads it as.
const KOREAN_STYLE: &str = "차분하고 낮은 목소리로";
const ENGLISH_STYLE: &str = "in a calm, low voice";

/// A line in Korean, which the voice speaks as written.
const KOREAN_LINE: &str = "안녕하세요.";

const TOKEN: &str = "a-gate-token";

static MADE: AtomicU32 = AtomicU32::new(0);

/// What the stand-in gate was asked: each body with the authorization it came with.
#[derive(Default)]
struct Asked(Mutex<Vec<(Option<String>, Value)>>);

async fn translations(
  State(asked): State<Arc<Asked>>,
  headers: HeaderMap,
  Json(body): Json<Value>,
) -> Json<Value> {
  let authorization = headers.get("authorization").and_then(|value| value.to_str().ok()).map(str::to_owned);

  asked.0.lock().unwrap().push((authorization, body));

  Json(json!({ "readings": [{ "text": ENGLISH_STYLE, "whole": true }] }))
}

async fn gate() -> (Arc<Asked>, SocketAddr) {
  let asked = Arc::new(Asked::default());
  let router = Router::new().route("/translations", post(translations)).with_state(Arc::clone(&asked));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  (asked, at)
}

/// A data root of this test's own, dropped with it.
struct Root(std::path::PathBuf);

impl Drop for Root {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// Settings naming the gate at `gate`, or none, and every other unit where nothing answers.
fn settings(gate: Option<SocketAddr>) -> (Root, Settings) {
  let made = MADE.fetch_add(1, Ordering::SeqCst);
  let root = std::env::temp_dir().join(format!("bmo_voice_english_test_{}_{made}", std::process::id()));

  std::fs::create_dir_all(root.join("env")).expect("the data root is made");
  std::fs::write(root.join("env").join("gate.token"), TOKEN).expect("the gate's token is written");

  let gate = gate.map_or_else(String::new, |at| {
    format!("\n[units.gate]\naddress = \"http://{at}\"\ntoken_file = \"gate.token\"\n")
  });
  let path = root.join("env").join("voice.toml");

  std::fs::write(
    &path,
    format!(
      r#"listen = "127.0.0.1:0"
address = "http://127.0.0.1:0"
token_file = "voice.token"
database = "postgres:///unused"
data_root = "{}"

[units.node]
address = "http://[::1]:9"

[units.arbiter]
address = "http://[::1]:9"

[units.web]
address = "http://[::1]:9"
{gate}"#,
      root.display()
    ),
  )
  .expect("the settings are written");

  let settings = Settings::read(&path).expect("the settings read");

  (Root(root), settings)
}

fn voice(settings: &Settings) -> VoiceRow {
  let voices = settings.voices_folder();

  VoiceRow {
    name: "voice-a".to_owned(),
    language: "ko".to_owned(),
    set_at: 0,
    checkpoint: voices.join("voice-a").to_string_lossy().into_owned(),
    reference: voices.join("reference/voice-a.wav").to_string_lossy().into_owned(),
    cfg: 2.0,
    steps: 10,
    style: KOREAN_STYLE.to_owned(),
    seed: 0,
    prompts: vec![],
    by_sentence: false,
  }
}

#[tokio::test]
async fn a_korean_delivery_instruction_reaches_the_node_in_english() {
  let (asked, at) = gate().await;
  let (_root, settings) = settings(Some(at));
  let units = Units::new(&settings).expect("the units are named");
  let request =
    node::request(&units, &voice(&settings), KOREAN_LINE, Language::Ko, &settings.voices_folder())
      .await
      .expect("the request is made");

  assert_eq!(request["style"], ENGLISH_STYLE);
  assert_eq!(request["text"], KOREAN_LINE, "the line's words stay as written");
  assert_eq!(
    *asked.0.lock().unwrap(),
    [(
      Some(format!("Bearer {TOKEN}")),
      json!({ "language": "en", "originals": [KOREAN_STYLE] })
    )]
  );
}

#[tokio::test]
async fn with_no_gate_named_the_delivery_instruction_goes_as_written() {
  let (_root, settings) = settings(None);
  let units = Units::new(&settings).expect("the units are named");
  let request =
    node::request(&units, &voice(&settings), KOREAN_LINE, Language::Ko, &settings.voices_folder())
      .await
      .expect("the request is made");

  assert_eq!(request["style"], KOREAN_STYLE);
}
