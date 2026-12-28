//! What keeps each voice of a live talk one voice (`docs/boundary-api.md`, 「The policy」). The diarizer tells voices
//! apart within one sound alone, so it hears every new step behind a memory of the talk's speech, and each of its
//! channels is the voice the memory already holds in the same frames. The memory is of speech, not of time: the latest
//! speech, the latest speech of each of the voices that spoke last however old, and the sound just heard as it came. A
//! voice beyond those is known by the print kept of it. It is held in memory only.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::background::Tally;
use super::live_models::{FRAME_SAMPLES, VOICES};
use crate::policy::POLICY;

const FRAME_MS: u64 = 10;
const FRAMES_A_SECOND: usize = 1_000 / FRAME_MS as usize;
/// The sound kept on either side of speech, in frames.
const AROUND: u64 = 15;
/// The least a channel speaks to be anyone.
const LEAST: usize = 20;
/// The frames a channel shares with a voice's memory to be that voice.
const SHARED: usize = 20;
/// The least a channel speaks to begin a voice, and a voice's memory holds to be compared by print.
const LEAST_VOICE: usize = 30;
/// The score of two prints at which a channel no memory places is a voice already heard.
const SAME_PRINT: f32 = 0.5;
/// The frames before the new ones that the latest hearing judges again.
const AGAIN: usize = FRAMES_A_SECOND;

/// What a talk's memory is held to.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
  /// The most frames of the latest speech heard again.
  pub memory: usize,
  /// The frames of a voice's latest speech heard again however old.
  pub voice_memory: usize,
  /// The most voices whose speech is kept however old, those that spoke last.
  pub voices_most: usize,
  /// The frames just heard that are heard again as they came.
  pub tail: usize,
  /// How long a talk nobody spoke in is kept.
  pub forget: Duration,
}

impl Rules {
  /// The policy's values (`policy/voice.toml`).
  pub fn policy() -> Self {
    let live = &POLICY.live;

    Self {
      memory: live.memory_seconds as usize * FRAMES_A_SECOND,
      voice_memory: live.voice_memory_seconds as usize * FRAMES_A_SECOND,
      voices_most: live.voices_most,
      tail: (live.tail_ms / FRAME_MS) as usize,
      forget: Duration::from_secs(POLICY.speakers.talk_forget_minutes * 60),
    }
  }
}

/// Who spoke in the frames a hearing judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
  /// The tracker that numbered the voices; another one numbers them afresh.
  pub tracker: u64,
  /// How many of the frames come before the new sound, judged again.
  pub before: usize,
  /// The numbers of the voices speaking in each frame, those judged again first and then the new ones.
  pub frames: Vec<Vec<u32>>,
  /// Whether each of those frames holds speech no number is given to.
  pub unnumbered: Vec<bool>,
}

impl Heard {
  /// The answer on `sound`, the new sound it judged, in slices of at most `most` samples: each slice's sound with who
  /// spoke in it, the frames judged again going with the first.
  pub fn slices<'a>(&'a self, sound: &'a [i16], most: usize) -> impl Iterator<Item = (&'a [i16], Heard)> {
    let mut judged = 0;

    sound.chunks(most / FRAME_SAMPLES * FRAME_SAMPLES).map(move |slice| {
      let before = if judged == 0 { self.before } else { 0 };
      let from = judged;

      judged += before + slice.len() / FRAME_SAMPLES;

      let heard = Heard {
        tracker: self.tracker,
        before,
        frames: self.frames[from..judged].to_vec(),
        unnumbered: self.unnumbered[from..judged].to_vec(),
      };

      (slice, heard)
    })
  }
}

/// What the latest hearing cost.
#[derive(Clone, Copy, Debug)]
pub struct Cost {
  /// The sound the diarizer was fed, in milliseconds.
  pub fed_ms: u64,
  /// The voices whose sound is still kept.
  pub kept_voices: usize,
  /// The voices numbered so far.
  pub voices: u32,
  pub diarize_ms: u64,
  pub print_ms: u64,
}

// The print of a voice and the last frame of the sound it was made from.
#[derive(Debug)]
struct Print {
  at: u64,
  of: Vec<f32>,
}

// Ten milliseconds of a talk and who speaks in them.
#[derive(Clone, Debug)]
struct Frame {
  at: u64,
  samples: [i16; FRAME_SAMPLES],
  voices: Vec<u32>,
}

/// One talk's memory and the voices numbered in it, from 1, a number never given to another.
#[derive(Debug)]
pub struct Tracker {
  id: u64,
  rules: Rules,
  /// The kept frames before the tail, in the talk's order.
  memory: Vec<Frame>,
  tail: VecDeque<Frame>,
  heard: u64,
  voices: u32,
  prints: HashMap<u32, Print>,
  tally: Tally,
  cost: Option<Cost>,
  spoke: Instant,
}

impl Tracker {
  pub fn new(rules: Rules, now: Instant) -> Self {
    static MADE: AtomicU64 = AtomicU64::new(1);

    Self {
      id: MADE.fetch_add(1, Ordering::Relaxed),
      rules,
      memory: Vec::new(),
      tail: VecDeque::new(),
      heard: 0,
      voices: 0,
      prints: HashMap::new(),
      tally: Tally::new(POLICY.background),
      cost: None,
      spoke: now,
    }
  }

  /// Who spoke over whom among the voices numbered.
  pub fn tally(&mut self) -> &mut Tally {
    &mut self.tally
  }

  /// The cost of the latest hearing taken in.
  pub fn cost(&self) -> Option<Cost> {
    self.cost
  }

  /// Takes in `fresh`, the next whole frames of the talk: `voices` is the diarizer and `print` the unit embedding of
  /// a sound. Where either fails the tracker stays as it was.
  pub async fn hear<V, P>(
    &mut self,
    fresh: &[i16],
    now: Instant,
    voices: impl FnOnce(Vec<f32>) -> V,
    mut print: impl FnMut(Vec<f32>) -> P,
  ) -> Result<Heard, String>
  where
    V: Future<Output = Result<Vec<[bool; VOICES]>, String>>,
    P: Future<Output = Result<Vec<f32>, String>>,
  {
    let (fresh, rest) = fresh.as_chunks::<FRAME_SAMPLES>();

    debug_assert!(rest.is_empty(), "a hearing takes whole frames");

    let kept = self.memory.len() + self.tail.len();
    let sounds: Vec<&[i16; FRAME_SAMPLES]> = self.kept().map(|frame| &frame.samples).chain(fresh).collect();
    let fed_ms = sounds.len() as u64 * FRAME_MS;
    let mut diarizing = Duration::ZERO;
    let active = timed(&mut diarizing, voices(sound_of(sounds.iter().copied()))).await?;

    if active.len() != sounds.len() {
      return Err(format!("the diarizer answered {} frames of {}", active.len(), sounds.len()));
    }

    let speaks = |channel: usize| active.iter().filter(|frame| frame[channel]).count();
    let mut channels: Vec<usize> = (0..VOICES).collect();

    channels.sort_by_key(|&channel| std::cmp::Reverse(speaks(channel)));

    let mut made = self.voices;
    let mut taken: Vec<(usize, u32)> = Vec::new();
    let mut renewed: HashMap<u32, Print> = HashMap::new();
    let mut printing = Duration::ZERO;

    for channel in channels {
      if speaks(channel) < LEAST {
        continue;
      }

      let free = |voice: &u32| taken.iter().all(|(_, held)| held != voice);
      let voice = match self.sharing(&active[..kept], channel, free) {
        Some(voice) => voice,
        None if active[kept..].iter().all(|frame| !frame[channel]) => continue,
        None => {
          let spoken =
            sounds.iter().zip(&active).filter(|(_, frame)| frame[channel]).map(|(sound, _)| *sound);
          let own = timed(&mut printing, print(sound_of(spoken))).await?;
          let mut nearest: Option<(f32, u32)> = None;

          for voice in (1..=self.voices).filter(free) {
            if let Entry::Vacant(slot) = renewed.entry(voice) {
              let held: Vec<_> = self
                .kept()
                .filter(|frame| frame.voices.contains(&voice))
                .map(|frame| (frame.at, &frame.samples))
                .collect();
              let renewal = renewal(self.prints.get(&voice), &held, &mut print);

              if let Some(new) = timed(&mut printing, renewal).await? {
                slot.insert(new);
              }
            }

            let Some(other) = renewed.get(&voice).or_else(|| self.prints.get(&voice)) else {
              continue;
            };
            let score = own.iter().zip(&other.of).map(|(a, b)| a * b).sum::<f32>();

            if score >= SAME_PRINT && nearest.is_none_or(|(best, _)| score > best) {
              nearest = Some((score, voice));
            }
          }

          match nearest {
            Some((_, voice)) => voice,
            None if speaks(channel) >= LEAST_VOICE => {
              made += 1;
              made
            }
            None => continue,
          }
        }
      };

      taken.push((channel, voice));
    }

    let heard = self.judged(&active[kept..], &active[..kept], &taken);
    let after = self.after(fresh, &heard);
    let latest = latest_voices(after.iter().map(|&(at, voices, _)| (at, voices)), self.rules.voices_most);
    let released: BTreeSet<u32> = after
      .iter()
      .flat_map(|(_, voices, _)| *voices)
      .filter(|voice| !latest.contains(voice))
      .copied()
      .collect();

    for voice in released {
      let held: Vec<_> = after
        .iter()
        .filter(|(_, voices, _)| voices.contains(&voice))
        .map(|&(at, _, samples)| (at, samples))
        .collect();
      let known = renewed.get(&voice).or_else(|| self.prints.get(&voice));

      if let Some(new) = timed(&mut printing, renewal(known, &held, &mut print)).await? {
        renewed.insert(voice, new);
      }
    }

    // Nothing of the tracker changes above, where a model may fail.
    self.voices = made;
    self.prints.extend(renewed);
    self.write(fresh, &heard, now);
    self.tally.hear(&heard.frames[heard.before..]);
    self.settle(&latest);
    self.cost = Some(Cost {
      fed_ms,
      kept_voices: self.kept().flat_map(|frame| &frame.voices).collect::<BTreeSet<_>>().len(),
      voices: self.voices,
      diarize_ms: diarizing.as_millis() as u64,
      print_ms: printing.as_millis() as u64,
    });

    Ok(heard)
  }

  fn kept(&self) -> impl Iterator<Item = &Frame> {
    self.memory.iter().chain(&self.tail)
  }

  // The free voice whose kept frames `channel` speaks in most, where they are enough to be it.
  fn sharing(&self, before: &[[bool; VOICES]], channel: usize, free: impl Fn(&u32) -> bool) -> Option<u32> {
    let mut shared = vec![0_usize; self.voices as usize + 1];

    for (frame, active) in self.kept().zip(before) {
      if active[channel] {
        frame.voices.iter().for_each(|&voice| shared[voice as usize] += 1);
      }
    }

    (1..=self.voices)
      .filter(free)
      .map(|voice| (shared[voice as usize], voice))
      .filter(|(count, _)| *count >= SHARED)
      .max_by_key(|&(count, voice)| (count, std::cmp::Reverse(voice)))
      .map(|(_, voice)| voice)
  }

  // Who spoke, in the new frames and again in the last second before them.
  fn judged(&self, new: &[[bool; VOICES]], before: &[[bool; VOICES]], taken: &[(usize, u32)]) -> Heard {
    let again = AGAIN.min(self.tail.len());
    let earlier = self.tail.iter().skip(self.tail.len() - again).map(|frame| frame.voices.clone());
    let judged = earlier
      .chain(new.iter().map(|_| Vec::new()))
      .zip(before[before.len() - again..].iter().chain(new));
    let mut frames = Vec::with_capacity(again + new.len());
    let mut unnumbered = Vec::with_capacity(again + new.len());

    for (mut voices, active) in judged {
      for &(channel, voice) in taken {
        voices.retain(|&held| held != voice);

        if active[channel] {
          voices.push(voice);
        }
      }

      voices.sort_unstable();
      unnumbered.push(voices.is_empty() && active.contains(&true));
      frames.push(voices);
    }

    Heard {
      tracker: self.id,
      before: again,
      frames,
      unnumbered,
    }
  }

  // Every frame as it will stand once `heard` is written: where it is, who speaks in it and its sound.
  fn after<'a>(
    &'a self,
    fresh: &'a [[i16; FRAME_SAMPLES]],
    heard: &'a Heard,
  ) -> Vec<(u64, &'a [u32], &'a [i16; FRAME_SAMPLES])> {
    let earlier = self.memory.len() + self.tail.len() - heard.before;
    let as_it_was = self.kept().take(earlier).map(|frame| (frame.at, &frame.voices[..], &frame.samples));
    let again = self.kept().skip(earlier).map(|frame| (frame.at, &frame.samples));
    let new = (self.heard..).zip(fresh);
    let judged = again
      .chain(new)
      .zip(&heard.frames)
      .map(|((at, samples), voices)| (at, &voices[..], samples));

    as_it_was.chain(judged).collect()
  }

  fn write(&mut self, fresh: &[[i16; FRAME_SAMPLES]], heard: &Heard, now: Instant) {
    let (again, new) = heard.frames.split_at(heard.before);
    let earlier = self.tail.len() - again.len();

    for (frame, voices) in self.tail.iter_mut().skip(earlier).zip(again) {
      frame.voices.clone_from(voices);
    }

    for (samples, voices) in fresh.iter().zip(new) {
      self.tail.push_back(Frame {
        at: self.heard,
        samples: *samples,
        voices: voices.clone(),
      });
      self.heard += 1;
    }

    if heard.frames.iter().any(|voices| !voices.is_empty()) {
      self.spoke = now;
    }
  }

  // Moves the frames that left the tail into the memory where speech is near them, and trims the memory to the latest
  // speech and the own latest of each of `latest_voices`.
  fn settle(&mut self, latest_voices: &[u32]) {
    while self.tail.len() > self.rules.tail {
      let Some(frame) = self.tail.pop_front() else {
        break;
      };
      let near = |other: &Frame| !other.voices.is_empty() && other.at.abs_diff(frame.at) <= AROUND;

      if !frame.voices.is_empty()
        || self.memory.iter().rev().take_while(|other| other.at + AROUND >= frame.at).any(near)
        || self.tail.iter().take_while(|other| other.at <= frame.at + AROUND).any(near)
      {
        self.memory.push(frame);
      }
    }

    let latest = self.memory.len().saturating_sub(self.rules.memory);
    let mut own: BTreeSet<usize> = BTreeSet::new();

    for voice in latest_voices {
      own.extend(
        self
          .memory
          .iter()
          .enumerate()
          .rev()
          .filter(|(_, frame)| frame.voices.contains(voice))
          .take(self.rules.voice_memory)
          .map(|(at, _)| at),
      );
    }

    let mut at = 0;

    self.memory.retain(|_| {
      let kept = at >= latest || own.contains(&at);

      at += 1;
      kept
    });
  }
}

// The `most` voices that spoke last in `frames`, given in the talk's order.
fn latest_voices<'a>(frames: impl Iterator<Item = (u64, &'a [u32])>, most: usize) -> Vec<u32> {
  let mut last: BTreeMap<u32, u64> = BTreeMap::new();

  for (at, voices) in frames {
    last.extend(voices.iter().map(|&voice| (voice, at)));
  }

  let mut latest: Vec<(u32, u64)> = last.into_iter().collect();

  latest.sort_by_key(|&(_, at)| std::cmp::Reverse(at));
  latest.into_iter().take(most).map(|(voice, _)| voice).collect()
}

// A print of the sound `held` of a voice, where `known` misses some of it and it is long enough to print.
async fn renewal<P>(
  known: Option<&Print>,
  held: &[(u64, &[i16; FRAME_SAMPLES])],
  print: &mut impl FnMut(Vec<f32>) -> P,
) -> Result<Option<Print>, String>
where
  P: Future<Output = Result<Vec<f32>, String>>,
{
  let Some(&(at, _)) = held.last() else {
    return Ok(None);
  };

  if held.len() < LEAST_VOICE || known.is_some_and(|known| known.at >= at) {
    return Ok(None);
  }

  let of = print(sound_of(held.iter().map(|&(_, samples)| samples))).await?;

  Ok(Some(Print { at, of }))
}

async fn timed<T>(spent: &mut Duration, work: impl Future<Output = T>) -> T {
  let began = Instant::now();
  let done = work.await;

  *spent += began.elapsed();
  done
}

fn sound_of<'a>(frames: impl Iterator<Item = &'a [i16; FRAME_SAMPLES]>) -> Vec<f32> {
  frames.flatten().map(|&sample| f32::from(sample) / 32_768.0).collect()
}

/// The trackers of the talks heard, by the talk's name, so that a talk's voices outlast the socket it is heard over.
#[derive(Clone, Debug, Default)]
pub struct Trackers(Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<Tracker>>>>>);

impl Trackers {
  /// The tracker of `talk`, a new one where none is kept at `now`.
  pub fn of(&self, talk: &str, rules: Rules, now: Instant) -> Arc<tokio::sync::Mutex<Tracker>> {
    let mut talks = self.0.lock().unwrap_or_else(PoisonError::into_inner);

    // One being heard into is kept, whenever its talk last spoke.
    talks.retain(|_, held| {
      held.try_lock().map_or(true, |tracker| now.duration_since(tracker.spoke) < rules.forget)
    });

    Arc::clone(
      talks
        .entry(talk.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(Tracker::new(rules, now)))),
    )
  }
}
