//! The parts of the voices kept (`src/speech/parts.rs`): a voice taken out holds no part and no sound of its own in
//! one. A sound here says when it was said by its amplitude.

use bmo_voice::policy::POLICY;
use bmo_voice::speech::live_models::FRAME_SAMPLES;
use bmo_voice::speech::parts::{Cut, Parts};
use bmo_voice::speech::tracker::Heard;

const PERSON: u32 = 1;
const DEVICE: u32 = 2;

// Hears `frames` frames in which `voices` speak, the sound `value`, none of the voices in `out` kept.
fn hear(parts: &mut Parts, frames: usize, voices: &[u32], value: i16, out: &[u32]) -> Vec<Cut> {
  (0..frames.div_ceil(20))
    .flat_map(|step| {
      let count = 20.min(frames - step * 20);
      let heard = Heard {
        tracker: 1,
        before: 0,
        frames: vec![voices.to_vec(); count],
        unnumbered: vec![false; count],
      };

      parts.hear(&vec![value; count * FRAME_SAMPLES], &heard, |voice| !out.contains(&voice))
    })
    .collect()
}

#[test]
fn a_persons_words_over_a_voice_taken_out_are_a_part_with_no_stretch_of_that_voice_alone() {
  let mut parts = Parts::new(POLICY.talk, 300, 1_200);
  let mut cuts = hear(&mut parts, 300, &[DEVICE], 7, &[DEVICE]);

  cuts.extend(hear(&mut parts, 100, &[PERSON, DEVICE], 9, &[DEVICE]));
  cuts.extend(hear(&mut parts, 300, &[DEVICE], 7, &[DEVICE]));

  let [part] = cuts.as_slice() else {
    panic!("one part: {cuts:?}");
  };
  let heard: Vec<i16> = part.samples.iter().copied().filter(|&sample| sample != 0).collect();

  assert_eq!((part.owner, part.taken), (PERSON, false));
  assert_eq!(heard.iter().filter(|&&sample| sample == 9).count(), 100 * FRAME_SAMPLES);
  // No more than 150 ms of the other voice on either side.
  assert!(heard.len() <= 130 * FRAME_SAMPLES, "{}", heard.len());
  assert!(part.alone.is_empty());
}

#[test]
fn a_part_whose_voice_is_taken_out_ends_and_the_words_said_over_it_open_one_of_their_own() {
  let mut parts = Parts::new(POLICY.talk, 300, 1_200);

  assert!(hear(&mut parts, 100, &[DEVICE], 7, &[]).is_empty());
  assert!(hear(&mut parts, 100, &[PERSON, DEVICE], 9, &[]).is_empty());

  let taken = hear(&mut parts, 20, &[DEVICE], 7, &[DEVICE]);
  let [device] = taken.as_slice() else {
    panic!("the taken part: {taken:?}");
  };

  assert_eq!((device.owner, device.taken, device.from, device.to), (DEVICE, true, 0, 32_000));
  assert_eq!(device.alone.len(), 100 * FRAME_SAMPLES);
  // The stretch the other voice spoke over is no sound of it alone.
  assert!(device.solo.len() == 100 * FRAME_SAMPLES && device.solo.iter().all(|&sample| sample != 9));
  assert_eq!(parts.owner(), Some(PERSON));

  let cuts = hear(&mut parts, 200, &[DEVICE], 7, &[DEVICE]);

  assert_eq!(
    cuts.iter().map(|cut| (cut.owner, cut.spoken.len())).collect::<Vec<_>>(),
    [(PERSON, 16_000)]
  );
}

#[test]
fn a_part_is_cut_at_the_length_it_is_made_with() {
  let mut parts = Parts::new(POLICY.talk, 300, 1_200).cut_at(2_000);
  let cuts = hear(&mut parts, 500, &[DEVICE], 7, &[]);

  assert_eq!(cuts.iter().map(|cut| cut.to - cut.from).collect::<Vec<_>>(), [32_000, 32_000]);
}

#[test]
fn a_long_part_whose_voice_is_taken_out_is_handed_on_in_stretches() {
  let mut parts = Parts::new(POLICY.talk, 300, 1_200).taken_at(2_000);

  assert!(hear(&mut parts, 500, &[DEVICE], 7, &[]).is_empty());

  let taken = hear(&mut parts, 20, &[DEVICE], 7, &[DEVICE]);
  let places: Vec<(u64, u64, usize)> =
    taken.iter().map(|cut| (cut.from, cut.to, cut.samples.len())).collect();

  assert_eq!(places, [(0, 32_000, 32_000), (32_000, 64_000, 32_000), (64_000, 80_000, 16_000)]);
}
