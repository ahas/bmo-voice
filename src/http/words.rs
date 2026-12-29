//! The words: names and their readings, hearing corrections, and a text read or converted for the ear.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;

use super::syntheses::{asked_voice, checked_spoken, sounded_by, unspeakable};
use super::{Refused, Served, body_of, page, page_size, query_of};
use crate::languages::Languages;
use crate::script::closings::closings_of;
use crate::script::laughter::Noises;
use crate::script::reading::Language;
use crate::script::sentences::sentences_of;
use crate::script::spoken;
use crate::speech::spoken::Unspeakable;
use crate::store::{hearing_corrections, voices};
use crate::wire::{
  HearingCorrection, NewHearingCorrection, NewScriptReading, NewSpokenConversion, NewVoiceName, Page,
  PageQuery, ScriptReading, SpokenConversion, VoiceName,
};

/// The most characters either side of a hearing correction holds.
const MOST_CORRECTION: usize = 64;

/// `POST /script-readings`.
pub(super) async fn create_script_reading(
  State(served): State<Served>,
  read: Result<Json<NewScriptReading>, JsonRejection>,
) -> Result<Json<ScriptReading>, Refused> {
  let asked = body_of(read)?;

  let languages = &served.context.languages;
  let language = named_language(languages, asked.language.as_deref())?;
  let script = spoken::script_in(&asked.text, language, None, languages);
  let sentences = sentences_of(&script);

  Ok(Json(ScriptReading { script, sentences }))
}

/// `POST /spoken-conversions`: what the mechanical conversion makes of a line and the words the voice would be handed,
/// the caller's own where it gave a line that passes the check. It asks no model and keeps nothing.
pub(super) async fn create_spoken_conversion(
  State(served): State<Served>,
  read: Result<Json<NewSpokenConversion>, JsonRejection>,
) -> Result<Json<SpokenConversion>, Refused> {
  let asked = body_of(read)?;
  let languages = &served.context.languages;
  let named = named_language(languages, asked.language.as_deref())?;
  let row = match &asked.voice_name {
    Some(name) => Some(asked_voice(&served, name, None).await?),
    None => None,
  };
  let voice = row.as_ref().and_then(|row| languages.parse(&row.language));
  let script = script_of(languages, &asked.text, named, voice);
  let noises = Noises::of(asked.laughs.as_deref(), asked.cries.as_deref());
  // A line with no letter and no voice shows no language: the Korean pack's, where it is on.
  let unshown = if languages.on("ko") { "ko" } else { "und" };
  let language = named
    .or_else(|| languages.of_line(&noises.stripped(&script).line, voice))
    .or_else(|| languages.parse(unshown))
    .ok_or_else(|| Refused::failed(format!("{unshown} is no language code")))?;

  if let Some(row) = &row {
    sounded_by(&served.context, row, language)?;
  }

  let conversion = crate::speech::spoken::converted(&served.context, language, &script, &noises).await?;
  let (said, found) =
    match (crate::speech::spoken::mechanical(&conversion, language), asked.spoken.as_deref()) {
      (Ok(made), Some(given)) => (
        checked_spoken(languages, &script, Some(&conversion), given, language, &noises)?,
        made.found,
      ),
      (Err(Unspeakable::NothingSaid), Some(given)) => {
        (checked_spoken(languages, &script, Some(&conversion), given, language, &noises)?, None)
      }
      (Ok(made), None) => (made.words, made.found),
      (Err(why), _) => return Err(unspeakable(why)),
    };

  let closings = match language {
    Language::Ko => closings_of(&asked.text, &noises),
    _ => vec![],
  };

  Ok(Json(SpokenConversion {
    closings,
    language: language.code().to_owned(),
    converted: conversion.line,
    changed: conversion.changed,
    left: conversion.left,
    found: found.map(|found| found.to_string()),
    spoken: said,
  }))
}

/// `GET /voice-names`.
pub(super) async fn list_voice_names(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<VoiceName>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let items =
    voices::said_names_after(&served.context.db, query.after.as_deref(), limit as i64 + 1).await?;

  Ok(Json(page(items, limit)))
}

// What a reading may not carry: where the Korean pack is on, a Korean reading with a roman letter would send its line
// back to the conversion for the very word it was meant to settle; where the English one is, an English reading with
// Hangul would turn an English line into a Korean one. A row with no reading says nothing.
fn reading_refusal(languages: &Languages, readings: &BTreeMap<String, String>) -> Option<String> {
  for (code, said) in readings {
    if Language::parse(code).is_none_or(|language| language.code() != code) {
      return Some(format!("a reading stands under a language code in small letters: {code}"));
    }

    if code == "ko" && languages.on("ko") && said.chars().any(|character| character.is_ascii_alphabetic()) {
      return Some(format!("a Korean reading is written without roman letters: {said}"));
    }

    if code == "en" && languages.on("en") && crate::script::spoken::holds_korean(said) {
      return Some(format!("an English reading is written without Hangul: {said}"));
    }
  }

  if readings.values().all(String::is_empty) {
    return Some("a name with no reading in any language is taken off with DELETE".to_owned());
  }

  None
}

/// `PUT /voice-names/{written}`: the readings of a spelling written in place of the ones it had.
pub(super) async fn set_voice_name(
  State(served): State<Served>,
  Path(written): Path<String>,
  read: Result<Json<NewVoiceName>, JsonRejection>,
) -> Result<Json<VoiceName>, Refused> {
  let asked = body_of(read)?;
  let written = written.trim();
  let readings: BTreeMap<String, String> =
    asked.readings.into_iter().map(|(code, said)| (code, said.trim().to_owned())).collect();

  if written.is_empty() {
    return Err(Refused::bad_request("the spelling is empty"));
  }

  if let Some(why) = reading_refusal(&served.context.languages, &readings) {
    return Err(Refused::new(StatusCode::UNPROCESSABLE_ENTITY, "refused-reading", why));
  }

  let row = VoiceName {
    written: written.to_owned(),
    readings,
  };

  Ok(Json(voices::set_name(&served.context.db, &row, crate::now_ms() / 1000).await?))
}

/// `DELETE /voice-names/{written}`: the row of a spelling taken off; what a pack or file names for it holds again.
pub(super) async fn remove_voice_name(
  State(served): State<Served>,
  Path(written): Path<String>,
) -> Result<StatusCode, Refused> {
  if voices::remove_name(&served.context.db, written.trim()).await? {
    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("the table holds no name spelt {written}")))
}

/// `GET /hearing-corrections`.
pub(super) async fn list_hearing_corrections(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<HearingCorrection>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let items =
    hearing_corrections::corrections_after(&served.context.db, query.after.as_deref(), limit as i64 + 1)
      .await?;

  Ok(Json(page(items, limit)))
}

// One side of a hearing correction: its words parted by single spaces, neither none nor past the longest kept.
fn correction_words(side: &str, words: &str) -> Result<String, Refused> {
  let words = words.split_whitespace().collect::<Vec<_>>().join(" ");

  match words.chars().count() {
    0 => Err(Refused::bad_request(format!("{side} is empty"))),
    1..=MOST_CORRECTION => Ok(words),
    _ => Err(Refused::bad_request(format!("{side} is longer than {MOST_CORRECTION} characters"))),
  }
}

/// `PUT /hearing-corrections/{heard}`: what was said for a misheard word, its row made where it has none.
pub(super) async fn set_hearing_correction(
  State(served): State<Served>,
  Path(heard): Path<String>,
  read: Result<Json<NewHearingCorrection>, JsonRejection>,
) -> Result<Json<HearingCorrection>, Refused> {
  let asked = body_of(read)?;
  let heard = correction_words("heard", &heard)?;
  let meant = correction_words("meant", &asked.meant)?;

  if heard == meant {
    return Err(Refused::bad_request("heard and meant are the same words"));
  }

  Ok(Json(
    hearing_corrections::set_correction(&served.context.db, &heard, &meant, crate::now_ms()).await?,
  ))
}

/// `DELETE /hearing-corrections/{heard}`.
pub(super) async fn remove_hearing_correction(
  State(served): State<Served>,
  Path(heard): Path<String>,
) -> Result<StatusCode, Refused> {
  let heard = heard.split_whitespace().collect::<Vec<_>>().join(" ");

  if hearing_corrections::remove_correction(&served.context.db, &heard).await? {
    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("no correction is kept for {heard}")))
}

// The language a request names, none where it names none, refused where what it names is no language code.
pub(super) fn named_language(
  languages: &Languages,
  named: Option<&str>,
) -> Result<Option<Language>, Refused> {
  named
    .map(|named| {
      languages
        .parse(named)
        .ok_or_else(|| Refused::bad_request(format!("there is no language {named}")))
    })
    .transpose()
}

// A written line's script for the ear; the written words themselves where the script leaves nothing.
pub(super) fn script_of(
  languages: &Languages,
  text: &str,
  named: Option<Language>,
  voice: Option<Language>,
) -> String {
  let script = spoken::finished_script(&spoken::script_in(text, named, voice, languages));

  if script.trim().is_empty() { text.trim().to_owned() } else { script }
}
