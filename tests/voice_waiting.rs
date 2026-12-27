//! A voice's waiting sounds (`docs/boundary-api.md`, 「Voices」): only a file its folder's table names inside the
//! folder is handed out, and only to a caller that sees the voice.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::Clocks;
use bmo_voice::http::router;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::alerts::{tone, write};
use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;

async fn get(engine: &axum::Router, path: &str, owner: Option<i64>) -> (StatusCode, Vec<u8>) {
  let mut request = Request::builder().uri(path).header("authorization", format!("Bearer {TOKEN}"));

  if let Some(owner) = owner {
    request = request.header("owner-key", owner);
  }

  let request = request.body(Body::empty()).expect("a request");
  let answer = engine.clone().oneshot(request).await.expect("an answer");
  let status = answer.status();
  let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("its body");

  (status, body.to_vec())
}

fn names(body: &[u8]) -> Value {
  serde_json::from_slice::<Value>(body).expect("a page")["items"].clone()
}

#[tokio::test]
async fn only_a_sound_the_voice_names_inside_its_folder_is_handed_out() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let voices = served.context.settings.voice_folder().join("voices");
  let folder = voices.join("voice-b");
  let engine = router(served);
  let sounds = "/voices/voice-b/waiting-sounds";
  let (status, body) = get(&engine, sounds, None).await;

  assert_eq!((status, names(&body)), (StatusCode::OK, json!([])));

  write(&folder.join("near.wav"), 24_000, &[&tone(24_000, 0.5, 0.3)]);
  write(&voices.join("far.wav"), 24_000, &[&tone(24_000, 0.5, 0.3)]);

  let declaration = std::fs::read_to_string(folder.join("voice.toml")).expect("the declaration");
  let table = "\n[waiting]\nnear = \"near.wav\"\nfar = \"../far.wav\"\n";

  std::fs::write(folder.join("voice.toml"), declaration + table).expect("the table is written");

  let (_, body) = get(&engine, sounds, None).await;

  assert_eq!(names(&body), json!(["far", "near"]));

  let (status, body) = get(&engine, &format!("{sounds}/near"), None).await;

  assert_eq!(status, StatusCode::OK);
  assert_eq!(body, std::fs::read(folder.join("near.wav")).expect("the file"));

  for name in ["far", "unnamed"] {
    let (status, _) = get(&engine, &format!("{sounds}/{name}"), None).await;

    assert_eq!(status, StatusCode::NOT_FOUND, "{name}");
  }

  for path in [sounds.to_owned(), format!("{sounds}/near")] {
    assert_eq!(get(&engine, &path, Some(7)).await.0, StatusCode::NOT_FOUND, "{path}");
  }
}
