//! The voices table's rows, its names and the voice node list (`docs/store.md`; `docs/voice-plan.md`, 「The
//! voices」, 「How names are said」, 「The voice nodes」).

use sea_orm::{DatabaseConnection, QueryResult};
use serde::Deserialize;

use super::{StoreError, all, one, run};
use crate::languages::Languages;
pub use crate::script::reading::VoiceName;
use crate::wire::VoiceState;

/// The names the packs ship, with every pack on.
pub fn shipped_names() -> Vec<VoiceName> {
  Languages::shipped().names(Vec::new())
}

/// One voice as its row names it: its language, when it was set, where its folder is and, of an account's own, whose
/// it is and how it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceRow {
  pub name: String,
  pub language: String,
  pub set_at: i64,
  pub checkpoint: String,
  /// The account the voice is its own; none for a voice everyone speaks in.
  pub owner: Option<i64>,
  pub state: VoiceState,
  /// Why its files are not yet, or will not be, in place.
  pub failure: Option<String>,
  /// What was asked of an account's own voice, as JSON (`wire::NewVoice`).
  pub request: Option<String>,
  /// The files that stand in its folder, as JSON (`wire::VoiceFile`s).
  pub files: Option<String>,
}

/// The engine of a voice folder that holds no `voice.toml`: VoxCPM2's folders carry none.
pub const UNDECLARED_ENGINE: &str = "voxcpm2";

#[derive(Deserialize)]
struct Declared {
  engine: String,
}

impl VoiceRow {
  /// The engine its folder's `voice.toml` names (`docs/voice-plan.md`, 「The voices」): `voxcpm2` where the folder
  /// holds none, and the reason where the file stands but does not read.
  pub fn engine(&self) -> Result<String, String> {
    let file = std::path::Path::new(&self.checkpoint).join("voice.toml");

    match std::fs::read_to_string(&file) {
      Ok(text) => toml::from_str::<Declared>(&text)
        .map(|declared| declared.engine)
        .map_err(|why| format!("{} does not read: {why}", file.display())),
      Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(UNDECLARED_ENGINE.to_owned()),
      Err(why) => Err(format!("{} cannot be read: {why}", file.display())),
    }
  }
}

fn voice_row(row: &QueryResult) -> Result<VoiceRow, StoreError> {
  Ok(VoiceRow {
    name: row.try_get("", "name")?,
    language: row.try_get("", "language")?,
    set_at: row.try_get("", "set_at")?,
    checkpoint: row.try_get("", "checkpoint")?,
    owner: row.try_get("", "owner")?,
    state: {
      let kept: String = row.try_get("", "state")?;

      VoiceState::parse(&kept).ok_or_else(|| StoreError::unreadable(format!("a voice state {kept}")))?
    },
    failure: row.try_get("", "failure")?,
    request: row.try_get("", "request")?,
    files: row.try_get("", "files")?,
  })
}

/// An account's voice as it is written down when it is asked: its columns, and its request whole.
pub struct Asked<'a> {
  pub name: &'a str,
  pub owner: i64,
  pub language: &'a str,
  /// Where its declaration stands once its files are in place.
  pub checkpoint: &'a str,
  pub item: Option<&'a str>,
  pub title: &'a str,
  pub source: &'a str,
  pub license: &'a str,
  pub license_url: Option<&'a str>,
  pub request: &'a str,
}

/// The voice written as asked, its files to be fetched; `false` where the name is taken by a voice that is not this
/// account's.
pub async fn ask(db: &DatabaseConnection, asked: &Asked<'_>, at: i64) -> Result<bool, StoreError> {
  let written = run(
    db,
    r#"INSERT INTO "voices" ("name", "owner", "language", "checkpoint", "item", "title", "source", "license",
         "license_url", "request", "set_at", "state", "reference", "cfg", "steps", "by_sentence", "current")
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'fetching', '', 0, 0, 1, 0)
       ON CONFLICT ("name") DO UPDATE SET "language" = EXCLUDED."language", "item" = EXCLUDED."item",
         "title" = EXCLUDED."title", "source" = EXCLUDED."source", "license" = EXCLUDED."license",
         "license_url" = EXCLUDED."license_url", "request" = EXCLUDED."request", "set_at" = EXCLUDED."set_at",
         "state" = 'fetching', "failure" = NULL
       WHERE "voices"."owner" = EXCLUDED."owner""#,
    vec![
      asked.name.into(),
      asked.owner.into(),
      asked.language.into(),
      asked.checkpoint.into(),
      asked.item.into(),
      asked.title.into(),
      asked.source.into(),
      asked.license.into(),
      asked.license_url.into(),
      asked.request.into(),
      at.into(),
    ],
  )
  .await?;

  Ok(written > 0)
}

/// The files of `request` now standing in the voice's folder.
pub async fn installed(
  db: &DatabaseConnection,
  name: &str,
  request: &str,
  files: &str,
) -> Result<(), StoreError> {
  run(
    db,
    r#"UPDATE "voices" SET "files" = $3 WHERE "name" = $1 AND "request" = $2"#,
    vec![name.into(), request.into(), files.into()],
  )
  .await
  .map(drop)
}

/// How the voice asked as `request` now stands; nothing where it has been asked anew or removed since.
pub async fn stands(
  db: &DatabaseConnection,
  name: &str,
  request: &str,
  state: VoiceState,
  failure: Option<&str>,
  at: i64,
) -> Result<(), StoreError> {
  run(
    db,
    r#"UPDATE "voices" SET "state" = $3, "failure" = $4, "set_at" = $5 WHERE "name" = $1 AND "request" = $2"#,
    vec![name.into(), request.into(), state.as_str().into(), failure.into(), at.into()],
  )
  .await
  .map(drop)
}

/// Every voice whose files are still being fetched.
pub async fn fetching(db: &DatabaseConnection) -> Result<Vec<VoiceRow>, StoreError> {
  all(db, r#"SELECT * FROM "voices" WHERE "state" = 'fetching' ORDER BY "name""#, vec![])
    .await?
    .iter()
    .map(voice_row)
    .collect()
}

/// The names of an account's own voices.
pub async fn owned(db: &DatabaseConnection, owner: i64) -> Result<Vec<String>, StoreError> {
  all(
    db,
    r#"SELECT "name" FROM "voices" WHERE "owner" = $1 ORDER BY "name""#,
    vec![owner.into()],
  )
  .await?
  .iter()
  .map(|row| row.try_get("", "name").map_err(StoreError::from))
  .collect()
}

/// The row of an account's voice removed.
pub async fn remove(db: &DatabaseConnection, name: &str, owner: i64) -> Result<(), StoreError> {
  run(
    db,
    r#"DELETE FROM "voices" WHERE "name" = $1 AND "owner" = $2"#,
    vec![name.into(), owner.into()],
  )
  .await
  .map(drop)
}

/// Every voice the table holds, in name order.
pub async fn rows(db: &DatabaseConnection) -> Result<Vec<VoiceRow>, StoreError> {
  all(db, r#"SELECT * FROM "voices" ORDER BY "name""#, vec![])
    .await?
    .iter()
    .map(voice_row)
    .collect()
}

/// The voice of a name, or none where the table holds no such voice.
pub async fn voice(db: &DatabaseConnection, name: &str) -> Result<Option<VoiceRow>, StoreError> {
  one(db, r#"SELECT * FROM "voices" WHERE "name" = $1"#, vec![name.into()])
    .await?
    .as_ref()
    .map(voice_row)
    .transpose()
}

fn voice_name(row: &QueryResult) -> Result<VoiceName, StoreError> {
  let readings: String = row.try_get("", "readings")?;

  Ok(VoiceName {
    written: row.try_get("", "written")?,
    readings: serde_json::from_str(&readings)
      .map_err(|why| StoreError::unreadable(format!("a name's readings {why}")))?,
  })
}

/// How the table's names are said in each language.
pub async fn said_names(db: &DatabaseConnection) -> Result<Vec<VoiceName>, StoreError> {
  all(
    db,
    r#"SELECT "written"::text AS "written", jsonb_object_agg("language", "said")::text AS "readings"
       FROM "voice_name_readings" GROUP BY "written" ORDER BY "written""#,
    vec![],
  )
  .await?
  .iter()
  .map(voice_name)
  .collect()
}

/// The names of the table after `after` that hold a reading, in spelling order, at most `limit` of them.
pub async fn said_names_after(
  db: &DatabaseConnection,
  after: Option<&str>,
  limit: i64,
) -> Result<Vec<VoiceName>, StoreError> {
  all(
    db,
    r#"SELECT "written"::text AS "written", jsonb_object_agg("language", "said")::text AS "readings"
       FROM "voice_name_readings" WHERE $1::text IS NULL OR "written" > $1::citext
       GROUP BY "written" HAVING bool_or("said" <> '') ORDER BY "written" LIMIT $2"#,
    vec![after.map(str::to_owned).into(), limit.into()],
  )
  .await?
  .iter()
  .map(voice_name)
  .collect()
}

/// A spelling's readings written in place of the ones it had, under the spelling the table first had it; the row as it
/// stands.
pub async fn set_name(
  db: &DatabaseConnection,
  name: &VoiceName,
  now: i64,
) -> Result<VoiceName, StoreError> {
  let readings = serde_json::json!(name.readings).to_string();

  let row = one(
    db,
    r#"WITH gone AS (
         DELETE FROM "voice_name_readings" WHERE "written" = $1::citext AND NOT ($2::jsonb ? "language")
       )
       INSERT INTO "voice_name_readings" ("written", "language", "said", "set_at")
       SELECT coalesce((SELECT "written" FROM "voice_name_readings" WHERE "written" = $1::citext LIMIT 1), $1),
         "key", "value", $3
       FROM jsonb_each_text($2::jsonb)
       ON CONFLICT ("written", "language") DO UPDATE SET "said" = excluded."said", "set_at" = excluded."set_at"
       RETURNING "written"::text AS "written""#,
    vec![name.written.clone().into(), readings.into(), now.into()],
  )
  .await?
  .ok_or_else(|| StoreError("the voice's database: a name's readings were not written".to_owned()))?;

  Ok(VoiceName {
    written: row.try_get("", "written")?,
    readings: name.readings.clone(),
  })
}

/// A name taken off the table; false where no row had that spelling.
pub async fn remove_name(db: &DatabaseConnection, written: &str) -> Result<bool, StoreError> {
  Ok(
    run(
      db,
      r#"DELETE FROM "voice_name_readings" WHERE "written" = $1::citext"#,
      vec![written.into()],
    )
    .await?
      > 0,
  )
}

/// The voice node list, the voice's own placement in the order the card master placed it.
pub async fn node_names(db: &DatabaseConnection) -> Result<Vec<String>, StoreError> {
  all(db, r#"SELECT "name" FROM "voice_nodes" ORDER BY "position", "name""#, vec![])
    .await?
    .iter()
    .map(|row| row.try_get("", "name").map_err(StoreError::from))
    .collect()
}
