//! The model that tells the words of a part while it is said: a transducer run in this process on the processor, fed
//! each part's sound as it comes (`install.toml`, `words-so-far`). Its files and what it takes are declared by the
//! `ear.toml` beside them; with none there, there is no such model.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::{BoxFuture, FutureExt};
use serde::Deserialize;
use tokio::sync::oneshot;

use super::sherpa::{Recognizer, Sherpa, Stream, Transducer};
use super::turn::SAMPLE_RATE;
use crate::policy::POLICY;
use crate::settings::Settings;

/// The file that declares the model, in the model's folder.
const DECLARATION: &str = "ear.toml";

// Where sherpa-onnx's library stands in a release (testbed.toml, `sherpa-onnx`).
const LIBRARY: &str = "lib/sherpa-onnx/libsherpa-onnx-c-api.so";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Declared {
  languages: Vec<String>,
  feature_dim: i32,
  encoder: String,
  decoder: String,
  joiner: String,
  tokens: String,
}

// The declaration of the model in `folder`, where one stands whole with the files it names.
fn declared(folder: &Path) -> Option<Declared> {
  let text = std::fs::read_to_string(folder.join(DECLARATION)).ok()?;
  let declared: Declared = toml::from_str(&text)
    .map_err(|why| eprintln!("voice: the words-so-far model's {DECLARATION} was not read: {why}"))
    .ok()?;
  let whole = [&declared.encoder, &declared.decoder, &declared.joiner, &declared.tokens]
    .iter()
    .all(|file| folder.join(file).is_file());

  whole.then_some(declared)
}

/// What tells the words of a part while it is said.
pub trait WordsSoFar: fmt::Debug + Send + Sync {
  /// The language codes the model in `folder` takes; none where no model stands there.
  fn languages(&self, folder: &Path) -> Option<Vec<String>>;

  /// The hearing of one part by the model in `folder`.
  fn stream(&self, folder: PathBuf) -> Arc<dyn PartStream>;
}

/// The hearing of one part, asked one sound at a time.
pub trait PartStream: fmt::Debug + Send + Sync {
  /// The words of the part so far, `samples` being the sound that follows what it has had.
  fn hear(&self, samples: Vec<f32>) -> BoxFuture<'static, Result<String, String>>;
}

/// The model the service's talks are told their words so far by.
#[derive(Clone, Debug)]
pub struct WordsEar(pub Arc<dyn WordsSoFar>);

impl Default for WordsEar {
  fn default() -> Self {
    Self(Arc::new(LocalWords::default()))
  }
}

type Job = Box<dyn FnOnce() + Send>;
// The model, opened once and kept for the process, or why it could not be.
type Model = Arc<Mutex<Option<Result<Arc<Recognizer>, String>>>>;

/// The model run on threads of its own, a few at most and behind the rest of the service in the processor's queue,
/// so that a busy machine costs the words so far and nothing else.
#[derive(Default)]
pub struct LocalWords {
  model: Model,
  jobs: Mutex<Option<Sender<Job>>>,
}

impl fmt::Debug for LocalWords {
  fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
    out.debug_struct("LocalWords").finish_non_exhaustive()
  }
}

impl LocalWords {
  fn jobs(&self) -> Sender<Job> {
    let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);

    jobs.get_or_insert_with(started).clone()
  }
}

// The threads that run the model, taking jobs until the last sender is gone.
fn started() -> Sender<Job> {
  let (sender, jobs) = mpsc::channel::<Job>();
  let jobs = Arc::new(Mutex::new(jobs));

  for number in 0..POLICY.words.workers {
    let jobs = Arc::clone(&jobs);
    let spawned = std::thread::Builder::new()
      .name(format!("words-so-far-{number}"))
      .spawn(move || work(&jobs));

    if let Err(why) = spawned {
      eprintln!("voice: a thread of the words so far did not start: {why}");
    }
  }

  sender
}

fn work(jobs: &Mutex<Receiver<Job>>) {
  // Lowered before the model opens, so the threads the model starts for itself inherit it. On Linux a priority is a
  // thread's own.
  // SAFETY: `setpriority` reads its arguments alone.
  if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, POLICY.words.niceness) } != 0 {
    eprintln!("voice: a thread of the words so far kept the service's priority");
  }

  loop {
    let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
    let Ok(job) = job else {
      return;
    };

    job();
  }
}

impl WordsSoFar for LocalWords {
  fn languages(&self, folder: &Path) -> Option<Vec<String>> {
    declared(folder).map(|declared| declared.languages)
  }

  fn stream(&self, folder: PathBuf) -> Arc<dyn PartStream> {
    Arc::new(LocalStream {
      folder,
      model: Arc::clone(&self.model),
      jobs: self.jobs(),
      held: Arc::default(),
    })
  }
}

type Held = Arc<Mutex<Option<Stream>>>;

struct LocalStream {
  folder: PathBuf,
  model: Model,
  jobs: Sender<Job>,
  held: Held,
}

impl fmt::Debug for LocalStream {
  fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
    out.debug_struct("LocalStream").field("folder", &self.folder).finish_non_exhaustive()
  }
}

impl PartStream for LocalStream {
  fn hear(&self, samples: Vec<f32>) -> BoxFuture<'static, Result<String, String>> {
    let (answer, answered) = oneshot::channel();
    let (folder, model, held) = (self.folder.clone(), Arc::clone(&self.model), Arc::clone(&self.held));
    let sent = self.jobs.send(Box::new(move || {
      // A talk that has gone waits for nothing.
      if !answer.is_closed() {
        let _ = answer.send(heard(&folder, &model, &held, &samples));
      }
    }));

    async move {
      sent.map_err(|_| "no thread runs the words-so-far model".to_owned())?;
      answered.await.map_err(|_| "the words-so-far model did not answer".to_owned())?
    }
    .boxed()
  }
}

fn heard(folder: &Path, model: &Model, held: &Held, samples: &[f32]) -> Result<String, String> {
  let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
  let stream = match &mut *held {
    Some(stream) => stream,
    empty => empty.insert(opened(folder, model)?.stream()?),
  };
  let rate = i32::try_from(SAMPLE_RATE).map_err(|why| why.to_string())?;

  stream.hear(rate, samples)
}

fn opened(folder: &Path, model: &Model) -> Result<Arc<Recognizer>, String> {
  let mut model = model.lock().unwrap_or_else(PoisonError::into_inner);

  model.get_or_insert_with(|| open(folder)).clone()
}

fn open(folder: &Path) -> Result<Arc<Recognizer>, String> {
  let declared = declared(folder).ok_or("no words-so-far model stands whole")?;
  let release = Settings::release_folder().map_err(|why| why.to_string())?;

  Sherpa::load(&release.join(LIBRARY))?.recognizer(&Transducer {
    encoder: folder.join(&declared.encoder),
    decoder: folder.join(&declared.decoder),
    joiner: folder.join(&declared.joiner),
    tokens: folder.join(&declared.tokens),
    feature_dim: declared.feature_dim,
    threads: POLICY.words.threads,
  })
}
