//! What each voice a live talk numbers said while no other voice spoke, which alone can prove it a registered
//! person's: words said over another voice carry both, and would prove either.

use std::collections::{HashMap, VecDeque};

use super::live_models::FRAME_SAMPLES;
use super::speaker::Tracked;
use super::turn::SAMPLE_RATE;
use crate::policy::BackgroundPolicy;

#[derive(Debug, Default)]
struct Solo {
  /// The latest of it, `proof_window_ms` at most.
  sound: VecDeque<i16>,
  samples: usize,
  /// The length at which it is checked next.
  due: usize,
  proven: bool,
}

#[derive(Debug)]
pub struct Proofs {
  least: usize,
  window: usize,
  again: usize,
  tracker: u64,
  voices: HashMap<u32, Solo>,
}

impl Proofs {
  pub fn new(policy: BackgroundPolicy) -> Self {
    let samples = |ms: u64| (ms * u64::from(SAMPLE_RATE) / 1_000) as usize;

    Self {
      least: samples(policy.proof_ms),
      window: samples(policy.proof_window_ms),
      again: samples(policy.proof_again_ms),
      tracker: 0,
      voices: HashMap::new(),
    }
  }

  /// Takes in the next frames the tracker `tracker` judged, and answers each voice now due a check with its latest
  /// sound said alone.
  pub fn hear(&mut self, tracker: u64, sound: &[i16], frames: &[Vec<u32>]) -> Vec<(Tracked, Vec<i16>)> {
    if self.tracker != tracker {
      self.tracker = tracker;
      self.voices.clear();
    }

    let mut grown = Vec::new();

    for (sound, voices) in sound.as_chunks::<FRAME_SAMPLES>().0.iter().zip(frames) {
      let &[number] = voices.as_slice() else {
        continue;
      };
      let solo = self.voices.entry(number).or_insert_with(|| Solo {
        due: self.least,
        ..Solo::default()
      });

      if solo.proven {
        continue;
      }

      solo.sound.extend(sound);
      solo.samples += sound.len();

      while solo.sound.len() > self.window {
        solo.sound.pop_front();
      }

      if !grown.contains(&number) {
        grown.push(number);
      }
    }

    grown
      .into_iter()
      .filter_map(|number| {
        let solo = self.voices.get_mut(&number)?;

        (solo.samples >= solo.due).then(|| {
          solo.due = solo.samples + self.again;

          let voice = Tracked { tracker, number };

          (voice, solo.sound.iter().copied().collect())
        })
      })
      .collect()
  }

  /// Checks `voice` no more.
  pub fn proven(&mut self, voice: Tracked) {
    if self.tracker == voice.tracker
      && let Some(solo) = self.voices.get_mut(&voice.number)
    {
      solo.proven = true;
      solo.sound = VecDeque::new();
    }
  }
}
