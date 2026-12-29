//! What a Korean line is said with once it is made a script for a voice, the `script` of the Korean pack and file
//! (`src/languages.rs`): the words markup is unfolded into, the particles fitted to the sound before them, and the
//! words a figure is read in, each template with the `{name}` marks it names.

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, OnceLock};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceScript {
  pub spoken: SpokenWords,
  pub particles: ParticleWords,
  pub figures: FigureWords,
}

/// The words a line's markup is unfolded into.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpokenWords {
  pub ordinals: Vec<String>,
  pub title_particle: String,
  pub address: String,
  pub address_words: Vec<String>,
  pub polite_endings: Vec<String>,
  pub polite_formal_endings: Vec<String>,
  pub attached: String,
  pub attached_polite: String,
  pub attached_english: String,
}

/// The particles that change with the sound before them, each as its closed form and its open form, and the copula's
/// forms that contract after an open syllable.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticleWords {
  pub pairs: Vec<[String; 2]>,
  pub open_after_rieul: Vec<[String; 2]>,
  pub contracted: Vec<[String; 2]>,
}

/// The words a figure is read in.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FigureWords {
  pub digits: Vec<String>,
  pub places: Vec<String>,
  pub groups: Vec<String>,
  pub native_ones: Vec<String>,
  pub native_tens: Vec<String>,
  pub native_ones_alone: Vec<String>,
  pub twenty: String,
  pub zero: String,
  pub english_digits: Vec<String>,
  pub letters: BTreeMap<String, String>,
  pub first: String,
  pub months: BTreeMap<String, String>,
  pub native_counters: Vec<String>,
  pub counter_ends: String,
  pub hour: String,
  pub ordinal: String,
  pub machines: String,
  pub day: String,
  pub month: String,
  pub months_counted: String,
  pub item: String,
  pub item_compounds: Vec<String>,
  pub item_names: BTreeMap<String, String>,
  pub date: String,
  pub hours: String,
  pub minutes: String,
  pub seconds: String,
  pub ratio: String,
  pub fraction: String,
  pub point: String,
  pub point_tensed: String,
  pub dollars: String,
  pub won: String,
  pub plus: String,
  pub minus: String,
  pub range: String,
  pub symbols: BTreeMap<String, String>,
  pub percent_also: Vec<String>,
}

static WORDS: OnceLock<VoiceScript> = OnceLock::new();

/// Sets the words this process reads by, before anything has read them: a second setting, or one after the words
/// were read, is refused.
pub fn install(script: VoiceScript) -> Result<(), String> {
  WORDS.set(script).map_err(|_| "the reading rules' words were set already".to_owned())
}

/// The script words: the installed ones, else the Korean pack's.
pub static VOICE_SCRIPT: LazyLock<&'static VoiceScript> =
  LazyLock::new(|| WORDS.get_or_init(crate::languages::shipped_script));

/// A template of the language's data file that does not fill: the template, and why it did not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfilled {
  pub template: String,
  pub why: String,
}

impl std::fmt::Display for Unfilled {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "the template {:?} of the Korean pack's script does not fill: {}",
      self.template, self.why
    )
  }
}

impl std::error::Error for Unfilled {}

/// A template with each `{name}` mark filled in with the value of that name; a template that does not fill, one
/// that names a mark no value is given for, is an error naming it and its data file.
pub fn fill(template: &str, values: &[(&str, &str)]) -> Result<String, Unfilled> {
  let values = values
    .iter()
    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
    .collect::<HashMap<_, _>>();

  strfmt::strfmt(template, &values).map_err(|why| Unfilled {
    template: template.to_owned(),
    why: why.to_string(),
  })
}
