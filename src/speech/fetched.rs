//! An account's voice (`docs/boundary-api.md`, 「Account voices」): what may be asked of one, its files fetched from
//! the maker's repository into its folder, the folder written as the speech server reads it, the voice declared as
//! one this service's own speech API speaks, and the folders laid on every voice node.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use reqwest::Url;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::context::Context;
use crate::policy::POLICY;
use crate::settings::Settings;
use crate::store::{self, StoreError, voices};
use crate::wire::{NewVoice, ReadingName, VoiceFile, VoiceState, VoiceTitle};

/// The clip every voice holds.
pub const REFERENCE_CLIP: &str = "reference.wav";
// The files a voice may name, each with the most bytes it holds.
const FILES: [(&str, u64); 2] = [(REFERENCE_CLIP, 20 << 20), ("adapter.safetensors", 100 << 20)];
// Where a voice's files are read from where the settings name no other place.
const REPOSITORY_FILES: &str = "https://raw.githubusercontent.com";
// The speech server's one model, which every voice of its folders is spoken with.
pub(crate) const SPEECH_MODEL: &str = "supertonic-rvc";
// How a Git LFS pointer, which a repository serves in a large file's place, opens.
const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/";
// The shortest and longest clip a voice reads after, in seconds.
const CLIP_SECONDS: (f64, f64) = (3.0, 60.0);
// The longest tag of a spoken language.
const SPEAKS_MOST: usize = 35;

/// What lays the speech server's voices on every voice node.
pub trait Lay: fmt::Debug + Send + Sync {
  fn lay(&self, settings: &Settings) -> BoxFuture<'static, Result<(), String>>;
}

/// The release's own `scripts/voice-speech.ts lay`, which does not wait for a server's reader: a voice is on a node once
/// its files are there.
#[derive(Debug)]
pub struct ScriptLay;

impl Lay for ScriptLay {
  fn lay(&self, settings: &Settings) -> BoxFuture<'static, Result<(), String>> {
    // The deployment's sync takes the same lock (`testbed.toml`): two runs at once share a node's pack.
    let folder = settings.voice_folder();

    Box::pin(async move {
      let release = Settings::release_folder().map_err(|why| why.to_string())?;

      tokio::fs::create_dir_all(&folder)
        .await
        .map_err(|why| format!("{} could not be made: {why}", folder.display()))?;

      let done = tokio::process::Command::new("flock")
        .arg(folder.join("lay.lock"))
        .args(["bun", "scripts/voice-speech.ts", "lay", "--no-wait"])
        .current_dir(release)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|why| format!("the voices could not be laid: flock did not start: {why}"))?;

      if done.status.success() {
        return Ok(());
      }

      Err(format!("the voices were not laid: {}", String::from_utf8_lossy(&done.stderr).trim()))
    })
  }
}

/// The accounts' voices this process is working on: what lays them, the turn their folders and rows are changed in,
/// the turn they are laid in, the fetches under way and the samples being made, each voice's one at a time.
#[derive(Clone, Debug)]
pub struct Shelf {
  pub lay: Arc<dyn Lay>,
  /// Held while a voice's folders and its row change together, and never across a fetch or a lay.
  pub changing: Arc<tokio::sync::Mutex<()>>,
  laying: Arc<tokio::sync::Mutex<()>>,
  fetches: Arc<Mutex<HashMap<String, CancellationToken>>>,
  samples: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl Default for Shelf {
  fn default() -> Self {
    Self {
      lay: Arc::new(ScriptLay),
      changing: Default::default(),
      laying: Default::default(),
      fetches: Default::default(),
      samples: Default::default(),
    }
  }
}

impl Shelf {
  /// The turn a voice's sample is made in.
  pub fn sampling(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut held = self.samples.lock().unwrap_or_else(PoisonError::into_inner);

    held.entry(name.to_owned()).or_default().clone()
  }

  // The stop signal of a voice's new fetch, the one before it told to stop.
  fn fetch(&self, name: &str) -> CancellationToken {
    let stop = CancellationToken::new();
    let mut held = self.fetches.lock().unwrap_or_else(PoisonError::into_inner);

    if let Some(before) = held.insert(name.to_owned(), stop.clone()) {
      before.cancel();
    }

    stop
  }

  fn let_go(&self, name: &str) {
    let mut held = self.fetches.lock().unwrap_or_else(PoisonError::into_inner);

    if let Some(stop) = held.remove(name) {
      stop.cancel();
    }
  }
}

/// Where an account's voice's declaration stands, which the row names as its folder.
pub fn declared_folder(settings: &Settings, name: &str) -> PathBuf {
  settings.voice_folder().join("voices").join(name)
}

/// Where the speech server's copy of a voice stands.
pub fn read_folder(settings: &Settings, name: &str) -> PathBuf {
  settings.voice_folder().join("speech-voices").join(name)
}

// Where files being fetched stand, outside every folder that is laid on a node.
fn staging_folder(settings: &Settings) -> PathBuf {
  settings.voice_folder().join("fetching")
}

/// Where the samples of the voices are kept.
pub fn samples_folder(settings: &Settings) -> PathBuf {
  settings.voice_folder().join("samples")
}

/// Whether `name` is a name an account's voice takes: `i-` or `o-` and 16 lower-case hex digits.
pub fn account_voice_name(name: &str) -> bool {
  name
    .strip_prefix("i-")
    .or_else(|| name.strip_prefix("o-"))
    .is_some_and(|digits| lower_hex(digits, 16))
}

fn lower_hex(said: &str, digits: usize) -> bool {
  said.len() == digits && said.bytes().all(|one| matches!(one, b'0'..=b'9' | b'a'..=b'f'))
}

/// The language a voice speaks as the voices table keeps it: its tag's first part.
pub fn language_of(speaks: &str) -> String {
  speaks.split('-').next().unwrap_or_default().to_ascii_lowercase()
}

fn repository_of(address: &str) -> Option<[&str; 2]> {
  let (owner, name) = address.strip_prefix("https://github.com/")?.split_once('/')?;
  let part = |part: &str| {
    !matches!(part, "" | "." | "..")
      && part.bytes().all(|one| one.is_ascii_alphanumeric() || b"._-".contains(&one))
  };

  (part(owner) && part(name)).then_some([owner, name])
}

/// The first rule `asked` breaks: no voice is kept that the speech server would not read.
pub fn held_to_rules(asked: &NewVoice) -> Result<(), String> {
  let said = |text: &str| !text.trim().is_empty();
  let title = match &asked.title {
    VoiceTitle::One(title) => said(title),
    VoiceTitle::Many(titles) => {
      !titles.is_empty() && titles.iter().all(|(language, title)| said(language) && said(title))
    }
  };

  if !title {
    return Err("a voice has a title".to_owned());
  }

  if asked.speaks.is_empty()
    || asked.speaks.len() > SPEAKS_MOST
    || !asked.speaks.bytes().all(|one| one.is_ascii_alphanumeric() || one == b'-')
  {
    return Err(format!("{:?} is no language tag", asked.speaks));
  }

  if !said(&asked.source) || !said(&asked.license) {
    return Err("a voice says its source and its license".to_owned());
  }

  if asked.license_url.as_deref().is_some_and(|url| !https_address(url)) {
    return Err("the license's address is no https address".to_owned());
  }

  if asked.item.as_deref().is_some_and(|item| !said(item)) {
    return Err("an item named is not empty".to_owned());
  }

  if repository_of(&asked.repository).is_none() {
    return Err("the repository is https://github.com/<owner>/<name>".to_owned());
  }

  if !lower_hex(&asked.commit, 40) {
    return Err("the commit is 40 lower-case hex digits".to_owned());
  }

  reading_rules(asked)?;
  file_rules(&asked.files)
}

fn https_address(url: &str) -> bool {
  Url::parse(url).is_ok_and(|url| url.scheme() == "https" && url.has_host())
}

fn reading_rules(asked: &NewVoice) -> Result<(), String> {
  let reading = &asked.reading;

  if reading.reference_words.trim().is_empty() {
    return Err("reading.referenceWords says what the clip says".to_owned());
  }

  for (key, given, least, most) in [
    ("temperature", reading.temperature, 0.1, 1.0),
    ("topP", reading.top_p, 0.1, 1.0),
    ("gainDb", reading.gain_db, -24.0, 24.0),
    ("speed", reading.speed, 0.7, 1.5),
    ("pauses", reading.pauses, 0.1, 1.0),
  ] {
    if given.is_some_and(|number| !(least..=most).contains(&number)) {
      return Err(format!("reading.{key} is a number from {least} to {most}"));
    }
  }

  let said = |text: &Option<String>| text.as_deref().is_none_or(|text| !text.trim().is_empty());
  let name = |name: &ReadingName| {
    !name.written.trim().is_empty()
      && (name.latin.is_some() || name.other.is_some())
      && said(&name.latin)
      && said(&name.other)
  };

  if !reading.names.iter().all(name) {
    return Err("each of reading.names gives what is written and a latin or other reading".to_owned());
  }

  Ok(())
}

fn file_rules(files: &[VoiceFile]) -> Result<(), String> {
  for (at, file) in files.iter().enumerate() {
    let Some((_, most)) = FILES.iter().find(|(name, _)| *name == file.name) else {
      return Err(format!("no voice holds a file {:?}", file.name));
    };

    if files[..at].iter().any(|before| before.name == file.name) {
      return Err(format!("{} is named twice", file.name));
    }

    if file.path.split('/').any(|part| matches!(part, "" | "." | "..")) {
      return Err(format!("{:?} is no path inside a repository", file.path));
    }

    if file.sha256.as_deref().is_some_and(|digest| !lower_hex(digest, 64)) {
      return Err(format!("the sha256 of {} is not 64 lower-case hex digits", file.name));
    }

    if file.bytes.is_some_and(|bytes| !(1..=*most).contains(&bytes)) {
      return Err(format!("{} of a voice holds 1 to {most} bytes", file.name));
    }
  }

  if !files.iter().any(|file| file.name == REFERENCE_CLIP) {
    return Err(format!("a voice holds {REFERENCE_CLIP}"));
  }

  Ok(())
}

/// What came of asking an account's voice.
#[derive(Debug, PartialEq, Eq)]
pub enum Put {
  /// The name is not this account's to take.
  NotTheirs,
  /// Asked as it already was.
  Same,
  /// Written down, its files being fetched.
  Fetching,
}

/// The account `owner`'s voice `name` as `asked`: written down and its files fetched apart, while what stood before
/// goes on speaking.
pub async fn put(
  context: &Arc<Context>,
  name: &str,
  owner: i64,
  asked: &NewVoice,
) -> Result<Put, StoreError> {
  let _changing = context.shelf.changing.lock().await;
  let row = voices::voice(&context.db, name).await?;

  if let Some(row) = &row {
    if row.owner != Some(owner) {
      return Ok(Put::NotTheirs);
    }

    let before = row.request.as_deref().and_then(|text| serde_json::from_str::<NewVoice>(text).ok());

    if before.as_ref() == Some(asked) {
      return Ok(Put::Same);
    }
  }

  let request = serde_json::to_string(asked).map_err(|why| StoreError(why.to_string()))?;
  let title = match &asked.title {
    VoiceTitle::One(title) => title.clone(),
    many => serde_json::to_string(many).map_err(|why| StoreError(why.to_string()))?,
  };
  let folder = declared_folder(&context.settings, name);
  let written = voices::ask(
    &context.db,
    &voices::Asked {
      name,
      owner,
      language: &language_of(&asked.speaks),
      checkpoint: &folder.to_string_lossy(),
      item: asked.item.as_deref(),
      title: &title,
      source: &asked.source,
      license: &asked.license,
      license_url: asked.license_url.as_deref(),
      request: &request,
    },
    crate::now_ms() / 1000,
  )
  .await?;

  if !written {
    return Ok(Put::NotTheirs);
  }

  start(context, name.to_owned(), request, asked.clone());

  Ok(Put::Fetching)
}

/// The account `owner`'s voice `name` removed: its fetch stopped, its folders, its samples and its row. The voice
/// nodes still hold it until a lay.
pub async fn remove(context: &Context, name: &str, owner: i64) -> Result<(), String> {
  let _changing = context.shelf.changing.lock().await;

  context.shelf.let_go(name);

  for folder in [declared_folder(&context.settings, name), read_folder(&context.settings, name)] {
    gone(tokio::fs::remove_dir_all(&folder).await, &folder)?;
  }

  drop_samples(&context.settings, name, None).await?;
  voices::remove(&context.db, name, owner).await.map_err(|why| why.to_string())
}

fn gone(done: std::io::Result<()>, at: &Path) -> Result<(), String> {
  match done {
    Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
      Err(format!("{} could not be removed: {why}", at.display()))
    }
    _ => Ok(()),
  }
}

/// The samples of the voice `name` removed, the one at `kept` left.
pub async fn drop_samples(settings: &Settings, name: &str, kept: Option<&Path>) -> Result<(), String> {
  let folder = samples_folder(settings);
  let unread = |why: std::io::Error| format!("{} could not be read: {why}", folder.display());
  let mut entries = match tokio::fs::read_dir(&folder).await {
    Ok(entries) => entries,
    Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(()),
    Err(why) => return Err(unread(why)),
  };
  let opening = format!("{name}.");

  while let Some(entry) = entries.next_entry().await.map_err(unread)? {
    let path = entry.path();

    if entry.file_name().to_string_lossy().starts_with(&opening) && kept != Some(path.as_path()) {
      gone(tokio::fs::remove_file(&path).await, &path)?;
    }
  }

  Ok(())
}

/// The voices' files an earlier process left half fetched cleared, and every voice still being fetched taken up.
pub async fn resume(context: &Arc<Context>) -> Result<usize, String> {
  let staging = staging_folder(&context.settings);

  gone(tokio::fs::remove_dir_all(&staging).await, &staging)?;

  let rows = voices::fetching(&context.db).await.map_err(|why| why.to_string())?;
  let mut taken = 0;

  for row in rows {
    let Some(request) = row.request else {
      continue;
    };
    let asked = serde_json::from_str(&request)
      .map_err(|why| format!("the request of the voice {} does not read: {why}", row.name))?;

    start(context, row.name, request, asked);
    taken += 1;
  }

  Ok(taken)
}

fn start(context: &Arc<Context>, name: String, request: String, asked: NewVoice) {
  let stop = context.shelf.fetch(&name);
  let context = Arc::clone(context);

  tokio::spawn(async move {
    let work = Work {
      context,
      name,
      request,
      asked,
      stop,
    };
    let mut failed = 0;

    // A fault of this machine's own, a folder or the database, is tried again as a silent repository is.
    while let Err(why) = work.done().await {
      failed += 1;
      eprintln!("voice: the voice {} was not put in place: {why}", work.name);
      let _ = work.stands(VoiceState::Fetching, Some("it could not be put in place")).await;

      if work.stop.run_until_cancelled(pause(&work.context, failed)).await.is_none() {
        break;
      }
    }
  });
}

/// The voice nodes brought up to date apart, asked again until they are.
pub fn lay_behind(context: &Arc<Context>) {
  let context = Arc::clone(context);

  tokio::spawn(async move {
    let mut failed = 0;

    while let Err(why) = lay(&context).await {
      failed += 1;
      eprintln!("voice: {why}");
      pause(&context, failed).await;
    }
  });
}

// One lay, begun after whatever changed before this call, run to its end whether or not its caller still waits.
async fn lay(context: &Context) -> Result<(), String> {
  if context.settings.speech_server.is_none() {
    return Ok(());
  }

  let (laying, lay, settings) = (
    Arc::clone(&context.shelf.laying),
    Arc::clone(&context.shelf.lay),
    context.settings.clone(),
  );
  let run = tokio::spawn(async move {
    let _laying = laying.lock().await;

    lay.lay(&settings).await
  });

  run.await.map_err(|why| format!("the lay ended with no word: {why}"))?
}

async fn pause(context: &Context, failed: u32) {
  let due = context.clocks.now() + context.clocks.fetches.wait_after(failed);

  context.clocks.until(due).await;
}

// Why a file did not come: for now, so it is asked again, or for good.
enum Unfetched {
  Again(String),
  Never(String),
}

// A folder a fetch writes into, removed with what it still holds as the fetch ends or is stopped.
struct Staged(PathBuf);

impl Drop for Staged {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

// One voice being put in place, as it was asked: stopped as it is asked anew or removed.
struct Work {
  context: Arc<Context>,
  name: String,
  request: String,
  asked: NewVoice,
  stop: CancellationToken,
}

impl Work {
  // Fetched, installed, laid and declared, in that order. A stop ends it at a wait and never amid a change.
  async fn done(&self) -> Result<(), String> {
    let staged = Staged(staging_folder(&self.context.settings).join(format!(
      "{}.{:016x}",
      self.name,
      rand::random::<u64>()
    )));
    let mut failed = 0;
    let files = loop {
      let Some(fetched) = self.stop.run_until_cancelled(self.fetched(&staged.0)).await else {
        return Ok(());
      };

      match fetched {
        Ok(files) => break files,
        Err(Unfetched::Never(why)) => {
          // Cleared before the failure is told: a failed voice keeps nothing.
          let _ = tokio::fs::remove_dir_all(&staged.0).await;

          eprintln!("voice: the voice {} failed: {why}", self.name);

          return self.stands(VoiceState::Failed, Some(&why)).await;
        }
        Err(Unfetched::Again(why)) => {
          failed += 1;
          eprintln!("voice: the voice {} is asked for again: {why}", self.name);
          self.stands(VoiceState::Fetching, Some(&why)).await?;

          if self.stop.run_until_cancelled(pause(&self.context, failed)).await.is_none() {
            return Ok(());
          }
        }
      }
    };

    if !self.installed(&staged.0, &files).await? {
      return Ok(());
    }

    let mut failed = 0;

    loop {
      let Some(laid) = self.stop.run_until_cancelled(lay(&self.context)).await else {
        return Ok(());
      };
      let Err(why) = laid else {
        break;
      };

      failed += 1;
      eprintln!("voice: the voice {} is not yet on the voice nodes: {why}", self.name);
      self.stands(VoiceState::Fetching, Some("it is not yet on the voice nodes")).await?;

      if self.stop.run_until_cancelled(pause(&self.context, failed)).await.is_none() {
        return Ok(());
      }
    }

    self.declared().await
  }

  // Whether the row still asks what this work fetches, read while no one else changes it.
  async fn still_asked(&self) -> Result<bool, String> {
    let row = voices::voice(&self.context.db, &self.name).await.map_err(|why| why.to_string())?;

    Ok(!self.stop.is_cancelled() && row.is_some_and(|row| row.request.as_ref() == Some(&self.request)))
  }

  async fn stands(&self, state: VoiceState, failure: Option<&str>) -> Result<(), String> {
    let at = crate::now_ms() / 1000;

    store::voices::stands(&self.context.db, &self.name, &self.request, state, failure, at)
      .await
      .map_err(|why| why.to_string())
  }

  // Every file fetched into `into`, which is made anew, each with its digest and length.
  async fn fetched(&self, into: &Path) -> Result<Vec<VoiceFile>, Unfetched> {
    let unwritten = |why: std::io::Error| Unfetched::Again(format!("the files could not be kept: {why}"));

    let _ = tokio::fs::remove_dir_all(into).await;
    tokio::fs::create_dir_all(into).await.map_err(unwritten)?;

    let client = reqwest::Client::builder()
      .redirect(reqwest::redirect::Policy::none())
      .build()
      .map_err(|why| Unfetched::Again(why.to_string()))?;
    let mut files = Vec::new();

    for file in &self.asked.files {
      files.push(self.file(&client, file, into).await?);
    }

    let clip = into.join(REFERENCE_CLIP);

    tokio::task::spawn_blocking(move || clip_rules(&clip))
      .await
      .map_err(|why| Unfetched::Again(why.to_string()))?
      .map_err(Unfetched::Never)?;

    Ok(files)
  }

  // Where one file is read from: the repository's raw address at the commit, each part of its path one segment.
  fn address(&self, file: &VoiceFile) -> Result<Url, Unfetched> {
    let base = self.context.settings.voice_source.as_deref().unwrap_or(REPOSITORY_FILES);
    let unnamed = || Unfetched::Never(format!("{} has no address to be read from", file.name));
    let mut address = Url::parse(base).map_err(|_| unnamed())?;
    let repository = repository_of(&self.asked.repository).ok_or_else(unnamed)?;

    address
      .path_segments_mut()
      .map_err(|()| unnamed())?
      .pop_if_empty()
      .extend(repository)
      .push(&self.asked.commit)
      .extend(file.path.split('/'));

    Ok(address)
  }

  async fn file(
    &self,
    client: &reqwest::Client,
    file: &VoiceFile,
    into: &Path,
  ) -> Result<VoiceFile, Unfetched> {
    let name = &file.name;
    let clocks = &self.context.clocks;
    let silent = || Unfetched::Again(format!("the repository did not answer for {name}"));
    let broken = |why: reqwest::Error| {
      let why = why.without_url();
      let causes = std::iter::successors(Some(&why as &dyn std::error::Error), |why| why.source());
      let causes = causes.map(ToString::to_string).collect::<Vec<_>>().join(": ");

      Unfetched::Again(format!("the repository did not answer for {name}: {causes}"))
    };
    let unwritten = |why: std::io::Error| Unfetched::Again(format!("{name} could not be kept: {why}"));
    let most = FILES.iter().find(|(known, _)| known == name).map_or(0, |(_, most)| *most);
    let most = file.bytes.unwrap_or(most);
    let mut answer = clocks
      .within(clocks.fetch_answer, client.get(self.address(file)?).send())
      .await
      .ok_or_else(silent)?
      .map_err(broken)?;
    let status = answer.status();

    if !status.is_success() {
      let why = format!("the repository answered {} for {name}", status.as_u16());
      let passing = status.is_server_error()
        || [reqwest::StatusCode::REQUEST_TIMEOUT, reqwest::StatusCode::TOO_MANY_REQUESTS].contains(&status);

      return Err(if passing { Unfetched::Again(why) } else { Unfetched::Never(why) });
    }

    let path = into.join(name);
    let mut kept = tokio::fs::File::create(&path).await.map_err(unwritten)?;
    let mut digest = Sha256::new();
    let mut opening = Vec::<u8>::new();
    let mut bytes = 0_u64;

    while let Some(piece) = clocks
      .within(clocks.fetch_answer, answer.chunk())
      .await
      .ok_or_else(silent)?
      .map_err(broken)?
    {
      bytes += piece.len() as u64;

      if bytes > most {
        return Err(Unfetched::Never(format!("{name} holds more than its {most} bytes")));
      }

      opening.extend(piece.iter().take(LFS_POINTER.len().saturating_sub(opening.len())));
      digest.update(&piece);
      kept.write_all(&piece).await.map_err(unwritten)?;
    }

    kept.flush().await.map_err(unwritten)?;

    if opening == LFS_POINTER {
      return Err(Unfetched::Never(format!(
        "{name} is a Git LFS pointer: the repository holds the file itself"
      )));
    }

    let digest = format!("{:x}", digest.finalize());

    if file.bytes.is_some_and(|named| named != bytes) {
      return Err(Unfetched::Never(format!("{name} holds {bytes} bytes, not the bytes named")));
    }

    if file.sha256.as_ref().is_some_and(|named| *named != digest) {
      return Err(Unfetched::Never(format!("{name} does not match its sha256")));
    }

    Ok(VoiceFile {
      name: name.clone(),
      path: file.path.clone(),
      sha256: Some(digest),
      bytes: Some(bytes),
    })
  }

  // The fetched folder put where the speech server's voices stand, what stood there kept until it is; `false` where
  // the voice is no longer asked so.
  async fn installed(&self, staged: &Path, files: &[VoiceFile]) -> Result<bool, String> {
    write_toml(&staged.join("voice.toml"), &self.server_voice()).await?;

    let _changing = self.context.shelf.changing.lock().await;

    if !self.still_asked().await? {
      return Ok(false);
    }

    let folder = read_folder(&self.context.settings, &self.name);
    let aside = Staged(staged.with_extension("aside"));
    let failed = |why: std::io::Error| format!("{} could not be put in place: {why}", folder.display());

    if let Some(parent) = folder.parent() {
      tokio::fs::create_dir_all(parent).await.map_err(failed)?;
    }

    let stood = match tokio::fs::rename(&folder, &aside.0).await {
      Ok(()) => true,
      Err(why) if why.kind() == std::io::ErrorKind::NotFound => false,
      Err(why) => return Err(failed(why)),
    };

    if let Err(why) = tokio::fs::rename(staged, &folder).await {
      if stood {
        tokio::fs::rename(&aside.0, &folder).await.map_err(failed)?;
      }

      return Err(failed(why));
    }

    let files = serde_json::to_string(files).map_err(|why| why.to_string())?;

    voices::installed(&self.context.db, &self.name, &self.request, &files)
      .await
      .map_err(|why| why.to_string())?;

    Ok(true)
  }

  fn server_voice(&self) -> ServerVoice<'_> {
    let reading = &self.asked.reading;
    let defaults = POLICY.reading;

    ServerVoice {
      engine: "s2-pro",
      reading: ServerReading {
        reference_words: &reading.reference_words,
        temperature: reading.temperature.unwrap_or(defaults.temperature),
        top_p: reading.top_p.unwrap_or(defaults.top_p),
        breaths: reading.breaths.unwrap_or(defaults.breaths),
        gain_db: reading.gain_db.unwrap_or(defaults.gain_db),
        speed: reading.speed,
        pauses: reading.pauses,
        names: &reading.names,
      },
    }
  }

  // The voice declared as one this service's own speech API speaks, and told ready.
  async fn declared(&self) -> Result<(), String> {
    let settings = &self.context.settings;
    let _changing = self.context.shelf.changing.lock().await;

    if !self.still_asked().await? {
      return Ok(());
    }

    let folder = declared_folder(settings, &self.name);
    let declaration = Declaration {
      engine: crate::speech::api::ENGINE,
      speech: DeclaredSpeech {
        address: &settings.address,
        model: SPEECH_MODEL,
        voice: &self.name,
        key_file: &settings.token_file,
      },
    };

    tokio::fs::create_dir_all(&folder)
      .await
      .map_err(|why| format!("{} could not be made: {why}", folder.display()))?;
    write_toml(&folder.join("voice.toml"), &declaration).await?;
    self.stands(VoiceState::Ready, None).await
  }
}

// The clip read whole: a WAV whose samples are all there, as long as a voice reads after.
fn clip_rules(path: &Path) -> Result<(), String> {
  let unread = |why: hound::Error| format!("{REFERENCE_CLIP} is no WAV that reads: {why}");
  let mut clip = hound::WavReader::open(path).map_err(unread)?;
  let spec = clip.spec();

  if spec.sample_rate == 0 || spec.channels == 0 {
    return Err(format!("{REFERENCE_CLIP} names no sample rate or channel"));
  }

  let most = (CLIP_SECONDS.1 * f64::from(spec.sample_rate)) as u64 * u64::from(spec.channels);
  let mut samples = 0_u64;
  let mut read = |sample: Result<(), hound::Error>| {
    sample.map_err(unread)?;
    samples += 1;

    if samples > most {
      return Err(format!("{REFERENCE_CLIP} runs longer than {} seconds", CLIP_SECONDS.1));
    }

    Ok(())
  };

  match spec.sample_format {
    hound::SampleFormat::Float => {
      clip.samples::<f32>().try_for_each(|sample| read(sample.map(drop)))?;
    }
    hound::SampleFormat::Int => {
      clip.samples::<i32>().try_for_each(|sample| read(sample.map(drop)))?;
    }
  }

  let seconds = samples as f64 / f64::from(spec.channels) / f64::from(spec.sample_rate);

  if seconds < CLIP_SECONDS.0 {
    return Err(format!("{REFERENCE_CLIP} runs shorter than {} seconds", CLIP_SECONDS.0));
  }

  Ok(())
}

#[derive(Serialize)]
struct ServerVoice<'a> {
  engine: &'a str,
  reading: ServerReading<'a>,
}

#[derive(Serialize)]
struct ServerReading<'a> {
  reference_words: &'a str,
  temperature: f64,
  top_p: f64,
  breaths: bool,
  gain_db: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  speed: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pauses: Option<f64>,
  #[serde(skip_serializing_if = "<[ReadingName]>::is_empty")]
  names: &'a [ReadingName],
}

#[derive(Serialize)]
struct Declaration<'a> {
  engine: &'a str,
  speech: DeclaredSpeech<'a>,
}

#[derive(Serialize)]
struct DeclaredSpeech<'a> {
  address: &'a str,
  model: &'a str,
  voice: &'a str,
  key_file: &'a str,
}

// A TOML file written whole: beside its place first, then moved into it.
async fn write_toml(path: &Path, content: &impl Serialize) -> Result<(), String> {
  let text =
    toml::to_string(content).map_err(|why| format!("{} could not be written: {why}", path.display()))?;
  let beside = path.with_extension("writing");
  let failed = |why: std::io::Error| format!("{} could not be written: {why}", path.display());

  tokio::fs::write(&beside, text).await.map_err(failed)?;
  tokio::fs::rename(&beside, path).await.map_err(failed)
}
