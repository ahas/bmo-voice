//! Lines that do not sound (`docs/boundary-api.md`, 「The clocks」): the wait for a line's first sound where a room or
//! a talk waits on it, since when such lines have not sounded, and why the latest one did not.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::StatusCode;
use chrono::{DateTime, Local, SecondsFormat};

use crate::context::Clocks;
use crate::speech::api::Unspoken;
use crate::speech::node;

/// Why a line with a card does not sound yet.
pub const NO_READER: &str = "the card is granted and the voice's reader does not stand yet";

#[derive(Debug, Default)]
struct Outage {
  since: Option<String>,
  reason: Option<String>,
}

/// The outage this process's lines are in, if any.
#[derive(Clone, Debug, Default)]
pub struct Away(Arc<Mutex<Outage>>);

/// A line with no first sound: one the room or the talk is told of in a sentence, or the speech API's own failure.
#[derive(Debug)]
pub enum Silence {
  Away(String),
  Failed(Unspoken),
}

impl Away {
  fn outage(&self) -> std::sync::MutexGuard<'_, Outage> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// What the latest line waits on.
  pub fn waits_on(&self, reason: &str) {
    self.outage().reason = Some(reason.to_owned());
  }

  fn sounded(&self) {
    *self.outage() = Outage::default();
  }

  // The sentence of a line asked at `asked` that did not sound, the outage starting then where none stands.
  fn missed(&self, asked: DateTime<Local>, what: &str, unexplained: &str) -> String {
    let mut outage = self.outage();
    let since = outage
      .since
      .get_or_insert_with(|| asked.to_rfc3339_opts(SecondsFormat::Secs, false))
      .clone();
    let reason = outage.reason.as_deref().unwrap_or(unexplained).trim_end_matches('.');

    format!("{what}; no line has sounded since {since}: {reason}")
  }

  /// A call for a line's first sound. With a `wait`, a call that runs past it is let go, and it or a 503 of the
  /// speech API answers the outage's sentence.
  pub async fn first_sound<T>(
    &self,
    clocks: &Clocks,
    wait: Option<Duration>,
    call: impl Future<Output = Result<T, Unspoken>>,
  ) -> Result<T, Silence> {
    let asked = Local::now();
    let answered = match wait {
      Some(wait) => clocks.within(wait, call).await.ok_or_else(|| {
        let what = format!("no sound came within {}", node::span(wait));

        Silence::Away(self.missed(asked, &what, "the speech API did not answer"))
      })?,
      None => call.await,
    };

    match answered {
      Ok(sound) => {
        self.sounded();

        Ok(sound)
      }
      Err(why) if wait.is_some() && why.status == Some(StatusCode::SERVICE_UNAVAILABLE) => {
        eprintln!("voice: a line found no reader: {why}");

        Err(Silence::Away(self.missed(asked, "the voice's reader made no sound", NO_READER)))
      }
      Err(why) => Err(Silence::Failed(why)),
    }
  }
}
