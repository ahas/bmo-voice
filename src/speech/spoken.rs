//! A line's spoken words where its caller gave none (`docs/boundary-api.md`, 「How the engine derives the spoken
//! words」): the mechanical conversion (`docs/voice-plan.md`, 「The mechanical conversion」), run with the whole voice
//! name table read for the line, gives the words the voice is handed as they stand. No model is asked: what the
//! conversion left in its own letters and what the check finds in the converted words are kept with the line's record,
//! and the line is spoken all the same, except in a language with no reading rules. A line whose name table does not answer is converted again, asked again the way
//! the policy paces it.

use crate::context::Context;
use crate::script::convert::{self, Converted, Rule};
use crate::script::laughter::Noises;
use crate::script::reading::Language;
use crate::script::unconverted::{Finding, found, quoted};
use crate::script::words::Unfilled;
use crate::store::voices;

/// How a line stands while its name table is asked again.
pub const CONVERTING: &str = "the line's words are being converted";

/// The most characters of spoken words a line holds, a caller's and a converted one's alike (docs/boundary-api.md,
/// 「Syntheses」): the line a voice server is handed whole.
pub const MOST_SPOKEN: usize = 30_000;

/// What the mechanical conversion gave for a line, its rows read from the table for it
/// (`docs/voice-plan.md`, 「The mechanical conversion」). The one place a road asks what a line's words are said as. A
/// table that will not answer is answered so, and the line is asked again as every other wait is; a template of the
/// language's data file that does not fill is answered as its own failure, which no asking again mends.
pub async fn converted(
  context: &Context,
  language: Language,
  text: &str,
  noises: &Noises,
) -> Result<Converted, NotConverted> {
  let names = if language.has_rules() {
    voices::said_names(&context.db)
      .await
      .map_err(|why| NotConverted::Table(format!("the voice name table was not read: {why}")))?
  } else {
    vec![]
  };

  convert::convert(text, language, &names, noises).map_err(NotConverted::Unfilled)
}

/// Why a line was not converted.
pub enum NotConverted {
  /// The voice name table did not answer.
  Table(String),
  /// A template of the language's data file does not fill.
  Unfilled(Unfilled),
}

/// A line's conversion asked until it gives, the name table read again after each wait the policy sets, the first wait
/// doubled after each try that failed up to the longest, until the policy's count of tries is spent. `told` is handed
/// an English sentence each time the line waits.
pub async fn converted_again(
  context: &Context,
  language: Language,
  text: &str,
  noises: &Noises,
  told: &mut (dyn FnMut(&str) + Send),
) -> Result<Converted, String> {
  let pacing = context.clocks.names;
  let mut tried = 0;

  loop {
    tried += 1;

    let why = match converted(context, language, text, noises).await {
      Ok(made) => return Ok(made),
      Err(NotConverted::Unfilled(why)) => {
        return Err(format!("the spoken words could not be converted: {why}"));
      }
      Err(NotConverted::Table(why)) => why,
    };

    if tried >= pacing.tries {
      return Err(format!("the spoken words could not be converted after {tried} tries: {why}"));
    }

    let wait = pacing.wait_after(tried);

    told(&format!("{why}; try {tried} of {}, asked again in {} s", pacing.tries, wait.as_secs()));
    context.clocks.until(context.clocks.now() + wait).await;
  }
}

/// The words the voice is handed for a line whose caller gave none, and what the check found in them.
#[derive(Debug)]
pub struct Mechanical {
  pub words: String,
  pub found: Option<Finding>,
}

/// Why a line's converted words are not spoken.
#[derive(Debug)]
pub enum Unspeakable {
  /// The line held only laughter or crying, so nothing of it is said.
  NothingSaid,
  /// They run past [`MOST_SPOKEN`] characters.
  TooLong,
  /// A template the check names a reading with does not fill.
  Unfilled(Unfilled),
  /// The language has no reading rules and the line holds what must be written out.
  SpokenNeeded(SpokenNeeded),
}

/// The parts of a line its caller must write out, in a language with no reading rules.
#[derive(Debug)]
pub struct SpokenNeeded {
  pub language: Language,
  pub parts: Vec<String>,
}

impl std::fmt::Display for SpokenNeeded {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let (language, asked) = match self.language.named_code() {
      Some(code) => (format!("the language {code} has"), ""),
      None => ("the line's language was not named and has".to_owned(), "name it in language and "),
    };

    write!(
      f,
      "{language} no reading rules, and the line holds what must be written out: {}; {asked}write the whole line in \
       spoken as it sounds in that language",
      quoted(&self.parts)
    )
  }
}

/// A line's converted words, white space around them trimmed, as the voice is handed them (`docs/boundary-api.md`,
/// 「The spoken words」), with the first thing the check finds in them: a word left in another language's letters is
/// found and still spoken.
pub fn mechanical(conversion: &Converted, language: Language) -> Result<Mechanical, Unspeakable> {
  let words = conversion.line.trim();

  if !words.contains(char::is_alphanumeric)
    && conversion.changed.iter().any(|change| change.rule == Rule::Laughter)
  {
    return Err(Unspeakable::NothingSaid);
  }

  if words.chars().count() > MOST_SPOKEN {
    return Err(Unspeakable::TooLong);
  }

  if !language.has_rules() && !conversion.left.is_empty() {
    return Err(Unspeakable::SpokenNeeded(SpokenNeeded {
      language,
      parts: conversion.left.iter().map(|left| left.written.clone()).collect(),
    }));
  }

  let found = found(&conversion.line, words, language).map_err(Unspeakable::Unfilled)?;

  Ok(Mechanical {
    words: words.to_owned(),
    found,
  })
}
