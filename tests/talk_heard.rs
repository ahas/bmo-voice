//! Where a live talk's line is heard (`docs/boundary-api.md`, 「Where a talk is heard」): taken over the talk's
//! hearing stream and over `PUT /briefings/{briefingId}/heard`, and told as `briefing.heard` only where it
//! changes what was told.

use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use bmo_voice::store;
use bmo_voice::store::syntheses::Taken;
use bmo_voice::wire::BriefingKind;
use futures_util::SinkExt;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::briefings::{TOKEN, call, left_line};
use super::hearing_streams::{Socket, Stand, open, stand, stand_timed, stub};
use super::scratch::Scratch;
use super::speech_api::until;
use super::synthesis_clocks::{HandClock, long_on};

// A line of the account's live talk, or of no talk.
async fn line(db: &DatabaseConnection, talk_account: Option<i64>) -> i64 {
  let Taken::New(synthesis_id) = store::syntheses::insert(db, &left_line("voice-a", "a line", "en"))
    .await
    .expect("its synthesis")
  else {
    panic!("no key holds it");
  };
  let taken = store::briefings::Taken {
    chat_id: -500,
    message_id: None,
    kind: BriefingKind::Speech,
    title: None,
    synthesis_id,
    plays: true,
    talk_account,
    at: 0,
  };

  store::briefings::insert(db, &taken).await.expect("the briefing")
}

async fn talking(stand: &Stand, talk: &str, account: Option<&str>) -> Socket {
  let path = format!("/hearing-streams?talk={talk}&silenceMs=300&patienceMs=1200");

  open(stand.engine, &path, TOKEN, account).await.expect("the socket opens")
}

async fn say(socket: &mut Socket, briefing: i64, phase: &str, place_ms: i64, ago_ms: u64) {
  let heard = json!({ "briefingId": briefing, "phase": phase, "placeMs": place_ms, "agoMs": ago_ms });

  socket
    .send(Message::text(json!({ "heard": heard }).to_string()))
    .await
    .expect("it goes");
}

async fn put(router: &Router, briefing: i64, phase: &str, place_ms: i64, ago_ms: u64) -> StatusCode {
  let body = json!({ "phase": phase, "placeMs": place_ms, "agoMs": ago_ms });

  call(router, "PUT", &format!("/briefings/{briefing}/heard"), Some(body)).await.0
}

async fn events(router: &Router, kind: &str) -> Vec<Value> {
  let (_, page) = call(router, "GET", &format!("/events?kinds={kind}"), None).await;

  page["items"].as_array().expect("the events").clone()
}

// Each `briefing.heard` told, as its line, phase and place.
async fn told(router: &Router) -> Vec<(i64, String, i64)> {
  events(router, "briefing.heard")
    .await
    .iter()
    .map(|event| {
      let data = &event["data"];

      (
        data["briefing"]["id"].as_i64().expect("its line"),
        data["phase"].as_str().expect("its phase").to_owned(),
        data["placeMs"].as_i64().expect("its place"),
      )
    })
    .collect()
}

// Every word a socket sent is taken once its talk is told closed.
async fn closed(router: &Router, mut socket: Socket, talks: usize) {
  socket.close(None).await.expect("it closes");
  until("the talk closed", async || events(router, "live-talk.closed").await.len() >= talks).await;
}

fn of(briefing: i64, phase: &str, place_ms: i64) -> (i64, String, i64) {
  (briefing, phase.to_owned(), place_ms)
}

#[tokio::test]
async fn a_talks_line_is_told_only_as_its_phase_or_its_place_changes() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let line = line(&stand.db, Some(7)).await;
  let mut socket = talking(&stand, "7-1", Some("7")).await;

  say(&mut socket, line, "playing", 0, 500).await;
  say(&mut socket, line, "playing", 20, 500).await;
  say(&mut socket, line, "paused", 1_000, 0).await;
  // Each within what is let pass of the last word, the second past it of what was told.
  say(&mut socket, line, "paused", 1_050, 0).await;
  say(&mut socket, line, "paused", 1_100, 0).await;
  say(&mut socket, line, "playing", 1_100, 0).await;
  say(&mut socket, line, "playing", 6_000, 0).await;
  say(&mut socket, line, "ended", 6_000, 0).await;
  say(&mut socket, line, "ended", 6_000, 0).await;
  closed(&stand.router, socket, 1).await;

  assert_eq!(
    told(&stand.router).await,
    [
      of(line, "playing", 0),
      of(line, "paused", 1_000),
      of(line, "paused", 1_100),
      of(line, "playing", 1_100),
      of(line, "playing", 6_000),
      of(line, "ended", 6_000),
    ]
  );

  let first = &events(&stand.router, "briefing.heard").await[0];
  let ago =
    first["at"].as_i64().expect("when told") - first["data"]["placedAt"].as_i64().expect("when heard");

  assert!(ago >= 500, "{first}");
}

#[tokio::test]
async fn a_word_of_anothers_line_or_of_no_talks_line_tells_nothing() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let (theirs, plain) = (line(&stand.db, Some(7)).await, line(&stand.db, None).await);

  for (talks, account) in [(1, Some("8")), (2, None)] {
    let mut socket = talking(&stand, "9-1", account).await;

    say(&mut socket, theirs, "playing", 0, 0).await;
    closed(&stand.router, socket, talks).await;
  }

  let mut socket = talking(&stand, "7-1", Some("7")).await;

  say(&mut socket, plain, "playing", 0, 0).await;
  say(&mut socket, theirs, "playing", 0, 3_600_000).await;
  closed(&stand.router, socket, 3).await;

  assert_eq!(put(&stand.router, plain, "playing", 0, 0).await, StatusCode::CONFLICT);
  assert_eq!(put(&stand.router, plain + 100, "playing", 0, 0).await, StatusCode::NOT_FOUND);
  assert_eq!(put(&stand.router, theirs, "playing", 0, 3_600_000).await, StatusCode::BAD_REQUEST);
  assert_eq!(told(&stand.router).await, []);
}

#[tokio::test]
async fn a_playing_line_unsaid_for_three_seconds_is_told_paused() {
  let scratch = Scratch::new().await;
  let hand = HandClock::new();
  let stand = stand_timed(&scratch, long_on(&hand)).await;
  let line = line(&stand.db, Some(7)).await;
  let phase = async || call(&stand.router, "GET", "/live-talks", None).await.1["lines"][0]["phase"].clone();

  assert_eq!(put(&stand.router, line, "playing", 0, 0).await, StatusCode::NO_CONTENT);
  hand.advance(Duration::from_secs(2));
  assert_eq!(put(&stand.router, line, "playing", 20, 0).await, StatusCode::NO_CONTENT);
  hand.advance(Duration::from_secs(2));
  assert_eq!(phase().await, "playing", "the later word holds it");

  hand.advance(Duration::from_secs(1));
  until("it is told paused", async || phase().await == "paused").await;

  assert_eq!(told(&stand.router).await.last(), Some(&of(line, "paused", 20)));
}

#[tokio::test]
async fn a_closing_socket_pauses_the_lines_it_was_the_last_to_say_are_playing() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let (kept, moved) = (line(&stand.db, Some(7)).await, line(&stand.db, Some(7)).await);
  let (mut old, mut new) =
    (talking(&stand, "7-1", Some("7")).await, talking(&stand, "7-2", Some("7")).await);

  say(&mut old, kept, "playing", 0, 0).await;
  say(&mut old, moved, "playing", 0, 0).await;
  until("the old socket's words are taken", async || told(&stand.router).await.len() == 2).await;
  say(&mut new, moved, "playing", 9_000, 0).await;
  until("the new socket's word is taken", async || told(&stand.router).await.len() == 3).await;
  closed(&stand.router, old, 1).await;

  assert_eq!(told(&stand.router).await[3..], [of(kept, "paused", 0)]);

  closed(&stand.router, new, 2).await;

  assert_eq!(told(&stand.router).await[4..], [of(moved, "paused", 9_000)]);
}
