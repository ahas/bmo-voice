//! The check's reading of the words a line's spoken words keep as written, and the review's corrections put into the
//! line it is handed (docs/boundary-api.md, 「The spoken words」, 「How the engine derives the spoken words」): spoken
//! words that say every Hangul word of a Korean line in its place pass, whatever the rules change at its joins to the
//! figures, names and code around it, and those that leave one out or move it are refused, naming the word. A
//! correction names a word of the converted line and no other, says the figures of what it replaces, and mends a
//! settled reading for the line alone, writing no row of the table.

use bmo_voice::script::convert;
use bmo_voice::script::reading::{Language, VoiceName};
use bmo_voice::script::unconverted::{Finding, found, found_in_reading};
use bmo_voice::speech::spoken::testing;
use bmo_voice::store::syntheses::Correction;

/// A row of the voice name table.
fn row(written: &str, ko: &str) -> VoiceName {
  VoiceName {
    written: written.to_owned(),
    ko: ko.to_owned(),
    en: String::new(),
  }
}

/// Written words and spoken words that keep every Hangul word, each changed only as the rules allow.
const KEPT: [(&str, &str); 11] = [
  // The breaks a speaker does not make are closed up.
  (
    "응답 시간은 1.2초, 오류율은 0.5%입니다.",
    "응답시간은 일쩌미초, 오류율은 영쩌모퍼센트입니다.",
  ),
  // A particle written onto a figure or a name is fitted to how it is said.
  ("RTX4090와 Wi-Fi 6을 지원합니다.", "알티엑스사공구공과 와이파이식스를 지원합니다."),
  // A name's final consonant is carried into a particle that opens on no sound.
  ("SQL을 씁니다.", "에스큐에를 씁니다."),
  // A run's own final consonant is carried onto the name after it.
  ("오픈AI가 발표했습니다.", "오프네이아이가 발표했습니다."),
  // The copula written onto a name contracts or not as its reading ends.
  ("사진은 JPEG였고 크기는 작았어요.", "사진은 제이펙이었고 크기는 작았어요."),
  // A path, an address and code are said in a few words or left out.
  ("graphql()과 두 함수가 있습니다.", "두 함수가 있습니다."),
  ("docs/설정.md를 고쳤습니다.", "설정 문서를 고쳤습니다."),
  ("`설정 파일`을 읽고 https://예시.com/경로에서 받습니다.", "설정 파일을 읽고 받습니다."),
  ("\u{E001}임시 변수\u{E002} 값을 지웁니다.", "값을 지웁니다."),
  // Words a time is told in are added.
  ("15:30에 시작합니다.", "오후 세시 삼십분에 시작합니다."),
  // An English line's words are not looked for.
  ("The 오류율 is 0.5%.", "The error rate is zero point five percent."),
];

#[test]
fn spoken_words_that_keep_every_hangul_word_in_its_place_pass() {
  for (written, spoken) in KEPT {
    let language = if written.starts_with("The") { Language::En } else { Language::Ko };

    assert_eq!(
      found(written, spoken, language).expect("the figure templates fill"),
      None,
      "{written} as {spoken}"
    );
  }
}

#[test]
fn a_hangul_word_left_out_moved_or_respelled_is_refused_naming_it() {
  let written = "3번째 시도에서 12개 파일을 고쳤고 응답 시간은 1.2초, 오류율은 0.5%입니다.";
  let refused = [
    // The live line: the rate's word left out.
    (
      "세번째 시도에서 열두개 파일을 고쳤고 응답 시간은 일쩌미초, 영쩌모퍼센트입니다.",
      "오류율은",
    ),
    // Two words swapped.
    (
      "세번째 시도에서 열두개 고쳤고 파일을 응답 시간은 일쩌미초, 오류율은 영쩌모퍼센트입니다.",
      "고쳤고",
    ),
    // An ordinary word written as it sounds.
    (
      "세번째 시도에서 열두개 파이를 고쳤고 응답 시간은 일쩌미초, 오류율은 영쩌모퍼센트입니다.",
      "파일을",
    ),
    // A word after a number left out.
    (
      "세번째 시도에서 열두개 파일을 고쳤고 응답 시간은 일쩌미초, 오류율은 영쩌모퍼센트.",
      "0.5%입니다",
    ),
  ];

  for (spoken, word) in refused {
    let finding = found(written, spoken, Language::Ko).expect("the figure templates fill");

    assert!(
      matches!(&finding, Some(Finding::Dropped(dropped)) if dropped.word == word),
      "{spoken}: {finding:?}"
    );
    assert!(finding.unwrap().to_string().contains(&format!("\"{word}\"")));
  }
}

#[test]
fn a_name_the_table_reads_otherwise_is_said_as_the_row_reads_it() {
  let script = "에이하스는 작업을 끝냈습니다.";
  let conversion = convert::convert(script, Language::Ko, &[row("에이하스", "아하스")])
    .expect("the figure templates fill");
  let reverted = r#"{"corrections": [{"written": "에이하스는", "said": "에이하스는"}]}"#;
  let for_this_line = Correction {
    written: "아하스는".to_owned(),
    said: "에이하스는".to_owned(),
  };

  assert_eq!(conversion.line, "아하스는 작업을 끝냈습니다.");
  assert!(
    testing::mends(reverted, &conversion, Language::Ko)
      .unwrap_err()
      .contains("left and wrote neither"),
    "the review answers the line the conversion gave, never the script's word put back"
  );

  // Where the line's own context asks the name read as it was written, the review says so and the line is spoken so.
  let mended = r#"{"corrections": [{"written": "아하스는", "said": "에이하스는"}]}"#;

  assert_eq!(
    testing::mends(mended, &conversion, Language::Ko).as_deref(),
    Ok("에이하스는 작업을 끝냈습니다."),
    "a reading mended for the line's context stands for that line"
  );
  assert_eq!(
    testing::names(&conversion, Language::Ko, &[for_this_line]).expect("the figure templates fill"),
    Vec::<(String, String)>::new(),
    "and it writes no row of the table"
  );

  // A name's reading is not held to its spelling's letters, so the reading itself is agreed.
  assert_eq!(found_in_reading("에이하스", "아하스", Language::Ko), Ok(None));
}

#[test]
fn an_answer_that_leaves_a_word_unread_fails_the_line_naming_it() {
  let script = "오류율은 Qwen입니다.";
  let conversion = convert::convert(script, Language::Ko, &[]).expect("the figure templates fill");
  let unread = r#"{"corrections": []}"#;

  assert_eq!(conversion.line, script, "nothing holds the word, so nothing is put in");

  let failed = testing::mends(unread, &conversion, Language::Ko)
    .expect_err("a word still written in another language's letters is no line")
    .to_string();
  let finding = found(&conversion.line, &conversion.line, Language::Ko)
    .expect("the figure templates fill")
    .unwrap();
  let prompt = testing::prompt(Language::Ko, script, &conversion, Some(&finding));

  assert!(failed.contains("\"Qwen입니다.\""), "{failed}");
  assert!(prompt.contains(&finding.to_string()), "{prompt}");
  assert!(
    prompt.contains("- Qwen입니다.: no row of the table"),
    "the word is asked about by the reason it was left: {prompt}"
  );

  let mended = r#"{"corrections": [{"written": "Qwen입니다.", "said": "퀜입니다."}]}"#;

  assert_eq!(
    testing::mends(mended, &conversion, Language::Ko).as_deref(),
    Ok("오류율은 퀜입니다."),
    "the word read gives a line that stands"
  );
  assert_eq!(
    testing::names(
      &conversion,
      Language::Ko,
      &[Correction {
        written: "Qwen입니다.".to_owned(),
        said: "퀜입니다.".to_owned(),
      }],
    )
    .expect("the figure templates fill"),
    vec![("Qwen".to_owned(), "퀜".to_owned())],
    "the row is keyed to the spelling and read as one, the sentence's ending and the particle left off"
  );
}

#[test]
fn a_correction_says_the_figures_of_the_word_it_replaces_and_names_only_what_stands() {
  // The percent is the rules' own, and a reading of it mended for the line still has to say its figures.
  let settled = convert::convert("12%를 남겼어요", Language::Ko, &[]).expect("the figure templates fill");

  assert_eq!(settled.line, "십이퍼센트를 남겼어요");

  let refused = testing::mends(
    r#"{"corrections": [{"written": "십이퍼센트를", "said": "시비퍼센트를"}]}"#,
    &settled,
    Language::Ko,
  )
  .expect_err("a reading that does not say the figures as they are written");

  assert!(refused.contains("12"), "{refused}");
  assert!(refused.contains("십이퍼센트"), "{refused}");

  // The script's own words, which the conversion touched in no way, are not the review's to rewrite.
  let conversion = convert::convert("Qwen을 봤어요", Language::Ko, &[]).expect("the figure templates fill");

  assert!(
    testing::mends(
      r#"{"corrections": [{"written": "봤어요", "said": "보았습니다"}]}"#,
      &conversion,
      Language::Ko,
    )
    .expect_err("a word nothing was said for stands as the script wrote it")
    .contains("left and wrote neither")
  );

  // A correction names a word of the converted line, never the script's spelling put back.
  let named = convert::convert("Nuxt를 불렀어요", Language::Ko, &[row("Nuxt", "넉스트")])
    .expect("the figure templates fill");

  assert_eq!(named.line, "넉스트를 불렀어요");
  assert_eq!(
    testing::mends(
      r#"{"corrections": [{"written": "Nuxt를", "said": "넉스트를"}]}"#,
      &named,
      Language::Ko,
    )
    .expect_err("the script's spelling stands in no word of the line"),
    "the correction names \"Nuxt를\", which the conversion left and wrote neither"
  );
}
