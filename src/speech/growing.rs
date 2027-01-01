//! The sound of a synthesis while it is made: the file it grows, and what a reader of that file waits on. A reader
//! follows the file up to what was written and waits for more until the sound is finished or broken off.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::body::Bytes;
use futures_util::Stream;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::context::Clocks;

// The most bytes of the file one piece of a follower's stream carries.
const PIECE: u64 = 64 * 1024;
// How many ended sounds, and how many lines' node times, are still answered for.
const KEPT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
  Going,
  Finished,
  Broken,
}

#[derive(Clone, Copy, Debug)]
struct Growth {
  written: u64,
  end: End,
}

/// A live talk's line, by its talk and line.
pub type Line = (String, String);

// Where each piece of a sound ends, in bytes, and when it came.
#[derive(Debug)]
struct Trail {
  begun: Instant,
  pieces: Vec<(u64, Instant)>,
  // The line whose node times are this sound's, byte for byte.
  line: Option<Line>,
}

#[derive(Debug, Default)]
struct Kept {
  // Each sound being made: its file, and how far it has come.
  sounds: HashMap<i64, (PathBuf, watch::Receiver<Growth>)>,
  // The trails of the sounds being made and of the ones `ended` names.
  trails: HashMap<i64, Trail>,
  ended: VecDeque<i64>,
  // Where each piece of a line's sound ends, in bytes, and when its node wrote it (Unix ms).
  written: VecDeque<(Line, Vec<(u64, u64)>)>,
}

/// How long a piece of a sound was waited for: as it came here, and, where the line's node said, as the node wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waited {
  pub engine_ms: u64,
  pub node_ms: Option<u64>,
}

/// The sounds being made in this process, by their synthesis.
#[derive(Clone, Debug, Default)]
pub struct Growing(Arc<Mutex<Kept>>);

impl Growing {
  /// The file of `synthesis` made at `path`, and the writer that grows it.
  pub async fn begin(&self, synthesis: i64, path: &Path, clocks: &Clocks) -> io::Result<Sounding> {
    let file = File::create(path).await?;
    let (sender, receiver) = watch::channel(Growth {
      written: 0,
      end: End::Going,
    });

    let mut kept = self.kept();

    kept.sounds.insert(synthesis, (path.to_path_buf(), receiver));
    kept.ended.retain(|&ended| ended != synthesis);
    kept.trails.insert(
      synthesis,
      Trail {
        begun: clocks.now(),
        pieces: Vec::new(),
        line: None,
      },
    );
    drop(kept);

    Ok(Sounding {
      registry: self.clone(),
      synthesis,
      path: path.to_path_buf(),
      file,
      sender,
      clocks: clocks.clone(),
      written: 0,
      finished: false,
      passing: false,
    })
  }

  /// A follower of the sound `synthesis` is making, or none where this process makes none.
  pub fn follow(&self, synthesis: i64) -> Option<Follow> {
    self
      .kept()
      .sounds
      .get(&synthesis)
      .cloned()
      .map(|(path, growth)| Follow { path, growth })
  }

  /// The bytes of the sound `synthesis` is making that stand so far, or none where this process makes none.
  pub fn written(&self, synthesis: i64) -> Option<u64> {
    self.follow(synthesis).map(|follow| follow.growth.borrow().written)
  }

  /// A line's node times taken anew, as the line is asked of its node.
  pub fn node_begins(&self, line: Line) {
    let mut kept = self.kept();

    kept.written.retain(|(other, _)| *other != line);
    kept.written.push_back((line, Vec::new()));

    if kept.written.len() > KEPT {
      kept.written.pop_front();
    }
  }

  /// The next `length` bytes of `line`'s sound, which its node wrote at `at_ms`.
  pub fn node_wrote(&self, line: &Line, length: u64, at_ms: u64) {
    let mut kept = self.kept();

    if let Some((_, pieces)) = kept.written.iter_mut().rev().find(|(other, _)| other == line) {
      let end = pieces.last().map_or(0, |&(end, _)| end) + length;

      pieces.push((end, at_ms));
    }
  }

  /// How long the piece of `synthesis`'s sound that follows its byte `from` was waited for after the one before it,
  /// or none where no such piece is kept.
  pub fn waited(&self, synthesis: i64, from: u64) -> Option<Waited> {
    let kept = self.kept();
    let trail = kept.trails.get(&synthesis)?;
    let (before, after) = around(&trail.pieces, from)?;
    let node_ms = trail
      .line
      .as_ref()
      .and_then(|line| kept.written.iter().find(|(other, _)| other == line))
      .and_then(|(_, pieces)| around(pieces, from))
      .and_then(|(before, after)| Some(after.saturating_sub(before?)));

    Some(Waited {
      engine_ms: after.duration_since(before.unwrap_or(trail.begun)).as_millis() as u64,
      node_ms,
    })
  }

  fn kept(&self) -> MutexGuard<'_, Kept> {
    self.0.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn forget(&self, synthesis: i64) {
    let mut kept = self.kept();

    kept.sounds.remove(&synthesis);
    kept.ended.push_back(synthesis);

    if kept.ended.len() > KEPT
      && let Some(oldest) = kept.ended.pop_front()
    {
      kept.trails.remove(&oldest);
    }
  }
}

// When the piece holding the byte before `from` came, and when the one holding the byte `from` did.
fn around<T: Copy>(pieces: &[(u64, T)], from: u64) -> Option<(Option<T>, T)> {
  let after = pieces.get(pieces.partition_point(|&(end, _)| end <= from))?.1;
  let before = (from > 0).then(|| pieces[pieces.partition_point(|&(end, _)| end < from)].1);

  Some((before, after))
}

/// The writer of a sound being made. Dropped before it is finished, it breaks the sound off for its followers and
/// removes the file, so no half a sound is kept; a passing file, one another is made from, is removed however it ends.
pub struct Sounding {
  registry: Growing,
  synthesis: i64,
  path: PathBuf,
  file: File,
  sender: watch::Sender<Growth>,
  clocks: Clocks,
  written: u64,
  finished: bool,
  passing: bool,
}

impl Sounding {
  /// `bytes` appended to the file and shown to its followers.
  pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
    self.file.write_all(bytes).await?;
    self.file.flush().await?;
    self.written += bytes.len() as u64;

    let now = self.clocks.now();

    if let Some(trail) = self.registry.kept().trails.get_mut(&self.synthesis) {
      trail.pieces.push((self.written, now));
    }

    self.sender.send_replace(Growth {
      written: self.written,
      end: End::Going,
    });

    Ok(())
  }

  /// This sound is `line`'s as its node writes it, byte for byte.
  pub fn of_line(&self, line: Line) {
    if let Some(trail) = self.registry.kept().trails.get_mut(&self.synthesis) {
      trail.line = Some(line);
    }
  }

  /// The file is kept only while the sound is made.
  pub fn pass(&mut self) {
    self.passing = true;
  }

  /// The sound is whole: its followers read to its end, while those who come still find it here.
  pub fn end(&mut self) {
    self.finished = true;
    self.sender.send_replace(Growth {
      written: self.written,
      end: End::Finished,
    });
  }

  /// The sound ended whole: its followers read to its end, and the file stays.
  pub fn finish(mut self) {
    self.end();
  }
}

impl Drop for Sounding {
  fn drop(&mut self) {
    if !self.finished {
      self.sender.send_replace(Growth {
        written: self.written,
        end: End::Broken,
      });
    }

    if !self.finished || self.passing {
      let _ = std::fs::remove_file(&self.path);
    }

    self.registry.forget(self.synthesis);
  }
}

/// A reader of a sound being made.
pub struct Follow {
  path: PathBuf,
  growth: watch::Receiver<Growth>,
}

impl Follow {
  /// The media type of the sound, by its file.
  pub fn kind(&self) -> &'static str {
    if self.path.extension().is_some_and(|extension| extension == "wav") {
      "audio/wav"
    } else {
      "audio/ogg"
    }
  }

  /// The sound's bytes as they are written, ended with the sound; a sound broken off ends the stream in an error, so
  /// the connection carrying it is cut and no half a sound reads as a whole one.
  pub fn stream(self) -> impl Stream<Item = io::Result<Bytes>> {
    futures_util::stream::unfold(Some((self.growth, None::<File>, 0_u64, self.path)), |state| async move {
      let (mut growth, file, mut read, path) = state?;
      let mut file = match file {
        Some(file) => file,
        None => match File::open(&path).await {
          Ok(file) => file,
          Err(why) => return Some((Err(why), None)),
        },
      };

      loop {
        let seen = *growth.borrow_and_update();

        if read < seen.written {
          let mut piece = vec![0_u8; (seen.written - read).min(PIECE) as usize];

          return match file.read_exact(&mut piece).await {
            Ok(_) => {
              read += piece.len() as u64;

              Some((Ok(Bytes::from(piece)), Some((growth, Some(file), read, path))))
            }
            Err(why) => Some((Err(why), None)),
          };
        }

        match seen.end {
          End::Finished => return None,
          End::Broken => return Some((Err(io::Error::other("the sound was broken off")), None)),
          End::Going => {
            if growth.changed().await.is_err() && growth.borrow().end == End::Going {
              return Some((Err(io::Error::other("the sound was broken off")), None));
            }
          }
        }
      }
    })
  }
}
