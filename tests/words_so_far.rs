//! The model that tells the words so far as its declaration says it stands (`src/speech/words_so_far.rs`): with no
//! whole declaration there is no model, and it takes the languages declared.

use bmo_voice::speech::words_so_far::{LocalWords, WordsSoFar};

use super::support::DataRoot;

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
