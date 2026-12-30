//! The words of one part as the model on the processor tells them (`docs/boundary-api.md`, 「The words so far」): the
//! sound it has had, what it heard, and whether its words or the card's are the ones being told.

use std::sync::Arc;

use futures_util::future::BoxFuture;

use crate::speech::words_so_far::PartStream;

/// How many letters and figures a text holds, which is what one telling is measured against another by.
fn length(text: &str) -> usize {
  text.chars().filter(|letter| letter.is_alphanumeric()).count()
}

/// What the model has had and said of the part being said; a part that is cut takes it along.
#[derive(Default)]
pub(super) struct PartWords {
  stream: Option<Arc<dyn PartStream>>,
  /// Where the part began, and where the sound the model has had ends.
  from: u64,
  fed: u64,
  running: bool,
  /// Whether the model did not run, after which the part is heard by the card alone.
  failed: bool,
  heard: String,
  told: String,
  /// The length of the longest words the card heard that were told.
  card_told: usize,
  /// Whether the model's words have taken over from the card's.
  taken_over: bool,
  /// Whether the card's latest words of the part were ones not to be passed on.
  doubted: bool,
  /// The language the card last heard the part in surely.
  pub(super) language: Option<String>,
}

impl PartWords {
  /// The model's words of the sound it has not had, `samples` being the part's sound from `from`; nothing is asked
  /// while an asking is out, after one that failed, or where no new sound is there.
  pub(super) fn feed(
    &mut self,
    from: u64,
    samples: impl FnOnce() -> Vec<i16>,
    end: u64,
    open: impl FnOnce() -> Arc<dyn PartStream>,
  ) -> Option<BoxFuture<'static, Result<String, String>>> {
    if self.from != from {
      // The part begins here, or elsewhere than it did: the model hears it from its start. What the card has told of
      // it stands.
      self.from = from;
      self.fed = from;
      self.stream = None;
      self.running = false;
      self.heard.clear();
      self.told.clear();
    }

    if self.running || self.failed || end <= self.fed {
      return None;
    }

    let had = usize::try_from(self.fed.saturating_sub(from)).ok()?;
    let fresh = samples().get(had..)?.iter().map(|&sample| f32::from(sample) / 32_768.0).collect();

    self.fed = end;
    self.running = true;

    Some(self.stream.get_or_insert_with(open).hear(fresh))
  }

  /// What the model came to say of the part.
  pub(super) fn answered(&mut self, heard: Result<String, String>) {
    self.running = false;

    match heard {
      Ok(text) => self.heard = text,
      Err(why) => {
        eprintln!("voice: the words so far of a talk were not told: {why}");
        self.failed = true;
      }
    }
  }

  /// Takes in whether the card's latest words of the part may be passed on.
  pub(super) fn doubt(&mut self, doubted: bool) {
    // What was told before the doubt is told again once it is lifted.
    if doubted {
      self.told.clear();
    }

    self.doubted = doubted;
  }

  /// Whether the model's words are the ones being told now, `takes` saying whether it takes the talk's language.
  pub(super) fn shows(&self, takes: bool) -> bool {
    takes && self.taken_over && !self.doubted && !self.failed
  }

  /// The model's words to tell now, where they are to be told and are others than those told last.
  pub(super) fn tell(&mut self, takes: bool) -> Option<String> {
    if !takes || self.doubted || self.failed || self.heard.is_empty() || self.heard == self.told {
      return None;
    }

    // They take over once they are no shorter than what the card's words showed.
    if !self.taken_over && length(&self.heard) < self.card_told {
      return None;
    }

    self.taken_over = true;
    self.told.clone_from(&self.heard);

    Some(self.told.clone())
  }

  /// The card's words were told.
  pub(super) fn card_said(&mut self, text: &str) {
    self.card_told = self.card_told.max(length(text));
  }
}
