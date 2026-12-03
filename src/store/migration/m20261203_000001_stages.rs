//! What each stage of a line gave, kept with the synthesis row (`docs/store.md`, `voice_syntheses`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261203_000001_stages";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("stages.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration("the record of the stages is not undone; its rows are kept".into()))
  }
}
