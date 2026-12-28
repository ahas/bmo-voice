//! Which voices of a live talk speak from a device (`docs/boundary-api.md`, 「The policy」). People mostly stop while
//! another speaks and a game's or a video's voice goes on, so every voice's utterances are held against every other
//! voice: how much of each the other spoke over. Whose utterances count is asked with the verdict, so that a person
//! recognised late has their earlier utterances count too.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::policy::BackgroundPolicy;

const FRAME_MS: u64 = 10;

// How many frames each voice spoke in.
type Counts = BTreeMap<u32, u64>;

// How long a voice spoke within reach before an utterance, and how much of that along with its speaker.
#[derive(Clone, Copy, Debug, Default)]
struct Before {
  spoke: u64,
  along: u64,
}

// An utterance still going: where it began, the frame after its speaker's latest, and how long the others spoke
// before it, within it, and since its speaker last did.
#[derive(Debug)]
struct Utterance {
  from: u64,
  to: u64,
  before: BTreeMap<u32, Before>,
  within: Counts,
  since: Counts,
}

#[derive(Clone, Copy, Debug)]
struct Overlap {
  covered: bool,
  mostly: bool,
}

// How one voice spoke over another's latest utterances, and whether that makes it a device's.
#[derive(Debug, Default)]
struct Pair {
  latest: VecDeque<Overlap>,
  on: bool,
}

/// The count of who spoke over whom in a talk.
#[derive(Debug)]
pub struct Tally {
  policy: BackgroundPolicy,
  heard: u64,
  /// The voices of the frames within reach before the next one.
  near: VecDeque<Vec<u32>>,
  open: BTreeMap<u32, Utterance>,
  /// By the voice that spoke the utterances and the voice that spoke over them.
  pairs: BTreeMap<(u32, u32), Pair>,
  restored: BTreeSet<u32>,
}

impl Tally {
  pub fn new(policy: BackgroundPolicy) -> Self {
    Self {
      policy,
      heard: 0,
      near: VecDeque::new(),
      open: BTreeMap::new(),
      pairs: BTreeMap::new(),
      restored: BTreeSet::new(),
    }
  }

  /// Takes in the voices of the talk's next frames.
  pub fn hear(&mut self, frames: &[Vec<u32>]) {
    for voices in frames {
      self.frame(voices);
    }
  }

  /// The voices that speak from a device, going by the utterances of `people`: none of those, and none restored.
  pub fn background(&self, people: &BTreeSet<u32>) -> BTreeSet<u32> {
    self
      .pairs
      .iter()
      .filter(|((speaker, over), pair)| {
        pair.on && people.contains(speaker) && !people.contains(over) && !self.restored.contains(over)
      })
      .map(|(&(_, over), _)| over)
      .collect()
  }

  /// Holds `voice` to be a person's from now on.
  pub fn restore(&mut self, voice: u32) {
    self.restored.insert(voice);
  }

  fn frame(&mut self, voices: &[u32]) {
    let at = self.heard;
    let join = frames(self.policy.join_ms);
    let ended: Vec<u32> = self
      .open
      .iter()
      .filter(|(_, one)| at - one.to > join)
      .map(|(&speaker, _)| speaker)
      .collect();

    for speaker in ended {
      if let Some(utterance) = self.open.remove(&speaker) {
        self.count(speaker, utterance);
      }
    }

    for &speaker in voices {
      self.open.entry(speaker).or_insert_with(|| Utterance {
        from: at,
        to: at,
        before: before(&self.near, speaker),
        within: Counts::new(),
        since: Counts::new(),
      });
    }

    for (&speaker, utterance) in &mut self.open {
      for &over in voices.iter().filter(|&&over| over != speaker) {
        *utterance.since.entry(over).or_default() += 1;
      }

      if voices.contains(&speaker) {
        utterance.to = at + 1;

        for (over, spoke) in std::mem::take(&mut utterance.since) {
          *utterance.within.entry(over).or_default() += spoke;
        }
      }
    }

    self.near.push_back(voices.to_vec());

    while self.near.len() as u64 > frames(self.policy.near_ms) {
      self.near.pop_front();
    }

    self.heard += 1;
  }

  // Holds an ended utterance against every voice heard within reach of it. One that has spoken nearly only along with
  // the speaker says nothing: it may be the speaker under a second number.
  fn count(&mut self, speaker: u32, utterance: Utterance) {
    let policy = self.policy;
    let span = utterance.to - utterance.from;

    if span < frames(policy.utterance_ms) {
      return;
    }

    let near: BTreeSet<u32> = utterance.before.keys().chain(utterance.within.keys()).copied().collect();

    for over in near.into_iter().filter(|&over| over != speaker) {
      let within = utterance.within.get(&over).copied().unwrap_or_default();
      let before = utterance.before.get(&over).copied().unwrap_or_default();

      if (before.along + within) * 100 >= policy.same_voice_percent * (before.spoke + within) {
        continue;
      }

      let pair = self.pairs.entry((speaker, over)).or_default();

      pair.latest.push_back(Overlap {
        covered: within * 100 >= policy.covered_percent * span,
        mostly: within * 100 >= policy.mostly_percent * span,
      });

      while pair.latest.len() > policy.latest {
        pair.latest.pop_front();
      }

      let covered = pair.latest.iter().filter(|one| one.covered).count();
      let mostly = pair.latest.iter().filter(|one| one.mostly).count();

      if covered >= policy.covered_least || mostly >= policy.mostly_least {
        pair.on = true;
      } else if pair.latest.len() == policy.latest && covered <= policy.released_most {
        pair.on = false;
      }
    }
  }
}

// What every other voice said in the frames `near`, as it stands to `speaker`.
fn before(near: &VecDeque<Vec<u32>>, speaker: u32) -> BTreeMap<u32, Before> {
  let mut before: BTreeMap<u32, Before> = BTreeMap::new();

  for voices in near {
    let along = voices.contains(&speaker);

    for &over in voices.iter().filter(|&&over| over != speaker) {
      let one = before.entry(over).or_default();

      one.spoke += 1;
      one.along += u64::from(along);
    }
  }

  before
}

// The whole frames of `ms`.
fn frames(ms: u64) -> u64 {
  ms / FRAME_MS
}
