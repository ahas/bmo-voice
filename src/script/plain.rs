//! The reading of a line that holds for every language: the
//! names its language agrees, the words the language's settings put in for others, and every number said in the
//! language's words by ICU. No rule here knows a language by name.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::LazyLock;

use bmo_text::js;
use regex::Regex;

use super::convert::{self, Change, Converted, Rule};
use super::laughter::Noises;
use super::reading::{Language, VoiceName, places};
use super::spelling::Spelling;
use super::words::Unfilled;
use crate::languages::{Languages, Replacement};

// The marks an address, a path or code is written with beside its letters.
pub(super) const CODE_MARKS: &[char] =
  &['/', '\\', '@', '_', '=', '<', '>', '{', '}', '[', ']', '|', '^', '*', '`'];

// The marks that join the figures of a time, a date, a range or a version, which are not said.
const JOINERS: &[char] = &[
  ':', '-', '/', '.', ',', '~', '\'', '\u{2013}', '\u{2019}', '\u{FF0D}', '\u{FF0E}', '\u{FF0F}',
  '\u{FF1A}',
];

const PERCENT_SIGNS: &[char] = &['%', '\u{FF05}', '\u{066A}'];

// The decimal point and the thousands mark written beside Arabic digits.
const ARABIC_DECIMAL: char = '\u{066B}';
const ARABIC_GROUPING: char = '\u{066C}';

// The no-break spaces a language that groups with a space may write.
const GROUP_SPACES: [char; 2] = ['\u{A0}', '\u{202F}'];

// The most figures of a whole number said as one; a longer one is said figure by figure.
const MOST_FIGURES: usize = 15;

// A letter of an alphabet written with spaces between its words, which a number said beside it is parted from.
static SPACED_LETTER: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"^[\p{Latin}\p{Greek}\p{Cyrillic}&&\p{Alphabetic}]$").expect("a letter of a spaced alphabet")
});

static LATIN_LETTER: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^[\p{Latin}&&\p{Alphabetic}]$").expect("a Latin letter"));

static CURRENCY_SIGN: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^\p{Currency_Symbol}$").expect("a currency sign"));

fn matches(pattern: &Regex, character: char) -> bool {
  pattern.is_match(character.encode_utf8(&mut [0; 4]))
}

// Which characters of a line stand in an address, a path or code, which is left as written: a run parted by white
// space and by letters of other alphabets than the Latin, holding a Latin letter and a mark of those.
fn kept(characters: &[char]) -> Vec<bool> {
  let parts = |character: char| {
    character.is_whitespace() || character.is_alphabetic() && !matches(&LATIN_LETTER, character)
  };
  let mut kept = vec![false; characters.len()];
  let mut at = 0;

  while at < characters.len() {
    let length = characters[at..].iter().take_while(|&&character| !parts(character)).count();
    let run = &characters[at..at + length];

    if run.iter().any(|&character| matches(&LATIN_LETTER, character))
      && run.iter().any(|character| CODE_MARKS.contains(character))
    {
      kept[at..at + length].fill(true);
    }

    at += length.max(1);
  }

  kept
}

// The line with each place a spelling of `said` stands whole, outside what is left as written, given what is said.
fn put_in(line: &str, said: &BTreeMap<&str, &str>, changed: &mut Vec<Change>) -> String {
  let characters = js::chars(line);
  let kept = kept(&characters);
  let mut out = String::new();
  let mut at = 0;

  for found in places(line, said.keys().copied()) {
    let Some(&words) = said.get(found.spelling).filter(|_| !kept[found.at]) else {
      continue;
    };

    out.extend(&characters[at..found.at]);
    out.push_str(words);
    at = found.at + found.len;
    changed.push(Change {
      written: js::text(&characters[found.at..at]),
      said: words.to_owned(),
      rule: Rule::Name,
    });
  }

  out.extend(&characters[at..]);
  out
}

/// The line with each name said as `names` agree it, a spelling to what is said in its place.
pub fn named(line: &str, names: &BTreeMap<&str, &str>, changed: &mut Vec<Change>) -> String {
  put_in(line, names, changed)
}

/// The line with each of `replacements` put in for what it replaces, one after another in their order.
pub fn replaced(line: &str, replacements: &[Replacement], changed: &mut Vec<Change>) -> String {
  replacements.iter().fold(line.to_owned(), |line, replacement| {
    let one = BTreeMap::from([(replacement.written.as_str(), replacement.said.as_str())]);

    put_in(&line, &one, changed)
  })
}

// One number of a line: its figures in ASCII, and where it stands.
struct Number {
  decimal: String,
  at: Range<usize>,
}

struct Figures<'a> {
  spelling: &'a Spelling,
  language: &'a str,
  characters: Vec<char>,
  decimal: Vec<char>,
  grouping: Vec<char>,
}

impl<'a> Figures<'a> {
  fn of(line: &str, language: &'a str, spelling: &'a Spelling) -> Option<Self> {
    let separators = spelling.separators(language)?;
    let decimal = separators.decimal.chars().chain([ARABIC_DECIMAL]).collect();
    let mut grouping: Vec<char> = separators.grouping.chars().chain([ARABIC_GROUPING]).collect();

    if grouping.iter().any(|mark| GROUP_SPACES.contains(mark)) {
      grouping.extend(GROUP_SPACES);
    }

    Some(Self {
      spelling,
      language,
      characters: line.chars().collect(),
      decimal,
      grouping,
    })
  }

  fn digit(&self, at: usize) -> Option<u32> {
    self.characters.get(at).and_then(|&character| self.spelling.digit(character))
  }

  // The runs of figures from `start` that single marks join, each as where it stands.
  fn cluster(&self, start: usize) -> Vec<Range<usize>> {
    let mut runs = vec![];
    let mut at = start;

    loop {
      let begins = at;

      while self.digit(at).is_some() {
        at += 1;
      }

      runs.push(begins..at);

      let joins = self.characters.get(at).is_some_and(|mark| {
        JOINERS.contains(mark) || self.decimal.contains(mark) || self.grouping.contains(mark)
      });

      if !joins || self.digit(at + 1).is_none() {
        return runs;
      }

      at += 1;
    }
  }

  fn ascii(&self, at: Range<usize>) -> String {
    at.filter_map(|at| self.digit(at))
      .filter_map(|digit| char::from_digit(digit, 10))
      .collect()
  }

  // The runs read as one number with its thousands marks and its decimal point, where they are written as one.
  fn one_number(&self, runs: &[Range<usize>]) -> Option<String> {
    let mark_before = |run: &Range<usize>| self.characters[run.start - 1];
    let (first, rest) = runs.split_first()?;
    let pointed = rest.last().is_some_and(|run| self.decimal.contains(&mark_before(run)));
    let groups = &rest[..rest.len() - usize::from(pointed)];

    if !groups.iter().all(|run| self.grouping.contains(&mark_before(run))) {
      return None;
    }

    // Thousands stand in threes; lakhs and crores in twos before the last three.
    if let Some((last, middle)) = groups.split_last() {
      let threes = first.len() <= 3 && middle.iter().all(|run| run.len() == 3);
      let twos = first.len() <= 2 && middle.iter().all(|run| run.len() == 2);

      if last.len() != 3 || !(threes || twos) || self.digit(first.start) == Some(0) {
        return None;
      }
    }

    let mut decimal = self.ascii(first.clone());

    decimal.extend(groups.iter().map(|run| self.ascii(run.clone())));

    if let Some(part) = rest.last().filter(|_| pointed) {
      decimal.push('.');
      decimal.push_str(&self.ascii(part.clone()));
    }

    Some(decimal)
  }

  // The numbers of a cluster: parted at every joining mark, each part one number where it is written as one and each
  // of its runs a number of its own otherwise.
  fn numbers(&self, runs: &[Range<usize>]) -> Vec<Number> {
    let joined = |run: &Range<usize>| {
      let mark = self.characters[run.start - 1];

      !self.decimal.contains(&mark) && !self.grouping.contains(&mark)
    };
    let mut parts: Vec<Vec<Range<usize>>> = vec![];

    for (at, run) in runs.iter().enumerate() {
      match parts.last_mut() {
        Some(part) if at > 0 && !joined(run) => part.push(run.clone()),
        _ => parts.push(vec![run.clone()]),
      }
    }

    parts
      .into_iter()
      .flat_map(|part| match self.one_number(&part) {
        Some(decimal) => vec![Number {
          decimal,
          at: part[0].start..part[part.len() - 1].end,
        }],
        None => part
          .into_iter()
          .map(|run| Number {
            decimal: self.ascii(run.clone()),
            at: run,
          })
          .collect(),
      })
      .collect()
  }

  fn words(&self, decimal: &str) -> Option<String> {
    let whole = decimal.trim_start_matches('-').split('.').next().unwrap_or_default();

    if decimal.contains('.') || !(whole.len() > MOST_FIGURES || whole.len() > 1 && whole.starts_with('0')) {
      return self.spelling.number(self.language, decimal);
    }

    let digits = whole
      .chars()
      .map(|figure| self.spelling.number(self.language, &figure.to_string()))
      .collect::<Option<Vec<_>>>()?;

    Some(digits.join(" "))
  }

  fn currency(&self, sign: char) -> Option<&'static str> {
    Some(match sign {
      '$' | '\u{FF04}' => "USD",
      '\u{20AC}' => "EUR",
      '\u{A3}' | '\u{FFE1}' => "GBP",
      // Two currencies are written with this sign, and the language says which is its own.
      '\u{A5}' | '\u{FFE5}' => {
        if self.spelling.currency_symbol(self.language, "CNY").as_deref() == Some("\u{A5}") {
          "CNY"
        } else {
          "JPY"
        }
      }
      '\u{20A9}' | '\u{FFE6}' => "KRW",
      '\u{20B9}' => "INR",
      '\u{20BD}' => "RUB",
      '\u{20BA}' => "TRY",
      '\u{20AB}' => "VND",
      '\u{20AA}' => "ILS",
      '\u{20B1}' => "PHP",
      '\u{E3F}' => "THB",
      '\u{20B4}' => "UAH",
      '\u{20A6}' => "NGN",
      _ => return None,
    })
  }

  // The unit sign standing after `end`, a space apart at most: where it ends. A sign set apart from this number and
  // written onto the one after it is that one's.
  fn unit_after(&self, end: usize) -> Option<(usize, char)> {
    let spaced = usize::from(self.characters.get(end).is_some_and(|next| is_space(*next)));
    let &sign = self.characters.get(end + spaced)?;
    let next_one = spaced == 1 && self.digit(end + 2).is_some();

    (!next_one && (PERCENT_SIGNS.contains(&sign) || matches(&CURRENCY_SIGN, sign)))
      .then_some((end + spaced + 1, sign))
  }

  // The unit sign standing before `start`, a space apart at most, where no number stands before it: where it begins.
  fn unit_before(&self, start: usize, from: usize) -> Option<(usize, char)> {
    let spaced = usize::from(start > from && is_space(self.characters[start - 1]));
    let at = start.checked_sub(spaced + 1).filter(|&at| at >= from)?;
    let sign = self.characters[at];

    (PERCENT_SIGNS.contains(&sign) || matches(&CURRENCY_SIGN, sign)).then_some((at, sign))
  }

  fn with_unit(&self, sign: char, decimal: &str) -> Option<String> {
    if PERCENT_SIGNS.contains(&sign) {
      return self.spelling.percent(self.language, decimal);
    }

    self.spelling.money(self.language, self.currency(sign)?, decimal)
  }

  // Whether the letters written onto a whole number make it the language's ordinal, which is read as it stands.
  fn is_ordinal(&self, number: &Number) -> bool {
    let letters: String = self.characters[number.at.end..]
      .iter()
      .take_while(|next| next.is_alphabetic())
      .collect();
    let written: String = self.characters[number.at.clone()].iter().collect::<String>() + &letters;

    !letters.is_empty() && self.spelling.ordinal(self.language, &number.decimal) == Some(written)
  }

  // Whether the point standing right after a whole number marks it as the language's ordinal and has words after it
  // on its line, so it ends no sentence.
  fn marks_ordinal(&self, number: &Number) -> bool {
    let after = &self.characters[number.at.end..];
    let spaces = after.iter().skip(1).take_while(|next| is_space(**next)).count();

    after.first() == Some(&'.')
      && spaces > 0
      && after.get(spaces + 1).is_some_and(|next| next.is_alphanumeric())
      && self.spelling.ordinal(self.language, &number.decimal) == Some(format!("{}.", number.decimal))
  }

  fn said(&self, changed: &mut Vec<Change>) -> String {
    let kept = kept(&self.characters);
    let mut out = String::new();
    // Up to where the line is in `out`.
    let mut done = 0;
    let mut at = 0;

    while at < self.characters.len() {
      if self.digit(at).is_none() || kept[at] {
        at += 1;
        continue;
      }

      let runs = self.cluster(at);
      let numbers = self.numbers(&runs);

      at = runs.last().map_or(at + 1, |run| run.end);

      for mut number in numbers {
        if self.is_ordinal(&number) {
          continue;
        }

        let mut begins = number.at.start;
        let mut ends = number.at.end;
        let sign_at = begins.checked_sub(1).filter(|&before| before >= done);

        // A minus sign is one where it opens a word.
        if sign_at.is_some_and(|before| {
          matches!(self.characters[before], '-' | '\u{2212}')
            && (before == 0 || is_space(self.characters[before - 1]) || self.characters[before - 1] == '(')
        }) {
          begins -= 1;
          number.decimal.insert(0, '-');
        }

        let after = self
          .unit_after(ends)
          .and_then(|(end, sign)| self.with_unit(sign, &number.decimal).map(|words| (begins, end, words)));
        let before = || {
          let (start, sign) = self.unit_before(begins, done)?;

          self.with_unit(sign, &number.decimal).map(|words| (start, ends, words))
        };
        let Some((start, end, words)) =
          after.or_else(before).or_else(|| Some((begins, ends, self.words(&number.decimal)?)))
        else {
          continue;
        };

        begins = start;
        ends = end;

        // The mark of an item number is not said.
        let numbered = begins > done && self.characters[begins - 1] == '#';
        let written_from = begins - usize::from(numbered);

        out.extend(&self.characters[done..written_from]);

        if out.chars().next_back().is_some_and(|last| matches(&SPACED_LETTER, last)) {
          out.push(' ');
        }

        out.push_str(&words);
        changed.push(Change {
          written: self.characters[written_from..ends].iter().collect(),
          said: words,
          rule: Rule::Figure,
        });
        done = ends;

        if self.characters.get(done).is_some_and(|&next| matches(&SPACED_LETTER, next)) {
          out.push(' ');
        }

        if done == number.at.end && self.marks_ordinal(&number) {
          done += 1;
        }

        // The mark joining this number to the next of its cluster is not said.
        if done < at && self.characters.get(done).is_some_and(|mark| !is_space(*mark)) {
          out.push(' ');
          done += 1;
        }
      }
    }

    out.extend(&self.characters[done..]);
    out
  }
}

fn is_space(character: char) -> bool {
  character.is_whitespace() && character != '\n'
}

/// The line with every number outside its addresses, paths and code said in `language`'s words. A number ICU cannot
/// say in that language stays as written.
pub fn numbered(line: &str, language: &str, spelling: &Spelling, changed: &mut Vec<Change>) -> String {
  if !line.chars().any(|character| spelling.digit(character).is_some()) {
    return line.to_owned();
  }

  Figures::of(line, language, spelling).map_or_else(|| line.to_owned(), |figures| figures.said(changed))
}

// What a language with no rules of its own says each spelling as, where a name has a reading in it.
fn agreed(language: Language, names: &[VoiceName]) -> BTreeMap<&str, &str> {
  names
    .iter()
    .map(|name| (name.written.as_str(), name.reading(language)))
    .filter(|(_, said)| !said.trim().is_empty())
    .collect()
}

/// A line as this deployment reads it: by the language's own rules where its pack is on, and by the reading of every
/// language for what they leave. A language with no rules reads its names, its replacements and its numbers here;
/// English with its rules also has its replacements put in and the numbers its rules left said; Korean with its
/// rules has its replacements alone beside them.
pub fn converted(
  line: &str,
  language: Language,
  rows: &[VoiceName],
  noises: &Noises,
  languages: &Languages,
) -> Result<Converted, Unfilled> {
  let ruled = if language.has_rules() { rows } else { &[] };
  let mut made = convert::convert(line, language, ruled, noises)?;
  let before = made.line.clone();

  if !language.has_rules() {
    made.line = named(&made.line, &agreed(language, rows), &mut made.changed);
  }

  if let Some(pack) = languages.pack(language.code()) {
    made.line = replaced(&made.line, &pack.replacements, &mut made.changed);
    made.basis = replaced(&made.basis, &pack.replacements, &mut vec![]);
  }

  if language != Language::Ko {
    made.basis = made.line.clone();

    if let Some(spelling) = languages.spelling() {
      made.line = numbered(&made.line, language.code(), spelling, &mut made.changed);
    }
  }

  if !language.has_rules() {
    made.left = convert::as_written(&made.line, language).left;
  } else if made.line != before {
    // A figure left with two readings is already said in the line, so it stands no more as written.
    made.left.retain(|left| !left.readings.is_empty() || made.line.contains(&left.written));
  }

  Ok(made)
}
