//! `GET /live-talks`: the talks standing and where their lines are heard.

use axum::Json;
use axum::extract::State;

use super::Served;
use crate::wire::LiveTalks;

/// `GET /live-talks`.
pub(super) async fn live_talks(State(served): State<Served>) -> Json<LiveTalks> {
  Json(served.context.heard.standing(&served.events).await)
}
