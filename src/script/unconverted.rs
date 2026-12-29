//! What a line's spoken words left unconverted or misread (docs/boundary-api.md, 「The spoken words」): a letter of a
//! script the voice's language does not write, a digit, a mark an address, a path, code or markup is written with,
//! a number of the written words they do not say, or a word of the written words they leave out or move. A language
//! with no reading rules is held to no letters and no written words, only to what no voice can read. It only finds;
//! nothing here mends a word, since the spoken words are a model's to write.

use std::sync::LazyLock;

use regex::Regex;

use super::dropped::{Dropped, dropped};
use super::numbers::{Misread, misread};
use super::plain::CODE_MARKS;
use super::reading::Language;
use super::spoken::holds_korean;
use super::words::Unfilled;

/// The marks an address, a path, code or markup is written with, which no spoken word holds.
const MARKS: &[char] = &[
  '/', '\\', '`', '*', '_', '#', '|', '<', '>', '[', ']', '{', '}', '~', '=', '^', '@', '$', '%', '&', '+',
];

// The wave dash written full width, which closes a spoken phrase in Japanese and Chinese.
const WAVE: char = '\u{FF5E}';

/// The characters of the private use area, which the script's own marks are written with.
const PRIVATE: std::ops::RangeInclusive<char> = '\u{E000}'..='\u{F8FF}';

/// Whether a character is a mark no word of a line's spoken words holds and no reading rule of the engine's says: one
/// an address, a path, code or markup is written with, or one of the script's own private marks. A letter and a
/// figure are not: what they are said as is the voice name table's and the reading rules' business.
pub(super) fn is_mark(character: char) -> bool {
  MARKS.contains(&character) || PRIVATE.contains(&character)
}

// A figure written as one: a decimal digit or another number sign. A numeral that is a letter is read as written.
static FIGURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{Nd}\p{No}]").expect("a figure"));

// A letter of a script other than the Latin alphabet, at which a part to be written out ends.
static OTHER_LETTER: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^[\p{Alphabetic}&&[^\p{Latin}]]$").expect("a letter of another script"));

/// Whether no voice can say a word as written: under the Korean rules, whatever the check finds in it; elsewhere an
/// address, a path, code or markup, or a letter the language's words never hold, and no figure.
pub(super) fn unsayable(word: &str, language: Language) -> bool {
  if language == Language::Ko {
    return unconverted(word, language).is_some();
  }

  word
    .chars()
    .any(|character| language.foreign_letter(character) || CODE_MARKS.contains(&narrow(character)))
}

// A full-width mark as its plain form, the wave dash kept.
fn narrow(character: char) -> char {
  match character {
    WAVE => character,
    '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(character) - 0xFEE0).unwrap_or(character),
    _ => character,
  }
}

// Whether a character cannot be read in a language with no reading rules: a figure, a mark in either of its widths, or
// a private mark.
fn unreadable(character: char) -> bool {
  is_mark(narrow(character)) || FIGURE.is_match(character.encode_utf8(&mut [0; 4]))
}

/// Every part of a line in a language with no reading rules that holds what a voice cannot read, each cut at white
/// space and at a letter of another script than the Latin, the sentence's own punctuation trimmed from its ends.
pub(super) fn unreadable_parts(text: &str) -> impl Iterator<Item = &str> {
  text
    .split(|character: char| {
      character.is_whitespace() || OTHER_LETTER.is_match(character.encode_utf8(&mut [0; 4]))
    })
    .map(|part| part.trim_matches(|character: char| !character.is_alphanumeric() && !unreadable(character)))
    .filter(|part| part.chars().any(unreadable))
}

/// Parts of a line named one by one.
pub fn quoted(parts: &[String]) -> String {
  parts.iter().map(|part| format!("\"{part}\"")).collect::<Vec<_>>().join(", ")
}

/// The first word of the spoken words that holds what a voice cannot say as written, and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unconverted {
  pub word: String,
  pub holds: &'static str,
}

impl std::fmt::Display for Unconverted {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    if self.word.is_empty() {
      return write!(f, "the spoken words hold {}", self.holds);
    }

    write!(f, "the spoken words hold the word \"{}\", which holds {}", self.word, self.holds)
  }
}

impl Language {
  /// Whether a letter belongs to a script this language's spoken words never hold.
  pub(super) fn foreign_letter(self, character: char) -> bool {
    match self {
      Self::Ko => character.is_ascii_alphabetic() || ('\u{FF21}'..='\u{FF5A}').contains(&character),
      Self::En => holds_korean(character.encode_utf8(&mut [0; 4])),
      Self::Other(_) => false,
    }
  }

  /// What the check calls a letter this language's spoken words never hold.
  fn foreign_letters(self) -> &'static str {
    match self {
      Self::Ko => "a Latin letter",
      Self::En => "a Hangul letter",
      Self::Other(_) => "a letter of another script",
    }
  }
}

// What one character holds that no spoken word may, if anything.
fn held(character: char, language: Language) -> Option<&'static str> {
  if language.foreign_letter(character) {
    Some(language.foreign_letters())
  } else if character.is_numeric() {
    Some("a digit")
  } else if MARKS.contains(&character) {
    Some("a mark an address, a path, code or markup is written with")
  } else if PRIVATE.contains(&character) {
    Some("a private mark no voice says")
  } else {
    None
  }
}

/// The first word of `spoken` that holds what the check finds, or none where every word can be said as it stands.
/// Spoken words with nothing in them fail as a whole.
pub fn unconverted(spoken: &str, language: Language) -> Option<Unconverted> {
  if spoken.trim().is_empty() {
    return Some(Unconverted {
      word: String::new(),
      holds: "nothing to say",
    });
  }

  if !language.has_rules() {
    return unreadable_parts(spoken).next().map(|part| Unconverted {
      word: part.to_owned(),
      holds: "what no voice reads as written",
    });
  }

  spoken.split_whitespace().find_map(|word| {
    word.chars().find_map(|character| held(character, language)).map(|holds| Unconverted {
      word: word.to_owned(),
      holds,
    })
  })
}

/// What the check found in a line's spoken words: a word holding what no spoken word may, a number of the written
/// words they do not say as it is written, or a word of the written words they leave out or move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
  Unconverted(Unconverted),
  Misread(Misread),
  Dropped(Dropped),
  /// Every part of a line in a language with no reading rules still not written out.
  Unwritten(Vec<String>),
}

impl std::fmt::Display for Finding {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Unconverted(found) => found.fmt(f),
      Self::Misread(Misread { written, said }) => write!(
        f,
        "the spoken words do not say the written \"{written}\" as it is written; its figures read {said}"
      ),
      Self::Dropped(Dropped { word }) => write!(
        f,
        "the spoken words leave out the written word \"{word}\" or say it out of its place; every word written in \
         the line's own letters is said as spelled, in its order"
      ),
      Self::Unwritten(parts) => write!(
        f,
        "the spoken words still hold what must be written out as it sounds: {}",
        quoted(parts)
      ),
    }
  }
}

/// The first thing the check finds in `spoken`, the spoken words of the written words `written`: a word left
/// unconverted first, then a number they do not say, then a word they leave out or move; none where the line can be
/// said as it stands. A template the check names a reading with that does not fill is an error, which is no finding.
pub fn found(written: &str, spoken: &str, language: Language) -> Result<Option<Finding>, Unfilled> {
  found_agreed(written, spoken, language, &[])
}

/// The first thing the check finds in `spoken` as `found` does, a Hangul spelling that an agreed reading of `agreed`
/// reads otherwise taken for a name, said as its reading or as written.
pub fn found_agreed(
  written: &str,
  spoken: &str,
  language: Language,
  agreed: &[(String, String)],
) -> Result<Option<Finding>, Unfilled> {
  if !language.has_rules() && !spoken.trim().is_empty() {
    let parts: Vec<String> = unreadable_parts(spoken).map(str::to_owned).collect();

    return Ok((!parts.is_empty()).then_some(Finding::Unwritten(parts)));
  }

  if let Some(found) = found_in_reading(written, spoken, language)? {
    return Ok(Some(found));
  }

  Ok(dropped(written, spoken, language, agreed).map(Finding::Dropped))
}

/// What the check finds in a name's reading as the spoken words of its spelling: a word left unconverted, then a
/// number it does not say. A reading may say the letters of its spelling otherwise, so no word is looked for.
pub fn found_in_reading(
  spelling: &str,
  said: &str,
  language: Language,
) -> Result<Option<Finding>, Unfilled> {
  if let Some(found) = unconverted(said, language) {
    return Ok(Some(Finding::Unconverted(found)));
  }

  Ok(misread(spelling, said, language)?.map(Finding::Misread))
}
