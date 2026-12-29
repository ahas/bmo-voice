//! The engine's own reading rules (docs/voice-plan.md, 「Which language a line is said in」, 「How names are said」,
//! 「How figures are said」): the language a line's words are in, the voice name table's rows and the places its
//! spellings stand in a text, and which runs are identifiers. Everything here is mechanical; no model is asked.

use std::sync::LazyLock;

use bmo_text::js;
use regex::Regex;
use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::spoken::holds_korean;
use super::unconverted::is_mark;
use super::words::VOICE_SCRIPT;

/// The language a line is spoken in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
  Ko,
  En,
  /// A language the engine has no reading rules for.
  Other(Code),
}

/// The first part of a language tag, two or three lower-case letters, padded with zeros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code([u8; 3]);

impl Code {
  /// A line in letters of a language nothing names.
  const UNDETERMINED: Self = Self(*b"und");

  fn of(part: &str) -> Option<Self> {
    if !(2..=3).contains(&part.len()) || !part.bytes().all(|byte| byte.is_ascii_alphabetic()) {
      return None;
    }

    let mut code = [0; 3];

    code[..part.len()].copy_from_slice(part.as_bytes());
    code.make_ascii_lowercase();

    Some(Self(code))
  }

  fn as_str(&self) -> &str {
    std::str::from_utf8(&self.0).unwrap_or_default().trim_end_matches('\0')
  }
}

impl Language {
  /// The languages the engine has reading rules for.
  pub const RULED: [Self; 2] = [Self::Ko, Self::En];

  /// The word that names the language.
  pub fn code(&self) -> &str {
    match self {
      Self::Ko => "ko",
      Self::En => "en",
      Self::Other(code) => code.as_str(),
    }
  }

  /// The word to hand another service: none where nothing named the language.
  pub fn named_code(&self) -> Option<&str> {
    (*self != Self::Other(Code::UNDETERMINED)).then(|| self.code())
  }

  /// The word a voice server is told a line's language by: none for a language with reading rules, whose lines it
  /// reads in the voice's own.
  pub fn unruled_code(&self) -> Option<&str> {
    (!self.has_rules()).then(|| self.code())
  }

  /// Whether the engine has reading rules for the language.
  pub fn has_rules(self) -> bool {
    Self::RULED.contains(&self)
  }

  /// The same language with no reading rules, as a deployment that has its pack off reads it.
  pub fn without_rules(self) -> Self {
    Code::of(self.code()).map_or(self, Self::Other)
  }

  /// The language a tag names by its first part, or none where that is no language code.
  pub fn parse(tag: &str) -> Option<Self> {
    let code = Code::of(tag.split('-').next().unwrap_or_default())?;

    Some(match code.as_str() {
      "ko" => Self::Ko,
      "en" => Self::En,
      _ => Self::Other(code),
    })
  }

  /// The language the written words of a line say they are in (docs/voice-plan.md, 「Which language a line is
  /// said in」): English where more of its words hold a Latin letter and no Hangul than hold a Hangul letter,
  /// Korean where as many or more hold Hangul, and none where no word holds either. A name that only says what an item
  /// number is a number of is no English word. A line with no Hangul word in which more words hold a letter of another
  /// script than are English words is in a language nothing names.
  pub fn of_line(text: &str) -> Option<Self> {
    let mut words = text.split_whitespace().peekable();
    let (mut korean, mut english) = (0usize, 0usize);
    let (mut other, mut plain_english) = (0usize, 0usize);

    while let Some(word) = words.next() {
      let foreign = OTHER_SCRIPT.is_match(word);

      if holds_korean(word) {
        korean += 1;
        continue;
      }

      other += usize::from(foreign);

      if word.chars().any(is_latin_letter) && !names_item(word, words.peek().copied().unwrap_or_default()) {
        english += 1;
        plain_english += usize::from(!foreign && !word.contains("://"));
      }
    }

    if korean == 0 && other > plain_english {
      return Some(Self::Other(Code::UNDETERMINED));
    }

    match (korean, english) {
      (0, 0) => None,
      (korean, english) if english > korean => Some(Self::En),
      _ => Some(Self::Ko),
    }
  }
}

// A letter of a script that is neither Hangul nor Latin.
static OTHER_SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"[\p{L}&&[^\p{Latin}\p{Hangul}\p{Common}\p{Inherited}]]").expect("a letter of another script")
});

// Whether a word is a name an item number is written onto, or one said before the number the next word opens on.
fn names_item(word: &str, next: &str) -> bool {
  let word = js::chars(word);

  attached_number(&word).is_some() || item_name(&word, &js::chars(next)).is_some()
}

/// Where an item number written onto a name begins in what lies between two spaces.
pub(super) fn attached_number(characters: &[char]) -> Option<usize> {
  let number = characters.iter().position(|character| *character == '#')?;

  (name_begins(&characters[..number]).is_some() && opens_item_number(&characters[number..]))
    .then_some(number)
}

// Where the letters begin in a word that is two or more roman letters, after whatever marks of the sentence open it.
fn name_begins(characters: &[char]) -> Option<usize> {
  let begins = characters
    .iter()
    .take_while(|character| !character.is_alphanumeric() && !is_mark(**character))
    .count();
  let letters = &characters[begins..];

  (letters.len() >= 2 && letters.iter().all(char::is_ascii_alphabetic)).then_some(begins)
}

// Whether `characters` open on an item number, `#` and its figures, with no roman letter or slash written onto them.
fn opens_item_number(characters: &[char]) -> bool {
  let Some((&'#', rest)) = characters.split_first() else {
    return false;
  };
  let figures = rest.iter().take_while(|character| character.is_ascii_digit()).count();

  figures > 0 && !rest.get(figures).is_some_and(|next| next.is_ascii_alphabetic() || *next == '/')
}

/// A word naming what the item number after it, attached or spaces away, is a number of: where its letters begin in
/// the word and what it is said as there.
pub(super) fn item_name(word: &[char], after: &[char]) -> Option<(usize, &'static str)> {
  let begins = name_begins(word)?;
  let name = js::text(&word[begins..]).to_lowercase();
  let said = VOICE_SCRIPT.figures.item_names.get(&name)?;
  let spaces = after.iter().take_while(|character| character.is_whitespace()).count();

  opens_item_number(&after[spaces..]).then_some((begins, said.as_str()))
}

// A letter of the Latin alphabet, in its plain or its full-width form.
pub(super) fn is_latin_letter(character: char) -> bool {
  character.is_ascii_alphabetic()
    || ('\u{FF21}'..='\u{FF3A}').contains(&character)
    || ('\u{FF41}'..='\u{FF5A}').contains(&character)
}

/// A name: a spelling, and what a line of each language says in its place by the language's code, an empty reading
/// or none leaving it as written (docs/voice-plan.md, 「How names are said」).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct VoiceName {
  pub written: String,
  pub readings: BTreeMap<String, String>,
}

impl VoiceName {
  /// The row of a spelling with these readings, each under its language's code.
  pub fn of(written: &str, readings: &[(&str, &str)]) -> Self {
    Self {
      written: written.to_owned(),
      readings: readings.iter().map(|&(code, said)| (code.to_owned(), said.to_owned())).collect(),
    }
  }

  /// What a line said in this language says in this row's place.
  pub fn reading(&self, language: Language) -> &str {
    self.readings.get(language.code()).map_or("", String::as_str)
  }
}

/// The shortest run of hexadecimal characters taken for an identifier: a commit hash as git abbreviates it.
const IDENTIFIER_LEAST: usize = 7;

/// Whether a spelling is an identifier rather than a name: a run of hexadecimal characters as long as an abbreviated
/// commit hash, holding a figure. It names one commit or one digest, so it is said by its first four characters
/// alone and a reading of it would never be read again (`docs/voice-plan.md`, 「How figures are said」).
pub fn is_identifier(written: &str) -> bool {
  written.chars().count() >= IDENTIFIER_LEAST
    && written.chars().all(|letter| letter.is_ascii_hexdigit())
    && written.chars().any(|letter| letter.is_ascii_digit())
}

// Whether a spelling stands at `at` as a word of its own, whatever its case: nothing that is a letter or a
// figure before it, and no roman letter or figure after it, so a Korean particle may follow.
fn name_at(text: &[char], at: usize, spelling: &[char]) -> bool {
  let end = at + spelling.len();

  end <= text.len()
    && text[at..end]
      .iter()
      .zip(spelling)
      .all(|(written, spelled)| written.to_lowercase().eq(spelled.to_lowercase()))
    && text.get(end).is_none_or(|next| !next.is_ascii_alphanumeric())
}

fn letter_or_figure(character: char) -> bool {
  static LETTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}]$").expect("a letter or a figure"));

  LETTER.is_match(character.encode_utf8(&mut [0; 4]))
}

/// A spelling standing in a text as a spelling of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found<'a> {
  /// The spelling as it was looked for, not as the text happens to be written.
  pub spelling: &'a str,
  /// Where its characters stand in the text.
  pub at: usize,
  /// How many characters of the text it holds.
  pub len: usize,
}

/// One walk of `text` answering every place any of `spellings` stands as a spelling of its own, in the order they
/// stand in it (docs/voice-plan.md, 「How names are said」). A spelling is whole where nothing that is a letter or
/// a figure stands before it, save a letter of another alphabet than the Latin before a spelling that opens on a roman letter, and no roman
/// letter or figure follows it, so a Korean particle may be written onto one, and a spelling holding a hyphen, a dot, a space or a figure is matched as it is keyed. Matches are made
/// without regard to case, as the table is keyed, and where two spellings stand at one place the longer is taken,
/// so a name that holds a shorter one inside it is taken whole.
pub fn places<'a>(text: &str, spellings: impl IntoIterator<Item = &'a str>) -> Vec<Found<'a>> {
  let mut spellings = spellings
    .into_iter()
    .filter(|spelling| !spelling.is_empty())
    .map(|spelling| (spelling, js::chars(spelling)))
    .collect::<Vec<_>>();

  spellings.sort_by_key(|(_, characters)| std::cmp::Reverse(js::units_of(characters)));

  let characters = js::chars(text);
  let mut found = vec![];
  let mut at = 0;

  while at < characters.len() {
    let free = at == 0 || !letter_or_figure(characters[at - 1]);
    // Roman letters written straight onto a word of another alphabet open a word of their own.
    let after_other = !free && characters[at - 1].is_alphabetic() && !is_latin_letter(characters[at - 1]);
    let matched = spellings.iter().find(|(_, spelling)| {
      (free || after_other && spelling.first().is_some_and(char::is_ascii_alphabetic))
        && name_at(&characters, at, spelling)
    });

    let Some((spelling, spelling_characters)) = matched else {
      at += 1;
      continue;
    };

    found.push(Found {
      spelling,
      at,
      len: spelling_characters.len(),
    });
    at += spelling_characters.len();
  }

  found
}
