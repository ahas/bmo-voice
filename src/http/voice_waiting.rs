//! The small sounds a voice makes while an answer is thought of (`docs/boundary-api.md`, 「Voices」): the files its
//! folder's `[waiting]` table names.

use std::ops::Bound;
use std::path::PathBuf;

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};

use super::voices::seen;
use super::{Refused, Served, page, page_size, query_of};
use crate::speech::alerts;
use crate::wire::{Page, PageQuery};

/// `GET /voices/{voiceName}/waiting-sounds`.
pub(super) async fn list(
  State(served): State<Served>,
  headers: HeaderMap,
  Path(voice_name): Path<String>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<String>>, Refused> {
  let row = seen(&served.context, &headers, &voice_name).await?;
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let sounds = alerts::waiting(row.checkpoint.as_ref()).map_err(Refused::failed)?;
  let after = query.after.map_or(Bound::Unbounded, Bound::Excluded);
  let names = sounds
    .range((after, Bound::Unbounded))
    .take(limit + 1)
    .map(|(name, _)| name.clone())
    .collect();

  Ok(Json(page(names, limit)))
}

/// `GET /voices/{voiceName}/waiting-sounds/{name}`.
pub(super) async fn read_sound(
  State(served): State<Served>,
  headers: HeaderMap,
  Path((voice_name, name)): Path<(String, String)>,
) -> Result<Response, Refused> {
  let row = seen(&served.context, &headers, &voice_name).await?;
  let missing = || Refused::not_found(format!("{voice_name} has no waiting sound {name}"));
  let folder = PathBuf::from(row.checkpoint);
  let asked = name.clone();
  let sound = tokio::task::spawn_blocking(move || alerts::waiting_sound(&folder, &asked))
    .await
    .map_err(Refused::failed)?;
  let sound = sound.unwrap_or_else(|why| {
    eprintln!("voice: the waiting sound {name:?} is left out: {why}");
    None
  });

  Ok(([(header::CONTENT_TYPE, "audio/wav")], sound.ok_or_else(missing)?).into_response())
}
