//! The parts a live talk's sound falls into (`docs/boundary-api.md`, 「Spoken talk」): the sound of the part being
//! said, whose it is, the pause it stands in, and where it is cut from the next. A voice opens a part, speech that goes
//! on from its words without a break is held in it, and a pause ends it. The parts are those of the voices kept: every
//! other voice is taken out of the frames, and sound it alone speaks in is silent in what is handed on. Every place is a
//! sample number of the sound heard, on a frame's edge.

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::policy::TalkPolicy;
use crate::speech::live_models::FRAME_SAMPLES;
use crate::speech::tracker::Heard;
use crate::speech::turn::SAMPLE_RATE;

const PER_MS: u64 = SAMPLE_RATE as u64 / 1_000;
const FRAME: u64 = FRAME_SAMPLES as u64;

/// The most samples one part holds, five minutes, within what a hearing takes.
const MOST: u64 = 300 * SAMPLE_RATE as u64;
/// The frames a voice speaks before it opens a part.
const OPENS: usize = 30;
/// The frames a voice speaks after the part's own fell silent before the part is its.
const TAKES_OVER: usize = 40;
/// The longest break speech goes on over.
const BREAK: u64 = 150 * PER_MS;
/// The frames another voice speaks in unbroken speech before the part is cut for it.
const OUTLASTS: usize = 120;
/// The share of the part's voice's frames, in percent, another voice speaks in too where both are one speaker.
const SAME_SPEAKER: usize = 80;
/// The sound a part has before its voice's first frame.
const LEAD: u64 = 300 * PER_MS;
/// The latest sound kept while no part is open.
const KEPT: u64 = SAMPLE_RATE as u64;
/// The frames on either side of kept speech in which a voice taken out is still heard.
const AROUND: usize = 15;

/// A pause the part's voice is in.
#[derive(Clone, Copy, Debug)]
struct Pause {
  number: u64,
  /// Where the voice had stopped when the pause was told.
  from: u64,
  /// Where the last judged sound of it ended.
  judged_to: Option<u64>,
  /// Whether it was last judged not to have ended the turn.
  unfinished: bool,
}

/// Whose the open part is, where that voice began in it and the latest place it was heard to speak, which a later
/// hearing does not take back.
#[derive(Clone, Copy, Debug)]
struct Open {
  owner: u32,
  began: u64,
  ended: u64,
}

/// Why and where a part ends.
#[derive(Debug)]
pub struct Cut {
  pub from: u64,
  pub to: u64,
  /// The part's sound.
  pub samples: Vec<i16>,
  /// Whether it did not sound finished: judged so at its pause, or cut at its length.
  pub unfinished: bool,
  /// Where its speech had stopped for the lull it ends in, where one stood.
  pub lull: Option<u64>,
  /// Whether another voice spoke after its own fell silent, so that sound heard past its end holds other words.
  pub mixed: bool,
  /// Whether its sound holds speech not known to be its voice's: another voice's, or one no number is given to.
  pub shared: bool,
  /// The number of the voice it is.
  pub owner: u32,
  /// The frames of its sound in which that voice speaks.
  pub spoken: Vec<i16>,
  /// Those of them in which no voice taken out speaks too.
  pub alone: Vec<i16>,
  /// Whether it ended because its voice is no longer one of those kept, its sound left for the others.
  pub taken: bool,
  /// How many parts that voice had opened.
  pub opening: u64,
  /// Where that voice began and ended speaking in it.
  pub began: u64,
  pub ended: u64,
}

/// The sound kept of a talk and the part open in it.
#[derive(Debug)]
pub struct Parts {
  policy: TalkPolicy,
  silence: u64,
  lull_after: u64,
  patience_ms: u64,
  /// The most samples one part holds.
  most: u64,
  /// The most samples one stretch of a taken part holds.
  piece: u64,
  from: u64,
  samples: Vec<i16>,
  /// The voices of each frame of `samples`.
  voices: Vec<Vec<u32>>,
  /// Whether each of those frames holds speech no number is given to.
  unnumbered: Vec<bool>,
  /// Whether a voice was taken out of each of them.
  others: Vec<bool>,
  open: Option<Open>,
  pause: Option<Pause>,
  pauses: u64,
  /// Where speech stopped, once the open part has been silent long enough to be heard.
  lull: Option<u64>,
  openings: HashMap<u32, u64>,
  hushed: bool,
}

impl Parts {
  /// The parts of a talk whose pause is told once a part's voice is silent `silence_ms`, and whose part ends once the
  /// pause lasts `patience_ms`.
  pub fn new(policy: TalkPolicy, silence_ms: u64, patience_ms: u64) -> Self {
    Self {
      policy,
      silence: silence_ms * PER_MS,
      lull_after: policy.hear_pause_ms.min(silence_ms) * PER_MS,
      patience_ms,
      most: MOST,
      piece: MOST,
      from: 0,
      samples: Vec::new(),
      voices: Vec::new(),
      unnumbered: Vec::new(),
      others: Vec::new(),
      open: None,
      pause: None,
      pauses: 0,
      lull: None,
      openings: HashMap::new(),
      hushed: true,
    }
  }

  /// The same, a part cut once it holds `ms` of sound.
  pub fn cut_at(mut self, ms: u64) -> Self {
    self.most = ms * PER_MS;
    self
  }

  /// The same, a part ended as its voice is taken out handed on in stretches of at most `ms`.
  pub fn taken_at(mut self, ms: u64) -> Self {
    self.piece = ms * PER_MS;
    self
  }

  /// Where the kept sound begins: everything before it is in a part already cut, or in none.
  pub fn from(&self) -> u64 {
    self.from
  }

  pub fn end(&self) -> u64 {
    self.from + self.samples.len() as u64
  }

  /// The kept sound, silent where only voices taken out speak.
  pub fn samples(&self) -> Vec<i16> {
    let mut samples = self.samples.clone();
    let spoken = |at: usize| !self.voices[at].is_empty() || self.unnumbered[at];

    for (at, frame) in samples.as_chunks_mut::<FRAME_SAMPLES>().0.iter_mut().enumerate() {
      let near = at.saturating_sub(AROUND)..self.voices.len().min(at + AROUND + 1);

      if self.others.get(at) == Some(&true) && !near.into_iter().any(spoken) {
        frame.fill(0);
      }
    }

    samples
  }

  // The frames of the kept sound from `from` to `to` in which `voice` speaks, none was taken out, and `of` admits who
  // speaks.
  fn alone_of(&self, voice: u32, from: u64, to: u64, of: impl Fn(&[u32]) -> bool) -> Vec<i16> {
    self
      .samples
      .as_chunks::<FRAME_SAMPLES>()
      .0
      .iter()
      .zip(&self.voices)
      .zip(&self.others)
      .take(self.frame(to))
      .skip(self.frame(from))
      .filter(|((_, voices), others)| voices.contains(&voice) && !**others && of(voices))
      .flat_map(|((sound, _), _)| *sound)
      .collect()
  }

  /// Whether a part is open.
  pub fn open(&self) -> bool {
    self.open.is_some()
  }

  /// The number of the voice the open part is.
  pub fn owner(&self) -> Option<u32> {
    self.open.map(|open| open.owner)
  }

  /// The frames of the kept sound before `at` in which `voice` speaks.
  pub fn spoken(&self, voice: u32, at: u64) -> Vec<i16> {
    let frames = (at.saturating_sub(self.from) / FRAME) as usize;

    self
      .samples
      .as_chunks::<FRAME_SAMPLES>()
      .0
      .iter()
      .zip(&self.voices)
      .take(frames)
      .filter(|(_, voices)| voices.contains(&voice))
      .flat_map(|(sound, _)| *sound)
      .collect()
  }

  /// Whether words are being said: a part is open and neither a lull nor a pause stands.
  pub fn speaking(&self) -> bool {
    self.open.is_some() && self.lull.is_none() && self.pause.is_none()
  }

  /// Where the speech of the lull standing stopped, speech no number is given to included.
  pub fn lull(&self) -> Option<u64> {
    self.lull
  }

  /// Whether nobody spoke in the latest sound heard.
  pub fn hushed(&self) -> bool {
    self.hushed
  }

  /// How many parts the voice `owner` has opened.
  pub fn openings(&self, owner: u32) -> u64 {
    self.openings.get(&owner).copied().unwrap_or_default()
  }

  /// More of the sound, whole frames of it, with who spoke in them and again in those just before, and which voices
  /// are kept; and the parts it ended.
  pub fn hear(&mut self, sound: &[i16], heard: &Heard, keeps: impl Fn(u32) -> bool) -> Vec<Cut> {
    let kept = self.voices.len();

    self.samples.extend_from_slice(sound);
    self.voices.resize(self.samples.len() / FRAME_SAMPLES, Vec::new());
    self.unnumbered.resize(self.voices.len(), false);
    self.others.resize(self.voices.len(), false);

    for (at, (voices, &unnumbered)) in heard.frames.iter().zip(&heard.unnumbered).enumerate() {
      // A frame judged again may lie before what is kept.
      if let Some(frame) = (kept + at).checked_sub(heard.before).filter(|&frame| frame < self.voices.len())
      {
        self.voices[frame].clone_from(voices);
        self.unnumbered[frame] = unnumbered;
        self.others[frame] = false;
      }
    }

    self.hushed = heard.frames.iter().skip(heard.before).flatten().all(|&voice| !keeps(voice));

    // The frames judged again are heard by whoever keeps the voice now, so a part taken ends where they begin.
    let again = self.from + kept.saturating_sub(heard.before) as u64 * FRAME;
    let mut cuts = match self.open.filter(|open| !keeps(open.owner)) {
      Some(open) => self.taken(open, again),
      None => Vec::new(),
    };

    for (voices, others) in self.voices.iter_mut().zip(&mut self.others) {
      let all = voices.len();

      voices.retain(|&voice| keeps(voice));
      *others |= voices.len() < all;
    }

    cuts.extend(self.settled());
    cuts
  }

  // Ends the open part of a voice no longer kept before `until`, the sound staying for whoever spoke over it.
  fn taken(&mut self, open: Open, until: u64) -> Vec<Cut> {
    self.open = None;
    self.pause = None;

    let mut lull = self.lull.take();
    let spoke = self
      .voices
      .iter()
      .take(self.frame(until))
      .rposition(|voices| voices.contains(&open.owner));
    let Some(spoke) = spoke else {
      return Vec::new();
    };
    let ended = self.from + (spoke as u64 + 1) * FRAME;
    let samples = self.samples();
    let opening = self.openings(open.owner);

    (self.from..ended)
      .step_by(self.piece as usize)
      .filter_map(|from| {
        let to = ended.min(from + self.piece);
        let mut spoken = self.spoken(open.owner, to);

        spoken.drain(..self.spoken(open.owner, from).len());

        (!spoken.is_empty()).then(|| Cut {
          from,
          to,
          samples: samples[self.frame(from) * FRAME_SAMPLES..self.frame(to) * FRAME_SAMPLES].to_vec(),
          unfinished: false,
          lull: lull.take_if(|lull| *lull < to),
          mixed: true,
          shared: self.shared(open.owner, from, to),
          owner: open.owner,
          spoken,
          alone: self.alone_of(open.owner, from, to, |voices| voices.len() == 1),
          taken: true,
          opening,
          began: open.began.clamp(from, to),
          ended: to,
        })
      })
      .collect()
  }

  /// Where the sound to judge ends, where a judging of the pause is due.
  pub fn due(&mut self) -> Option<(u64, u64)> {
    let end = self.end();
    let again = self.policy.judge_again_ms * PER_MS;
    let pause = self.pause.as_mut()?;

    if pause.judged_to.is_some_and(|judged| end < judged + again) {
      return None;
    }

    pause.judged_to = Some(end);

    Some((pause.number, end))
  }

  /// The parts a judgement of the pause `number`, made of the sound up to `to`, ends. A pause that is over is judged
  /// by no one.
  pub fn judged(&mut self, number: u64, to: u64, probability: f32) -> Vec<Cut> {
    let Some(pause) = self.pause.filter(|pause| pause.number == number) else {
      return Vec::new();
    };
    let needed = if lasted(pause, to) < self.policy.early_pause_ms {
      self.policy.early_probability
    } else {
      self.policy.probability
    };

    if probability < needed {
      if let Some(standing) = &mut self.pause {
        standing.unfinished = true;
      }

      return Vec::new();
    }

    let mut cuts: Vec<Cut> = self.end_at_pause(pause, false).into_iter().collect();

    cuts.extend(self.settled());
    cuts
  }

  // Opens, pauses and cuts until what is kept asks for nothing more.
  fn settled(&mut self) -> Vec<Cut> {
    let mut cuts = Vec::new();

    loop {
      let Some(mut open) = self.open else {
        match self.first_to_speak(0, OPENS, None) {
          Some((owner, first)) => {
            self.drop_to(first.saturating_sub(LEAD));
            self.begin(owner, first);
            continue;
          }
          None => {
            self.drop_to(self.end().saturating_sub(KEPT));
            return cuts;
          }
        }
      };

      if let Some(at) = self.voices.iter().rposition(|voices| voices.contains(&open.owner)) {
        open.ended = open.ended.max(self.from + (at as u64 + 1) * FRAME);
        self.open = Some(open);
      }

      let held = self.unbroken_to(open.ended);

      if let Some((other, spoke, first)) = self.most_heard(open.ended, held, open.owner) {
        if self.same_speaker(open, other) {
          self.open = Some(Open {
            owner: other,
            ended: held,
            ..open
          });
          *self.openings.entry(other).or_default() += 1;
          continue;
        }

        if spoke >= OUTLASTS {
          cuts.extend(self.close(open.ended.max(first.saturating_sub(LEAD)), false));
          self.begin(other, first);
          continue;
        }
      }

      if self.pause.is_some_and(|pause| held > pause.from) {
        self.pause = None;
      }

      // A lull ends with any speech past it, the unnumbered speech after a break too, which no pause ends with.
      let spoke = self.spoken_to().max(held);

      if self.lull.is_some_and(|lull| spoke > lull) {
        self.lull = None;
      }

      let quiet = self.end().saturating_sub(spoke);

      if self.lull.is_none() && quiet > 0 && quiet >= self.lull_after {
        self.lull = Some(spoke);
      }

      let silent = self.end().saturating_sub(held);
      let paused = silent > 0 && silent >= self.silence;

      if paused && let Some((next, first)) = self.first_to_speak(held, TAKES_OVER, Some(open.owner)) {
        let at = held.max(first.saturating_sub(LEAD));

        cuts.extend(self.close(at, false));
        self.begin(next, first);
        continue;
      }

      if self.samples.len() as u64 >= self.most {
        cuts.extend(self.close(self.end(), true));
        // Its voice goes on, in a part of its own.
        self.begin(open.owner, self.from);
        continue;
      }

      if paused && self.pause.is_none() {
        self.pauses += 1;
        self.pause = Some(Pause {
          number: self.pauses,
          from: held,
          judged_to: None,
          unfinished: false,
        });
      }

      match self.pause.filter(|pause| lasted(*pause, self.end()) >= self.patience_ms) {
        Some(pause) => cuts.extend(self.end_at_pause(pause, pause.unfinished)),
        None => return cuts,
      }
    }
  }

  fn begin(&mut self, owner: u32, first: u64) {
    self.open = Some(Open {
      owner,
      began: first,
      ended: first,
    });
    *self.openings.entry(owner).or_default() += 1;
  }

  // The voice other than `not` that speaks `least` frames of what is kept from `after` on, the first to begin where
  // several do, and where it begins.
  fn first_to_speak(&self, after: u64, least: usize, not: Option<u32>) -> Option<(u32, u64)> {
    let skipped = (after.saturating_sub(self.from) / FRAME) as usize;
    let mut heard: HashMap<u32, (usize, usize)> = HashMap::new();

    for (at, voices) in self.voices.iter().enumerate().skip(skipped) {
      for &voice in voices.iter().filter(|&&voice| Some(voice) != not) {
        heard.entry(voice).or_insert((at, 0)).1 += 1;
      }
    }

    heard
      .into_iter()
      .filter(|(_, (_, count))| *count >= least)
      .min_by_key(|&(voice, (first, _))| (first, voice))
      .map(|(voice, (first, _))| (voice, self.from + first as u64 * FRAME))
  }

  fn frame(&self, at: u64) -> usize {
    (at.saturating_sub(self.from) / FRAME) as usize
  }

  // Where the latest speech kept ends, anyone's.
  fn spoken_to(&self) -> u64 {
    let spoken = self
      .voices
      .iter()
      .zip(&self.unnumbered)
      .rposition(|(voices, &unnumbered)| !voices.is_empty() || unnumbered);

    self.from + spoken.map_or(0, |at| (at as u64 + 1) * FRAME)
  }

  // Where the speech that goes on from `after`, whoever's it is, is first broken.
  fn unbroken_to(&self, after: u64) -> u64 {
    let mut end = after;

    for (at, voices) in self.voices.iter().enumerate().skip(self.frame(after)) {
      if voices.is_empty() && !self.unnumbered[at] {
        continue;
      }

      let from = self.from + at as u64 * FRAME;

      if from.saturating_sub(end) > BREAK {
        break;
      }

      end = from + FRAME;
    }

    end
  }

  // The voice other than `not` that speaks most from `after` to `to`, the frames it speaks in there, and where it
  // begins.
  fn most_heard(&self, after: u64, to: u64, not: u32) -> Option<(u32, usize, u64)> {
    let mut heard: HashMap<u32, (usize, usize)> = HashMap::new();

    for (at, voices) in self.voices.iter().enumerate().take(self.frame(to)).skip(self.frame(after)) {
      for &voice in voices.iter().filter(|&&voice| voice != not) {
        heard.entry(voice).or_insert((0, at)).0 += 1;
      }
    }

    heard
      .into_iter()
      .max_by_key(|&(voice, (count, _))| (count, Reverse(voice)))
      .map(|(voice, (count, first))| (voice, count, self.from + first as u64 * FRAME))
  }

  // Whether `other` is the part's own speaker under another number: it spoke along with nearly all the part's voice
  // said, or no frame of that voice is left.
  fn same_speaker(&self, open: Open, other: u32) -> bool {
    let own: Vec<_> = self
      .voices
      .iter()
      .take(self.frame(open.ended))
      .filter(|voices| voices.contains(&open.owner))
      .collect();
    let shared = own.iter().filter(|voices| voices.contains(&other)).count();

    shared * 100 >= SAME_SPEAKER * own.len()
  }

  // Ends the open part at its pause: where another voice has its say after the part's own stopped, that voice's part
  // begins there.
  fn end_at_pause(&mut self, pause: Pause, unfinished: bool) -> Option<Cut> {
    let open = self.open?;
    let Some((next, first)) = self.first_to_speak(open.ended, TAKES_OVER, Some(open.owner)) else {
      return self.close(self.middle(pause), unfinished);
    };
    let cut = self.close(open.ended.max(first.saturating_sub(LEAD)), false);

    self.begin(next, first);
    cut
  }

  // The middle of a pause, where no word is, and no later than another voice's first word in it.
  fn middle(&self, pause: Pause) -> u64 {
    let began = pause.from.max(self.from);
    let middle = began + (self.end() - began) / 2;
    let owner = self.open.map(|open| open.owner);
    let other = self.first_to_speak(began, 1, owner).map_or(middle, |(_, first)| first);

    middle.min(other) / FRAME * FRAME
  }

  // Ends the open part at `at`; none where that leaves it no sound.
  fn close(&mut self, at: u64, unfinished: bool) -> Option<Cut> {
    let open = self.open.take()?;
    let lull = self.lull.take();

    self.pause = None;

    if at <= self.from {
      return None;
    }

    let spoken = (open.ended.saturating_sub(self.from) / FRAME) as usize;
    let mixed = self
      .voices
      .iter()
      .skip(spoken)
      .any(|voices| voices.iter().any(|&voice| voice != open.owner));
    let from = self.from;
    let own = self.spoken(open.owner, at);
    let alone = self.alone_of(open.owner, from, at, |_| true);
    let shared = self.shared(open.owner, from, at);
    let mut samples = self.samples();

    samples.truncate(self.frame(at) * FRAME_SAMPLES);
    self.drop_to(at);

    Some(Cut {
      from,
      to: at,
      samples,
      unfinished,
      lull,
      mixed,
      shared,
      owner: open.owner,
      spoken: own,
      alone,
      taken: false,
      opening: self.openings(open.owner),
      began: open.began,
      ended: open.ended,
    })
  }

  // Whether a frame from `from` to `to` holds speech of another than `voice`, or of nobody known.
  fn shared(&self, voice: u32, from: u64, to: u64) -> bool {
    (self.frame(from)..self.frame(to)).any(|at| {
      self.unnumbered[at] || self.others[at] || self.voices[at].iter().any(|&other| other != voice)
    })
  }

  // Lets go of the kept sound before `at`.
  fn drop_to(&mut self, at: u64) {
    let frames = (at.saturating_sub(self.from) / FRAME) as usize;

    self.samples.drain(..frames * FRAME_SAMPLES);
    self.voices.drain(..frames);
    self.unnumbered.drain(..frames);
    self.others.drain(..frames);
    self.from += (frames * FRAME_SAMPLES) as u64;
  }
}

// How long the pause has lasted once the sound stands at `to`, in milliseconds.
fn lasted(pause: Pause, to: u64) -> u64 {
  to.saturating_sub(pause.from) / PER_MS
}
