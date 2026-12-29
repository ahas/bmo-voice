//! The card a line is spoken on (`docs/boundary-api.md`, 「The voice servers and the card」, 「The slots」): a demand
//! for one card of `voice` granted at once, or waiting in the master's line however long it takes and then
//! granted, each reason it waits on told once; read again by its id where a read of every demand does not hold it,
//! and asked again only where the master answers `404` for it; found by its work key where its ask was not
//! answered; given back where the master refuses to read it; kept in the ledger while it is held; and given back as
//! the line ends, and at the next start where a process left it, in the ledger or only on the master.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use bmo_voice::attach;
use bmo_voice::context::{Clock, Clocks};
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Settings;
use bmo_voice::speech::card::{self, Held, Left};
use bmo_voice::speech::node;
use bmo_voice::units::Units;
use bmo_voice::units::cards::{Ask, Cards};
use serde_json::{Value, json};

use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;
use super::speech_api::{
  Server, ShellNode, asked_for, code, name_server, say, served_on_nodes, speech_server, until,
};
use super::support::{Accounts, DataRoot, SettingsText, accounts};
use super::synthesis_clocks::HandClock;

const WAITING: &str = "Every card of voice is in use: song.";

// The demands the stand-in is asked are numbered past it; those at or below it stood on it before the test.
const ASKED_PAST: i64 = 100;

/// How the stand-in master answers: what a demand asked is answered first, and what each read answers after, the
/// last standing for every read past them.
#[derive(Clone)]
pub(crate) enum Answer {
  Granted,
  Waiting,
  Gone,
}

/// The stand-in master: every demand it holds, by id and work key, and how its routes misbehave where a test asks.
#[derive(Default)]
pub(crate) struct Stand {
  pub(crate) asked: Mutex<Vec<Value>>,
  reads: Mutex<VecDeque<Answer>>,
  pub(crate) given: Mutex<Vec<i64>>,
  // How many reads of every demand were asked.
  pub(crate) listed: AtomicU32,
  first: Mutex<Option<Answer>>,
  // The answers the first asks take, one each, before every ask takes `first`.
  then: Mutex<VecDeque<Answer>>,
  next_id: Mutex<i64>,
  live: Mutex<Vec<(i64, Option<String>)>>,
  // Each read of every demand leaves out those asked of it, as a read taken before they were asked does.
  omits: bool,
  // How many asks are taken in and answered 502, as an answer lost on its way.
  unanswered: Mutex<u32>,
  // Each read of every demand is refused.
  refuses: bool,
  // Each give-back is taken in and then held, as a master slow to answer it is.
  holds_give_back: AtomicBool,
  // Each ask is refused, as a service placed on no node is.
  turns_down: bool,
  // When the drawing holding the card at rank 1 ends.
  drawing: Mutex<Option<Instant>>,
  // When each demand asked during a drawing is granted.
  ready: Mutex<HashMap<i64, Instant>>,
}

// How long a voice takes to come up on a card taken from a drawing.
const BOOT: Duration = Duration::from_millis(200);

impl Stand {
  /// Another service's drawing holds the one card from now on: a demand of a better rank takes it at once, any
  /// other waits for the drawing's end.
  pub(crate) fn draws_for(&self, long: Duration) {
    *self.drawing.lock().unwrap() = Some(Instant::now() + long);
  }

  // A demand asked during a drawing: its answer is held for the grant as long as `waitMs` asks.
  async fn ranked_ask(&self, id: i64, body: &Value) -> Option<Answer> {
    let drawn = (*self.drawing.lock().unwrap())?;
    let now = Instant::now();
    let better = body["rank"].as_u64().unwrap_or(1) < 1;
    let ready = if better { now + BOOT } else { drawn.max(now) };

    self.ready.lock().unwrap().insert(id, ready);

    let held = Duration::from_millis(body["waitMs"].as_u64().unwrap_or(0));

    tokio::time::sleep(held.min(ready - now)).await;

    self.ranked(id)
  }

  // How a demand asked during a drawing stands now.
  fn ranked(&self, id: i64) -> Option<Answer> {
    let ready = *self.ready.lock().unwrap().get(&id)?;

    Some(if ready <= Instant::now() { Answer::Granted } else { Answer::Waiting })
  }

  // The next answer a read takes.
  fn next(&self) -> Answer {
    let mut reads = self.reads.lock().unwrap();

    if reads.len() > 1 { reads.pop_front() } else { reads.front().cloned() }.unwrap_or(Answer::Granted)
  }

  // Every demand dropped, as a master restarted; the demands asked after are granted.
  fn drop_all(&self) {
    self.live.lock().unwrap().clear();
    *self.reads.lock().unwrap() = VecDeque::from([Answer::Granted]);
    *self.first.lock().unwrap() = Some(Answer::Granted);
  }

  fn holds(&self, id: i64) -> bool {
    self.live.lock().unwrap().iter().any(|(live, _)| *live == id)
  }
}

fn demand(id: i64, key: Option<&str>, answer: &Answer) -> Value {
  match answer {
    Answer::Granted => json!({
      "id": id, "serviceName": "voice", "count": 1, "state": "granted", "taken": null, "reason": null,
      "waitedMs": 0, "cards": [{ "nodeName": "node-a", "address": null, "keyFile": null }], "workKey": key
    }),
    _ => json!({
      "id": id, "serviceName": "voice", "count": 1, "state": "waiting", "taken": null, "cards": [],
      "reason": { "code": "in-use", "text": WAITING }, "waitedMs": 5, "workKey": key
    }),
  }
}

fn not_found() -> Response {
  (StatusCode::NOT_FOUND, Json(json!({ "code": "not-found", "error": "no such demand" }))).into_response()
}

async fn ask(State(stand): State<Arc<Stand>>, Json(body): Json<Value>) -> Response {
  let key = body["workKey"].as_str().map(str::to_owned);

  stand.asked.lock().unwrap().push(body.clone());

  if stand.turns_down {
    return (
      StatusCode::UNPROCESSABLE_ENTITY,
      Json(json!({ "code": "no-place", "error": "voice is placed on no node" })),
    )
      .into_response();
  }

  let id = {
    let mut next = stand.next_id.lock().unwrap();
    *next += 1;
    *next
  };

  stand.live.lock().unwrap().push((id, key.clone()));

  {
    let mut unanswered = stand.unanswered.lock().unwrap();

    if *unanswered > 0 {
      *unanswered -= 1;

      return (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "code": "unreached", "error": "the answer was lost" })),
      )
        .into_response();
    }
  }

  let first = match stand.ranked_ask(id, &body).await {
    Some(ranked) => ranked,
    None => {
      let then = stand.then.lock().unwrap().pop_front();

      then.unwrap_or_else(|| stand.first.lock().unwrap().clone().unwrap_or(Answer::Granted))
    }
  };
  let status = match first {
    Answer::Granted => StatusCode::CREATED,
    _ => StatusCode::ACCEPTED,
  };

  (status, Json(demand(id, key.as_deref(), &first))).into_response()
}

// One demand read by its id: `404` where the stand-in holds it no more, else the next answer.
async fn read(State(stand): State<Arc<Stand>>, Path(id): Path<i64>) -> Response {
  if !stand.holds(id) {
    return not_found();
  }

  let answer = stand.ranked(id).unwrap_or_else(|| stand.next());

  // A read is held open a moment, as the master holds a waiting one.
  tokio::time::sleep(Duration::from_millis(20)).await;

  if let Answer::Gone = answer {
    stand.drop_all();

    return not_found();
  }

  let key = stand
    .live
    .lock()
    .unwrap()
    .iter()
    .find(|(live, _)| *live == id)
    .and_then(|(_, key)| key.clone());

  Json(demand(id, key.as_deref(), &answer)).into_response()
}

// Every demand the stand-in holds, as one read answers them: each read takes the next answer, and a demand gone is
// one the page holds no more. A stand-in that omits leaves out every demand asked of it and takes no answer.
async fn list(State(stand): State<Arc<Stand>>) -> Response {
  stand.listed.fetch_add(1, Ordering::SeqCst);

  if stand.refuses {
    return (StatusCode::BAD_REQUEST, Json(json!({ "code": "bad-request", "error": "refused" })))
      .into_response();
  }

  let live = stand.live.lock().unwrap().clone();

  if stand.omits {
    let items: Vec<Value> = live
      .iter()
      .filter(|(id, _)| *id <= ASKED_PAST)
      .map(|(id, key)| demand(*id, key.as_deref(), &Answer::Granted))
      .collect();

    return Json(json!({ "items": items, "more": false })).into_response();
  }

  let answer = stand.next();

  if let Answer::Gone = answer {
    stand.drop_all();

    return Json(json!({ "items": [], "more": false })).into_response();
  }

  let items: Vec<Value> = live
    .iter()
    .map(|(id, key)| demand(*id, key.as_deref(), &stand.ranked(*id).unwrap_or_else(|| answer.clone())))
    .collect();

  Json(json!({ "items": items, "more": false })).into_response()
}

async fn give_back(State(stand): State<Arc<Stand>>, Path(id): Path<i64>) -> StatusCode {
  stand.given.lock().unwrap().push(id);

  while stand.holds_give_back.load(Ordering::SeqCst) {
    tokio::time::sleep(Duration::from_millis(10)).await;
  }

  stand.live.lock().unwrap().retain(|(live, _)| *live != id);

  StatusCode::NO_CONTENT
}

/// The stand-in master serving on a port of its own, answering a demand first with `first` and its reads with
/// `reads`, as `stand` sets it otherwise.
async fn serve(stand: Stand, first: Answer, reads: Vec<Answer>) -> (Arc<Stand>, SocketAddr) {
  let stand = Arc::new(Stand {
    reads: Mutex::new(reads.into()),
    first: Mutex::new(Some(first)),
    next_id: Mutex::new(ASKED_PAST),
    ..stand
  });
  let router = Router::new()
    .route("/demands", post(ask).get(list))
    .route("/demands/{id}", get(read))
    .route("/demands/{id}", delete(give_back))
    .with_state(Arc::clone(&stand));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  (stand, at)
}

/// The stand-in master answering the asks one after another with `firsts`, then as `master(Granted, reads)` does.
pub(crate) async fn master_then(firsts: Vec<Answer>, reads: Vec<Answer>) -> (Arc<Stand>, SocketAddr) {
  let stand = Stand {
    then: Mutex::new(firsts.into()),
    ..Stand::default()
  };

  serve(stand, Answer::Granted, reads).await
}

pub(crate) async fn master(first: Answer, reads: Vec<Answer>) -> (Arc<Stand>, SocketAddr) {
  serve(Stand::default(), first, reads).await
}

/// The stand-in master refusing every ask.
pub(crate) async fn turning_down() -> SocketAddr {
  let stand = Stand {
    turns_down: true,
    ..Stand::default()
  };

  serve(stand, Answer::Granted, vec![]).await.1
}

/// A data root of this test's own, the stand-in master filling `agency/cards` and nothing else filled.
fn filled(at: SocketAddr) -> (DataRoot, Accounts, Settings) {
  let root = DataRoot::new("demands_test");
  let account = accounts(&root.0, &[("agency/cards", &format!("http://{at}"))]);
  let settings = SettingsText {
    web: &account.address,
    ..SettingsText::default()
  }
  .read(&root.0);

  (root, account, settings)
}

fn settings(at: SocketAddr) -> (DataRoot, Settings) {
  let (root, _, settings) = filled(at);

  (root, settings)
}

fn asking() -> Ask {
  Ask {
    service_name: "voice".to_owned(),
    count: 1,
    work_key: Some("voice:speech:07".to_owned()),
    reference: Some("voice speech in tester".to_owned()),
    wait_ms: None,
    rank: None,
  }
}

fn ledger(settings: &Settings) -> Vec<String> {
  let mut held: Vec<String> = std::fs::read_dir(settings.demands_folder())
    .map(|entries| {
      entries
        .filter_map(Result::ok)
        .map(|one| one.file_name().to_string_lossy().into_owned())
        .collect()
    })
    .unwrap_or_default();

  held.sort();
  held
}

// A card held for a line that shares it with no other.
async fn hold(
  cards: &Cards,
  ledger: &std::path::Path,
  ask: &Ask,
  waiting: &mut (dyn FnMut(&str) + Send),
) -> Result<Held, String> {
  card::hold_shared(cards, ledger, &card::Shared::default(), ask, waiting).await
}

#[tokio::test]
async fn a_demand_granted_at_once_names_its_node_stands_in_the_ledger_and_is_given_back() {
  let (stand, at) = master(Answer::Granted, vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let mut told = vec![];
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |why| {
    told.push(why.to_owned())
  })
  .await
  .expect("a card is granted");

  assert_eq!(
    held,
    Held {
      demand: 101,
      node: "node-a".to_owned()
    }
  );
  assert!(told.is_empty(), "a demand granted at once waits on nothing: {told:?}");
  assert_eq!(ledger(&settings), ["101"]);

  let asked = stand.asked.lock().unwrap().clone();

  assert_eq!(
    asked,
    [
      json!({ "serviceName": "voice", "count": 1, "workKey": "voice:speech:07", "ref": "voice speech in tester" })
    ]
  );

  card::give_back(&units.cards, &settings.demands_folder(), held.demand).await;

  assert_eq!(*stand.given.lock().unwrap(), [101]);
  assert!(ledger(&settings).is_empty());
}

#[tokio::test]
async fn a_waiting_demand_tells_why_once_and_is_held_until_its_grant() {
  let (stand, at) = master(
    Answer::Waiting,
    vec![Answer::Waiting, Answer::Waiting, Answer::Waiting, Answer::Granted],
  )
  .await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let mut told = vec![];
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |why| {
    told.push(why.to_owned())
  })
  .await
  .expect("a card is granted");

  assert_eq!(held.node, "node-a");
  assert_eq!(told, [WAITING], "the reason is told once, as it changes");
  assert!(stand.given.lock().unwrap().is_empty(), "nothing is given back while the card is held");
}

#[tokio::test]
async fn a_demand_the_master_answers_404_for_by_its_id_is_asked_again() {
  let (stand, at) = master(Answer::Waiting, vec![Answer::Gone]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |_| {})
    .await
    .expect("a card is granted");

  assert_eq!(held.demand, 102, "the second demand is the one granted");
  assert_eq!(stand.asked.lock().unwrap().len(), 2);
  assert_eq!(ledger(&settings), ["102"], "the demand gone is out of the ledger");
}

#[tokio::test]
async fn a_read_of_every_demand_that_leaves_out_a_waiting_one_never_asks_a_second() {
  let stand = Stand {
    omits: true,
    ..Stand::default()
  };
  let (stand, at) =
    serve(stand, Answer::Waiting, vec![Answer::Waiting, Answer::Waiting, Answer::Granted]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |_| {})
    .await
    .expect("a card is granted");

  assert_eq!(held.demand, 101, "the demand read by its id is the one granted");
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "no second demand is asked");
  assert!(stand.given.lock().unwrap().is_empty());
  assert_eq!(ledger(&settings), ["101"]);
}

#[tokio::test]
async fn an_ask_whose_answer_was_lost_is_found_by_its_work_key_not_asked_twice() {
  let stand = Stand {
    unanswered: Mutex::new(1),
    ..Stand::default()
  };
  let (stand, at) = serve(stand, Answer::Granted, vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let mut told = vec![];
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |why| {
    told.push(why.to_owned())
  })
  .await
  .expect("a card is granted");

  assert_eq!(held.demand, 101, "the demand the master took in is the line's");
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "no second demand is asked");
  assert_eq!(told, [card::UNREACHED]);
  assert_eq!(ledger(&settings), ["101"]);
}

#[tokio::test]
async fn a_line_finding_two_demands_of_its_work_key_keeps_one() {
  let stand = Stand {
    live: Mutex::new(vec![(99, Some("voice:speech:07".to_owned()))]),
    unanswered: Mutex::new(1),
    ..Stand::default()
  };
  let (stand, at) = serve(stand, Answer::Granted, vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |_| {})
    .await
    .expect("a card is granted");

  assert_eq!(held.demand, 99, "the first of the line's work key is kept");
  assert_eq!(*stand.given.lock().unwrap(), [101], "the one beyond it is given back");
  assert_eq!(ledger(&settings), ["99"]);
}

#[tokio::test]
async fn a_refused_read_gives_the_demand_back_before_the_line_fails() {
  let stand = Stand {
    refuses: true,
    ..Stand::default()
  };
  let (stand, at) = serve(stand, Answer::Waiting, vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let held = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |_| {}).await;

  assert!(held.is_err(), "a refusal of the master's ends the wait: {held:?}");
  assert_eq!(*stand.given.lock().unwrap(), [101]);
  assert!(ledger(&settings).is_empty());
}

#[tokio::test]
async fn a_forwarded_line_whose_granted_node_is_out_of_reach_fails_and_gives_its_card_back() {
  let scratch = Scratch::new().await;
  let (stand, at) = master(Answer::Waiting, vec![Answer::Granted]).await;
  let mut served = served_with(&scratch, Some(at), None, Clocks::default()).await;

  name_server(&scratch, &mut served, "[::1]:9".parse().expect("an address")).await;

  // A card whose node is not reached does not linger.
  let mut context = (*served.context).clone();

  context.clocks.card_linger = Duration::from_secs(3_600);
  served.context = Arc::new(context);

  let ledger = served.context.settings.demands_folder();
  let (status, _, bytes) = say(&router(served), Some(TOKEN), asked_for("model-b", "tester")).await;
  let said = String::from_utf8_lossy(&bytes);

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::INTERNAL_SERVER_ERROR, "failed"));
  assert!(said.contains("on node-a: voice node unreachable"), "{said}");

  for _ in 0..400 {
    if *stand.given.lock().unwrap() == [101] {
      break;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  assert_eq!(*stand.given.lock().unwrap(), [101], "the card is given back as the line ends");
  assert!(std::fs::read_dir(&ledger).expect("the ledger stands").next().is_none());
}

#[tokio::test]
async fn the_demands_a_process_left_are_given_back_at_the_next_start_from_the_ledger_and_the_master() {
  let left = |id: i64, key: &str| (id, Some(key.to_owned()));
  let stand = Stand {
    live: Mutex::new(vec![
      left(41, "voice:speech:5"),
      left(43, "voice:speech:9"),
      left(46, "voice:speech:0011223344556677"),
      left(44, "research:run:1"),
      (45, None),
    ]),
    ..Stand::default()
  };
  let (stand, at) = serve(stand, Answer::Granted, vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let folder = settings.demands_folder();

  std::fs::create_dir_all(&folder).expect("the ledger is made");
  std::fs::write(folder.join("41"), "").expect("a demand is left");
  std::fs::write(folder.join("42"), "").expect("a demand is left");

  let given = card::give_back_left(&units.cards, &folder, &[node::WORK]).await;
  let mut back = stand.given.lock().unwrap().clone();

  back.sort_unstable();

  assert_eq!(given, 4);
  assert_eq!(
    back,
    [41, 42, 43, 46],
    "the ledger's and the master's demands of the voice's work, and no other"
  );
  assert!(ledger(&settings).is_empty());
}

#[tokio::test]
async fn a_line_that_comes_while_a_card_is_held_asks_nothing_and_the_last_to_end_gives_it_back() {
  let (stand, at) = master_then(vec![Answer::Granted], vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let ledger_folder = settings.demands_folder();
  let shared = card::Shared::default();
  let first = card::hold_shared(&units.cards, &ledger_folder, &shared, &asking(), &mut |_| {})
    .await
    .expect("the first line is granted");
  let second = card::hold_shared(&units.cards, &ledger_folder, &shared, &asking(), &mut |_| {})
    .await
    .expect("the second line uses the card of the first");

  assert_eq!(second, first);
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "the second line asked the master nothing");
  assert_eq!(ledger(&settings), ["101"]);

  assert_eq!(shared.leave(first.demand, None), Left::Used, "the card is still used by the other line");
  assert_eq!(
    shared.leave(second.demand, None),
    Left::Idle {
      idled: 1,
      until: None
    },
    "the last line to end leaves the card idle"
  );
}

// Lets a line that has just been started ask its demand, so the next ask is answered after it.
async fn has_asked(stand: &Stand) {
  while stand.asked.lock().unwrap().is_empty() {
    tokio::task::yield_now().await;
  }
}

#[tokio::test]
async fn a_line_waiting_as_another_is_granted_gives_its_demand_back_and_uses_that_card() {
  let (stand, at) = master_then(vec![Answer::Waiting, Answer::Granted], vec![Answer::Waiting]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let ledger_folder = settings.demands_folder();
  let shared = card::Shared::default();
  let (mut waiting, ask) = (|_: &str| {}, asking());
  let later = async {
    has_asked(&stand).await;
    card::hold_shared(&units.cards, &ledger_folder, &shared, &asking(), &mut |_| {}).await
  };
  let (first, second) =
    tokio::join!(card::hold_shared(&units.cards, &ledger_folder, &shared, &ask, &mut waiting), later);
  let (first, second) = (first.expect("the waiting line joins"), second.expect("the line is granted"));

  assert_eq!(first, second);
  assert_eq!(*stand.given.lock().unwrap(), [101], "the waiting line's own demand is given back");
  assert_eq!(ledger(&settings), ["102"]);

  assert_eq!(shared.leave(first.demand, None), Left::Used, "the card is still used by the other line");
  assert_eq!(
    shared.leave(second.demand, None),
    Left::Idle {
      idled: 1,
      until: None
    },
    "the last line to end leaves the card idle"
  );
}

#[tokio::test]
async fn a_line_dropped_while_its_own_demand_is_given_back_leaves_the_shared_card_to_the_others() {
  let (stand, at) = master_then(vec![Answer::Waiting, Answer::Granted], vec![Answer::Waiting]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let ledger_folder = settings.demands_folder();
  let shared = card::Shared::default();
  let (mut waiting, ask) = (|_: &str| {}, asking());

  stand.holds_give_back.store(true, Ordering::SeqCst);

  let reached = async {
    has_asked(&stand).await;

    let other = card::hold_shared(&units.cards, &ledger_folder, &shared, &asking(), &mut |_| {})
      .await
      .expect("the line is granted");

    while !stand.given.lock().unwrap().contains(&101) {
      tokio::task::yield_now().await;
    }

    other
  };
  let other = tokio::select! {
    _ = card::hold_shared(&units.cards, &ledger_folder, &shared, &ask, &mut waiting) => {
      panic!("the waiting line was handed the card while its give-back was held")
    }
    other = reached => other
  };

  stand.holds_give_back.store(false, Ordering::SeqCst);

  assert_eq!(
    shared.leave(other.demand, None),
    Left::Idle {
      idled: 1,
      until: None
    },
    "the dropped line is no longer counted among those using the card"
  );
}

#[tokio::test]
async fn lines_that_ask_together_and_are_granted_at_once_each_keep_their_own_card() {
  let (_stand, at) = master_then(vec![Answer::Granted, Answer::Granted], vec![]).await;
  let (_root, settings) = settings(at);
  let units = Units::new(&settings).expect("the units are named");
  let ledger_folder = settings.demands_folder();
  let shared = card::Shared::default();
  let (mut one, mut two, ask) = (|_: &str| {}, |_: &str| {}, asking());
  let (first, second) = tokio::join!(
    card::hold_shared(&units.cards, &ledger_folder, &shared, &ask, &mut one),
    card::hold_shared(&units.cards, &ledger_folder, &shared, &ask, &mut two)
  );
  let (first, second) = (first.expect("a line is granted"), second.expect("a line is granted"));

  assert_ne!(second.demand, first.demand);
  assert_eq!(
    shared.leave(second.demand, None),
    Left::Own,
    "a card of its own is given back as its line ends"
  );
  assert_eq!(
    shared.leave(first.demand, None),
    Left::Idle {
      idled: 1,
      until: None
    }
  );
}

// The engine of a test of the linger, its clock moved by hand: 10 s after a line, 120 s after a live talk's.
struct Lingering {
  engine: Router,
  hand: Arc<HandClock>,
  server: Arc<Server>,
  stand: Arc<Stand>,
  _node: Arc<ShellNode>,
}

async fn lingering(scratch: &Scratch) -> Lingering {
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(scratch, at, Some(master), &[]).await;
  let hand = HandClock::new();
  let mut context = (*served.context).clone();

  context.clocks = Clocks {
    card_linger: Duration::from_secs(10),
    talk_linger: Duration::from_secs(120),
    clock: Arc::clone(&hand) as Arc<dyn Clock>,
    ..Clocks::default()
  };

  let engine = router(Served {
    context: Arc::new(context),
    ..served
  });

  Lingering {
    engine,
    hand,
    server,
    stand,
    _node: node,
  }
}

fn live_line() -> Value {
  let mut line = asked_for("model-b", "tester");

  line["live"] = json!({ "talk": "talk-1", "line": "1", "ahead_of": [] });

  line
}

// The card is still held 119 s on, given back at 120 s, and only once.
async fn given_back_in_120_s(stand: &Stand, hand: &HandClock, already: Duration) {
  hand.advance(Duration::from_secs(119) - already);
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert!(stand.given.lock().unwrap().is_empty(), "the talk's card went early");

  hand.advance(Duration::from_secs(1));
  until("the talk's card was kept", async || *stand.given.lock().unwrap() == [101]).await;

  hand.advance(Duration::from_secs(200));
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert_eq!(*stand.given.lock().unwrap(), [101], "a card is given back once");
}

#[tokio::test]
async fn a_live_talks_card_is_held_for_its_linger_whatever_reading_comes_between() {
  let scratch = Scratch::new().await;
  let Lingering {
    engine,
    hand,
    stand,
    ..
  } = lingering(&scratch).await;

  assert_eq!(say(&engine, Some(TOKEN), live_line()).await.0, StatusCode::OK);
  hand.advance(Duration::from_secs(60));
  assert_eq!(say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await.0, StatusCode::OK);
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "the reading used the talk's card");

  given_back_in_120_s(&stand, &hand, Duration::from_secs(60)).await;
}

#[tokio::test]
async fn a_live_line_that_ends_while_a_reading_is_spoken_still_holds_the_card() {
  let scratch = Scratch::new().await;
  let Lingering {
    engine,
    hand,
    server,
    stand,
    ..
  } = lingering(&scratch).await;
  let held = engine.clone();
  let slow = tokio::spawn(async move { say(&held, Some(TOKEN), asked_for("model-b", "slow")).await });

  until("the reading was never spoken", async || server.asked.lock().unwrap().len() == 1).await;
  assert_eq!(say(&engine, Some(TOKEN), live_line()).await.0, StatusCode::OK);

  slow.abort();
  assert!(slow.await.is_err_and(|why| why.is_cancelled()));
  // The dropped call's own task lets its card go.
  tokio::time::sleep(Duration::from_millis(50)).await;

  given_back_in_120_s(&stand, &hand, Duration::ZERO).await;
}

#[tokio::test]
async fn a_card_is_held_past_its_last_line_for_the_linger_and_given_back_once() {
  let scratch = Scratch::new().await;
  let Lingering {
    engine,
    hand,
    server,
    stand,
    ..
  } = lingering(&scratch).await;
  let line = async |engine: &Router| say(engine, Some(TOKEN), asked_for("model-b", "tester")).await.0;

  assert_eq!(line(&engine).await, StatusCode::OK);
  hand.advance(Duration::from_secs(9));

  // A line that comes just before the card would go back, and speaks past that moment.
  let held = engine.clone();
  let slow = tokio::spawn(async move { say(&held, Some(TOKEN), asked_for("model-b", "slow")).await });

  until("the line was never spoken", async || server.asked.lock().unwrap().len() == 2).await;
  hand.advance(Duration::from_secs(2));
  assert_eq!(line(&engine).await, StatusCode::OK);
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "every line used the card of the first");
  assert!(stand.given.lock().unwrap().is_empty());

  slow.abort();
  assert!(slow.await.is_err_and(|why| why.is_cancelled()));
  // The dropped call's own task lets its card go.
  tokio::time::sleep(Duration::from_millis(50)).await;
  hand.advance(Duration::from_secs(10));
  until("the idle card was kept", async || *stand.given.lock().unwrap() == [101]).await;

  hand.advance(Duration::from_secs(10));
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert_eq!(*stand.given.lock().unwrap(), [101], "a card is given back once");
}

// Every slot is read again on each call, so a test empties one without waiting.
const AT_ONCE: Duration = Duration::ZERO;

#[tokio::test]
async fn with_nothing_granting_cards_a_line_is_refused_at_once_and_nothing_is_asked() {
  let (stand, at) = master(Answer::Granted, vec![]).await;
  let (_root, account, settings) = filled(at);
  let units = Units::new(&settings).expect("the units are named");

  account.fillers.lock().unwrap().clear();

  let mut told = vec![];
  let refused = hold(&units.cards, &settings.demands_folder(), &asking(), &mut |why| {
    told.push(why.to_owned())
  })
  .await
  .expect_err("there is no card to be had");

  assert!(refused.contains("nothing fills agency/cards"), "{refused}");
  assert!(told.is_empty() && stand.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_line_waiting_for_its_card_ends_once_nothing_grants_cards() {
  let (stand, at) = master(Answer::Waiting, vec![Answer::Waiting]).await;
  let (_root, account, settings) = filled(at);
  let units = Units::reading_slots_every(&settings, AT_ONCE).expect("the units are named");
  let ledger_folder = settings.demands_folder();
  let fillers = account.fillers.clone();
  let mut empty = move |_: &str| fillers.lock().unwrap().clear();

  let waited = tokio::time::timeout(
    Duration::from_secs(20),
    hold(&units.cards, &ledger_folder, &asking(), &mut empty),
  )
  .await
  .expect("the wait ends");

  assert!(waited.expect_err("no card").contains("nothing fills agency/cards"));
  assert!(stand.given.lock().unwrap().is_empty());
  assert_eq!(ledger(&settings), ["101"], "the demand is kept for whoever grants cards next");
}

#[test]
fn the_attachment_states_every_removal_kind_in_every_language() {
  let words = attach::offer(false, None).words;
  let held = bmo_voice::wire::AccountHeld {
    speech_services: 0,
    voices: 0,
  };
  let counted = serde_json::to_value(held).expect("counts");
  let kinds = counted.as_object().expect("kinds").keys().map(|kind| format!("removal.kind.{kind}"));

  for key in kinds.chain(["removal.unit".to_owned()]) {
    let said = words.get(&key).unwrap_or_else(|| panic!("{key} is stated"));

    assert_eq!(said.keys().collect::<Vec<_>>(), ["en", "ja", "ko", "zh-CN"], "{key}");
  }
}

#[tokio::test]
async fn the_attachment_offers_speech_only_while_a_card_can_be_had_and_always_names_its_declarations() {
  let (_stand, at) = master(Answer::Granted, vec![]).await;
  let (_root, account, settings) = filled(at);
  let units = Units::reading_slots_every(&settings, AT_ONCE).expect("the units are named");
  let cards = format!("http://{at}");
  let stating = bmo_app_attach::Account::new(&account.address, "", "key-voice");
  let listening = "127.0.0.1:13108".parse().expect("an address");
  let fills = async |count: usize| {
    for _ in 0..1_000 {
      if account.stated.lock().unwrap().len() >= count {
        break;
      }
      tokio::time::sleep(Duration::from_millis(10)).await;
    }

    account.stated.lock().unwrap()[count - 1]["fills"].clone()
  };
  let filler = units.cards.filler();
  let kept =
    attach::keep(&stating, listening, filler, Some("/srv/voice"), AT_ONCE, Duration::from_millis(10));
  let speech = json!({ "slot": "receiver/speech" });
  let declared = json!({ "slot": "agency/card-declarations", "settings": { "root": "/srv/voice" } });
  let rooms = json!({ "slot": "receiver/room-holder" });
  let moved = async {
    assert_eq!(fills(1).await, json!([speech, declared, rooms]));
    account.fillers.lock().unwrap().remove("agency/cards");
    assert_eq!(fills(2).await, json!([declared, rooms]));
    account.fillers.lock().unwrap().insert("agency/cards", cards.clone());
    assert_eq!(fills(3).await, json!([speech, declared, rooms]));
  };

  tokio::select! {
    ended = kept => panic!("the attachment is kept: {ended:?}"),
    () = moved => {}
  }
}
