//! The mechanical conversion of a line's written words (docs/voice-plan.md, 「The mechanical conversion」): every
//! reading the voice name table agrees put in where it says a whole word, every figure the figure rules settle said
//! in the runs one breath asks, the particle after a name following the reading it now stands on, every word it
//! cannot say whole left as the line wrote it, and the two lists telling what was changed and what was left. The
//! matching of a spelling itself is `tests/script_figures.rs`; nothing here looks at it again.

use bmo_voice::script::convert::{self, Change, Left, Reason, Rule};
use bmo_voice::script::laughter::Noises;
use bmo_voice::script::reading::{Language, VoiceName};
use bmo_voice::script::spoken::{CODE_CLOSE, CODE_OPEN};
use bmo_voice::script::unconverted::found;
use bmo_voice::store::voices;

/// A row of the voice name table.
fn row(written: &str, ko: &str, en: &str) -> VoiceName {
  VoiceName::of(written, &[("ko", ko), ("en", en)])
}

/// What the conversion changed, each as the word it wrote, the word it put in and the rule that said them.
fn changed(conversion: &convert::Converted) -> Vec<String> {
  conversion
    .changed
    .iter()
    .map(|change| format!("{}→{}:{}", change.written, change.said, name_of(change)))
    .collect()
}

/// What the conversion left, each as the word it left and the reason it left it.
fn left(conversion: &convert::Converted) -> Vec<String> {
  conversion
    .left
    .iter()
    .map(|left| format!("{}:{}", left.written, reason_name(left)))
    .collect()
}

fn name_of(change: &Change) -> &'static str {
  match change.rule {
    Rule::Name => "name",
    Rule::Particle => "particle",
    Rule::Figure => "figure",
    Rule::Letters => "letters",
    Rule::Laughter => "laughter",
  }
}

fn reason_name(left: &Left) -> &'static str {
  match left.reason {
    Reason::NoRule => "no-rule",
    Reason::Partial => "partial",
    Reason::NoReading => "no-reading",
    Reason::Refused => "refused",
    Reason::Several => "several",
    Reason::Mark => "mark",
  }
}

#[test]
fn a_row_is_put_in_where_it_says_the_whole_word() {
  let names = [row("OpenAI", "오픈아이", "")];

  let conversion = convert::convert("OpenAI 모델을 봤어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "오픈아이 모델을 봤어요");
  assert_eq!(changed(&conversion), vec!["OpenAI→오픈아이:name"]);
  assert_eq!(left(&conversion), Vec::<String>::new(), "nothing is left of the line");
}

#[test]
fn a_row_is_read_whatever_case_the_line_spells_its_spelling_in() {
  let names = [
    row("OpenAI", "오픈아이", ""),
    row("GPT-4", "지피티포", ""),
    row("S2-Pro", "에스투프로", ""),
  ];

  let conversion = convert::convert("openai의 GPT-4와 s2-pro", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "오픈아이의 지피티포와 에스투프로");
  assert_eq!(
    changed(&conversion),
    vec!["openai→오픈아이:name", "GPT-4→지피티포:name", "s2-pro→에스투프로:name"],
    "the table is keyed without regard to case, and a spelling holding a hyphen is read as it is keyed"
  );
  assert_eq!(left(&conversion), Vec::<String>::new());
}

#[test]
fn a_word_only_partly_said_is_left_whole_and_never_half_written() {
  let names = [row("bmo", "비모에옴", "")];

  let conversion = convert::convert("bmo-voice를 켰어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    conversion.line, "bmo-voice를 켰어요",
    "a reading is never written into part of a word, and the mark it broke the word on never stands between the parts"
  );
  assert_eq!(changed(&conversion), Vec::<String>::new());
  assert_eq!(left(&conversion), vec!["bmo-voice를:partial"]);
  assert!(
    !conversion.line.contains("비모에옴"),
    "a word the conversion left is not answered with the reading it could not put in"
  );
}

#[test]
fn the_particle_after_a_name_follows_the_reading_put_in() {
  let names = [row("GPT-4", "지피티사", ""), row("S2-Pro", "에스투프로", "")];

  let open = convert::convert("GPT-4을 씁니다", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(open.line, "지피티사를 씁니다", "an open reading takes the open form");
  assert_eq!(
    changed(&open),
    vec!["GPT-4→지피티사:name", "을→를:particle"],
    "the particle is a change of its own, told by its own rule"
  );

  let liquid = convert::convert("S2-Pro으로 갑니다", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    liquid.line, "에스투프로로 갑니다",
    "a reading closing on ㄹ takes the open form, however it ends"
  );
  assert_eq!(changed(&liquid), vec!["S2-Pro→에스투프로:name", "으로→로:particle"]);

  let already =
    convert::convert("AI을 불렀어요", Language::Ko, &[row("AI", "인공지능", "")], &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(already.line, "인공지능을 불렀어요");
  assert_eq!(
    changed(&already),
    vec!["AI→인공지능:name"],
    "a particle already in the form the reading asks is no change"
  );
}

#[test]
fn a_reading_is_put_in_as_the_row_writes_it_spaces_and_all() {
  let names = [
    row("WWW2027", "더블류 더블류 이천이십칠", ""),
    row("Microsoft Research", "마이크로소프트 리서치", ""),
  ];

  let spaced = convert::convert("WWW2027에서 만났어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(spaced.line, "더블류 더블류 이천이십칠에서 만났어요");
  assert_eq!(
    left(&spaced),
    Vec::<String>::new(),
    "a reading of two runs is no reason to leave the word"
  );

  let across = convert::convert("Microsoft Research에서 왔어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(across.line, "마이크로소프트 리서치에서 왔어요");
  assert_eq!(changed(&across), vec!["Microsoft Research→마이크로소프트 리서치:name"]);
  assert_eq!(left(&across), Vec::<String>::new(), "a spelling across a space is one word");
}

#[test]
fn a_row_that_says_nothing_in_the_lines_language_leaves_the_word() {
  let names = [row("NYU", "", "N Y U")];

  let korean = convert::convert("NYU에서 만났어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(korean.line, "NYU에서 만났어요");
  assert_eq!(
    left(&korean),
    vec!["NYU에서:no-reading"],
    "a row keyed to a spelling the table gives no Korean reading for is no reading to put in"
  );

  let english = convert::convert("NYU said so", Language::En, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(english.line, "N Y U said so", "the same row says it in the language it does hold");
  assert_eq!(
    left(&english),
    Vec::<String>::new(),
    "an English line's own words hold nothing a voice cannot say"
  );
}

#[test]
fn two_rows_agreeing_different_readings_leave_the_word_unread() {
  let names = [row("Ais", "아이에스", ""), row("AIS", "에이아이에스", "")];

  let conversion = convert::convert("Ais를 불렀어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    conversion.line, "Ais를 불렀어요",
    "which of two readings is right is the line's to say, and a row is read the same way in every line"
  );
  assert_eq!(left(&conversion), vec!["Ais를:several"]);
}

#[test]
fn a_reading_the_check_refuses_is_not_put_in() {
  let names = [row("ahas", "ahas 에이치", "")];

  let conversion = convert::convert("ahas를 불렀어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "ahas를 불렀어요");
  assert_eq!(
    left(&conversion),
    vec!["ahas를:refused"],
    "a row whose own reading holds a Latin letter is no reading to put in"
  );
}

#[test]
fn a_word_of_an_address_a_path_or_code_is_left_whole() {
  let names = [row("example", "예제", "")];

  let address =
    convert::convert("https://example.com에서 열었다", Language::Ko, &names, &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(address.line, "https://example.com에서 열었다");
  assert_eq!(left(&address), vec!["https://example.com에서:mark"]);

  let code = convert::convert(
    &format!("{CODE_OPEN}bmo{CODE_CLOSE}를 켰어요"),
    Language::Ko,
    &names,
    &Noises::default(),
  )
  .expect("the figure templates fill");

  assert_eq!(code.line, format!("{CODE_OPEN}bmo{CODE_CLOSE}를 켰어요"));
  assert_eq!(
    left(&code),
    vec![format!("{CODE_OPEN}bmo{CODE_CLOSE}를:mark")],
    "code is said for what it names, so no reading is put into it"
  );
}

#[test]
fn a_word_nothing_says_is_left_and_named_once() {
  let names = [row("OpenAI", "오픈아이", "")];

  let conversion =
    convert::convert("HY-MT3와 Vl을 OpenAI가 올렸다", Language::Ko, &names, &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(conversion.line, "HY-MT3와 Vl을 오픈아이가 올렸다");
  assert_eq!(
    left(&conversion),
    vec!["HY-MT3와:no-rule", "Vl을:no-rule"],
    "a roman word no row of the table holds is named once, whole, and stands in the line once too"
  );
  assert_eq!(
    changed(&conversion),
    vec!["OpenAI→오픈아이:name"],
    "the particle the line wrote already fits the reading it now stands on"
  );
}

#[test]
fn a_line_with_nothing_to_say_needs_nothing() {
  let names = voices::shipped_names();

  let conversion = convert::convert(
    "오늘 아침 브리핑입니다. 시장은 어제보다 조금 안정을 되찾았습니다.",
    Language::Ko,
    &names,
    &Noises::default(),
  )
  .expect("the figure templates fill");

  assert_eq!(conversion.line, "오늘 아침 브리핑입니다. 시장은 어제보다 조금 안정을 되찾았습니다.");
  assert!(conversion.changed.is_empty(), "a line of the language's own letters changes nothing");
  assert!(conversion.left.is_empty(), "and leaves nothing for a review");
}

#[test]
fn the_readings_the_table_seeds_are_put_in_by_the_table_rule() {
  let names = voices::shipped_names();

  let conversion = convert::convert("11월 5일에 만났어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "십일월 오일에 만났어요");
  assert_eq!(
    changed(&conversion),
    vec!["11월→십일월:name", "5일→오일:name"],
    "the settled readings of a date are put in as rows, the longer spelling first"
  );
  assert_eq!(left(&conversion), Vec::<String>::new());
}

#[test]
fn a_figure_with_its_unit_is_said_in_one_breath() {
  let conversion =
    convert::convert("61%가 올랐고 6개를 쌓았습니다.", Language::Ko, &[], &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(conversion.line, "육십일퍼센트가 올랐고 여섯개를 쌓았습니다.");
  assert_eq!(
    changed(&conversion),
    vec!["61%가→육십일퍼센트가:figure", "6개를→여섯개를:figure"],
    "a unit or a counter written onto a figure stands on it with no space between"
  );
  assert_eq!(left(&conversion), Vec::<String>::new());

  let won = convert::convert("5000원을 냈어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(won.line, "오천원을 냈어요", "a long round number is short enough for one run");
}

#[test]
fn a_long_number_is_broken_after_its_hundreds_once() {
  let item = convert::convert("#4429를 열었어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    item.line, "사천사백 이십구번을 열었어요",
    "the mark gives its counter once and the number breaks after its hundreds, the counter on the last run"
  );
  assert_eq!(changed(&item), vec!["#4429를→사천사백 이십구번을:figure"]);

  let written = convert::convert("4429번을 열었어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    written.line, "사천사백 이십구번을 열었어요",
    "a counter the line already writes is not said twice"
  );

  let plain = convert::convert("4429가 남았어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(plain.line, "사천사백 이십구가 남았어요");
}

#[test]
fn a_decimal_and_a_version_are_one_run_with_the_point_tensed() {
  let decimal = convert::convert("99.5초 걸렸어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    decimal.line, "구십구쩌모초 걸렸어요",
    "the point is tensed and its final consonant carried onto the figure after it"
  );

  let version = convert::convert("0.5.5가 나왔어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(version.line, "영쩌모쩌모가 나왔어요", "the parts of a version are one run");
}

#[test]
fn the_parts_of_a_date_and_of_a_time_are_each_a_run() {
  let date = convert::convert("2026-12-03에 만났어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(date.line, "이천이십육년 십이월 삼일에 만났어요");

  let clock = convert::convert("03:47에 알렸어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(clock.line, "세시 사십칠분에 알렸어요", "each part carries its own counter");
}

#[test]
fn an_identifier_is_said_by_its_first_four_characters() {
  let hash = convert::convert("f1ddc8b를 올렸어요", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    hash.line, "에프일디디를 올렸어요",
    "the first four characters are one run, the rest of the hash is left out, and the word beside it stays"
  );
  assert_eq!(changed(&hash), vec!["f1ddc8b를→에프일디디를:figure"]);

  let digest = convert::convert("7cb61f8가 그 커밋", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(
    digest.line, "칠시비육이 그 커밋",
    "figures among the letters are said by their own words"
  );
}

#[test]
fn a_figure_nothing_asks_a_reading_of_is_said_in_sino_korean_and_checked_as_written() {
  for (written, said) in [
    ("0초", "영초"),
    ("5초가", "오초가"),
    ("42를 불렀어", "사십이를 불렀어"),
    ("5820 Teams에", "오천팔백 이십 Teams에"),
    ("Qwen 3이 나왔어", "Qwen 삼이 나왔어"),
  ] {
    let conversion =
      convert::convert(written, Language::Ko, &[], &Noises::default()).expect("the figure templates fill");

    assert_eq!(conversion.line, said, "{written}");
    assert_eq!(conversion.basis, written, "its other right readings stay the caller's");
    assert!(conversion.left.iter().all(|left| left.reason == Reason::NoRule), "{written}");
  }
}

#[test]
fn a_counter_is_known_before_the_copula_and_the_short_endings_written_onto_it() {
  said_and_held("3개입니다", "세개입니다");
  said_and_held("5명일 때", "다섯명일 때");
  said_and_held("7시입니다", "일곱시입니다");
  said_and_held("3시엔", "세시엔");
  said_and_held("2명이죠", "두명이죠");
  said_and_held("2명임", "두명임");
}

#[test]
fn a_short_figure_before_the_item_word_is_said_as_a_number_and_left_with_both_readings() {
  for (written, said, readings) in [
    ("3번을 눌러", "삼번을 눌러", ["세번을", "삼번을"]),
    ("3번입니다", "삼번입니다", ["세번입니다", "삼번입니다"]),
    ("제3번을 눌러", "제삼번을 눌러", ["제세번을", "제삼번을"]),
    ("12 번 울렸어", "십이 번 울렸어", ["열두", "십이"]),
  ] {
    let conversion =
      convert::convert(written, Language::Ko, &[], &Noises::default()).expect("the figure templates fill");

    assert_eq!(conversion.line, said);
    assert_eq!(conversion.basis, written);
    assert_eq!(conversion.left.len(), 1, "{written}");
    assert_eq!(conversion.left[0].reason, Reason::Several);
    assert_eq!(conversion.left[0].readings, readings);
    assert_eq!(
      written.replacen(&conversion.left[0].written, readings[1], 1),
      conversion.line,
      "a reading stands in place of the word as written"
    );
  }

  for written in ["3번째", "3번지", "3번호", "0번", "123번", "#3번", "3 번역"] {
    let conversion =
      convert::convert(written, Language::Ko, &[], &Noises::default()).expect("the figure templates fill");

    assert_eq!(left(&conversion), Vec::<String>::new(), "{written}");
  }
}

#[test]
fn a_word_holding_a_mark_the_rules_do_not_say_is_left_whole() {
  let conversion =
    convert::convert("1.1.0-0.nightly.20261202이 그 빌드", Language::Ko, &[], &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(
    conversion.line, "1.1.0-0.nightly.20261202이 그 빌드",
    "a run holding a roman word the table does not hold is never half-said, and no mark is echoed inside what was said"
  );
  assert_eq!(left(&conversion), vec!["1.1.0-0.nightly.20261202이:no-rule"]);
}

#[test]
fn the_words_the_rules_write_stand_to_the_check_of_spoken_words() {
  for written in [
    "61%가 올랐고 6개를 쌓았습니다.",
    "#4429를 열었어요",
    "4429가 남았어요",
    "99.5초 걸렸어요",
    "0.5.5가 나왔어요",
    "2026-12-03에 만났어요",
    "03:47에 알렸어요",
    "f1ddc8b를 올렸어요",
    "5000원을 냈어요",
    "3.5%를 12시에 냈어요",
    "Job#5650으로 넘겼어요",
  ] {
    let conversion =
      convert::convert(written, Language::Ko, &[], &Noises::default()).expect("the figure templates fill");

    assert!(
      conversion.left.is_empty(),
      "{written} left {:?}, which the rules should say or the check should not refuse",
      conversion.left
    );
    assert_eq!(
      found(written, &conversion.line, Language::Ko).expect("the figure templates fill"),
      None,
      "the words the rules wrote for {written} are refused: {:?}",
      conversion.line
    );
  }
}

#[test]
fn an_english_line_leaves_its_figures_to_the_review() {
  let conversion = convert::convert(
    "The build 4429 took 61% longer, see docs/layout.",
    Language::En,
    &[],
    &Noises::default(),
  )
  .expect("the figure templates fill");

  assert_eq!(conversion.line, "The build 4429 took 61% longer, see docs/layout.");
  assert_eq!(
    left(&conversion),
    vec!["4429:no-rule", "61%:no-rule", "docs/layout.:mark"],
    "its figures are read in English by the review and no Korean reading is put into them, so a mark a figure is \
     written with is no mark of an address, a path or code, and a path keeps being one"
  );
}

#[test]
fn a_spelling_inside_a_longer_word_is_no_name() {
  let names = [row("OpenAI", "오픈아이", "")];

  let conversion = convert::convert("OpenAIModel을 불렀어요", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "OpenAIModel을 불렀어요");
  assert_eq!(left(&conversion), vec!["OpenAIModel을:no-rule"]);
}

#[test]
fn a_capital_letter_abbreviation_the_table_has_no_row_for_is_said_by_the_names_of_its_letters() {
  let conversion =
    convert::convert("PR 올렸어", Language::Ko, &voices::shipped_names(), &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(conversion.line, "피알 올렸어");
  assert_eq!(changed(&conversion), vec!["PR→피알:letters"]);
  assert_eq!(left(&conversion), Vec::<String>::new());

  let conversion = convert::convert("API를 쓰고 CI가 돌아요.", Language::Ko, &[], &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "에이피아이를 쓰고 시아이가 돌아요.");
  assert_eq!(changed(&conversion), vec!["API→에이피아이:letters", "CI→시아이:letters"]);
}

#[test]
fn the_platforms_own_name_is_the_tables_reading_and_never_its_letters() {
  let conversion =
    convert::convert("BMO가 말해요", Language::Ko, &voices::shipped_names(), &Noises::default())
      .expect("the figure templates fill");

  assert_eq!(conversion.line, "비모가 말해요");
  assert_eq!(changed(&conversion), vec!["BMO→비모:name"]);

  let conversion =
    convert::convert("ahas에게 보냈어요", Language::Ko, &voices::shipped_names(), &Noises::default())
      .expect("fills");

  assert_eq!(conversion.line, "하스에게 보냈어요");
}

#[test]
fn only_a_word_of_capital_letters_alone_is_said_by_its_letters() {
  for line in ["Qwen 모델", "A 항목", "PR2 열기", "CI/CD 켜기", "iOS 앱", "PRs 열기", "PR리뷰 열기"]
  {
    let conversion =
      convert::convert(line, Language::Ko, &[], &Noises::default()).expect("the figure templates fill");

    assert_eq!(conversion.line, line, "{line} stands as written");
    assert!(conversion.changed.iter().all(|change| change.rule != Rule::Letters), "{line}");
  }

  let english = convert::convert("open the PR now", Language::En, &[], &Noises::default()).expect("fills");

  assert_eq!(english.line, "open the PR now", "an English line's abbreviations are English's to say");
}

/// Converts a Korean line against the seeded table and expects every word of it said.
fn said_whole(written: &str, expected: &str) {
  let conversion = convert::convert(written, Language::Ko, &voices::shipped_names(), &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, expected, "{written}");
  assert_eq!(left(&conversion), Vec::<String>::new(), "{written}");
}

#[test]
fn an_item_number_is_said_with_what_it_numbers_and_the_particle_it_asks() {
  said_whole("Job#5650으로", "작업 오천육백 오십번으로");
  said_whole("Job#5650은", "작업 오천육백 오십번은");
  said_whole("Job#5483을", "작업 오천사백 팔십삼번을");
  said_whole("Job#5642는", "작업 오천육백 사십이번은");
  said_whole("Job#5642를", "작업 오천육백 사십이번을");
  said_whole("Job#5642로는", "작업 오천육백 사십이번으로는");
}

#[test]
fn an_item_number_is_read_spaced_bracketed_listed_and_after_an_abbreviation() {
  said_whole("Job #5650으로", "작업 오천육백 오십번으로");
  said_whole("(Job#5650)", "(작업 오천육백 오십번)");
  said_whole("Job#5650, Job#5651", "작업 오천육백 오십번, 작업 오천육백 오십일번");
  said_whole("PR#12는", "피알 십이번은");
  said_whole("PR #12는", "피알 십이번은");
  said_whole("#5653 PR", "오천육백 오십삼번 피알");
  said_whole("#5650.", "오천육백 오십번.");
  said_whole("#5650, #5651", "오천육백 오십번, 오천육백 오십일번");
}

#[test]
fn an_item_number_is_read_apart_from_a_name_nothing_says() {
  let conversion = convert::convert("Qwen#3은", Language::Ko, &voices::shipped_names(), &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, "Qwen 삼번은");
  assert_eq!(left(&conversion), vec!["Qwen:no-rule"]);
}

#[test]
fn a_name_with_no_item_number_and_a_path_are_read_as_before() {
  said_whole("Job 시작", "잡 시작");

  let path = convert::convert("docs/a#12", Language::Ko, &voices::shipped_names(), &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(path.line, "docs/a#12");
  assert_eq!(left(&path), vec!["docs/a#12:mark"]);
}

/// Converts an English line against the seeded table and expects every word of it said and held by the check.
fn said_in_english(written: &str, expected: &str) {
  let conversion = convert::convert(written, Language::En, &voices::shipped_names(), &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, expected, "{written}");
  assert_eq!(left(&conversion), Vec::<String>::new(), "{written}");
  assert_eq!(
    found(written, &conversion.line, Language::En).expect("the figure templates fill"),
    None,
    "{written}"
  );
}

#[test]
fn an_english_line_says_an_item_number_in_english_words() {
  said_in_english("Job#5650 is live.", "Job five thousand six hundred fifty is live.");
  said_in_english("Job #5650 is live.", "Job five thousand six hundred fifty is live.");
  said_in_english("I closed PR#12.", "I closed PR twelve.");
  said_in_english("Job#5650's build passed.", "Job five thousand six hundred fifty's build passed.");
}

#[test]
fn an_english_line_leaves_whole_an_item_number_with_a_korean_particle() {
  let written = "Check Job#5650을 before the next release today.";
  let conversion = convert::convert(written, Language::En, &voices::shipped_names(), &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(conversion.line, written);
  assert_eq!(left(&conversion), vec!["#5650을:mark"]);
}

#[test]
fn written_laughter_is_a_change_that_says_nothing_in_a_language_with_rules_and_without() {
  let names = [row("OpenAI", "오픈아이", "")];
  let korean = convert::convert("OpenAI ㅎㅎ OpenAI", Language::Ko, &names, &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(korean.line, "오픈아이 오픈아이");
  assert_eq!(changed(&korean), vec!["OpenAI→오픈아이:name", "ㅎㅎ→:laughter", "OpenAI→오픈아이:name"]);

  let german = Language::parse("de").expect("a language");
  let other = convert::convert("Gut hahaha.", german, &[], &Noises::default()).expect("no template");

  assert_eq!(other.line, "Gut.");
  assert_eq!(changed(&other), vec!["hahaha→:laughter"]);
  assert_eq!(left(&other), Vec::<String>::new());
}

/// Converts a Korean line and expects every word of it said as `expected`, with nothing the check finds.
fn said_and_held(written: &str, expected: &str) {
  said_whole(written, expected);
  assert_eq!(
    found(written, expected, Language::Ko).expect("the figure templates fill"),
    None,
    "{written}"
  );
}

#[test]
fn a_word_parts_at_brackets_quotation_marks_and_the_dots_of_a_sentence() {
  said_and_held("고쳤어(Job#1234).", "고쳤어(작업 천이백 삼십사번).");
  said_and_held("[Job#1234] 고쳤어", "작업 천이백 삼십사번 고쳤어");
  said_and_held("[Job #1234].", "작업 천이백 삼십사번.");
  said_and_held("개(Job#12·Job#34)를", "개(작업 십이번·작업 삼십사번)을");
  said_and_held("봤어,Job#12", "봤어,작업 십이번");
  said_and_held("커밋(API)이", "커밋(에이피아이)가");
  said_and_held("API(문서)를", "에이피아이(문서)를");
  said_and_held("“API”를", "“에이피아이”를");
  said_and_held("하스(ahas)가", "하스(하스)가");
  said_and_held("BMO(비모)는", "비모(비모)는");
  said_and_held("29일(화)에", "이십구일(화)에");
  said_and_held("'Job#1234'를", "'작업 천이백 삼십사번'을");
}

#[test]
fn a_day_is_read_only_written_onto_its_figure() {
  said_and_held("29일에", "이십구일에");

  let spaced = convert::convert("3 일정", Language::Ko, &voices::shipped_names(), &Noises::default())
    .expect("the figure templates fill");

  assert_eq!(spaced.line, "삼 일정");
  assert_eq!(spaced.basis, "3 일정", "it is no day, so its reading is the default");
}

#[test]
fn latin_letters_written_onto_a_korean_word_open_a_word() {
  said_and_held("새API를", "새에이피아이를");
  said_and_held("작업Job#12를", "작업작업 십이번을");
  said_and_held("작업#12", "작업 십이번");
  said_and_held("우리BMO가", "우리비모가");
}

#[test]
fn code_an_address_and_a_dotted_name_are_never_parted() {
  for written in [
    "example.com",
    "foo()를",
    "arr[0]",
    "docs/a(b)",
    "(https://example.com/a)",
    "1.1.0-0.nightly.20261202",
  ] {
    let conversion = convert::convert(written, Language::Ko, &voices::shipped_names(), &Noises::default())
      .expect("the figure templates fill");

    assert_eq!(conversion.line, written);
    assert_eq!(conversion.left.len(), 1, "{written}");
    assert_eq!(conversion.left[0].written, written);
  }
}
