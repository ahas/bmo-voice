//! Which voices of a live talk speak from a device (`src/speech/background.rs`): one that goes on while a person
//! speaks, never one that takes turns with them. A talk here is who speaks from which second to which.

use std::collections::BTreeSet;

use bmo_voice::policy::POLICY;
use bmo_voice::speech::background::Tally;

const PERSON: u32 = 1;
const OTHER: u32 = 2;

// Hears `seconds` of a talk in which each `(voice, from, to)` speaks.
fn hear(tally: &mut Tally, seconds: f64, said: &[(u32, f64, f64)]) {
  let frames: Vec<Vec<u32>> = (0..(seconds * 100.0) as u64)
    .map(|frame| {
      let at = frame as f64 / 100.0;

      said
        .iter()
        .filter(|(_, from, to)| (*from..*to).contains(&at))
        .map(|&(voice, ..)| voice)
        .collect()
    })
    .collect();

  tally.hear(&frames);
}

// `count` turns of 3 s, one every 10 s.
fn turns(voice: u32, count: u32) -> Vec<(u32, f64, f64)> {
  (0..count)
    .map(|turn| f64::from(turn) * 10.0 + 2.0)
    .map(|at| (voice, at, at + 3.0))
    .collect()
}

fn background(tally: &Tally) -> BTreeSet<u32> {
  tally.background(&BTreeSet::from([PERSON]))
}

fn under_a_device() -> Tally {
  let mut tally = Tally::new(POLICY.background);
  let mut said = turns(PERSON, 5);

  said.push((OTHER, 0.0, 50.0));
  hear(&mut tally, 50.0, &said);
  tally
}

#[test]
fn a_voice_that_goes_on_while_a_person_speaks_is_background_until_restored() {
  let mut tally = under_a_device();

  assert_eq!(background(&tally), BTreeSet::from([OTHER]));
  assert!(tally.background(&BTreeSet::new()).is_empty(), "with nobody known nobody is background");
  assert!(tally.background(&BTreeSet::from([PERSON, OTHER])).is_empty(), "a known person never is");

  tally.restore(OTHER);
  assert!(background(&tally).is_empty());
}

#[test]
fn a_voice_that_takes_turns_or_talks_over_once_is_not_background() {
  let mut tally = Tally::new(POLICY.background);
  let mut said = turns(PERSON, 6);

  said.extend((0..6).map(|turn| f64::from(turn) * 10.0 + 6.0).map(|at| (OTHER, at, at + 3.0)));
  said.push((OTHER, 22.0, 25.0));
  hear(&mut tally, 60.0, &said);

  assert!(background(&tally).is_empty());
}

#[test]
fn a_speaker_heard_under_a_second_number_every_time_is_not_background() {
  let mut tally = Tally::new(POLICY.background);
  let mut said = turns(PERSON, 9);

  said.extend(turns(OTHER, 9));
  hear(&mut tally, 90.0, &said);

  assert!(background(&tally).is_empty());
}

#[test]
fn a_second_number_heard_only_now_and_then_alongside_its_speaker_is_not_background() {
  let mut tally = Tally::new(POLICY.background);
  let mut said = turns(PERSON, 9);

  said.extend(turns(OTHER, 9).into_iter().step_by(2));
  hear(&mut tally, 90.0, &said);

  assert!(background(&tally).is_empty());
}

#[test]
fn a_voice_that_has_come_to_take_turns_is_a_persons_again() {
  let mut tally = under_a_device();
  let mut said = turns(PERSON, 2);

  said.extend((0..2).map(|turn| f64::from(turn) * 10.0 + 7.0).map(|at| (OTHER, at, at + 2.0)));
  hear(&mut tally, 20.0, &said);
  assert_eq!(
    background(&tally),
    BTreeSet::from([OTHER]),
    "three of the latest five were still covered"
  );

  hear(&mut tally, 10.0, &[(PERSON, 2.0, 5.0), (OTHER, 7.0, 9.0)]);
  assert!(background(&tally).is_empty());
}
