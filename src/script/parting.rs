//! Where the words of a written line part (`docs/voice-plan.md`, 「The mechanical conversion」): at white space, at
//! the brackets, quotation marks and dots of a sentence, and where Latin letters or an item number's mark are written
//! straight onto a Korean word. What is written as code, an address or a path is never parted inside.

use std::ops::Range;

use super::reading::is_latin_letter;
use super::spoken::{CODE_CLOSE, CODE_OPEN, is_syllable};
use super::unconverted::is_mark;

// Marks that keep the whole of what lies between two spaces together: code, an address or a path is written with them.
const WHOLE: &[char] = &['/', '\\', '`', '_', '=', '@', '<', '>', '{', '}', '|'];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
  Word,
  Space,
  Mark,
  // A square bracket of a pair no voice says.
  Unsaid,
}

/// A line's characters told apart into words and what parts them.
pub(super) struct Parted {
  parts: Vec<Part>,
  // Where a new word opens with nothing written between it and the one before.
  opens: Vec<bool>,
}

impl Parted {
  /// The line parted, nothing inside a span of `kept`, a spelling of the voice name table, taken apart but at its
  /// spaces.
  pub(super) fn of(characters: &[char], kept: &[Range<usize>]) -> Self {
    let whole = whole_chunks(characters);
    let inside = |at: usize| kept.iter().any(|span| span.contains(&at));
    let mut parts = characters
      .iter()
      .enumerate()
      .map(|(at, &character)| {
        if character.is_whitespace() {
          Part::Space
        } else if !whole[at] && !inside(at) && parts_words(characters, at) {
          Part::Mark
        } else {
          Part::Word
        }
      })
      .collect::<Vec<_>>();

    for (open, close) in bracket_pairs(characters) {
      let free = |at: usize| !whole[at] && !inside(at);

      if free(open)
        && free(close)
        && stands_apart(open.checked_sub(1).map(|at| characters[at]))
        && stands_apart(characters.get(close + 1).copied())
      {
        parts[open] = Part::Unsaid;
        parts[close] = Part::Unsaid;
      }
    }

    let opens = characters
      .iter()
      .enumerate()
      .map(|(at, &character)| {
        at > 0
          && !whole[at]
          && !kept.iter().any(|span| span.start < at && at < span.end)
          && is_syllable(characters[at - 1])
          && (is_latin_letter(character) || character == '#')
      })
      .collect();

    Self { parts, opens }
  }

  /// Every word of the line, in order.
  pub(super) fn words(&self) -> Vec<Range<usize>> {
    let mut words: Vec<Range<usize>> = vec![];

    for (at, _) in self.parts.iter().enumerate().filter(|(_, part)| **part == Part::Word) {
      match words.last_mut() {
        Some(word) if word.end == at && !self.opens[at] => word.end += 1,
        _ => words.push(at..at + 1),
      }
    }

    words
  }

  /// Where what reads on from `from` ends: the first mark that parts words there or after, or the line's end.
  pub(super) fn reach(&self, from: usize) -> usize {
    self.parts[from..]
      .iter()
      .position(|part| matches!(part, Part::Mark | Part::Unsaid))
      .map_or(self.parts.len(), |found| from + found)
  }

  /// Whether a character is one no voice says.
  pub(super) fn unsaid(&self, at: usize) -> bool {
    self.parts[at] == Part::Unsaid
  }
}

/// One word of a text, with what reads on after it.
pub(super) struct Piece<'a> {
  pub word: &'a str,
  /// Where the word begins in the text, in bytes.
  pub start: usize,
  /// Where what reads on from the word ends, in bytes.
  pub reach: usize,
}

/// Every word of a text, in order.
pub(super) fn pieces(text: &str) -> Vec<Piece<'_>> {
  let characters = text.chars().collect::<Vec<_>>();
  let bytes = text.char_indices().map(|(at, _)| at).chain([text.len()]).collect::<Vec<_>>();
  let parted = Parted::of(&characters, &[]);

  parted
    .words()
    .into_iter()
    .map(|word| Piece {
      word: &text[bytes[word.start]..bytes[word.end]],
      start: bytes[word.start],
      reach: bytes[parted.reach(word.end)],
    })
    .collect()
}

// Which characters stand in a chunk that is kept whole: one holding a mark of code, an address or a path, a call's
// empty brackets, or a part of a span the script marks as code.
fn whole_chunks(characters: &[char]) -> Vec<bool> {
  let mut whole = vec![false; characters.len()];
  let mut within_code = false;
  let mut start = 0;

  for chunk in characters.split_inclusive(|character| character.is_whitespace()) {
    let mut code = within_code
      || chunk.iter().any(|character| WHOLE.contains(character))
      || chunk.windows(2).any(|pair| pair == ['(', ')']);

    for &character in chunk {
      match character {
        CODE_OPEN => (within_code, code) = (true, true),
        CODE_CLOSE => (within_code, code) = (false, true),
        _ => {}
      }
    }

    whole[start..start + chunk.len()].fill(code);
    start += chunk.len();
  }

  whole
}

// Whether the character at `at` is a mark that parts the words on its two sides. An apostrophe or a dot between roman
// letters and figures is the word's, as is a comma between figures and a decimal point with no figure before it.
fn parts_words(characters: &[char], at: usize) -> bool {
  let before = at.checked_sub(1).map(|before| characters[before]);
  let after = characters.get(at + 1).copied();
  let between =
    |holds: fn(&char) -> bool| before.as_ref().is_some_and(holds) && after.as_ref().is_some_and(holds);

  match characters[at] {
    '(' | ')' | '\u{FF08}' | '\u{FF09}' | '"' | '\u{2018}' | '\u{201C}' | '\u{201D}' | '\u{300C}'
    | '\u{300D}' | '\u{300E}' | '\u{300F}' | '\u{B7}' => true,
    '\'' | '\u{2019}' => !between(char::is_ascii_alphanumeric),
    ',' => !between(char::is_ascii_digit),
    '.' => {
      let point =
        after.is_some_and(|next| next.is_ascii_digit()) && !before.is_some_and(char::is_alphabetic);

      !point && !between(char::is_ascii_alphanumeric)
    }
    _ => false,
  }
}

// Every square bracket of the line with the one that closes it.
fn bracket_pairs(characters: &[char]) -> Vec<(usize, usize)> {
  let mut open = vec![];
  let mut pairs = vec![];

  for (at, &character) in characters.iter().enumerate() {
    match character {
      '[' => open.push(at),
      ']' => pairs.extend(open.pop().map(|opened| (opened, at))),
      _ => {}
    }
  }

  pairs
}

// Whether what stands outside a square bracket leaves the bracket the sentence's: nothing, a Korean word, or a mark
// of the sentence, never the letters, figures or marks code is written with.
fn stands_apart(outside: Option<char>) -> bool {
  outside.is_none_or(|next| {
    is_syllable(next) || matches!(next, '[' | ']') || !(next.is_alphanumeric() || is_mark(next))
  })
}
