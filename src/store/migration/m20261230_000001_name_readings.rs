//! How each name is said in each language (`docs/store.md`, `voice_name_readings`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261230_000001_name_readings";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("name_readings.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration("a name's readings are not undone".into()))
  }
}
