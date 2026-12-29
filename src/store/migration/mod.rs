//! The migrations that make the store's tables, from the 1.0.0 baseline (docs/store.md, 「The migrations」).
//! The record of what ran is a table of the store's own, so the store may share a database with another
//! service's tables without either's record standing in the other's way.

mod m20261124_000001_baseline;
mod m20261203_000001_stages;
mod m20261218_000001_name_seeds;
mod m20261219_000001_sounding;
mod m20261221_000001_voice_prints;
mod m20261221_000002_print_counts;
mod m20261222_000001_hearing_corrections;
mod m20261222_000002_speech_services;
mod m20261223_000001_briefing_service;
mod m20261227_000001_account_voices;
mod m20261228_000001_talk_account;
mod m20261230_000001_name_readings;

use sea_orm::DatabaseConnection;
use sea_orm_migration::prelude::*;

/// The table the store's migrations keep the record of what ran in.
pub const MIGRATIONS_TABLE: &str = "voice_migrations";

/// The migration that makes the schema whole.
pub const BASELINE: &str = m20261124_000001_baseline::NAME;

/// The migration that keeps what each stage of a line gave with the synthesis it was spoken from.
pub const STAGES: &str = m20261203_000001_stages::NAME;

/// The migration that keeps which seed names a table was given.
pub const NAME_SEEDS: &str = m20261218_000001_name_seeds::NAME;

/// The migration that keeps when a synthesis's first sound stood and what its stages took.
pub const SOUNDING: &str = m20261219_000001_sounding::NAME;

/// The migration that keeps the sealed voice prints of the people who consented.
pub const VOICE_PRINTS: &str = m20261221_000001_voice_prints::NAME;

/// The migration that keeps how many utterances a voice print is the sum of.
pub const PRINT_COUNTS: &str = m20261221_000002_print_counts::NAME;

/// The migration that keeps the words the transcriber mishears and what was said.
pub const HEARING_CORRECTIONS: &str = m20261222_000001_hearing_corrections::NAME;

/// The migration that keeps the registered hearing and speech services.
pub const SPEECH_SERVICES: &str = m20261222_000002_speech_services::NAME;

/// The migration that keeps the registered speech service a line was asked of.
pub const BRIEFING_SERVICE: &str = m20261223_000001_briefing_service::NAME;

/// The migration that keeps the voices an account keeps of its own.
pub const ACCOUNT_VOICES: &str = m20261227_000001_account_voices::NAME;

/// The migration that keeps the account whose live talk a briefing was said in.
pub const TALK_ACCOUNT: &str = m20261228_000001_talk_account::NAME;

/// The migration that keeps how each name is said in each language.
pub const NAME_READINGS: &str = m20261230_000001_name_readings::NAME;

/// The record an install from before 1.0.0 holds once every migration of its last release ran. Its schema
/// is the baseline's.
pub const BEFORE: [&str; 9] = [
  "m20261019_000001_tables",
  "m20261020_000001_speech",
  "m20261026_000001_briefings",
  "m20261101_000001_spoken",
  "m20261101_000002_language",
  "m20261102_000001_key",
  "m20261113_000001_failure",
  "m20261114_000001_failure_kept",
  "m20261123_000001_asked_by",
];

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
  fn migrations() -> Vec<Box<dyn MigrationTrait>> {
    vec![
      Box::new(m20261124_000001_baseline::Migration),
      Box::new(m20261203_000001_stages::Migration),
      Box::new(m20261218_000001_name_seeds::Migration),
      Box::new(m20261219_000001_sounding::Migration),
      Box::new(m20261221_000001_voice_prints::Migration),
      Box::new(m20261221_000002_print_counts::Migration),
      Box::new(m20261222_000001_hearing_corrections::Migration),
      Box::new(m20261222_000002_speech_services::Migration),
      Box::new(m20261223_000001_briefing_service::Migration),
      Box::new(m20261227_000001_account_voices::Migration),
      Box::new(m20261228_000001_talk_account::Migration),
      Box::new(m20261230_000001_name_readings::Migration),
    ]
  }

  fn migration_table_name() -> DynIden {
    Alias::new(MIGRATIONS_TABLE).into_iden()
  }
}

/// The migrations run, the baseline first. A database whose record names every migration of the last
/// release before 1.0.0, and nothing else, has that record rewritten to name the baseline alone, touching no
/// table and no row; one whose record names only part of them is refused.
pub async fn up(db: &DatabaseConnection) -> Result<(), DbErr> {
  bmo_app_store::adopt(db, MIGRATIONS_TABLE, &BEFORE, BASELINE).await?;
  Migrator::up(db, None).await
}
