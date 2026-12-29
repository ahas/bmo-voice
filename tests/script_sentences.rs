//! A script cut into its sentences (docs/boundary-api.md, 「Script readings」).

use bmo_voice::script::sentences::sentences_of;

use super::other_languages::lines;

#[test]
fn a_full_stop_the_sentence_carries_on_from_ends_none() {
  for script in [
    "A. B. Tester and A.B. Tester met.",
    "Bring fruit, e.g. apples.",
    "It stopped. then it ran.",
  ] {
    assert_eq!(sentences_of(script), [script]);
  }
}

#[test]
fn a_real_sentence_end_after_a_word_or_a_letter_still_cuts() {
  assert_eq!(sentences_of("He met Tester Jr. Then he left."), ["He met Tester Jr.", "Then he left."]);
  assert_eq!(sentences_of("Plan B. 3 testers came."), ["Plan B.", "3 testers came."]);
  assert_eq!(sentences_of("Ask A.\nTester is here."), ["Ask A.", "Tester is here."]);

  for said in lines()["sentenceEnds"].as_array().expect("cases") {
    let said: Vec<&str> =
      said.as_array().expect("sentences").iter().filter_map(|one| one.as_str()).collect();

    assert_eq!(sentences_of(&said.join(" ")), said);
  }
}
