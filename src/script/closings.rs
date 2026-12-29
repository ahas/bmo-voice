//! How each Korean sentence of a written text closes: the word it ends on, and whether that speaks politely.

use std::sync::LazyLock;

use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::laughter::Noises;
use super::sentences::sentences_of;
use super::spoken::{closes_politely, syllables, unfolded};

/// One Korean sentence's close.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Closing {
  /// The Korean letters of the sentence's last word.
  pub word: String,
  pub polite: bool,
}

// A sentence closed by an end mark written straight onto a Korean syllable, quotation marks aside. A heading, a list
// item or a tail with no mark is no sentence that says how the text speaks.
static CLOSED: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r#"[\p{Hangul}&&\p{Alphabetic}]["'\x{2019}\x{201D}]*[.!?~\x{2026}]+["'\x{2019}\x{201D}]*$"#)
    .expect("a closed sentence")
});

/// The closes of a text's Korean sentences, in order, its laughter and crying left out.
pub fn closings_of(text: &str, noises: &Noises) -> Vec<Closing> {
  noises
    .stripped(&unfolded(text))
    .line
    .lines()
    .flat_map(sentences_of)
    .filter(|sentence| CLOSED.is_match(sentence))
    .filter_map(|sentence| {
      let word: String = syllables(sentence.split_whitespace().next_back()?).collect();
      let polite = closes_politely(&word);

      Some(Closing { word, polite })
    })
    .collect()
}
