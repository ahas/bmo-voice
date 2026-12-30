//! The mechanical conversion of a line's written words into words a voice can say
//! (`docs/voice-plan.md`, 「The mechanical conversion」): every reading the voice name table agrees for the line goes
//! in where it says a whole word, the particle after a name follows the reading put in, and every word the code
//! cannot say whole is left as it was written, with the reason it was left. Nothing here asks a model, and nothing
//! here speaks a line.

use std::collections::BTreeMap;
use std::ops::Range;

use bmo_text::js;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::figures::{Settled, is_figure_mark, said_word, spelled_out};
use super::laughter::{Noises, Removed};
use super::numbers::said_in_english;
use super::parting::Parted;
use super::reading::{Found, Language, VoiceName, attached_number, item_name, places};
use super::spoken::{fitted_particle, standing_particle};
use super::unconverted::{found_in_reading, is_mark, unconverted, unreadable_parts, unsayable};
use super::words::Unfilled;

/// Which of the conversion's rules said a word of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
  /// A reading the voice name table or the language's settings agree for the spelling the line writes.
  Name,
  /// The form of a particle written onto a name, fitted to the reading put in.
  Particle,
  /// A word of figures said by the engine's figure rules, an identifier among them
  /// (`docs/voice-plan.md`, 「How figures are said」), or a number said in the language's words.
  Figure,
  /// A capital-letter abbreviation the table has no row for, said by the names of its letters
  /// (`docs/voice-plan.md`, 「The mechanical conversion」).
  Letters,
  /// Written laughter or crying, which is not said (`docs/voice-plan.md`, 「Written laughter and crying」).
  Laughter,
}

/// Why the conversion left a word as the line wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
  /// No row of the table and no rule of the engine's says how the word is read.
  NoRule,
  /// A row says part of the word and not the whole of it, so none of it is put in.
  Partial,
  /// The row that holds the word says nothing in the language the line is said in.
  NoReading,
  /// The row's own reading is one the check of a line's spoken words refuses for its spelling.
  Refused,
  /// More than one reading is right for the word, so none is guessed.
  Several,
  /// The word holds a mark nothing here says how to read: one an address, a path, code or markup is written with, or
  /// one written between the parts of a word, which a voice would pause at.
  Mark,
}

/// One word of the line the conversion changed: the words as the line wrote them, the words put in their place, and
/// the rule that said them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
  pub written: String,
  pub said: String,
  pub rule: Rule,
}

/// One word the conversion left: the word as the line wrote it, whole, and why it was left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Left {
  pub written: String,
  pub reason: Reason,
  /// Both readings of a word holding a figure only the sentence tells apart, each able to stand in place of `written`
  /// as it is, the counted one first; the converted line holds the second. Empty for every other word.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub readings: Vec<String>,
  /// Whether no voice can say the word as written.
  #[serde(default)]
  pub unread: bool,
}

impl Left {
  fn of(written: String, reason: Reason, language: Language) -> Self {
    let unread = unsayable(&written, language);

    Self {
      written,
      reason,
      readings: vec![],
      unread,
    }
  }
}

/// A line as the conversion gave it back: the converted words, every word it changed and every word it left, each in
/// the order it stands in the line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Converted {
  pub line: String,
  pub changed: Vec<Change>,
  pub left: Vec<Left>,
  /// The line a caller's spoken words are checked against: `line` with every figure said by the default reading
  /// standing as written, since its other right readings are the caller's to choose.
  pub basis: String,
}

// What the table agrees for one spelling: the one reading it says in this language, more than one, or none at all.
enum Reading {
  One(String),
  Several,
  None,
}

// Every spelling of the table, keyed as `places` matches it, without regard to case, with what it agrees in this
// language. Two rows keyed to one spelling that agree different readings give more than one reading, which is never
// guessed; a spelling the table holds with no reading in this language is still a spelling the line holds.
fn readings(names: &[VoiceName], language: Language) -> BTreeMap<String, Reading> {
  let mut agreed: BTreeMap<String, Reading> = BTreeMap::new();

  for name in names {
    if name.written.trim().is_empty() {
      continue;
    }

    let key = name.written.to_lowercase();
    let said = name.reading(language);

    if said.trim().is_empty() {
      agreed.entry(key).or_insert(Reading::None);
      continue;
    }

    match agreed.get(&key) {
      Some(Reading::One(already)) if already == said => {}
      Some(Reading::None) | None => {
        agreed.insert(key, Reading::One(said.to_owned()));
      }
      Some(Reading::Several) => {}
      Some(Reading::One(_)) => {
        agreed.insert(key, Reading::Several);
      }
    }
  }

  agreed
}

// Where a word of the line stands, in characters: what `parting` takes for one, and every run of them a spelling of
// the table runs across, since a row is keyed to a spelling that may itself hold a space. An item number written
// onto a name is a word of its own.
struct Word {
  start: usize,
  end: usize,
}

fn words(characters: &[char], parted: &Parted, found: &[Found]) -> Vec<Word> {
  let mut words: Vec<Word> = vec![];

  for stretch in parted.words() {
    match attached_number(&characters[stretch.clone()]) {
      Some(number) => {
        add_word(&mut words, found, stretch.start, stretch.start + number);
        add_word(&mut words, found, stretch.start + number, stretch.end);
      }
      None => add_word(&mut words, found, stretch.start, stretch.end),
    }
  }

  words
}

// A spelling that begins in the word before this one and reaches into it is one spelling written across what parts
// them, and the two make one word.
fn add_word(words: &mut Vec<Word>, found: &[Found], start: usize, end: usize) {
  let runs_across = found.iter().any(|found| found.at < start && start < found.at + found.len);

  match words.last_mut() {
    Some(last) if runs_across => last.end = end,
    _ => words.push(Word { start, end }),
  }
}

// The word's own letters: whatever stands at either end of it that is no letter and no figure is the sentence's, not
// the word's to say.
fn core(characters: &[char], word: &Word) -> (usize, usize) {
  let spoken = |character: &char| character.is_alphabetic() || character.is_numeric();
  let begins = word.start
    + characters[word.start..word.end]
      .iter()
      .take_while(|character| !spoken(character))
      .count();
  let ends = word.end
    - characters[begins..word.end]
      .iter()
      .rev()
      .take_while(|character| !spoken(character))
      .count();

  (begins, ends)
}

// What the readings leave of a word's own letters: every character of them no reading covers and that the line's
// language does not say as it stands.
fn unsaid(characters: &[char], word: &Word, held: &[&Found], language: Language) -> Vec<char> {
  let (begins, ends) = core(characters, word);
  let covered = |at: &usize| held.iter().any(|found| *at >= found.at && *at < found.at + found.len);

  (begins..ends)
    .filter(|at| !covered(at))
    .map(|at| characters[at])
    .filter(|character| !says_itself(*character, language))
    .collect()
}

// Whether the line's language says a character as it stands: a letter of the language the line is said in does, a
// letter of the other script, a figure and every mark do not.
fn says_itself(character: char, language: Language) -> bool {
  character.is_alphabetic() && !language.foreign_letter(character)
}

// Whether everything a language leaves unsaid of a word is a figure's own parts: figures, and the marks a figure is
// written with, with at least one figure among them. Such a word is one the figure rules did not settle, which is the
// review's to read, and not a word an address, a path or code is written with.
fn says_a_figure(unsaid: &[char]) -> bool {
  unsaid.iter().any(|character| character.is_numeric())
    && unsaid.iter().all(|character| character.is_numeric() || is_figure_mark(*character))
}

// Why the conversion stops at one word, in the order the reasons tell most: a row that agrees more than one reading,
// then a row that says nothing or says what the check refuses, then a word whose parts cannot all be said.
fn reason(
  characters: &[char],
  word: &Word,
  held: &[&Found],
  agreed: &BTreeMap<String, Reading>,
  language: Language,
) -> Result<Option<Reason>, Unfilled> {
  for found in held {
    match agreed.get(found.spelling) {
      Some(Reading::Several) => return Ok(Some(Reason::Several)),
      Some(Reading::None) => return Ok(Some(Reason::NoReading)),
      Some(Reading::One(said)) if found_in_reading(found.spelling, said, language)?.is_some() => {
        return Ok(Some(Reason::Refused));
      }
      _ => {}
    }
  }

  let written = js::text(&characters[word.start..word.end]);

  if held.is_empty() {
    return Ok(unconverted(&written, language).map(|_| {
      // A word of figures the line's language does not say for itself is the review's, and a mark a figure is written
      // with is no mark of an address, a path or code: an English line's figures reach here, where its rules do not
      // run, and so does a Korean word whose figure the rules would not settle
      // (`docs/voice-plan.md`, 「The mechanical conversion」).
      if says_a_figure(&unsaid(characters, word, &[], language)) || !written.chars().any(is_mark) {
        Reason::NoRule
      } else {
        Reason::Mark
      }
    }));
  }

  let stops = unsaid(characters, word, held, language);

  if stops.is_empty() {
    return Ok(None);
  }

  // A mark of an address, a path, code or markup first, since that is said for what it names and never letter by
  // letter; a letter the line's language does not say next, since a row said only part of the word; and a mark
  // written between the parts of the word last, since a voice would pause where it stands.
  let address = stops.iter().any(|character| is_mark(*character));
  let letters = stops.iter().any(|character| character.is_alphabetic());

  Ok(Some(if address || !letters { Reason::Mark } else { Reason::Partial }))
}

/// A line's written words with every reading the table agrees put in where it says a whole word, the particle after
/// each name fitted to the reading it now stands on, and every word the code cannot say whole left as the line wrote
/// it (`docs/voice-plan.md`, 「The mechanical conversion」). The line's laughter and crying, as `noises` tells them, are
/// taken out first, in every language, each a change that says nothing. A word that is left is left whole and named once: no
/// reading is ever written into part of a word, and nothing left is echoed with a part of itself. A template a
/// figure's reading is filled into that does not fill is an error, and no line is converted.
pub fn convert(
  line: &str,
  language: Language,
  names: &[VoiceName],
  noises: &Noises,
) -> Result<Converted, Unfilled> {
  let stripped = noises.stripped(line);
  let line = stripped.line.as_str();
  let mut removed = stripped.removed.into_iter().peekable();
  let unsaid_noise = |noise: Removed| Change {
    written: noise.written,
    said: String::new(),
    rule: Rule::Laughter,
  };

  if !language.has_rules() {
    let mut conversion = as_written(line, language);
    conversion.changed = removed.map(unsaid_noise).collect();

    return Ok(conversion);
  }

  let agreed = readings(names, language);
  let characters = js::chars(line);
  let found = places(line, agreed.keys().map(String::as_str));

  let spans = found.iter().map(|found| found.at..found.at + found.len).collect::<Vec<_>>();
  let parted = Parted::of(&characters, &spans);
  let between = |out: &mut String, from: usize, to: usize| {
    out.extend((from..to).filter(|&at| !parted.unsaid(at)).map(|at| characters[at]));
  };

  let mut out = String::new();
  let mut changed = vec![];
  let mut left = vec![];
  let mut at = 0;
  let mut previous = String::new();
  // The words of `out` said by the default reading, each with the word as written.
  let mut by_default: Vec<(Range<usize>, String)> = vec![];
  // Whether the word before names what an item number standing here is a number of.
  let mut names_number = false;
  // How many changes stood before the word before this one was said.
  let mut before_last = 0;

  for word in words(&characters, &parted, &found) {
    let gap = at..word.start;
    let read_before = changed.len() > before_last;

    between(&mut out, gap.start, gap.end);
    at = word.end;

    // A mark that parts two words parts what reads them together too.
    if parted.reach(gap.start) < gap.end {
      previous.clear();
    }

    while let Some(noise) = removed.next_if(|noise| noise.at <= word.start) {
      changed.push(unsaid_noise(noise));
    }

    before_last = changed.len();

    let written = js::text(&characters[word.start..word.end]);

    // A particle left alone behind a closing mark follows what was read before the mark.
    if language == Language::Ko
      && read_before
      && closes(&characters[gap])
      && standing_particle(&written) == Some(written.as_str())
    {
      let fitted = fitted_onto(&out, &written, &mut changed);

      out.push_str(&fitted);
      previous = written;
      continue;
    }

    let held: Vec<&Found> = found
      .iter()
      .filter(|found| found.at >= word.start && found.at + found.len <= word.end)
      .collect();

    let attached = characters.get(word.end) == Some(&'#');
    let item = item_name(&characters[word.start..word.end], &characters[word.end..]);
    let named = std::mem::replace(&mut names_number, attached || item.is_some());

    // What an item number is a number of is said before the table's row for the same name.
    if language == Language::Ko
      && let Some((begins, said)) = item
    {
      let begins = word.start + begins;

      out.extend(characters[word.start..begins].iter());
      out.push_str(said);
      changed.push(Change {
        written: js::text(&characters[begins..word.end]),
        said: said.to_owned(),
        rule: Rule::Figure,
      });
      previous = written;
      continue;
    }

    // Where the table has no row for a word, the figure rules say it: a Korean line's, since an English line's
    // figures are read in English by the review.
    if held.is_empty() && language == Language::Ko {
      let after = js::text(&characters[word.end..parted.reach(word.end)]);
      let said = said_word(&written, &previous, &after)?;

      match said {
        Settled::Said(said) => {
          if said != written {
            changed.push(Change {
              written: written.clone(),
              said: said.clone(),
              rule: Rule::Figure,
            });
          }

          part_from_name(&characters, &word, &mut out);
          previous = written;
          out.push_str(&said);
          continue;
        }
        Settled::ByDefault { said, readings } => {
          changed.push(Change {
            written: written.clone(),
            said: said.clone(),
            rule: Rule::Figure,
          });

          if !readings.is_empty() {
            left.push(Left {
              readings,
              ..Left::of(written.clone(), Reason::Several, language)
            });
          }

          part_from_name(&characters, &word, &mut out);
          by_default.push((out.len()..out.len() + said.len(), written.clone()));
          out.push_str(&said);
          previous = written;
          continue;
        }
        Settled::Unsayable => {
          if let Some(said) = abbreviation(&characters, &word) {
            previous = written;
            out.push_str(&said.line);
            changed.extend(said.changed);
            continue;
          }
        }
      }
    }

    if language == Language::En
      && named
      && held.is_empty()
      && let Some(said) = english_item_number(&written)?
    {
      part_from_name(&characters, &word, &mut out);
      out.push_str(&said);
      changed.push(Change {
        written: written.clone(),
        said,
        rule: Rule::Figure,
      });
      previous = written;
      continue;
    }

    previous = written;

    match reason(&characters, &word, &held, &agreed, language)? {
      None => said(&characters, &word, &held, &agreed, &mut changed, &mut out),
      // An English line says the name of an item number as written where its row gives no English reading.
      Some(Reason::NoReading) if language == Language::En && names_number => {
        out.extend(characters[word.start..word.end].iter());
      }
      Some(reason) => {
        let written = js::text(&characters[word.start..word.end]);

        out.push_str(&written);
        left.push(Left::of(written, reason, language));
      }
    }
  }

  between(&mut out, at, characters.len());
  changed.extend(removed.map(unsaid_noise));

  let mut basis = out.clone();

  for (said, written) in by_default.into_iter().rev() {
    basis.replace_range(said, &written);
  }

  Ok(Converted {
    line: out,
    changed,
    left,
    basis,
  })
}

// A line of a language with no reading rules: nothing is changed, and every part no voice can read is left.
pub(super) fn as_written(line: &str, language: Language) -> Converted {
  let left = unreadable_parts(line)
    .map(|part| {
      Left::of(
        part.to_owned(),
        if part.chars().any(is_mark) { Reason::Mark } else { Reason::NoRule },
        language,
      )
    })
    .collect();

  Converted {
    line: line.to_owned(),
    changed: vec![],
    left,
    basis: line.to_owned(),
  }
}

// Whether what parts two words is closing marks alone, with no space among them.
fn closes(gap: &[char]) -> bool {
  const CLOSING: &[char] =
    &[')', '\u{FF09}', ']', '\'', '"', '\u{2019}', '\u{201D}', '\u{300D}', '\u{300F}'];

  !gap.is_empty() && gap.iter().all(|character| CLOSING.contains(character))
}

// An item number read apart from the name it was written onto is said apart from it.
fn part_from_name(characters: &[char], word: &Word, out: &mut String) {
  if characters[..word.start].last().is_some_and(|before| before.is_alphabetic()) {
    out.push(' ');
  }
}

// An item number of an English line said in English words, what the sentence writes onto it kept. None where the word
// is no item number, or writes a further figure, a mark or a Korean letter onto it, which would be left unsaid.
fn english_item_number(word: &str) -> Result<Option<String>, Unfilled> {
  let Some(rest) = word.strip_prefix('#') else {
    return Ok(None);
  };
  let (figures, tail) = rest.split_at(rest.find(|next: char| !next.is_ascii_digit()).unwrap_or(rest.len()));

  let unsaid = |next: char| next.is_numeric() || is_mark(next) || Language::En.foreign_letter(next);

  if figures.is_empty() || tail.chars().any(unsaid) {
    return Ok(None);
  }

  Ok(Some(format!("{}{tail}", said_in_english(figures)?)))
}

// A capital-letter abbreviation said by the names of its letters.
struct Spelled {
  line: String,
  changed: Vec<Change>,
}

// A word of a Korean line the table holds no row for that is two or more capital roman letters and nothing else but
// the marks at its ends and a particle after the letters, said by the names of its letters with the particle fitted
// to them. None for any other word: a word with a small letter, a figure or a mark inside it is not an abbreviation.
fn abbreviation(characters: &[char], word: &Word) -> Option<Spelled> {
  let (begins, ends) = core(characters, word);
  let letters = characters[begins..ends]
    .iter()
    .take_while(|character| character.is_ascii_uppercase())
    .count();

  if letters < 2 {
    return None;
  }

  let rest: String = characters[begins + letters..ends].iter().collect();
  let particle = match rest.as_str() {
    "" => None,
    _ => Some(standing_particle(&rest).filter(|particle| *particle == rest)?),
  };

  let written = js::text(&characters[begins..begins + letters]);
  let reading = spelled_out(characters[begins..begins + letters].iter().copied());
  let mut changed = vec![Change {
    written,
    said: reading.clone(),
    rule: Rule::Letters,
  }];
  let mut line: String = characters[word.start..begins].iter().collect();

  line.push_str(&reading);

  if let Some(particle) = particle {
    line.push_str(&fitted_onto(&reading, particle, &mut changed));
  }

  line.extend(characters[ends..word.end].iter());

  Some(Spelled { line, changed })
}

// A particle as it is said after `reading`, the change recorded where it differs from the one written.
fn fitted_onto(reading: &str, particle: &str, changed: &mut Vec<Change>) -> String {
  let fitted = fitted_particle(reading, particle);

  if fitted != particle {
    changed.push(Change {
      written: particle.to_owned(),
      said: fitted.clone(),
      rule: Rule::Particle,
    });
  }

  fitted
}

// One word the conversion says whole: every reading put in its place, the particle written onto a name fitted to the
// reading it stands on, and every change recorded as it was made.
fn said(
  characters: &[char],
  word: &Word,
  held: &[&Found],
  agreed: &BTreeMap<String, Reading>,
  changed: &mut Vec<Change>,
  out: &mut String,
) {
  let mut at = word.start;

  for found in held {
    let Some(Reading::One(reading)) = agreed.get(found.spelling) else {
      continue;
    };

    out.extend(characters[at..found.at].iter());
    out.push_str(reading);

    changed.push(Change {
      written: js::text(&characters[found.at..found.at + found.len]),
      said: reading.clone(),
      rule: Rule::Name,
    });

    at = found.at + found.len;

    // The particle written onto a name follows how the name is now said.
    let rest: String = characters[at..word.end].iter().collect();

    let Some(particle) = standing_particle(&rest) else {
      continue;
    };

    out.push_str(&fitted_onto(reading, particle, changed));
    at += particle.chars().count();
  }

  out.extend(characters[at..word.end].iter());
}
