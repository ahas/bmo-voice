//! The language packs and the settings a deployment lays over them (`docs/voice-plan.md`, 「Language settings」).

use std::path::{Path, PathBuf};

use bmo_voice::languages::{Adopted, Languages, Speakers, adopt};
use bmo_voice::script::convert::convert;
use bmo_voice::script::laughter::Noises;
use bmo_voice::script::reading::{Language, VoiceName};

struct Folder(PathBuf);

impl Folder {
  fn new(name: &str) -> Self {
    let folder = std::env::temp_dir().join(format!("bmo-voice-languages-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);

    std::fs::create_dir_all(&folder).expect("the folder is made");

    Self(folder)
  }

  fn with(self, file: &str, text: &str) -> Self {
    std::fs::write(self.0.join(file), text).expect("the file is written");
    self
  }
}

impl Drop for Folder {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

fn row<'a>(rows: &'a [VoiceName], written: &str) -> Option<&'a VoiceName> {
  rows.iter().find(|row| row.written == written)
}

#[test]
fn with_no_settings_no_language_has_rules_or_words() {
  let folder = Folder::new("none");

  for languages in [
    Languages::load(&folder.0).expect("an empty folder stands"),
    Languages::load(&folder.0.join("nowhere")).expect("a folder that does not stand holds none"),
  ] {
    assert!(!languages.parse("ko").expect("a code").has_rules());
    assert!(!languages.of_line("Hello there", None).expect("a language").has_rules());
    assert!(languages.names(Vec::new()).is_empty());
  }
}

#[test]
fn a_pack_named_alone_turns_its_language_on_and_no_other() {
  let folder = Folder::new("pack").with("settings.yaml", "packs: [ko]\n");
  let languages = Languages::load(&folder.0).expect("the settings read");
  let rows = languages.names(Vec::new());
  let bmo = row(&rows, "BMO").expect("a name of the Korean pack");

  assert_eq!(languages.parse("ko"), Some(Language::Ko));
  assert!(!languages.parse("en").expect("a code").has_rules());
  assert_eq!((bmo.reading(Language::Ko), bmo.reading(Language::En)), ("비모", ""));
}

#[test]
fn a_file_is_laid_over_its_pack_and_stands_alone_where_there_is_none() {
  let folder = Folder::new("over")
    .with("settings.yaml", "packs: [ko, en]\nspeakers:\n  threshold: 0.75\n")
    .with("ko.yaml", "names:\n  BMO: 비엠오\nscript:\n  figures:\n    zero: 빵\n")
    .with("en.yaml", "replacements:\n  - { written: approx., said: about }\n")
    .with("de.yaml", "sample: Hallo.\n");
  let languages = Languages::load(&folder.0).expect("the settings read");
  let korean = languages.pack("ko").expect("the Korean pack");
  let script = korean.script.as_ref().expect("its words");
  let rows = languages.names(Vec::new());

  assert_eq!(row(&rows, "BMO").expect("the row").reading(Language::Ko), "비엠오");
  assert_eq!(
    row(&rows, "GitHub").expect("a name left as the pack has it").reading(Language::Ko),
    "깃허브"
  );
  assert_eq!(script.figures.zero, "빵");
  assert_eq!(script.figures.hour, "시");
  assert_eq!(languages.pack("en").expect("the English pack").replacements.len(), 1);
  assert_eq!(languages.pack("de").and_then(|pack| pack.sample.as_deref()), Some("Hallo."));
  assert_eq!(
    languages.speakers,
    Speakers {
      threshold: Some(0.75),
      ..Speakers::default()
    }
  );
}

#[test]
fn a_file_that_is_wrong_is_refused_by_its_name() {
  for (name, file, text) in [
    ("key", "settings.yaml", "pack: [ko]\n"),
    ("unknown", "settings.yaml", "packs: [xx]\n"),
    ("syntax", "de.yaml", "sample: [\n"),
    ("field", "de.yaml", "sampel: Hallo.\n"),
    ("named", "german.yaml", "sample: Hallo.\n"),
    ("extension", "de.yml", "sample: Hallo.\n"),
  ] {
    let folder = Folder::new(name).with(file, text);
    let why = Languages::load(&folder.0).expect_err("the file is wrong");

    assert!(why.contains(file), "{file}: {why}");
  }
}

fn said(languages: &Languages, language: &str, line: &str) -> String {
  let language = languages.parse(language).expect("a code");

  convert(line, language, &languages.names(Vec::new()), &Noises::default())
    .expect("the templates fill")
    .line
}

#[test]
fn a_voice_in_use_is_adopted_with_every_pack_and_reads_as_it_did() {
  let folder = Folder::new("used");
  let settings = folder.0.join("languages");

  assert_eq!(adopt(&settings, &folder.0), Ok(Adopted::EveryPack));

  let languages = Languages::load(&settings).expect("the written settings read");

  assert!(["en", "ja", "ko", "zh"].iter().all(|code| languages.on(code)));
  assert_eq!(
    said(&languages, "ko", "BMO가 3시 30분에 상자 24개를 옮겼어요."),
    "비모가 세시 삼십분에 상자 스물네개를 옮겼어요."
  );
  assert_eq!(
    said(&languages, "en", "BMO moved 24 boxes on job #412."),
    "Beemo moved 24 boxes on job four hundred twelve."
  );
}

#[test]
fn a_new_installation_is_adopted_with_no_pack() {
  let folder = Folder::new("new");
  let settings = folder.0.join("languages");

  assert_eq!(adopt(&settings, Path::new("/nonexistent/deploy")), Ok(Adopted::NoPack));
  assert!(!Languages::load(&settings).expect("the written settings read").on("ko"));
}

#[test]
fn settings_that_stand_are_never_written_over() {
  let folder = Folder::new("kept").with("settings.yaml", "packs: [en]\n");

  assert_eq!(adopt(&folder.0, &folder.0), Ok(Adopted::Kept));
  assert_eq!(
    std::fs::read_to_string(folder.0.join("settings.yaml")).expect("it stands"),
    "packs: [en]\n"
  );
}
