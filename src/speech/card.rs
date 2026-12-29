//! The card a line is spoken on (`docs/boundary-api.md`, 「The voice servers and the card」): a demand for one card
//! of the voice's service asked of whoever grants cards and waited on however long its grant takes, each reason it
//! waits on told as it changes; and let go of as the line ends. A line holds one demand at a time and forgets it only where the master answers `404` for it by its id or
//! answers its give-back. Every demand asked stands in the ledger, one file under `voice/demands/` named by its id,
//! until then, so one a process left behind is given back as the next one starts, with every demand of the voice's
//! work the master holds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::units::UnitError;
use crate::units::cards::{Ask, Cards, Demand};

// How long a call that did not reach the master waits before it is made again.
const AGAIN: Duration = Duration::from_secs(1);

/// What a waiting demand is said to wait on where the master was not reached.
pub const UNREACHED: &str = "What grants cards is not reached; the demand is asked again.";

/// What a waiting demand is said to wait on where the master names no reason yet.
pub const IN_LINE: &str = "The demand waits in line for a card.";

/// A card held for a line: the demand, and the node of the card granted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
  pub demand: i64,
  pub node: String,
}

/// The card this process's lines share: the first line to be granted one registers it, a later line uses it too with
/// no demand of its own, one whose demand was already asked giving that back where it is not granted at once, and the
/// card is given back once no line uses it and the latest time any line left it to be held until has come, so a long
/// reading never stands between a line of conversation and the card it already holds, and the next line finds it.
#[derive(Clone, Debug, Default)]
pub struct Shared(Arc<Mutex<Option<Lent>>>);

#[derive(Debug)]
struct Lent {
  demand: i64,
  node: String,
  users: usize,
  // How often it has stood with no line.
  idled: u64,
  // The latest time a line that left it asked it held until.
  until: Option<Instant>,
}

/// What a line's end leaves of its card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
  /// Other lines use it.
  Used,
  /// A card of the line's own, to be given back.
  Own,
  /// The shared card with no line on it, to be given back at `until`, at once where there is none, where `lapse`
  /// still finds it idle as `idled` counts.
  Idle { idled: u64, until: Option<Instant> },
}

impl Shared {
  fn lent(&self) -> std::sync::MutexGuard<'_, Option<Lent>> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }

  // The shared card taken up by one more line, none where no line holds one.
  fn join(&self) -> Option<Held> {
    self.lent().as_mut().map(|lent| {
      lent.users += 1;

      Held {
        demand: lent.demand,
        node: lent.node.clone(),
      }
    })
  }

  // A card just granted, shared from now on where no line shares one.
  fn register(&self, held: &Held) {
    let mut lent = self.lent();

    if lent.is_none() {
      *lent = Some(Lent {
        demand: held.demand,
        node: held.node.clone(),
        users: 1,
        idled: 0,
        until: None,
      });
    }
  }

  /// A line's end of its card, asking the shared one held until `until`; a line that asks none and is the last
  /// lets it go at once.
  pub fn leave(&self, demand: i64, until: Option<Instant>) -> Left {
    match self.lent().as_mut() {
      Some(shared) if shared.demand == demand => {
        shared.users -= 1;
        shared.until = shared.until.max(until);

        if shared.users > 0 {
          return Left::Used;
        }

        shared.idled += 1;

        Left::Idle {
          idled: shared.idled,
          until: until.and(shared.until),
        }
      }
      _ => Left::Own,
    }
  }

  /// The shared card let go of where no line has used it since it stood idle as `idled` counts: whether the demand is
  /// now to be given back.
  pub fn lapse(&self, demand: i64, idled: u64) -> bool {
    let mut lent = self.lent();
    let lapsed = lent
      .as_ref()
      .is_some_and(|shared| shared.demand == demand && shared.users == 0 && shared.idled == idled);

    if lapsed {
      *lent = None;
    }

    lapsed
  }
}

// Whether a call's failure is the master not reached, which is asked again, rather than its refusal or an empty slot.
fn unreached(why: &UnitError) -> bool {
  match why {
    UnitError::Unreached { .. } => true,
    UnitError::Refused { status, .. } => *status == 502 || *status == 503,
    UnitError::Unfilled { .. } => false,
  }
}

fn entry(ledger: &Path, demand: i64) -> PathBuf {
  ledger.join(demand.to_string())
}

fn keep(ledger: &Path, demand: i64) {
  let written = std::fs::create_dir_all(ledger).and_then(|()| std::fs::write(entry(ledger, demand), ""));

  if let Err(why) = written {
    eprintln!("voice: the demand {demand} was not written into the ledger: {why}");
  }
}

fn forget(ledger: &Path, demand: i64) {
  let _ = std::fs::remove_file(entry(ledger, demand));
}

// Said once for each reason as it changes.
fn tell(said: &mut Option<String>, why: String, waiting: &mut (dyn FnMut(&str) + Send)) {
  if said.as_ref() != Some(&why) {
    waiting(&why);
    *said = Some(why);
  }
}

// A demand asked and kept in the ledger, asked again while the master is not reached. An ask whose answer did not
// arrive may have been taken in, so before it is asked again the master's demands are read for one asked with the
// line's work key.
async fn asked(
  cards: &Cards,
  ledger: &Path,
  ask: &Ask,
  said: &mut Option<String>,
  waiting: &mut (dyn FnMut(&str) + Send),
) -> Result<Demand, String> {
  let mut unanswered = false;

  loop {
    if unanswered {
      match taken_in(cards, ledger, ask).await {
        Ok(Some(demand)) => return Ok(demand),
        Ok(None) => {}
        Err(why) if !unreached(&why) => {
          return Err(format!("no card: the demands could not be read: {why}"));
        }
        Err(_) => {
          tell(said, UNREACHED.to_owned(), waiting);
          tokio::time::sleep(AGAIN).await;

          continue;
        }
      }
    }

    match cards.ask(ask).await {
      Ok(demand) => {
        keep(ledger, demand.id);

        return Ok(demand);
      }
      Err(why) if !unreached(&why) => {
        return Err(format!("no card for {}: {why}", ask.service_name));
      }
      Err(_) => {
        unanswered = true;
        tell(said, UNREACHED.to_owned(), waiting);
        tokio::time::sleep(AGAIN).await;
      }
    }
  }
}

// The demand of the line's work key the master took in from an ask whose answer did not arrive, kept in the ledger;
// any beyond the first given back, so the line holds one. None where the master holds none, or the ask names no key.
async fn taken_in(cards: &Cards, ledger: &Path, ask: &Ask) -> Result<Option<Demand>, UnitError> {
  let Some(key) = &ask.work_key else {
    return Ok(None);
  };
  let mut found = cards
    .demands()
    .await?
    .into_iter()
    .filter(|demand| demand.work_key.as_ref() == Some(key));
  let Some(first) = found.next() else {
    return Ok(None);
  };

  keep(ledger, first.id);

  for beyond in found {
    give_back(cards, ledger, beyond.id).await;
  }

  Ok(Some(first))
}

// A line that joined the shared card and left before it was handed the card (its future dropped while its own
// demand was given back): its place is let go as it is dropped, and the card given back where it was the last.
struct Joining {
  shared: Shared,
  cards: Cards,
  ledger: PathBuf,
  demand: Option<i64>,
}

impl Drop for Joining {
  fn drop(&mut self) {
    let Some(demand) = self.demand else {
      return;
    };

    // This line never used the card, so nothing lingers on its account.
    match self.shared.leave(demand, None) {
      Left::Used => return,
      Left::Own => {}
      Left::Idle { idled, .. } => {
        if !self.shared.lapse(demand, idled) {
          return;
        }
      }
    }

    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
      let cards = self.cards.clone();
      let ledger = std::mem::take(&mut self.ledger);

      runtime.spawn(async move { give_back(&cards, &ledger, demand).await });
    }
  }
}

// A demand read until a card is granted it, however long that takes. A demand the master answers `404` for, a
// master restarted, is asked again; a refusal of the master's gives the demand back before it ends the wait.
async fn granted(
  cards: &Cards,
  ledger: &Path,
  shared: &Shared,
  mut demand: Demand,
  ask: &Ask,
  said: &mut Option<String>,
  waiting: &mut (dyn FnMut(&str) + Send),
) -> Result<Held, String> {
  loop {
    if let Some(card) = demand.card() {
      let held = Held {
        demand: demand.id,
        node: card.node_name.clone(),
      };

      shared.register(&held);

      return Ok(held);
    }

    if let Some(joined) = shared.join() {
      let mut joining = Joining {
        shared: shared.clone(),
        cards: cards.clone(),
        ledger: ledger.to_path_buf(),
        demand: Some(joined.demand),
      };

      give_back(cards, ledger, demand.id).await;
      joining.demand = None;

      return Ok(joined);
    }

    tell(said, demand.waiting_on().unwrap_or_else(|| IN_LINE.to_owned()), waiting);

    match cards.watched(demand.id).await {
      Ok(Some(now)) => demand = now,
      Ok(None) => {
        forget(ledger, demand.id);
        demand = asked(cards, ledger, ask, said, waiting).await?;
      }
      Err(why) if !unreached(&why) => {
        give_back(cards, ledger, demand.id).await;

        return Err(format!("no card: the demand {} could not be read: {why}", demand.id));
      }
      Err(_) => {
        tell(said, UNREACHED.to_owned(), waiting);
        tokio::time::sleep(AGAIN).await;
      }
    }
  }
}

/// A card held for a line: a demand asked and waited on until it is granted, each reason it waits on handed to
/// `waiting` as it changes. The card another line of `shared` holds is this line's with nothing asked of the cards,
/// and so is one a line of `shared` comes to hold while this line's demand waits, the demand then given back. Only a
/// refusal of the master's ends it short of a card. Whichever card it is, the line ends it with `Shared::leave`.
pub async fn hold_shared(
  cards: &Cards,
  ledger: &Path,
  shared: &Shared,
  ask: &Ask,
  waiting: &mut (dyn FnMut(&str) + Send),
) -> Result<Held, String> {
  if let Some(joined) = shared.join() {
    return Ok(joined);
  }

  let mut said = None;
  let demand = asked(cards, ledger, ask, &mut said, waiting).await?;

  granted(cards, ledger, shared, demand, ask, &mut said, waiting).await
}

/// A demand given back and taken out of the ledger, given back again while the master is not reached; one the
/// master refuses to give back stays in the ledger for the next start.
pub async fn give_back(cards: &Cards, ledger: &Path, demand: i64) {
  loop {
    match cards.give_back(demand).await {
      Ok(()) => {
        forget(ledger, demand);

        return;
      }
      Err(UnitError::Unfilled { .. }) => return,
      Err(why) if !unreached(&why) => {
        eprintln!("voice: the demand {demand} was not given back: {why}");

        return;
      }
      Err(_) => tokio::time::sleep(AGAIN).await,
    }
  }
}

/// Every demand the master holds of one line's work key given back: a line stopped while it waited or spoke, whose own
/// give-back never ran. One the master does not read or refuses to give back stays for the next start's sweep.
pub async fn give_back_work(cards: &Cards, ledger: &Path, work_key: &str) {
  let demands = match cards.demands().await {
    Ok(demands) => demands,
    Err(UnitError::Unfilled { .. }) => return,
    Err(why) => {
      eprintln!("voice: the master's demands were not read for a stopped line's: {why}");

      return;
    }
  };

  for demand in demands.into_iter().filter(|demand| demand.work_key.as_deref() == Some(work_key)) {
    give_back(cards, ledger, demand.id).await;
  }
}

/// Every demand an earlier process left given back once: each the ledger holds, and each the master holds whose work
/// key starts with one of `works`, since none of this process's lines holds one yet. It runs before any line asks. One the
/// master refuses to give back stays in the ledger for the next start. Answers how many were given back.
pub async fn give_back_left(cards: &Cards, ledger: &Path, works: &[&str]) -> usize {
  let mut left: BTreeSet<i64> = std::fs::read_dir(ledger)
    .map(|entries| {
      entries
        .filter_map(Result::ok)
        .filter_map(|one| one.file_name().to_str()?.parse::<i64>().ok())
        .collect()
    })
    .unwrap_or_default();

  match cards.demands().await {
    Ok(demands) => left.extend(
      demands
        .into_iter()
        .filter(|demand| {
          demand
            .work_key
            .as_deref()
            .is_some_and(|key| works.iter().any(|work| key.starts_with(work)))
        })
        .map(|demand| demand.id),
    ),
    Err(UnitError::Unfilled { .. }) => return 0,
    Err(why) => {
      eprintln!("voice: the master's demands were not read for those an earlier process left: {why}")
    }
  }

  let mut given = 0;

  for demand in left {
    match cards.give_back(demand).await {
      Ok(()) => {
        forget(ledger, demand);
        given += 1;
      }
      Err(why) => eprintln!("voice: the demand {demand} an earlier process left was not given back: {why}"),
    }
  }

  given
}
