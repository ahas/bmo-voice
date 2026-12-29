//! A voice heard before it is chosen (`docs/boundary-api.md`, 「Account voices」): one short line of its language,
//! spoken once by its own speech API and kept, and made anew once the voice's files change.

use std::path::{Path, PathBuf};

use axum::extract::{Path as Named, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use super::voices::{seen, served_engine};
use super::{Refused, Served, speech_api};
use crate::context::Context;
use crate::script::laughter::Noises;
use crate::script::reading::Language;
use crate::speech::spoken::NotConverted;
use crate::speech::{api, fetched};
use crate::store::voices::{self, VoiceRow};
use crate::wire::VoiceState;

/// `GET /voices/{voiceName}/sample`.
pub(super) async fn read_sample(
  State(served): State<Served>,
  headers: HeaderMap,
  Named(name): Named<String>,
) -> Result<Response, Refused> {
  let context = &served.context;
  let row = seen(context, &headers, &name).await?;
  let not_ready = || Refused::new(StatusCode::CONFLICT, "voice-not-ready", format!("{name} is not ready"));

  if row.state != VoiceState::Ready || !served_engine(&row)? {
    return Err(not_ready());
  }

  let language = context
    .languages
    .parse(&row.language)
    .ok_or_else(|| Refused::failed(format!("{} is no language code", row.language)))?;
  let line = sample_line(context, language).await?;
  let kept = sample_path(context, &row, &line).await?;

  if let Some(sound) = read(&kept).await? {
    return Ok(answer(sound));
  }

  let turn = context.shelf.sampling(&name);
  let _turn = turn.lock().await;

  if let Some(sound) = read(&kept).await? {
    return Ok(answer(sound));
  }

  let sound = spoken(context, &row, language, &line).await?;
  let folder = fetched::samples_folder(&context.settings);
  let beside = kept.with_extension("writing");

  tokio::fs::create_dir_all(&folder).await.map_err(Refused::failed)?;
  tokio::fs::write(&beside, &sound).await.map_err(Refused::failed)?;

  // Kept only where the voice still stands as it was spoken.
  let _changing = context.shelf.changing.lock().await;

  if voices::voice(&context.db, &name).await?.as_ref() != Some(&row) {
    let _ = tokio::fs::remove_file(&beside).await;

    return Err(not_ready());
  }

  tokio::fs::rename(&beside, &kept).await.map_err(Refused::failed)?;
  fetched::drop_samples(&context.settings, &name, Some(&kept))
    .await
    .map_err(Refused::failed)?;

  Ok(answer(sound))
}

// The sentence of the voice's language, or, where no pack or file names one, numbers alone as that language says them.
async fn sample_line(context: &Context, language: Language) -> Result<String, Refused> {
  if let Some(sample) = context.languages.pack(language.code()).and_then(|pack| pack.sample.clone()) {
    return Ok(sample);
  }

  let made = crate::speech::spoken::converted(context, language, "1, 2, 3, 4, 5", &Noises::default()).await;

  made.map(|made| made.line).map_err(|why| match why {
    NotConverted::Table(why) => Refused::failed(why),
    NotConverted::Unfilled(why) => Refused::failed(why),
  })
}

fn answer(sound: Vec<u8>) -> Response {
  ([(header::CONTENT_TYPE, "audio/ogg")], sound).into_response()
}

async fn read(path: &Path) -> Result<Option<Vec<u8>>, Refused> {
  match tokio::fs::read(path).await {
    Ok(sound) => Ok(Some(sound)),
    Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(why) => Err(Refused::failed(why)),
  }
}

// Where the sample of the voice as it stands is kept: named by what would change its sound.
async fn sample_path(context: &Context, row: &VoiceRow, line: &str) -> Result<PathBuf, Refused> {
  let declaration = Path::new(&row.checkpoint).join("voice.toml");
  let declared = tokio::fs::read(&declaration).await.map_err(Refused::failed)?;
  // How an account's voice is read stands beside its files, apart from its declaration.
  let reading = match row.owner {
    Some(_) => {
      let file = fetched::read_folder(&context.settings, &row.name).join("voice.toml");

      tokio::fs::read(file).await.map_err(Refused::failed)?
    }
    None => Vec::new(),
  };
  let files = row.files.as_deref().unwrap_or_default();
  let mut digest = Sha256::new();

  for part in [declared.as_slice(), reading.as_slice(), files.as_bytes(), line.as_bytes()] {
    digest.update((part.len() as u64).to_le_bytes());
    digest.update(part);
  }

  let digest = format!("{:x}", digest.finalize());

  Ok(fetched::samples_folder(&context.settings).join(format!("{}.{}.ogg", row.name, &digest[..16])))
}

async fn spoken(
  context: &Context,
  row: &VoiceRow,
  language: Language,
  line: &str,
) -> Result<Vec<u8>, Refused> {
  let speech = api::of(row).map_err(Refused::failed)?;
  let key = speech.key(&context.settings).map_err(Refused::failed)?;
  let unspoken = |why: api::Unspoken| speech_api::refused_by(why.status, why.why);
  let mut answering = api::speak(
    &context.clocks,
    &speech.address,
    key.as_deref(),
    &api::Line {
      model: &speech.model,
      voice: &speech.voice,
      input: line,
      passage: None,
      language: api::told(&context.settings, &speech.address, &language),
      live: None,
    },
    api::SoundFormat::Opus,
  )
  .await
  .map_err(unspoken)?;
  let mut sound = std::mem::take(&mut answering.first);

  while let Some(piece) = answering.next(&context.clocks).await.map_err(unspoken)? {
    sound.extend(piece);
  }

  Ok(sound)
}
