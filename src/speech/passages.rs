//! The passages being said on speech streams: the lines of one passage are asked one at a time, in the order they came,
//! and each is a line of a live talk, so the speech server makes it as one that is heard now.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use tokio::sync::OwnedMutexGuard;

use crate::wire::Live;

#[derive(Clone, Debug, Default)]
pub struct Passages {
  held: Arc<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>>,
  lines: Arc<AtomicU64>,
}

impl Passages {
  /// The passage's turn, had once every earlier holder has let go of it, and the line's place in the passage's talk.
  pub async fn turn(&self, passage: &str) -> (OwnedMutexGuard<()>, Live) {
    let one = {
      let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);

      held.retain(|_, one| one.strong_count() > 0);

      held.get(passage).and_then(Weak::upgrade).unwrap_or_else(|| {
        let one = Arc::default();

        held.insert(passage.to_owned(), Arc::downgrade(&one));

        one
      })
    };
    let turn = one.lock_owned().await;
    let live = Live {
      talk: passage.to_owned(),
      line: self.lines.fetch_add(1, Ordering::Relaxed).to_string(),
      ahead_of: Vec::new(),
    };

    (turn, live)
  }
}
