//! Numbers said by ICU (`scripts/icu.sh`, laid by the testbed's setup into `tests/.icu`).

use std::path::PathBuf;

use bmo_voice::script::spelling::{Separators, Spelling};

fn icu() -> Spelling {
  Spelling::open(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.icu")).expect("ICU opens")
}

#[test]
fn a_number_is_said_in_the_words_of_each_language() {
  let icu = icu();
  let said = [
    ("ko", "이십사"),
    ("en", "twenty-four"),
    ("ja", "二十四"),
    ("de", "vierundzwanzig"),
    ("es", "veinticuatro"),
    ("fr", "vingt-quatre"),
    ("ru", "двадцать четыре"),
    ("ar", "أربعة وعشرون"),
    ("hi", "चौबीस"),
    ("zh", "二十四"),
  ];

  for (language, words) in said {
    assert_eq!(icu.number(language, "24").as_deref(), Some(words), "{language}");
  }
}

#[test]
fn a_percent_and_money_are_named_with_their_number_spelled() {
  let icu = icu();

  assert_eq!(icu.percent("en", "87").as_deref(), Some("eighty-seven percent"));
  assert_eq!(icu.percent("de", "2.5").as_deref(), Some("zwei Komma fünf Prozent"));
  assert_eq!(
    icu.money("en", "USD", "14300").as_deref(),
    Some("fourteen thousand three hundred US dollars")
  );
  assert_eq!(icu.money("en", "USD", "5.00").as_deref(), Some("five US dollars"));
  assert_eq!(icu.percent("en", "2.50").as_deref(), Some("two point five percent"));
  assert_eq!(icu.currency_symbol("en", "USD").as_deref(), Some("$"));
  // The marks beside Latin digits, also where the language has digits of its own.
  assert_eq!(icu.separators("fa").map(|marks| marks.decimal).as_deref(), Some("."));
  assert!(icu.percent("fa", "2.5").is_some());
  assert_eq!(
    icu.separators("de"),
    Some(Separators {
      decimal: ",".to_owned(),
      grouping: ".".to_owned()
    })
  );
}

#[test]
fn a_language_with_no_data_and_what_is_no_number_are_left_alone() {
  let icu = icu();

  assert_eq!(icu.number("zu", "24"), None);
  assert_eq!(icu.percent("zu", "24"), None);
  assert_eq!(icu.number("und", "24"), None);
  assert_eq!(icu.number("en", "007"), None);
  assert_eq!(icu.number("en", "3:30"), None);
}

// Every name the speech server's hearing model may answer with.
const HEARD: &str = "Chinese English Cantonese Arabic German French Spanish Portuguese Indonesian Italian Korean \
  Russian Thai Vietnamese Japanese Turkish Hindi Malay Dutch Swedish Danish Finnish Polish Czech Filipino Persian \
  Greek Hungarian Macedonian Romanian";

#[test]
fn every_language_the_hearing_model_names_has_its_code() {
  let icu = icu();
  let coded: Vec<&str> = HEARD.split_whitespace().filter_map(|name| icu.language_named(name)).collect();

  assert_eq!(
    coded.join(" "),
    "zh en yue ar de fr es pt id it ko ru th vi ja tr hi ms nl sv da fi pl cs fil fa el hu mk ro"
  );
  assert_eq!(icu.language_named("Klingonese"), None);
}

#[test]
fn a_folder_without_the_library_says_so() {
  let why = Spelling::open(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/nowhere"))
    .expect_err("there is no library");

  assert!(why.contains("ICU did not load"), "{why}");
}
