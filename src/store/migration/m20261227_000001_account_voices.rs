//! The voices an account keeps, with the files fetched for each (`docs/store.md`, `voices`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261227_000001_account_voices";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("account_voices.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration("the accounts' voices are not undone".into()))
  }
}
