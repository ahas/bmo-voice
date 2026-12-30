//! The language packs the release carries and the settings a deployment lays over them (`docs/languages.md`).
//! `<data root>/voice/languages/settings.yaml` names the packs that are on; `<language>.yaml`
//! beside it is laid over that language's pack, or stands alone where its pack is off. With no settings no rule of
//! any one language runs. Read once, as the process starts.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::policy::POLICY;
use crate::script::reading::{Language, VoiceName};
use crate::script::spelling::Spelling;
use crate::script::words::VoiceScript;
use crate::speech_check::Line;

/// The packs the release carries, each with its language.
const PACKS: [(&str, &str); 4] = [
  ("en", include_str!("../data/packs/en.yaml")),
  ("ja", include_str!("../data/packs/ja.yaml")),
  ("ko", include_str!("../data/packs/ko.yaml")),
  ("zh", include_str!("../data/packs/zh.yaml")),
];

// The writing systems one language alone is written in, each with that language.
static OWN_SCRIPTS: LazyLock<[(Regex, &str); 16]> = LazyLock::new(|| {
  [
    ("Hangul", "ko"),
    ("Hiragana}\\p{Katakana", "ja"),
    ("Thai", "th"),
    ("Greek", "el"),
    ("Hebrew", "he"),
    ("Armenian", "hy"),
    ("Georgian", "ka"),
    ("Lao", "lo"),
    ("Khmer", "km"),
    ("Tamil", "ta"),
    ("Telugu", "te"),
    ("Kannada", "kn"),
    ("Malayalam", "ml"),
    ("Gujarati", "gu"),
    ("Gurmukhi", "pa"),
    ("Sinhala", "si"),
  ]
  .map(|(script, code)| {
    let letter = format!("[\\p{{{script}}}&&\\p{{Alphabetic}}]");

    (Regex::new(&letter).expect("a letter of a writing system"), code)
  })
});

// The language whose own writing system at least half the words that hold a letter are written in.
fn language_of_script(text: &str) -> Option<&'static str> {
  let words: Vec<&str> =
    text.split_whitespace().filter(|word| word.chars().any(char::is_alphabetic)).collect();

  OWN_SCRIPTS
    .iter()
    .map(|(letter, code)| (words.iter().filter(|word| letter.is_match(word)).count(), *code))
    .find(|&(held, _)| held > 0 && held * 2 >= words.len())
    .map(|(_, code)| code)
}

// Whether the writing system most letters of a text are in is one `language` is written in.
fn writes(spelling: &Spelling, language: Language, text: &str) -> bool {
  let scripts = spelling.scripts(language.code());
  let mut held: BTreeMap<i32, usize> = BTreeMap::new();

  for script in text.chars().filter(|letter| letter.is_alphabetic()).filter_map(|c| spelling.script(c)) {
    *held.entry(script).or_default() += 1;
  }

  held
    .into_iter()
    .max_by_key(|&(_, letters)| letters)
    .is_some_and(|(script, _)| scripts.contains(&script))
}

/// The file naming the packs that are on.
const SETTINGS_FILE: &str = "settings.yaml";

/// What `settings.yaml` holds.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
  #[serde(default)]
  packs: BTreeSet<String>,
  #[serde(default)]
  speakers: Speakers,
}

/// The values of who is speaking a deployment sets in place of the policy's, each where it is named.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speakers {
  pub threshold: Option<f32>,
  pub talk_threshold: Option<f32>,
  pub margin: Option<f32>,
  pub min_seconds: Option<f32>,
  pub expected_threshold: Option<f32>,
  pub expected_margin: Option<f32>,
  pub part_min_seconds: Option<f64>,
  pub settle_seconds: Option<f64>,
  pub sure_threshold: Option<f32>,
}

impl Speakers {
  /// The shortest sound, in seconds, that is judged.
  pub fn min_seconds(&self) -> f64 {
    self.min_seconds.map_or(POLICY.speakers.min_seconds, f64::from)
  }

  /// The least a voice says in a part of a live talk, in seconds, for the part to be embedded.
  pub fn part_min_seconds(&self) -> f64 {
    self.part_min_seconds.unwrap_or(POLICY.speakers.part_min_seconds)
  }
}

/// A word written short and what is said in its place.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
  pub written: String,
  pub said: String,
}

/// What one language's pack and file say together.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
  /// Each spelling with what a line of the language says in its place.
  #[serde(default)]
  pub names: BTreeMap<String, String>,
  /// The words put in for others, in this order.
  #[serde(default)]
  pub replacements: Vec<Replacement>,
  /// The line a voice of the language is heard with before it is chosen.
  pub sample: Option<String>,
  /// The lines `bmo-voice speech-check` has a voice of the language speak.
  #[serde(default)]
  pub check_lines: Vec<Line>,
  /// The words of the Korean reading rules.
  pub script: Option<VoiceScript>,
}

/// The languages of this deployment.
#[derive(Debug, Default)]
pub struct Languages {
  on: BTreeSet<String>,
  held: BTreeMap<String, Pack>,
  pub speakers: Speakers,
  spelling: Option<Arc<Spelling>>,
}

fn parsed(text: &str, file: &str) -> Result<Value, String> {
  serde_saphyr::from_str(text).map_err(|why| format!("{file}: {why}"))
}

// `over` laid on `base`: a table is merged key by key, everything else is replaced whole, and what names nothing
// leaves the base as it was.
fn laid(base: Value, over: Value) -> Value {
  match (base, over) {
    (base, Value::Null) => base,
    (Value::Object(mut base), Value::Object(over)) => {
      for (key, value) in over {
        let under = base.remove(&key).unwrap_or(Value::Null);

        base.insert(key, laid(under, value));
      }

      Value::Object(base)
    }
    (_, over) => over,
  }
}

fn shipped_pack(code: &str) -> Option<Value> {
  let (_, source) = PACKS.iter().find(|(known, _)| *known == code)?;

  Some(parsed(source, &format!("data/packs/{code}.yaml")).unwrap_or_else(|why| panic!("{why}")))
}

fn pack_of(value: Value, file: &str) -> Result<Pack, String> {
  if value.is_null() {
    return Ok(Pack::default());
  }

  serde_json::from_value(value).map_err(|why| format!("{file}: {why}"))
}

/// The words of the reading rules as the Korean pack ships them.
pub(crate) fn shipped_script() -> VoiceScript {
  shipped_pack("ko")
    .and_then(|pack| pack_of(pack, "data/packs/ko.yaml").unwrap_or_else(|why| panic!("{why}")).script)
    .expect("the Korean pack holds the reading rules' words")
}

// The language a file of the folder is for: none where it is no language's file.
fn language_of_file(name: &str) -> Result<Option<String>, String> {
  let Some((stem, extension)) = name.rsplit_once('.') else {
    return Ok(None);
  };

  if !matches!(extension, "yaml" | "yml") || name == SETTINGS_FILE {
    return Ok(None);
  }

  let named = Language::parse(stem).is_some_and(|language| language.code() == stem);

  if extension != "yaml" || !named {
    return Err(format!(
      "{name}: a language's file is named <language code>.yaml, the code in small letters"
    ));
  }

  Ok(Some(stem.to_owned()))
}

impl Languages {
  fn assembled(settings: Settings, mut files: BTreeMap<String, (Value, String)>) -> Result<Self, String> {
    let mut held = BTreeMap::new();

    for code in &settings.packs {
      let pack = shipped_pack(code)
        .ok_or_else(|| format!("{SETTINGS_FILE}: there is no pack {code}; the packs are {}", codes()))?;
      let (over, file) =
        files.remove(code).unwrap_or_else(|| (Value::Null, format!("data/packs/{code}.yaml")));

      held.insert(code.clone(), pack_of(laid(pack, over), &file)?);
    }

    for (code, (value, file)) in files {
      held.insert(code, pack_of(value, &file)?);
    }

    Ok(Self {
      on: settings.packs,
      held,
      speakers: settings.speakers,
      spelling: None,
    })
  }

  /// The languages as the folder's settings and files have them; a folder that does not stand holds none.
  pub fn load(folder: &Path) -> Result<Self, String> {
    let entries = match std::fs::read_dir(folder) {
      Ok(entries) => entries,
      Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
      Err(why) => return Err(format!("{}: {why}", folder.display())),
    };
    let mut settings = Settings::default();
    let mut files = BTreeMap::new();

    for entry in entries {
      let path = entry.map_err(|why| format!("{}: {why}", folder.display()))?.path();
      let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
      let code = language_of_file(name).map_err(|why| format!("{}/{why}", folder.display()))?;

      if code.is_none() && name != SETTINGS_FILE {
        continue;
      }

      let shown = path.display().to_string();
      let text = std::fs::read_to_string(&path).map_err(|why| format!("{shown}: {why}"))?;
      let value = parsed(&text, &shown)?;

      match code {
        Some(code) => {
          files.insert(code, (value, shown));
        }
        None if value.is_null() => {}
        None => settings = serde_json::from_value(value).map_err(|why| format!("{shown}: {why}"))?,
      }
    }

    Self::assembled(settings, files)
  }

  /// Every pack the release carries on, with nothing laid over them.
  pub fn shipped() -> Self {
    let settings = Settings {
      packs: PACKS.iter().map(|(code, _)| (*code).to_owned()).collect(),
      speakers: Speakers::default(),
    };

    Self::assembled(settings, BTreeMap::new()).unwrap_or_else(|why| panic!("{why}"))
  }

  /// The same languages with ICU, which says their numbers and knows their writing systems.
  pub fn spelled_by(mut self, spelling: Option<Arc<Spelling>>) -> Self {
    self.spelling = spelling;
    self
  }

  /// ICU, where the release's library opened.
  pub fn spelling(&self) -> Option<&Spelling> {
    self.spelling.as_deref()
  }

  /// Whether the language's pack is on.
  pub fn on(&self, code: &str) -> bool {
    self.on.contains(code)
  }

  /// What the language's pack and file hold.
  pub fn pack(&self, code: &str) -> Option<&Pack> {
    self.held.get(code)
  }

  /// The language as this deployment reads it: one with reading rules has them only where its pack is on.
  pub fn gate(&self, language: Language) -> Language {
    if language.has_rules() && !self.on(language.code()) {
      language.without_rules()
    } else {
      language
    }
  }

  /// [`Language::parse`], as this deployment reads it.
  pub fn parse(&self, tag: &str) -> Option<Language> {
    Language::parse(tag).map(|language| self.gate(language))
  }

  /// The language of a line whose caller named none (docs/voice-plan.md, 「Which language a line is said in」): where
  /// the Korean or the English pack is on, the one its words are counted as; then the one language whose own writing
  /// system its words are in; then its voice's, where that language is written as the line is; else one nothing
  /// names. A line the count settles on neither language takes no rules from its voice. A line with no letter is its voice's, and none where there is no voice to ask.
  pub fn of_line(&self, text: &str, voice: Option<Language>) -> Option<Language> {
    let counted = (self.on("ko") || self.on("en")).then(|| Language::of_line(text)).flatten();

    if let Some(counted @ (Language::Ko | Language::En)) = counted {
      return Some(self.gate(counted));
    }

    if let Some(code) = language_of_script(text) {
      return self.parse(code);
    }

    if !text.chars().any(char::is_alphabetic) {
      return voice;
    }

    // With no ICU no writing system is known, and the voice's language is all there is to go by.
    voice
      .filter(|&voice| counted.is_none() || !voice.has_rules())
      .filter(|&voice| self.spelling().is_none_or(|spelling| writes(spelling, voice, text)))
      .or_else(|| Language::parse("und"))
  }

  /// Every name a line may hold: what the packs and files name, with the table's rows laid over them language by
  /// language, a spelling matched whatever its case.
  pub fn names(&self, rows: Vec<VoiceName>) -> Vec<VoiceName> {
    let mut names: BTreeMap<String, VoiceName> = BTreeMap::new();
    let shipped = self.held.iter().flat_map(|(code, pack)| {
      pack.names.iter().map(|(written, said)| VoiceName::of(written, &[(code, said)]))
    });

    for name in shipped.chain(rows) {
      let kept = names.entry(name.written.to_lowercase()).or_default();

      kept.written = name.written;
      kept.readings.extend(name.readings);
    }

    names.into_values().collect()
  }
}

fn codes() -> String {
  PACKS.iter().map(|(code, _)| *code).collect::<Vec<_>>().join(", ")
}

/// What the adoption of a deployment's languages did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adopted {
  /// The settings file stood already and is left as it is.
  Kept,
  /// The voice was in use here, so every pack is on.
  EveryPack,
  /// A new installation: no pack is on.
  NoPack,
}

/// Writes the language settings of a deployment that has none: every pack on where `deployed`, the deployment's
/// link, already names a release, and none otherwise. A settings file that stands is never written over.
pub fn adopt(folder: &Path, deployed: &Path) -> Result<Adopted, String> {
  let settings = folder.join(SETTINGS_FILE);

  if settings.try_exists().map_err(|why| format!("{}: {why}", settings.display()))? {
    return Ok(Adopted::Kept);
  }

  let in_use = match std::fs::metadata(deployed) {
    Ok(release) => release.is_dir(),
    Err(why) if why.kind() == std::io::ErrorKind::NotFound => false,
    Err(why) => return Err(format!("{}: {why}", deployed.display())),
  };
  let packs = if in_use { codes() } else { String::new() };
  let text = format!(
    "# The language packs that are on, of {all} (docs/languages.md). A file \
     `<language>.yaml`\n# beside this one is laid over that language's pack.\npacks: [{packs}]\n",
    all = codes()
  );
  let failed = |why: std::io::Error| format!("{}: {why}", settings.display());
  let making = folder.join(format!(".{SETTINGS_FILE}.{}", std::process::id()));

  std::fs::create_dir_all(folder).map_err(failed)?;

  let written = std::fs::File::create(&making)
    .and_then(|mut file| file.write_all(text.as_bytes()))
    // A link fails where the name is taken, so a file written meanwhile stands.
    .and_then(|()| std::fs::hard_link(&making, &settings));

  std::fs::remove_file(&making).map_err(failed)?;

  match written {
    Ok(()) => Ok(if in_use { Adopted::EveryPack } else { Adopted::NoPack }),
    Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => Ok(Adopted::Kept),
    Err(why) => Err(failed(why)),
  }
}
