//! The model that tells the words of a part while it is said: a transducer run in this process on the processor, fed
//! each part's sound as it comes (`install.toml`, `words-so-far`). Its files and what it takes are declared by the
//! `ear.toml` beside them; with none there, there is no such model.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::{BoxFuture, FutureExt};
use serde::Deserialize;
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};
use tokio::sync::oneshot;

use super::turn::SAMPLE_RATE;
use crate::policy::POLICY;

/// The file that declares the model, in the model's folder.
const DECLARATION: &str = "ear.toml";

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
type Model = Arc<Mutex<Option<Result<Arc<OnlineRecognizer>, String>>>>;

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

type Held = Arc<Mutex<Option<(Arc<OnlineRecognizer>, OnlineStream)>>>;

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
  let (model, stream) = match &mut *held {
    Some(held) => held,
    empty => {
      let model = opened(folder, model)?;
      let stream = model.create_stream();

      empty.insert((model, stream))
    }
  };
  let rate = i32::try_from(SAMPLE_RATE).map_err(|why| why.to_string())?;

  stream.accept_waveform(rate, samples);

  while model.is_ready(stream) {
    model.decode(stream);
  }

  model
    .get_result(stream)
    .map(|result| result.text.trim().to_owned())
    .ok_or_else(|| "the words-so-far model gave no result".to_owned())
}

fn opened(folder: &Path, model: &Model) -> Result<Arc<OnlineRecognizer>, String> {
  let mut model = model.lock().unwrap_or_else(PoisonError::into_inner);

  model.get_or_insert_with(|| open(folder)).clone()
}

fn open(folder: &Path) -> Result<Arc<OnlineRecognizer>, String> {
  let declared = declared(folder).ok_or("no words-so-far model stands whole")?;
  let file = |name: &str| Some(folder.join(name).to_string_lossy().into_owned());
  let mut config = OnlineRecognizerConfig::default();

  config.feat_config.feature_dim = declared.feature_dim;
  config.model_config.transducer.encoder = file(&declared.encoder);
  config.model_config.transducer.decoder = file(&declared.decoder);
  config.model_config.transducer.joiner = file(&declared.joiner);
  config.model_config.tokens = file(&declared.tokens);
  config.model_config.num_threads = POLICY.words.threads;
  config.decoding_method = Some("greedy_search".to_owned());

  OnlineRecognizer::create(&config)
    .map(Arc::new)
    .ok_or_else(|| "the words-so-far model could not be opened".to_owned())
}
