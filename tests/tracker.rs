//! Each voice of a live talk stays one voice (`src/speech/tracker.rs`). A sound here says who speaks by its
//! amplitude, the stand-in diarizer gives the voices it is fed channels in another order at every hearing, and the
//! stand-in print is useless unless a test says otherwise, so that only the memory can know a voice again.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use bmo_voice::speech::live_models::{FRAME_SAMPLES, VOICES};
use bmo_voice::speech::tracker::{Heard, Rules, Tracker, Trackers};

const FRAMES_A_STEP: usize = 40;
const QUIET: i16 = 0;
const FIRST: i16 = 1_000;
const SECOND: i16 = 2_000;
const THIRD: i16 = 3_000;

struct Talk {
  hearings: Cell<usize>,
  longest_fed: Cell<usize>,
  prints: Cell<usize>,
  /// The speaker of every sound printed.
  printed: RefCell<Vec<i16>>,
  /// A speaker the diarizer gives no channel to.
  unheard: Cell<Option<i16>>,
  now: Instant,
}

impl Talk {
  fn new() -> Self {
    Self {
      hearings: Cell::new(0),
      longest_fed: Cell::new(0),
      prints: Cell::new(0),
      printed: RefCell::default(),
      unheard: Cell::new(None),
      now: Instant::now(),
    }
  }

  // Hears `seconds` of `who` and answers the voice numbers heard in the last step of it. Where `alike` names two
  // speakers, their prints are the same.
  async fn says(
    &self,
    tracker: &mut Tracker,
    who: i16,
    seconds: f64,
    alike: Option<(i16, i16)>,
  ) -> Vec<u32> {
    let step = vec![who; FRAMES_A_STEP * FRAME_SAMPLES];
    let mut last = Vec::new();

    for _ in 0..(seconds * 100.0 / FRAMES_A_STEP as f64).ceil() as usize {
      let heard = self.hear(tracker, &step, alike).await;

      last = heard.frames.last().cloned().expect("the new frames");
    }

    last
  }

  async fn hear(&self, tracker: &mut Tracker, step: &[i16], alike: Option<(i16, i16)>) -> Heard {
    let turn = self.hearings.replace(self.hearings.get() + 1);

    tracker
      .hear(
        step,
        self.now,
        |fed| async move {
          self.longest_fed.set(self.longest_fed.get().max(fed.len() / FRAME_SAMPLES));

          let speaker = |frame: &[f32]| (frame[0] * 32_768.0) as i16;
          let present: BTreeSet<i16> =
            fed.chunks(FRAME_SAMPLES).map(speaker).filter(|&who| who != QUIET).collect();

          assert!(present.len() <= VOICES, "{present:?}");

          Ok(
            fed
              .chunks(FRAME_SAMPLES)
              .map(|frame| {
                let who = speaker(frame);
                let place = present.iter().position(|&other| other == who);
                let heard = place.filter(|_| self.unheard.get() != Some(who));

                std::array::from_fn(|channel| heard.is_some_and(|place| channel == (place + turn) % VOICES))
              })
              .collect(),
          )
        },
        |sound| {
          let call = self.prints.replace(self.prints.get() + 1);
          let speaker = (sound[0] * 32_768.0) as i16;
          self.printed.borrow_mut().push(speaker);
          let mut print = vec![0.0; 512];
          match alike {
            Some((a, b)) if speaker == a || speaker == b => print[0] = 1.0,
            _ => print[1 + call % 511] = 1.0,
          }
          async move { Ok(print) }
        },
      )
      .await
      .expect("the hearing is taken in")
  }
}

#[tokio::test]
async fn speech_too_short_to_number_is_still_told_as_speech() {
  let talk = Talk::new();
  let mut tracker = Tracker::new(Rules::policy(), talk.now);
  // Long enough to be heard as someone, too short to begin a voice.
  let mut step = vec![FIRST; 25 * FRAME_SAMPLES];

  step.resize(FRAMES_A_STEP * FRAME_SAMPLES, QUIET);

  let heard = talk.hear(&mut tracker, &step, None).await;

  assert!(heard.frames.iter().all(Vec::is_empty), "{:?}", heard.frames);
  assert_eq!(heard.unnumbered, [vec![true; 25], vec![false; 15]].concat());
}

#[tokio::test]
async fn a_voice_keeps_its_number_through_other_channels_a_long_silence_and_another_voices_long_speech() {
  let talk = Talk::new();
  let mut tracker = Tracker::new(Rules::policy(), talk.now);

  assert_eq!(talk.says(&mut tracker, FIRST, 2.0, None).await, [1]);
  assert_eq!(talk.says(&mut tracker, SECOND, 2.0, None).await, [2]);
  assert_eq!(talk.says(&mut tracker, FIRST, 2.0, None).await, [1]);
  assert!(talk.says(&mut tracker, QUIET, 60.0, None).await.is_empty());
  assert_eq!(talk.says(&mut tracker, SECOND, 2.0, None).await, [2]);
  assert_eq!(talk.says(&mut tracker, FIRST, 40.0, None).await, [1]);
  assert_eq!(talk.says(&mut tracker, SECOND, 2.0, None).await, [2]);

  // The latest twenty seconds, two voices' four each, the tail and the step.
  assert!(
    talk.longest_fed.get() <= 2_000 + 2 * 400 + 160 + FRAMES_A_STEP,
    "{}",
    talk.longest_fed.get()
  );
}

#[tokio::test]
async fn a_channel_no_memory_places_is_the_voice_whose_print_it_matches() {
  let talk = Talk::new();
  let mut tracker = Tracker::new(Rules::policy(), talk.now);

  assert_eq!(talk.says(&mut tracker, FIRST, 2.0, None).await, [1]);
  assert!(talk.says(&mut tracker, QUIET, 2.0, None).await.is_empty());

  talk.unheard.set(Some(FIRST));

  assert_eq!(talk.says(&mut tracker, THIRD, 2.0, Some((FIRST, THIRD))).await, [1]);
}

#[tokio::test]
async fn the_sound_fed_stays_bounded_and_a_voice_let_go_is_known_again_by_its_print() {
  let talk = Talk::new();
  let mut tracker = Tracker::new(Rules::policy(), talk.now);
  let speaker = |number: i16| number * FIRST;
  let alike = Some((FIRST, FIRST));

  for number in 1..=10 {
    assert_eq!(talk.says(&mut tracker, speaker(number), 4.0, alike).await, [number as u32]);
  }

  talk.says(&mut tracker, speaker(10), 30.0, alike).await;

  assert!(
    talk.longest_fed.get() <= 2_000 + 6 * 400 + 160 + FRAMES_A_STEP,
    "{}",
    talk.longest_fed.get()
  );

  talk.printed.borrow_mut().clear();

  assert_eq!(talk.says(&mut tracker, FIRST, 2.0, alike).await, [1]);

  // The one that came back, and the one it pushes beyond the six. Those let go before keep the prints made then.
  assert_eq!(*talk.printed.borrow(), [FIRST, speaker(5)]);
}

#[tokio::test]
async fn a_talk_heard_again_keeps_its_numbers_until_it_is_forgotten() {
  let talk = Talk::new();
  let trackers = Trackers::default();
  let rules = Rules::policy();

  talk
    .says(&mut *trackers.of("room-0", rules, talk.now).lock().await, FIRST, 2.0, None)
    .await;

  let soon = talk.now + rules.forget - Duration::from_secs(1);
  let again = talk
    .says(&mut *trackers.of("room-0", rules, soon).lock().await, SECOND, 2.0, None)
    .await;

  assert_eq!(again, [2]);

  let later = talk.now + rules.forget;
  let anew = talk
    .says(&mut *trackers.of("room-0", rules, later).lock().await, SECOND, 2.0, None)
    .await;

  assert_eq!(anew, [1]);
}
