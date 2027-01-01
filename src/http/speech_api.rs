//! The speech API, in the shape of OpenAI's (`docs/boundary-api.md`, 「The speech API」): every model forwarded to
//! the speech server on the voice node of a card the card master grants the line, its sound handed on as the
//! server makes it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::live_speech::within_live;
use super::syntheses::{within_bounds, within_passage};
use super::words::named_language;
use super::{Refused, Served, body_of};
use crate::context::Context;
use crate::policy::POLICY;
use crate::script::reading::Language;
use crate::speech::card::Left;
use crate::speech::node::{self, NodeShell, Piece};
use crate::speech::{api, away, card};
use crate::store::voices;
use crate::units::cards::Ask;
use crate::wire::{Live, ModelList, NewSpeech};

/// `POST /v1/audio/speech`: a line's sound, OGG/Opus or bare samples, answered as one stream from its first sound on, the stages up to
/// that sound in the `Speech-Timing` header.
pub(super) async fn speech(
  State(served): State<Served>,
  read: Result<Json<NewSpeech>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  let (format, kind) = match asked.response_format.as_deref() {
    None | Some("opus") => (api::SoundFormat::Opus, "audio/ogg"),
    Some("pcm") => (api::SoundFormat::Pcm, "audio/pcm"),
    Some(format) => {
      return Err(Refused::new(
        StatusCode::BAD_REQUEST,
        "unsupported-format",
        format!("the speech API answers opus or pcm, not {format}"),
      ));
    }
  };

  if asked.input.trim().is_empty() {
    return Err(Refused::bad_request("a speech speaks an input; this one is empty"));
  }

  within_bounds(&asked.input, Some(&asked.input))?;
  within_passage(asked.passage.as_deref())?;
  within_live(asked.live.as_ref())?;

  let language = named_language(&served.context.languages, asked.language.as_deref())?;
  let spoken = forwarded(&served.context, &asked, language, format).await?;
  let written = NodeWritten::of(&served.context, asked.live.as_ref());
  let mut answer = Response::new(Body::from_stream(handed_on(spoken.sound, spoken.demanded, written)));

  answer.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));

  if let Ok(timing) = HeaderValue::from_str(&spoken.timing.to_string()) {
    answer.headers_mut().insert(TIMING, timing);
  }

  Ok(answer)
}

pub(super) const TIMING: &str = "speech-timing";

// When the node wrote each piece of a live talk's line, kept for the pieces that line is later asked about.
struct NodeWritten(Option<(Arc<Context>, (String, String))>);

impl NodeWritten {
  fn of(context: &Arc<Context>, live: Option<&Live>) -> Self {
    Self(live.map(|live| {
      let line = (live.talk.clone(), live.line.clone());

      context.sounds.node_begins(line.clone());

      (Arc::clone(context), line)
    }))
  }

  fn piece(&self, bytes: &[u8], written: Option<u64>) {
    if let (Some((context, line)), Some(written)) = (&self.0, written) {
      context.sounds.node_wrote(line, bytes.len() as u64, written);
    }
  }
}

// A line's sound handed on piece by piece. The line's card is given back as the stream ends, as it is let go of
// because its caller went, and as it fails; a sound that breaks off after its first byte fails the stream, which
// ends the caller's connection without ending its body, so no half a sound reads as a whole one.
fn handed_on(
  sound: api::Sound,
  demanded: Demanded,
  written: NodeWritten,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> {
  written.piece(&sound.first, sound.first_written);

  futures_util::stream::unfold(Some((sound.first, sound.rest, demanded, written)), |state| async move {
    let (first, mut rest, demanded, written) = state?;

    if !first.is_empty() {
      return Some((Ok(first), Some((Vec::new(), rest, demanded, written))));
    }

    loop {
      match rest.recv().await {
        Some(Ok(Piece::Data(bytes, at))) => {
          written.piece(&bytes, at);

          return Some((Ok(bytes), Some((Vec::new(), rest, demanded, written))));
        }
        Some(Ok(Piece::Timing(_))) => {}
        Some(Ok(Piece::Refused { status, said })) => {
          return Some((Err(cut(&format!("the speech server answered {status}: {said}"))), None));
        }
        Some(Err(why)) => return Some((Err(cut(&why)), None)),
        None => return None,
      }
    }
  })
}

fn cut(why: &str) -> std::io::Error {
  eprintln!("voice: a speech was cut after its first sound: {why}");

  std::io::Error::other(why.to_owned())
}

// The demand of one forwarded line, let go of as this is dropped: as the line ends, and as the request's future is
// dropped because its caller went, while the card is waited for too. A shared card outlasts its last line by the
// clocks' linger.
pub(super) struct Demanded {
  context: Arc<Context>,
  work_key: String,
  demand: Option<i64>,
  // Set once the granted node is reached: a card on a node out of reach is not held for the next line.
  reached: bool,
  // A line of a live talk, whose card is held on across the pauses between words.
  live: bool,
}

impl Drop for Demanded {
  fn drop(&mut self) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
      return;
    };
    let context = Arc::clone(&self.context);
    let work_key = std::mem::take(&mut self.work_key);
    let demand = self.demand;

    let now = context.clocks.now();
    let linger = if self.live {
      context.clocks.card_linger.max(context.clocks.talk_linger)
    } else {
      context.clocks.card_linger
    };
    let until = self.reached.then(|| now + linger);
    let idle = match demand.map(|demand| (demand, context.cards.leave(demand, until))) {
      Some((_, Left::Used)) => return,
      Some((demand, Left::Idle { idled, until })) => match until.filter(|&until| until > now) {
        Some(until) => Some((demand, idled, until)),
        // With nothing to hold it for, the card goes before another line can take it up.
        None => {
          if !context.cards.lapse(demand, idled) {
            return;
          }

          None
        }
      },
      Some((_, Left::Own)) | None => None,
    };

    runtime.spawn(async move {
      if let Some((demand, idled, until)) = idle {
        context.clocks.until(until).await;

        if !context.cards.lapse(demand, idled) {
          return;
        }
      }

      let cards = &context.units.cards;
      let ledger = context.settings.demands_folder();

      match demand {
        Some(demand) => card::give_back(cards, &ledger, demand).await,
        None => card::give_back_work(cards, &ledger, &work_key).await,
      }
    });
  }
}

// A line handed on as it stands to the speech server on the node of the card the master grants it, up to its first
// sound; the server's refusal of the request keeps its status.
struct Forwarded {
  sound: api::Sound,
  demanded: Demanded,
  timing: Value,
}

// How long a line goes without its first sound before its node is asked whether the reader is getting ready, and
// between two such asks.
const READER_ASK: Duration = Duration::from_secs(5);

// `call` for a line's first sound, the node's server asked beside it whether its reader is still getting ready, which
// the line's clock is told (`Away::first_sound`). An ask that fails tells it nothing.
async fn heeding_reader<T>(
  context: &Context,
  address: &str,
  shell: &NodeShell,
  call: impl Future<Output = T>,
) -> T {
  let asking = async {
    loop {
      context.clocks.until(context.clocks.now() + READER_ASK).await;

      if api::reader_preparing(&context.clocks, address, shell).await.unwrap_or(false) {
        context.away.prepares(context.clocks.now());
      }
    }
  };

  tokio::select! {
    biased;
    done = call => done,
    never = asking => never,
  }
}

// How long the master may hold its answer to a demand for a grant, so a card free now is granted in the answer.
const GRANT_WAIT_MS: u64 = 1_000;

async fn forwarded(
  context: &Arc<Context>,
  asked: &NewSpeech,
  language: Option<Language>,
  format: api::SoundFormat,
) -> Result<Forwarded, Refused> {
  let Some(server) = &context.settings.speech_server else {
    return Err(Refused::new(
      StatusCode::BAD_REQUEST,
      "unknown-model",
      format!("there is no model {}; no speech server is named", asked.model),
    ));
  };
  let Granted {
    demanded,
    node,
    shell,
    card_wait_ms,
  } = granted(context, format!("voice speech in {}", asked.voice), asked.live.is_some()).await?;

  context.away.waits_on(away::NO_READER);

  let called = Instant::now();
  let line = api::Line {
    model: &asked.model,
    voice: &asked.voice,
    input: &asked.input,
    passage: asked.passage.as_deref(),
    language: language.as_ref().map(Language::code),
    live: asked.live.as_ref(),
  };
  let spoken = api::speak_stream(&server.address, &shell, &line, format);
  let sound = heeding_reader(context, &server.address, &shell, spoken)
    .await
    .map_err(|why| refused(&node, why))?;
  let mut timing = sound
    .timing
    .as_deref()
    .and_then(|said| serde_json::from_str::<Value>(said).ok())
    .filter(Value::is_object)
    .unwrap_or_else(|| json!({}));

  timing["cardWaitMs"] = json!(card_wait_ms);
  timing["nodeMs"] = json!(called.elapsed().as_millis() as u64);
  timing["node"] = json!(node);

  Ok(Forwarded {
    sound,
    demanded,
    timing,
  })
}

/// A card of the voice's held for one call of the speech server, given back as `demanded` is dropped, with the shell
/// of its node.
pub(super) struct Granted {
  pub demanded: Demanded,
  pub node: String,
  pub shell: NodeShell,
  pub card_wait_ms: u64,
}

pub(super) async fn granted(
  context: &Arc<Context>,
  reference: String,
  live: bool,
) -> Result<Granted, Refused> {
  let work_key = format!("{}{:016x}", node::WORK, rand::random::<u64>());
  let ask = Ask {
    service_name: node::SERVICE.to_owned(),
    count: 1,
    work_key: Some(work_key.clone()),
    reference: Some(reference),
    wait_ms: Some(GRANT_WAIT_MS),
    rank: live.then_some(POLICY.talk.card_rank),
  };
  let mut demanded = Demanded {
    context: Arc::clone(context),
    work_key,
    demand: None,
    reached: false,
    live,
  };
  let ledger = context.settings.demands_folder();
  let waited = Instant::now();
  let held = card::hold_shared(&context.units.cards, &ledger, &context.cards, &ask, &mut |why| {
    eprintln!("voice: the {} waits for its card: {why}", ask.reference.as_deref().unwrap_or_default());
    context.away.waits_on(why);
  })
  .await
  .map_err(Refused::failed)?;
  let card_wait_ms = waited.elapsed().as_millis() as u64;

  demanded.demand = Some(held.demand);

  let node = held.node;
  let shell = node::node_shell(&context.units, node.clone(), &context.clocks)
    .await
    .map_err(|why| Refused::failed(format!("on {node}: {why}")))?;

  demanded.reached = true;

  Ok(Granted {
    demanded,
    node,
    shell,
    card_wait_ms,
  })
}

/// A call of the speech server on `node` that came to nothing, the server's refusal of the request keeping its status.
pub(super) fn refused(node: &str, why: api::Unspoken) -> Refused {
  let said = format!("on {node}: {}", why.why);

  match why.status {
    _ if why.unsayable() => Refused::new(StatusCode::BAD_REQUEST, api::UNSAYABLE, said),
    Some(StatusCode::BAD_REQUEST) => Refused::bad_request(said),
    Some(StatusCode::NOT_FOUND) => Refused::not_found(said),
    status => refused_by(status, said),
  }
}

/// A failure of a speech API this service asked on its own account: a refusal of what it sent is no fault of the
/// caller's.
pub(super) fn refused_by(status: Option<StatusCode>, why: String) -> Refused {
  match status {
    Some(StatusCode::SERVICE_UNAVAILABLE) => {
      Refused::new(StatusCode::SERVICE_UNAVAILABLE, "reader-away", why)
    }
    _ => Refused::failed(why),
  }
}

// The first voice node, in the node list's order, whose own shell answers, with that shell.
pub(super) async fn first_node(context: &Context) -> Result<(String, NodeShell), Refused> {
  let mut last = None;

  for name in voices::node_names(&context.db).await? {
    let answering = match node::node_shell(&context.units, name.clone(), &context.clocks).await {
      Ok(shell) => shell.answers().await.map(|()| shell),
      Err(why) => Err(why),
    };

    match answering {
      Ok(shell) => return Ok((name, shell)),
      Err(why) => last = Some(format!("on {name}: {why}")),
    }
  }

  Err(Refused::failed(last.map_or_else(
    || "no voice node is listed, so there is no speech server to ask".to_owned(),
    |why| format!("no voice node answers; {why}"),
  )))
}

/// `GET /v1/models`: the speech server's models, asked on a voice node with no card.
pub(super) async fn models(State(served): State<Served>) -> Result<Json<ModelList>, Refused> {
  let context = &served.context;
  let mut data = Vec::new();

  if let Some(server) = &context.settings.speech_server {
    let (node, shell) = first_node(context).await?;
    let theirs = api::models(&context.clocks, &server.address, &shell)
      .await
      .map_err(|why| Refused::failed(format!("on {node}: {why}")))?;

    data.extend(theirs);
  }

  Ok(Json(ModelList {
    object: "list".to_owned(),
    data,
  }))
}
