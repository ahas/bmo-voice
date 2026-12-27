//! Laughter and crying written out in a line, taken out of what a voice says (`docs/voice-plan.md`, 「Written
//! laughter and crying」).

use std::cmp::Reverse;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::spoken::is_syllable;

/// What a voice that laughs is handed for a line of laughter alone (`docs/voice-plan.md`, 「Written laughter and
/// crying」). A line's own words never hold it: it is taken out of them as laughter is.
pub const LAUGH: &str = "\u{E020}";

// The fewest times a unit stands in a word that is nothing but that unit repeated.
const REPEATS: usize = 3;

// The most letters such a unit holds.
const MOST_UNIT: usize = 3;

// A word as the shape rule reads one: what white space and the punctuation of no ASCII text part.
static WORD: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"(?:[^\s\p{P}]|[\p{P}&&[[:ascii:]]])+").expect("the pattern is a constant"));

// A letter of a script that writes its words with nothing between them.
static UNSPACED: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(
    r"[\p{scx=Han}\p{scx=Hiragana}\p{scx=Katakana}\p{scx=Thai}\p{scx=Lao}\p{scx=Khmer}\p{scx=Myanmar}]",
  )
  .expect("the pattern is a constant")
});

/// Which words of a line are its laughter and crying.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Noises {
  /// Its author named none, so only what has the shape of them is.
  #[default]
  Shaped,
  /// The words its author named, as written, and no others.
  Named(Vec<String>),
}

impl Noises {
  /// What a request's `laughs` and `cries` say: either one given, empty even, names every such word of the line.
  pub fn of(laughs: Option<&[String]>, cries: Option<&[String]>) -> Self {
    match (laughs, cries) {
      (None, None) => Self::Shaped,
      _ => Self::Named(laughs.into_iter().chain(cries).flatten().cloned().collect()),
    }
  }

  /// A line with its laughter and crying taken out, what stood around them tidied; a line that holds none is given
  /// back as it is.
  pub fn stripped(&self, line: &str) -> Stripped {
    let characters: Vec<char> = line.chars().collect();
    let mut found = match self {
      Self::Shaped => shaped(line, &characters),
      Self::Named(words) => named(words, &characters),
    };
    found.extend(
      characters
        .iter()
        .enumerate()
        .filter(|(_, character)| LAUGH.contains(**character))
        .map(|(at, _)| at..at + 1),
    );
    found.sort_by_key(|range| range.start);

    let mut left: Vec<Option<char>> = characters.iter().copied().map(Some).collect();

    if !found.is_empty() {
      cut(&characters, &found, &mut left);
    }

    let removed = found
      .iter()
      .map(|range| Removed {
        written: characters[range.clone()].iter().collect(),
        at: left[..range.start].iter().flatten().count(),
      })
      .collect();

    Stripped {
      line: left.iter().flatten().collect(),
      removed,
      left,
    }
  }
}

/// One laugh or cry taken out of a line: as it was written, and after how many characters of what is left it stood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
  pub written: String,
  pub at: usize,
}

/// A line without its laughter and crying.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stripped {
  pub line: String,
  pub removed: Vec<Removed>,
  left: Vec<Option<char>>,
}

impl Stripped {
  /// Whether something was taken out and nothing a voice would say is left.
  pub fn silent(&self) -> bool {
    !self.removed.is_empty() && !self.line.contains(char::is_alphanumeric)
  }

  /// Where the place after the first `at` characters of the line as it was stands in the line as it is now.
  pub fn moved(&self, at: usize) -> usize {
    self.left.iter().take(at).flatten().count()
  }
}

fn is_jamo(character: char) -> bool {
  ('ㄱ'..='ㅣ').contains(&character)
}

// Whether two characters side by side are one word's: two Korean syllables, or two letters or figures of a script
// that parts its words with spaces.
fn joined(before: char, after: char) -> bool {
  let spaced = |character: char| {
    character.is_alphanumeric()
      && !is_syllable(character)
      && !is_jamo(character)
      && !UNSPACED.is_match(character.encode_utf8(&mut [0; 4]))
  };

  is_syllable(before) && is_syllable(after) || spaced(before) && spaced(after)
}

fn overlaps(found: &[Range<usize>], range: &Range<usize>) -> bool {
  found.iter().any(|held| held.start < range.end && range.start < held.end)
}

// Every place a named word stands on its own, the longest words first. A run of one Korean letter is taken whole,
// however many of it the author named.
fn named(words: &[String], characters: &[char]) -> Vec<Range<usize>> {
  let mut words: Vec<Vec<char>> = words
    .iter()
    .map(|word| word.trim().chars().collect())
    .filter(|word: &Vec<char>| !word.is_empty())
    .collect();
  words.sort_by_key(|word| Reverse(word.len()));

  let mut found = vec![];

  for word in &words {
    for (start, window) in characters.windows(word.len()).enumerate() {
      if window != word.as_slice() {
        continue;
      }

      let mut range = start..start + word.len();

      while range.start > 0
        && is_jamo(characters[range.start])
        && characters[range.start - 1] == characters[range.start]
      {
        range.start -= 1;
      }

      while range.end < characters.len()
        && is_jamo(characters[range.end - 1])
        && characters[range.end] == characters[range.end - 1]
      {
        range.end += 1;
      }

      let inside = range.start > 0 && joined(characters[range.start - 1], characters[range.start])
        || range.end < characters.len() && joined(characters[range.end - 1], characters[range.end]);

      if !inside && !overlaps(&found, &range) {
        found.push(range);
      }
    }
  }

  found
}

// A run of one Korean letter, and a word of letters, not all capitals, that is one short unit over and over.
fn shaped(line: &str, characters: &[char]) -> Vec<Range<usize>> {
  let mut found = vec![];
  let mut start = 0;

  for run in characters.chunk_by(|before, after| before == after) {
    if run.len() > 1 && is_jamo(run[0]) {
      found.push(start..start + run.len());
    }

    start += run.len();
  }

  for word in WORD.find_iter(line) {
    let core = word.as_str().trim_matches(|sign: char| !sign.is_alphanumeric());

    if !repeats(core) {
      continue;
    }

    let lead = word.as_str().find(core).unwrap_or_default();
    let start = line[..word.start() + lead].chars().count();
    let range = start..start + core.chars().count();

    if !overlaps(&found, &range) {
      found.push(range);
    }
  }

  found
}

fn repeats(word: &str) -> bool {
  if !word.chars().all(char::is_alphabetic) || word.chars().all(char::is_uppercase) {
    return false;
  }

  let letters: Vec<char> = word.to_lowercase().chars().collect();

  (1..=MOST_UNIT).any(|unit| {
    letters.len() >= unit * REPEATS
      && letters.len().is_multiple_of(unit)
      && letters.chunks(unit).all(|chunk| chunk == &letters[..unit])
  })
}

// Where each sentence of the line stands, the white space after it its own.
fn sentences(characters: &[char]) -> Vec<Range<usize>> {
  let mut sentences = vec![];
  let mut start = 0;
  let mut ended = false;

  for (at, &character) in characters.iter().enumerate() {
    if ended && !character.is_whitespace() {
      sentences.push(start..at);
      start = at;
      ended = false;
    }

    let next_parts = characters.get(at + 1).is_none_or(|next| next.is_whitespace());

    ended |=
      character == '\n' || matches!(character, '。' | '！' | '？') || is_end(character) && next_parts;
  }

  sentences.push(start..characters.len());

  sentences
}

fn is_end(character: char) -> bool {
  matches!(character, '.' | '!' | '?' | '。' | '！' | '？' | '…')
}

fn is_comma(character: char) -> bool {
  matches!(character, ',' | ';' | '，' | '、' | '；')
}

fn pairs(open: char, close: char) -> bool {
  matches!(
    (open, close),
    ('(', ')')
      | ('[', ']')
      | ('{', '}')
      | ('（', '）')
      | ('「', '」')
      | ('“', '”')
      | ('‘', '’')
      | ('"', '"')
  )
}

// The laughter and crying at `found` taken out of `left`, sentence by sentence: a sentence left with no letter or
// figure goes whole, and elsewhere the spaces, commas and brackets that held what went are tidied.
fn cut(characters: &[char], found: &[Range<usize>], left: &mut [Option<char>]) {
  for range in found {
    left[range.clone()].fill(None);
  }

  let mut dropped_last = false;

  for sentence in sentences(characters) {
    let held: Vec<&Range<usize>> = found.iter().filter(|range| sentence.contains(&range.start)).collect();
    let says = left[sentence.clone()].iter().flatten().any(|character| character.is_alphanumeric());
    dropped_last = !held.is_empty() && !says;

    if dropped_last {
      left[sentence].fill(None);
      continue;
    }

    for range in held {
      tidy(&sentence, range, left);
    }
  }

  if dropped_last {
    for place in left.iter_mut().rev() {
      match place {
        Some(character) if character.is_whitespace() => *place = None,
        Some(_) => break,
        None => {}
      }
    }
  }
}

fn before(left: &[Option<char>], sentence: &Range<usize>, at: usize) -> Option<(usize, char)> {
  (sentence.start..at).rev().find_map(|at| left[at].map(|character| (at, character)))
}

fn after(left: &[Option<char>], sentence: &Range<usize>, at: usize) -> Option<(usize, char)> {
  (at..sentence.end).find_map(|at| left[at].map(|character| (at, character)))
}

fn said_before(left: &[Option<char>], sentence: &Range<usize>, at: usize) -> Option<(usize, char)> {
  (sentence.start..at)
    .rev()
    .find_map(|at| left[at].filter(|character| !character.is_whitespace()).map(|character| (at, character)))
}

fn tidy(sentence: &Range<usize>, range: &Range<usize>, left: &mut [Option<char>]) {
  if let Some((open, opening)) = before(left, sentence, range.start)
    && let Some((close, closing)) = after(left, sentence, range.end)
    && pairs(opening, closing)
  {
    left[open] = None;
    left[close] = None;
  }

  if said_before(left, sentence, range.start).is_none() {
    while let Some((at, character)) = after(left, sentence, range.end)
      && (character.is_whitespace() || is_comma(character))
    {
      left[at] = None;
    }

    return;
  }

  let next = after(left, sentence, range.end);

  if next.is_none_or(|(_, next)| next.is_whitespace() || is_end(next) || is_comma(next)) {
    while let Some((at, character)) = before(left, sentence, range.start)
      && character.is_whitespace()
    {
      left[at] = None;
    }

    let closes = (range.end..sentence.end)
      .find_map(|at| left[at].filter(|character| !character.is_whitespace()))
      .is_none_or(|next| is_end(next) || is_comma(next));

    if closes
      && let Some((at, character)) = said_before(left, sentence, range.start)
      && is_comma(character)
    {
      left[at] = None;
    }
  } else if let (Some((_, last)), Some((_, next))) = (before(left, sentence, range.start), next)
    && joined(last, next)
  {
    left[range.start] = Some(' ');
  }
}
