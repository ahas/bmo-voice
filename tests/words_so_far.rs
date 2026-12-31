//! The model that tells the words so far as its declaration says it stands (`src/speech/words_so_far.rs`): with no
//! whole declaration there is no model, and it takes the languages declared.

use bmo_voice::settings::Settings;
use bmo_voice::speech::sherpa::Sherpa;
use bmo_voice::speech::words_so_far::{LocalWords, WordsSoFar};

use super::support::{DataRoot, lay_sherpa_onnx};

#[test]
fn a_model_stands_only_where_its_declaration_reads_and_names_files_that_are_there() {
  let folder = DataRoot::new("words");
  let folder = &folder.0;
  let words = LocalWords::default();
  let declared = "languages = [\"en\", \"de\"]\nfeature_dim = 128\nencoder = \"e\"\ndecoder = \"d\"\n\
                  joiner = \"j\"\ntokens = \"t\"\n";

  assert_eq!(words.languages(folder), None, "no declaration");

  std::fs::write(folder.join("ear.toml"), "languages = [").expect("it is written");
  assert_eq!(words.languages(folder), None, "a broken declaration");

  std::fs::write(folder.join("ear.toml"), declared).expect("it is written");
  assert_eq!(words.languages(folder), None, "the files it names are not there");

  for file in ["e", "d", "j", "t"] {
    std::fs::write(folder.join(file), "a stand-in").expect("it is written");
  }

  assert_eq!(words.languages(folder), Some(vec!["en".to_owned(), "de".to_owned()]));
}

#[test]
fn the_library_the_release_lays_opens_with_every_function_the_voice_calls() {
  lay_sherpa_onnx();

  let release = Settings::release_folder().expect("the release folder");

  Sherpa::load(&release.join("lib/sherpa-onnx/libsherpa-onnx-c-api.so")).expect("it opens");
}

#[test]
fn a_library_that_is_not_there_is_an_error_naming_it() {
  let folder = DataRoot::new("sherpa");
  let file = folder.0.join("libsherpa-onnx-c-api.so");
  let why = Sherpa::load(&file).expect_err("there is none");

  assert!(why.contains(&file.display().to_string()), "{why}");
}
