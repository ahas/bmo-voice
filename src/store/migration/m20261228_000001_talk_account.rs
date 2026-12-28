//! The account whose live talk a briefing was said in (`docs/store.md`, `voice_briefings`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261228_000001_talk_account";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("talk_account.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration("a briefing's talk account is not undone".into()))
  }
}
