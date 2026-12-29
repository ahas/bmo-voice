//! A script cut into its sentences. `synth/reading.py` holds the same rule for full stops in the lines a speech
//! server reads.

use std::sync::LazyLock;

use regex::Regex;

// The marks that may open a word, before its first letter.
const OPENING: &[char] = &['"', '\'', '“', '‘', '(', '[', '{'];

static END_MARK: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"[\p{Sentence_Terminal}…]").expect("the pattern is a constant"));

/// A script's sentences: the text cut after each Unicode sentence end mark or ellipsis that closes a sentence, its own
/// marks kept. A mark inside a figure or an address closes nothing, nor does a full stop the sentence carries on from.
pub fn sentences_of(script: &str) -> Vec<String> {
  let mut sentences = Vec::new();
  let mut start = 0;

  for mark in END_MARK.find_iter(script) {
    let (said, rest) = (&script[start..mark.end()], &script[mark.end()..]);

    if (rest.is_empty() || rest.starts_with(char::is_whitespace)) && !goes_on(said, rest) {
      sentences.push(said.trim().to_owned());
      start = mark.end();
    }
  }

  let last = script[start..].trim();

  if !last.is_empty() {
    sentences.push(last.to_owned());
  }

  sentences
}

// Whether the words said so far end on a full stop the rest carries on from: one after a letter with a case, followed by
// a small letter, or by a capital where the letter stands alone as an initial or a short form does. A line break always
// ends the sentence.
fn goes_on(said: &str, rest: &str) -> bool {
  let Some(stem) = said.strip_suffix('.') else {
    return false;
  };
  let following = rest.trim_start();

  if rest[..rest.len() - following.len()].contains('\n') {
    return false;
  }

  let word = stem.split_whitespace().next_back().unwrap_or_default().trim_start_matches(OPENING);
  let letters = word.rsplit('.').next().unwrap_or_default();
  let next = following.trim_start_matches(OPENING).chars().next();

  letters.chars().next_back().is_some_and(cased)
    && next.is_some_and(|next| next.is_lowercase() || letters.chars().count() == 1 && cased(next))
}

fn cased(letter: char) -> bool {
  letter.is_lowercase() || letter.is_uppercase()
}
