//! The voices, everyone's and each account's own, their encodings and the speech servers of the voice nodes.

use std::path::PathBuf;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use super::{Refused, Served, body_of, page, page_size, query_of};
use crate::callers;
use crate::context::Context;
use crate::policy::POLICY;
use crate::speech::{api, fetched, node, synth};
use crate::store::{self, voices};
use crate::wire::{
  Encoding, KeptVoice, NewEncoding, NewVoice, Page, PageQuery, Voice, VoicePage, VoiceServer, VoiceState,
};

fn engine_of(row: &voices::VoiceRow) -> Result<String, Refused> {
  row.engine().map_err(|why| Refused::failed(format!("voice {}: {why}", row.name)))
}

/// Whether the voice's folder names an engine the voice speaks.
pub(super) fn served_engine(row: &voices::VoiceRow) -> Result<bool, Refused> {
  engine_of(row).map(|engine| POLICY.engines.contains(&engine))
}

// What is kept of an account's own voice; none for a voice everyone speaks in.
fn kept_of(row: &voices::VoiceRow) -> Result<Option<KeptVoice>, Refused> {
  let Some(request) = &row.request else {
    return Ok(None);
  };
  let mut asked: NewVoice = serde_json::from_str(request).map_err(Refused::failed)?;

  // The files in place are another request's until this one's voice is ready.
  if let Some(files) = row.files.as_ref().filter(|_| row.state == VoiceState::Ready) {
    asked.files = serde_json::from_str(files).map_err(Refused::failed)?;
  }

  Ok(Some(KeptVoice {
    state: row.state,
    failure: row.failure.clone(),
    asked,
  }))
}

/// The voice of `name` as the call may see it: with an `Owner-Key` the account's own, without one everyone's.
pub(super) async fn seen(
  context: &Context,
  headers: &HeaderMap,
  name: &str,
) -> Result<voices::VoiceRow, Refused> {
  let owner = callers::owner(headers)?;

  voices::voice(&context.db, name)
    .await?
    .filter(|row| row.owner == owner)
    .ok_or_else(|| missing(name))
}

fn missing(name: &str) -> Refused {
  Refused::not_found(format!("there is no voice {name}"))
}

// The account a change of a voice is made for.
fn changing_for(headers: &HeaderMap) -> Result<i64, Refused> {
  callers::owner(headers)?
    .ok_or_else(|| Refused::bad_request("a voice is changed for the account Owner-Key names"))
}

fn voice_of(row: &voices::VoiceRow) -> Result<Voice, Refused> {
  let engine = engine_of(row)?;

  Ok(Voice {
    name: row.name.clone(),
    language: row.language.clone(),
    checkpoint: row.checkpoint.clone(),
    served: POLICY.engines.contains(&engine),
    engine,
    emotions: POLICY.emotions.clone(),
    changed_at: row.set_at.saturating_mul(1_000),
    kept: kept_of(row)?,
  })
}

/// `GET /voices`.
pub(super) async fn list_voices(
  State(served): State<Served>,
  headers: HeaderMap,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<VoicePage>, Refused> {
  let owner = callers::owner(&headers)?;
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let rows = voices::rows(&served.context.db).await?;
  let items: Vec<Voice> = rows
    .iter()
    .filter(|row| row.owner == owner)
    .filter(|row| query.after.as_ref().is_none_or(|after| row.name > *after))
    .map(voice_of)
    .collect::<Result<_, _>>()?;

  let Page { items, more } = page(items, limit);

  Ok(Json(VoicePage {
    items,
    more,
    languages: crate::speech::languages::read(),
  }))
}

/// `GET /voices/{voiceName}`.
pub(super) async fn read_voice(
  State(served): State<Served>,
  headers: HeaderMap,
  Path(voice_name): Path<String>,
) -> Result<Json<Voice>, Refused> {
  let row = seen(&served.context, &headers, &voice_name).await?;

  Ok(Json(voice_of(&row)?))
}

/// `PUT /voices/{voiceName}`: an account's voice as asked, its files fetched apart.
pub(super) async fn put_voice(
  State(served): State<Served>,
  headers: HeaderMap,
  Path(voice_name): Path<String>,
  read: Result<Json<NewVoice>, JsonRejection>,
) -> Result<Json<Voice>, Refused> {
  let owner = changing_for(&headers)?;
  let row = voices::voice(&served.context.db, &voice_name).await?;

  if row.is_some_and(|row| row.owner != Some(owner)) {
    return Err(missing(&voice_name));
  }

  // The name becomes a folder's, so it is held to its shape before anything is made of it.
  if !fetched::account_voice_name(&voice_name) {
    return Err(Refused::bad_request(
      "an account's voice is named i- or o- and 16 lower-case hex digits",
    ));
  }

  let asked = body_of(read)?;

  fetched::held_to_rules(&asked).map_err(Refused::bad_request)?;

  if fetched::put(&served.context, &voice_name, owner, &asked).await? == fetched::Put::NotTheirs {
    return Err(missing(&voice_name));
  }

  let row = seen(&served.context, &headers, &voice_name).await?;

  Ok(Json(voice_of(&row)?))
}

/// `DELETE /voices/{voiceName}`: an account's voice, its files and its sample removed.
pub(super) async fn delete_voice(
  State(served): State<Served>,
  headers: HeaderMap,
  Path(voice_name): Path<String>,
) -> Result<StatusCode, Refused> {
  let owner = changing_for(&headers)?;

  seen(&served.context, &headers, &voice_name).await?;
  fetched::remove(&served.context, &voice_name, owner).await.map_err(Refused::failed)?;
  fetched::lay_behind(&served.context);

  Ok(StatusCode::NO_CONTENT)
}

/// `POST /encodings`: a reference recording encoded into a sound here and now, answered once it stands.
pub(super) async fn create_encoding(
  State(served): State<Served>,
  read: Result<Json<NewEncoding>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;
  let source = PathBuf::from(&asked.from_wav);

  if !source.is_file() {
    return Err(Refused::new(
      StatusCode::UNPROCESSABLE_ENTITY,
      "unreadable-source",
      format!("there is no file at {}", asked.from_wav),
    ));
  }

  let at = crate::now_ms();
  let id = store::encodings::insert(&served.context.db, &asked.from_wav, at).await?;
  let out = served.context.settings.voice_folder().join("encodings").join(format!("{id}.ogg"));
  let _ = tokio::fs::create_dir_all(out.parent().unwrap_or(&out)).await;

  match synth::encode(&source, &out, &served.context.settings).await {
    Ok(()) => {
      store::encodings::set_state(&served.context.db, id, "done", Some(&out.to_string_lossy())).await?;
      let encoding = Encoding {
        id,
        state: "done".to_owned(),
        created_at: at,
      };

      Ok((StatusCode::CREATED, Json(encoding)).into_response())
    }
    Err(why) => {
      let _ = store::encodings::set_state(&served.context.db, id, "failed", None).await;

      Err(Refused::failed(why))
    }
  }
}

// The voices installed on a node's speech server; none where the node or its server does not answer, or the settings
// name no speech server.
async fn installed_on(context: &Context, name: String) -> Option<Vec<String>> {
  let server = context.settings.speech_server.as_ref()?;
  let shell = node::node_shell(&context.units, name, &context.clocks).await.ok()?;

  api::voices(&context.clocks, &server.address, &shell).await.ok()
}

/// `GET /voice-servers`.
pub(super) async fn list_voice_servers(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<VoiceServer>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let names = voices::node_names(&served.context.db).await?;
  // The page's nodes are chosen before any is reached, so no borrow of the query is held across a call.
  let chosen: Vec<String> = names
    .into_iter()
    .filter(|name| query.after.as_ref().is_none_or(|after| name > after))
    .take(limit + 1)
    .collect();
  let mut items = Vec::new();

  for name in chosen {
    let (state, voice_names) = match installed_on(&served.context, name.clone()).await {
      Some(mut installed) => {
        installed.sort();
        ("running", installed)
      }
      None => ("absent", Vec::new()),
    };

    items.push(VoiceServer {
      node_name: name,
      state: state.to_owned(),
      voice_names,
    });
  }

  Ok(Json(page(items, limit)))
}
