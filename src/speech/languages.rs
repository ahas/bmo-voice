//! Which languages the speech server's engines can sound a voice in (`synth/speech.toml`, `docs/voice-plan.md`,
//! 「The speech server」): Supertonic's for a converted voice and the reader's for one with a `[reading]` table.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::script::reading::Language;
use crate::settings::Settings;
use crate::speech::{api, fetched};
use crate::store::voices::VoiceRow;

const SOURCE: &str = include_str!("../../synth/speech.toml");

#[derive(Deserialize)]
struct Environment {
  supertonic: Engine,
  reader: Reader,
}

#[derive(Deserialize)]
struct Reader {
  weights: Engine,
}

#[derive(Deserialize)]
struct Engine {
  languages: Vec<String>,
}

static ENGINES: LazyLock<Environment> =
  LazyLock::new(|| toml::from_str(SOURCE).expect("synth/speech.toml names each engine's languages"));

/// Every language an engine of the speech server reads, in code order.
pub fn read() -> Vec<String> {
  let engines = ENGINES.supertonic.languages.iter().chain(&ENGINES.reader.weights.languages);

  engines.cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

// What a voice the speech server speaks declares of the engines that sound it.
#[derive(Deserialize)]
struct Declared {
  engine: String,
  reading: Option<toml::Table>,
}

/// Whether no engine of the voice can sound the language. Only a voice of this service's speech server is known well
/// enough to say so: another API's voice, one whose folder does not read, and a language nothing names are let through.
pub fn unsoundable(settings: &Settings, voice: &VoiceRow, language: Language) -> bool {
  let Some(code) = language.named_code() else {
    return false;
  };
  let Ok(speech) = api::of(voice) else {
    return false;
  };

  if speech.model != fetched::SPEECH_MODEL {
    return false;
  }

  let file = fetched::read_folder(settings, &speech.voice).join("voice.toml");
  let Some(declared) = std::fs::read_to_string(file)
    .ok()
    .and_then(|text| toml::from_str::<Declared>(&text).ok())
  else {
    return false;
  };
  let converter =
    (declared.engine == fetched::SPEECH_MODEL && declared.reading.is_none()).then_some(&ENGINES.supertonic);
  let reader = declared.reading.map(|_| &ENGINES.reader.weights);
  let mut engines = converter.into_iter().chain(reader).peekable();

  engines.peek().is_some() && !engines.any(|engine| engine.languages.iter().any(|known| known == code))
}
