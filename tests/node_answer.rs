//! What a voice node's answer to a line must say (`docs/boundary-api.md`, 「The voice servers and the card」): the
//! sound's `seconds` are named or the answer is refused, and the node's other measurements are carried as absent
//! where it names none.

use bmo_voice::speech::node::{Failure, spoken_of};

#[test]
fn an_answer_naming_no_seconds_is_refused_naming_them() {
  let refused = spoken_of(r#"{"status":200,"loadSeconds":1.5}"#).expect_err("no seconds are named");

  assert_eq!(refused.kind, Failure::BadAnswer);
  assert!(refused.to_string().contains("seconds"), "{refused}");
}

#[test]
fn the_measurements_beside_the_seconds_are_absent_where_the_answer_names_none() {
  let bare = spoken_of(r#"{"status":200,"seconds":2.5}"#).expect("the seconds are named");

  assert_eq!(bare.seconds, 2.5);
  assert_eq!(
    (bare.load_seconds, bare.speak_seconds, bare.load_parts, bare.checkpoint),
    (None, None, None, None)
  );

  let whole = spoken_of(
    r#"{"status":200,"seconds":2.5,"loadSeconds":0.0,"speakSeconds":1.25,"loadParts":"a 1s","checkpoint":"voice-a"}"#,
  )
  .expect("every measurement is named");

  assert_eq!(
    (
      whole.load_seconds,
      whole.speak_seconds,
      whole.load_parts.as_deref(),
      whole.checkpoint.as_deref()
    ),
    (Some(0.0), Some(1.25), Some("a 1s"), Some("voice-a"))
  );
}
