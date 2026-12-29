use bmo_voice::policy::POLICY;
use bmo_voice::speech::live_models::FRAME_SAMPLES;
use bmo_voice::speech::proof::Proofs;
use bmo_voice::speech::speaker::Tracked;

const SECOND: usize = 100;

fn hear(proofs: &mut Proofs, frames: usize, voices: &[u32]) -> Vec<(Tracked, usize)> {
  proofs
    .hear(1, &vec![1; frames * FRAME_SAMPLES], &vec![voices.to_vec(); frames])
    .into_iter()
    .map(|(voice, sound)| (voice, sound.len() / FRAME_SAMPLES / SECOND))
    .collect()
}

#[test]
fn short_stretches_said_alone_add_up_to_a_check_and_words_said_over_another_voice_do_not() {
  let mut proofs = Proofs::new(POLICY.background);
  let first = Tracked {
    tracker: 1,
    number: 1,
  };

  assert!(hear(&mut proofs, SECOND, &[1]).is_empty());
  assert!(hear(&mut proofs, 5 * SECOND, &[1, 2]).is_empty());
  assert_eq!(hear(&mut proofs, SECOND, &[1]), [(first, 2)]);
  // Asked again only after more of it, and never past the window.
  assert!(hear(&mut proofs, SECOND / 2, &[1]).is_empty());
  assert_eq!(hear(&mut proofs, 10 * SECOND, &[1]), [(first, 6)]);

  proofs.proven(first);

  assert!(hear(&mut proofs, 10 * SECOND, &[1]).is_empty());
}
