//! Written laughter and crying taken out of a line (docs/voice-plan.md, 「Written laughter and crying」).

use bmo_voice::script::laughter::Noises;

fn named(words: &[&str]) -> Noises {
  Noises::Named(words.iter().map(|&word| word.to_owned()).collect())
}

fn said(noises: &Noises, line: &str) -> String {
  noises.stripped(line).line
}

#[test]
fn the_words_an_author_named_are_taken_out_and_what_held_them_is_tidied() {
  let noises = named(&["ㅎㅎㅎ", "hehe"]);

  assert_eq!(said(&noises, "좋아 ㅎㅎㅎ, 그렇게 하자 hehe."), "좋아, 그렇게 하자.");
  assert_eq!(said(&noises, "좋아, ㅎㅎㅎ."), "좋아.");
  assert_eq!(said(&noises, "ㅎㅎㅎ, 좋아"), "좋아");
  assert_eq!(said(&noises, "It works (hehe) now."), "It works now.");
  assert_eq!(said(&noises, "hehe! It works."), "It works.");
  assert_eq!(said(&noises, "It works. hehe"), "It works.");
  assert_eq!(said(&noises, "좋아ㅎㅎㅎ그래"), "좋아 그래");
  assert_eq!(said(&named(&["ㅎㅎ"]), "좋아 ㅎㅎㅎㅎ"), "좋아");
  assert_eq!(said(&named(&["笑"]), "好的笑。"), "好的。");
}

#[test]
fn a_named_word_inside_another_word_stays() {
  let noises = named(&["ha", "각", "55"]);
  let line = "mama hama 각각 155";

  assert_eq!(said(&noises, line), line);
  assert_eq!(said(&noises, "mama ha"), "mama");
}

#[test]
fn a_line_whose_author_named_none_loses_only_what_has_the_shape_of_laughter_or_crying() {
  let shaped = Noises::default();

  assert_eq!(said(&shaped, "Well hahaha that works ㅜㅜ"), "Well that works");
  assert_eq!(said(&shaped, "太好了，哈哈哈，走吧"), "太好了，走吧");

  let kept = "Open www.example.com and docs/aaa/b, AAA 2222 mama hehe 각각 谢谢.";

  assert_eq!(said(&shaped, kept), kept);
}

#[test]
fn an_empty_list_names_nothing_and_no_list_leaves_the_shape_to_tell() {
  let line = "Fine hahaha ㅎㅎ";

  assert_eq!(said(&Noises::of(Some(&[]), None), line), line);
  assert_eq!(said(&Noises::of(None, None), line), "Fine");
}

#[test]
fn a_line_of_laughter_alone_is_silent_and_places_follow_what_was_taken_out() {
  let shaped = Noises::default();

  assert!(shaped.stripped("ㅎㅎㅎ!").silent());
  assert!(!shaped.stripped("...").silent());

  let stripped = shaped.stripped("ㅎㅎ 좋아. 가자");

  assert_eq!(stripped.line, "좋아. 가자");
  assert_eq!(stripped.moved("ㅎㅎ 좋아. ".chars().count()), "좋아. ".chars().count());
}
