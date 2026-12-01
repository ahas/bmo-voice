//! The gate, as its `docs/api.md` states it (「Translations」): a voice's delivery instruction put into English
//! before the voice server's model reads it (`docs/boundary-api.md`, 「bmo-gate」). Nothing is refused for its
//! language: where the settings name no gate, the gate does not answer within the ceiling or answers anything but
//! a reading, the instruction goes on as written, and each outcome is told once in the journal.

use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::{Caller, UnitError};

/// The longest the gate is waited on for one text; its translator works through a queue.
pub const CEILING: Duration = Duration::from_secs(120);

/// The tag the gate takes for the language a model is asked in.
const ENGLISH: &str = "en";

/// The gate.
#[derive(Clone, Debug)]
pub struct Gate {
  caller: Caller,
}

#[derive(Deserialize)]
struct Readings {
  readings: Vec<Reading>,
}

#[derive(Deserialize)]
struct Reading {
  text: String,
  whole: bool,
}

impl Gate {
  /// The gate, called through `caller`.
  pub fn new(caller: Caller) -> Self {
    Self { caller }
  }

  // The gate's one reading of `text` into English, within the ceiling.
  async fn read(&self, text: &str) -> Result<Reading, UnitError> {
    let asked = self
      .caller
      .request(Method::POST, &["translations"])
      .json(&json!({ "language": ENGLISH, "originals": [text] }))
      .timeout(CEILING);
    let readings: Readings = self.caller.json(asked).await?;

    readings.readings.into_iter().next().ok_or_else(|| UnitError::Unreached {
      unit: "gate",
      why: "it answered no reading".to_owned(),
    })
  }
}

/// The text a model is handed for `text`: the text as written where every letter of it is Latin, else the gate's
/// English reading of it, or the text as written where no gate is named or the gate gave no reading. `what` names
/// the text in the journal.
pub async fn english(gate: Option<&Gate>, text: &str, what: &str) -> String {
  if latin(text) {
    return text.to_owned();
  }

  let Some(gate) = gate else {
    eprintln!("voice: {what} goes as written: the settings name no gate");

    return text.to_owned();
  };

  match gate.read(text).await {
    Ok(reading) if reading.whole => {
      eprintln!("voice: {what} was put into English by the gate");
      reading.text
    }
    Ok(reading) => {
      eprintln!("voice: {what} was put into English only in part by the gate");
      reading.text
    }
    Err(why) => {
      eprintln!("voice: {what} goes as written: {why}");
      text.to_owned()
    }
  }
}

/// Whether every letter of a text is Latin, so no model is handed it in another script.
pub fn latin(text: &str) -> bool {
  text.chars().filter(|letter| letter.is_alphabetic()).all(
    |letter| matches!(letter, 'a'..='z' | 'A'..='Z' | '\u{00c0}'..='\u{024f}' | '\u{1e00}'..='\u{1eff}'),
  )
}
