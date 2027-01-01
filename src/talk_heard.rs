//! Where each line of a live talk is heard and which talks stand (`docs/boundary-api.md`, 「Where a talk is
//! heard」), held in memory alone: only what changes is told, each change decided and told under one hold of the
//! event log.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::context::Context;
use crate::events::{BRIEFING_HEARD, Events, LIVE_TALK_CLOSED, LIVE_TALK_OPENED, Writing};
use crate::store::{self, StoreError};
use crate::wire::{BriefingHeard, HeardPhase, LiveTalk, LiveTalks, NewHeard};

/// How long a playing line may go unsaid before it is told paused.
const SILENCE: Duration = Duration::from_secs(3);
/// How far a line's place may stand from where its last telling leads before it is told again.
const DRIFT_MS: i64 = 80;
/// How long a line that is not playing is held unsaid.
const HELD: Duration = Duration::from_secs(600);
/// The most a word may be late, and the furthest a place may stand from a line's start.
const MOST_AGO_MS: u64 = 60_000;
const MOST_PLACE_MS: u64 = 24 * 60 * 60_000;

/// A word of where a line is heard, its moment already on the engine's clock.
#[derive(Clone, Copy, Debug)]
pub struct Word {
  briefing: i64,
  phase: HeardPhase,
  place_ms: i64,
  placed_at: i64,
}

impl Word {
  /// The word of `said` about the briefing, taken as it arrives; none where its numbers are past their bounds.
  pub fn taken(briefing: i64, said: NewHeard) -> Option<Self> {
    (said.ago_ms <= MOST_AGO_MS && said.place_ms.unsigned_abs() <= MOST_PLACE_MS).then(|| Self {
      briefing,
      phase: said.phase,
      place_ms: said.place_ms,
      placed_at: crate::now_ms() - said.ago_ms as i64,
    })
  }
}

/// Who says a word: a socket of a talk, held to the lines of its account, or a unit.
#[derive(Clone, Copy, Debug)]
pub enum Sayer {
  Socket { socket: u64, account: Option<i64> },
  Unit,
}

/// Why a word was not taken.
#[derive(Debug)]
pub enum NotTaken {
  NoBriefing,
  NoTalk,
  OthersTalk,
  Store(StoreError),
}

impl From<StoreError> for NotTaken {
  fn from(why: StoreError) -> Self {
    Self::Store(why)
  }
}

#[derive(Debug)]
struct Line {
  told: BriefingHeard,
  /// The place and moment of the latest word, which the telling may stand a little apart from.
  place_ms: i64,
  placed_at: i64,
  /// The number of the latest word, and when it came.
  word: u64,
  at: Instant,
  socket: Option<u64>,
}

#[derive(Debug, Default)]
struct Held {
  lines: BTreeMap<i64, Line>,
  /// Each open socket's talk, by the socket's number.
  sockets: BTreeMap<u64, LiveTalk>,
  numbered: u64,
}

impl Held {
  // The talk as its open sockets say it together; none where none is open.
  fn talk(&self, talk: &str, account: Option<i64>) -> Option<LiveTalk> {
    let mut agents = BTreeSet::new();
    let mut open = false;

    for one in self.sockets.values().filter(|one| one.talk == talk && one.account == account) {
      agents.extend(one.agents.iter().cloned());
      open = true;
    }

    open.then(|| LiveTalk {
      talk: talk.to_owned(),
      account,
      agents: agents.into_iter().collect(),
    })
  }
}

/// The lines and talks this process has been told of.
#[derive(Clone, Debug, Default)]
pub struct TalkHeard(Arc<Mutex<Held>>);

impl TalkHeard {
  fn held(&self) -> MutexGuard<'_, Held> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Takes a word of where a line is heard, and tells it where it changes what was told.
  pub async fn take(
    &self,
    context: &Context,
    events: &Events,
    sayer: Sayer,
    word: Word,
  ) -> Result<(), NotTaken> {
    let writing = events.write().await;
    let told = self.held().lines.get(&word.briefing).map(|line| line.told.clone());
    let account = match &told {
      Some(told) => told.briefing.talk_account,
      None => {
        let briefing = store::briefings::get(&context.db, word.briefing).await?;

        briefing.ok_or(NotTaken::NoBriefing)?.talk_account
      }
    };
    let account = account.ok_or(NotTaken::NoTalk)?;

    if let Sayer::Socket { account: own, .. } = sayer
      && own != Some(account)
    {
      return Err(NotTaken::OthersTalk);
    }

    let news = match &told {
      // A line nothing is held of has nothing to end.
      None => word.phase != HeardPhase::Ended,
      Some(told) => {
        let passed = if told.phase == HeardPhase::Playing { word.placed_at - told.placed_at } else { 0 };

        told.phase != word.phase || (told.place_ms + passed - word.place_ms).abs() > DRIFT_MS
      }
    };
    let telling = if news {
      let briefing =
        store::briefings::get(&context.db, word.briefing).await?.ok_or(NotTaken::NoBriefing)?;
      let heard = BriefingHeard {
        briefing,
        phase: word.phase,
        place_ms: word.place_ms,
        placed_at: word.placed_at,
      };

      writing.record(BRIEFING_HEARD, &heard).await?;

      Some(heard)
    } else {
      told
    };
    let now = context.clocks.now();
    let mut held = self.held();

    held
      .lines
      .retain(|_, line| line.told.phase == HeardPhase::Playing || line.at + HELD > now);

    let Some(telling) = telling else {
      return Ok(());
    };

    if word.phase == HeardPhase::Ended {
      held.lines.remove(&word.briefing);

      return Ok(());
    }

    held.numbered += 1;

    let number = held.numbered;

    held.lines.insert(
      word.briefing,
      Line {
        told: telling,
        place_ms: word.place_ms,
        placed_at: word.placed_at,
        word: number,
        at: now,
        socket: match sayer {
          Sayer::Socket { socket, .. } => Some(socket),
          Sayer::Unit => None,
        },
      },
    );

    if word.phase == HeardPhase::Playing {
      let (heard, events, clocks) = (self.clone(), events.clone(), context.clocks.clone());

      tokio::spawn(async move {
        clocks.until(now + SILENCE).await;

        let writing = events.write().await;

        heard.pause(&writing, |line| line.word == number).await;
      });
    }

    Ok(())
  }

  // Each playing line `which` picks told paused, where its latest word left it.
  async fn pause(&self, writing: &Writing<'_>, which: impl Fn(&Line) -> bool) {
    let paused: Vec<BriefingHeard> = self
      .held()
      .lines
      .values()
      .filter(|line| line.told.phase == HeardPhase::Playing && which(line))
      .map(|line| BriefingHeard {
        briefing: line.told.briefing.clone(),
        phase: HeardPhase::Paused,
        place_ms: line.place_ms,
        placed_at: line.placed_at,
      })
      .collect();

    for heard in paused {
      match writing.record(BRIEFING_HEARD, &heard).await {
        Ok(_) => {
          if let Some(line) = self.held().lines.get_mut(&heard.briefing.id) {
            line.told = heard;
          }
        }
        Err(why) => eprintln!("voice: that briefing {} paused was not told: {why}", heard.briefing.id),
      }
    }
  }

  /// A socket of a talk opened, told where the talk did not stand or now holds another agent. Answers the
  /// socket's number.
  pub async fn open(&self, events: &Events, socket: LiveTalk) -> u64 {
    let writing = events.write().await;
    let (number, before, after) = {
      let mut held = self.held();
      let before = held.talk(&socket.talk, socket.account);
      let (talk, account) = (socket.talk.clone(), socket.account);

      held.numbered += 1;

      let number = held.numbered;

      held.sockets.insert(number, socket);

      (number, before, held.talk(&talk, account))
    };

    if before != after
      && let Some(talk) = after
    {
      tell(&writing, LIVE_TALK_OPENED, &talk).await;
    }

    number
  }

  /// A socket closed: the lines it was playing are told paused, then its talk closed where no socket of it is left.
  pub async fn close(&self, events: &Events, number: u64) {
    let writing = events.write().await;

    self.pause(&writing, |line| line.socket == Some(number)).await;

    let (before, after) = {
      let mut held = self.held();
      let Some(socket) = held.sockets.get(&number).cloned() else {
        return;
      };
      let before = held.talk(&socket.talk, socket.account);

      held.sockets.remove(&number);

      (before, held.talk(&socket.talk, socket.account))
    };

    match (before, after) {
      (Some(before), None) => tell(&writing, LIVE_TALK_CLOSED, &before).await,
      (Some(before), Some(after)) if before != after => tell(&writing, LIVE_TALK_OPENED, &after).await,
      _ => {}
    }
  }

  /// The talks standing and the lines not ended, as of the moment answered.
  pub async fn standing(&self, events: &Events) -> LiveTalks {
    let _writing = events.write().await;
    let held = self.held();
    let keys: BTreeSet<(&str, Option<i64>)> =
      held.sockets.values().map(|socket| (socket.talk.as_str(), socket.account)).collect();

    LiveTalks {
      at: crate::now_ms(),
      talks: keys.into_iter().filter_map(|(talk, account)| held.talk(talk, account)).collect(),
      lines: held.lines.values().map(|line| line.told.clone()).collect(),
    }
  }
}

async fn tell(writing: &Writing<'_>, kind: &str, talk: &LiveTalk) {
  if let Err(why) = writing.record(kind, talk).await {
    eprintln!("voice: {kind} of talk {:?} was not told: {why}", talk.talk);
  }
}
