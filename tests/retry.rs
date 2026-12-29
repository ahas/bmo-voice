//! The voice's calls of other units under its own key (`docs/boundary-api.md`, 「Who calls」): a slot's filler asked
//! under the key alone; the account service with the key beside its token, and with the token alone where the key is
//! refused or the route judges what the call itself carries; and the voice's own client with its token after a key.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Json;
use bmo_voice::client::VoiceClient;
use bmo_voice::settings::Settings;
use bmo_voice::units::web::Web;
use bmo_voice::units::{Caller, Units};
use bmo_voice::wire::PageQuery;
use serde_json::{Value, json};

use super::support::{DataRoot, SettingsText, accounts, keep_key};

/// Each call as the stand-in heard it: its bearer and its `Caller-Key`, either empty where absent.
type Heard = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Clone, Default)]
struct Stand {
  heard: Heard,
  refuses: Arc<Mutex<bool>>,
}

async fn any(State(stand): State<Stand>, request: Request) -> (StatusCode, Json<Value>) {
  let header = |name: &str| {
    let value = request.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or_default();
    value.trim_start_matches("Bearer ").to_owned()
  };
  let (bearer, caller_key) = (header("authorization"), header("caller-key"));
  let keyed = bearer == "key-voice" || caller_key == "key-voice";
  stand.heard.lock().expect("the ledger").push((bearer, caller_key));

  if keyed && *stand.refuses.lock().expect("refuses") {
    return (StatusCode::FORBIDDEN, Json(json!({ "error": "not allowed" })));
  }

  (
    StatusCode::OK,
    Json(json!({ "items": [], "more": false, "languages": [], "holds": true })),
  )
}

/// A unit standing in for every unit the voice calls, and the data root naming it, its token kept.
async fn stood(name: &str) -> (Stand, String, DataRoot) {
  let stand = Stand::default();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let router = Router::new().fallback(any).with_state(stand.clone());
  tokio::spawn(async move { axum::serve(listener, router).await });

  let root = DataRoot::new(name);
  std::fs::write(root.0.join("env/unit.token"), "a-unit-token\n").expect("the token is kept");

  (stand, address, root)
}

fn settings(root: &DataRoot, address: &str) -> Settings {
  SettingsText {
    address,
    token_file: "unit.token",
    web: address,
    web_token: Some("unit.token"),
    ..SettingsText::default()
  }
  .read(&root.0)
}

fn taken(stand: &Stand) -> Vec<(String, String)> {
  std::mem::take(&mut *stand.heard.lock().expect("the ledger"))
}

fn sent(bearer: &str, caller_key: &str) -> (String, String) {
  (bearer.to_owned(), caller_key.to_owned())
}

#[tokio::test]
async fn a_slot_is_asked_under_the_key_alone_even_where_it_is_refused() {
  let (stand, address, root) = stood("retry_slot").await;
  let account = accounts(&root.0, &[("agency/machines", &address)]);
  let settings = SettingsText {
    web: &account.address,
    ..SettingsText::default()
  }
  .read(&root.0);
  let units = Units::new(&settings).expect("the units are named");
  *stand.refuses.lock().expect("refuses") = true;

  assert!(units.machines.target("tester".to_owned()).await.is_err());
  assert_eq!(taken(&stand), [sent("key-voice", "")]);
}

#[tokio::test]
async fn the_account_service_is_called_beside_its_token_and_a_sign_in_with_the_token_alone() {
  let (stand, address, root) = stood("retry_web").await;
  let settings = settings(&root, &address);
  let web =
    Web::new(Caller::new("web", &settings, &settings.units.web, reqwest::Client::new()).expect("a caller"));
  keep_key(&root.0, "voice", "key-voice");

  assert!(web.caller_holds("key-other", "viewer", "voice/route:voices").await.expect("a verdict"));
  assert_eq!(taken(&stand), [sent("a-unit-token", "key-voice")]);
  *stand.refuses.lock().expect("refuses") = true;
  assert!(web.caller_holds("key-other", "viewer", "voice/route:voices").await.expect("a verdict"));
  assert_eq!(taken(&stand), [sent("a-unit-token", "key-voice"), sent("a-unit-token", "")]);

  web.signs_in("tester", "a password").await.expect("an answer");
  assert_eq!(taken(&stand), [sent("a-unit-token", "")]);
}

#[tokio::test]
async fn the_client_carries_a_key_first_and_its_token_where_it_is_refused() {
  let (stand, address, _root) = stood("retry_client").await;
  let client = VoiceClient::new(&address, Some("a-voice-token".to_owned()))
    .expect("a client")
    .keyed(Some("key-voice".to_owned()));
  let call = async || {
    client.voices(&PageQuery::default()).await.expect("a page");
    taken(&stand)
  };

  assert_eq!(call().await, [sent("key-voice", "")]);
  *stand.refuses.lock().expect("refuses") = true;
  assert_eq!(call().await, [sent("key-voice", ""), sent("a-voice-token", "")]);
}
