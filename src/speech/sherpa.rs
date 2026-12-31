//! sherpa-onnx's streaming recognition through its C interface, loaded at run time from the folder the release keeps it
//! in (`scripts/sherpa-onnx.sh`), beside the ONNX runtime it was built with.

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::Library;
use serde::Deserialize;

type CreateRecognizer = unsafe extern "C" fn(*const RecognizerConfig) -> *const c_void;
type DestroyRecognizer = unsafe extern "C" fn(*const c_void);
type CreateStream = unsafe extern "C" fn(*const c_void) -> *const c_void;
type DestroyStream = unsafe extern "C" fn(*const c_void);
type AcceptWaveform = unsafe extern "C" fn(*const c_void, i32, *const f32, i32);
type IsReady = unsafe extern "C" fn(*const c_void, *const c_void) -> i32;
type Decode = unsafe extern "C" fn(*const c_void, *const c_void);
type ResultAsJson = unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_char;
type DestroyResult = unsafe extern "C" fn(*const c_char);

// The configuration structures below are sherpa-onnx-sys 2.0.4's (`src/online_asr.rs`, `src/kaldi.rs`), field for
// field.
#[repr(C)]
struct TransducerConfig {
  encoder: *const c_char,
  decoder: *const c_char,
  joiner: *const c_char,
}

#[repr(C)]
struct ParaformerConfig {
  encoder: *const c_char,
  decoder: *const c_char,
}

#[repr(C)]
struct SingleModelConfig {
  model: *const c_char,
}

#[repr(C)]
struct KaldiConfig {
  model_dir: *const c_char,
}

#[repr(C)]
struct ModelConfig {
  transducer: TransducerConfig,
  paraformer: ParaformerConfig,
  zipformer2_ctc: SingleModelConfig,
  tokens: *const c_char,
  num_threads: i32,
  provider: *const c_char,
  debug: i32,
  model_type: *const c_char,
  modeling_unit: *const c_char,
  bpe_vocab: *const c_char,
  tokens_buf: *const u8,
  tokens_buf_size: i32,
  nemo_ctc: SingleModelConfig,
  t_one_ctc: SingleModelConfig,
  kaldi: KaldiConfig,
}

#[repr(C)]
struct FeatureConfig {
  sample_rate: i32,
  feature_dim: i32,
}

#[repr(C)]
struct CtcFstDecoderConfig {
  graph: *const c_char,
  max_active: i32,
}

#[repr(C)]
struct HomophoneReplacerConfig {
  dict_dir: *const c_char,
  lexicon: *const c_char,
  rule_fsts: *const c_char,
}

#[repr(C)]
struct RecognizerConfig {
  feat_config: FeatureConfig,
  model_config: ModelConfig,
  decoding_method: *const c_char,
  max_active_paths: i32,
  enable_endpoint: i32,
  rule1_min_trailing_silence: f32,
  rule2_min_trailing_silence: f32,
  rule3_min_utterance_length: f32,
  hotwords_file: *const c_char,
  hotwords_score: f32,
  ctc_fst_decoder_config: CtcFstDecoderConfig,
  rule_fsts: *const c_char,
  rule_fars: *const c_char,
  blank_penalty: f32,
  hotwords_buf: *const u8,
  hotwords_buf_size: i32,
  hr: HomophoneReplacerConfig,
}

/// A transducer's files and what they are run with.
#[derive(Debug)]
pub struct Transducer {
  pub encoder: PathBuf,
  pub decoder: PathBuf,
  pub joiner: PathBuf,
  pub tokens: PathBuf,
  pub feature_dim: i32,
  pub threads: i32,
}

/// sherpa-onnx, opened.
pub struct Sherpa {
  create_recognizer: CreateRecognizer,
  destroy_recognizer: DestroyRecognizer,
  create_stream: CreateStream,
  destroy_stream: DestroyStream,
  accept_waveform: AcceptWaveform,
  is_ready: IsReady,
  decode: Decode,
  result_as_json: ResultAsJson,
  destroy_result: DestroyResult,
  // Held so the functions above stay loaded.
  _library: Library,
}

impl std::fmt::Debug for Sherpa {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Sherpa")
  }
}

impl Sherpa {
  /// The library at `file`, with every function the voice calls found in it.
  pub fn load(file: &Path) -> Result<Self, String> {
    // SAFETY: loading a library runs its initialisers, and this one is the pinned build the release was laid with.
    let library = unsafe { Library::new(file) }
      .map_err(|why| format!("sherpa-onnx did not load from {}: {why}", file.display()))?;

    macro_rules! function {
      ($name:literal) => {
        // SAFETY: the function of this name has the signature of the field it is kept in, as the C interface declares.
        *unsafe { library.get($name.as_bytes()) }
          .map_err(|why| format!("{} has no {}: {why}", file.display(), $name))?
      };
    }

    Ok(Self {
      create_recognizer: function!("SherpaOnnxCreateOnlineRecognizer"),
      destroy_recognizer: function!("SherpaOnnxDestroyOnlineRecognizer"),
      create_stream: function!("SherpaOnnxCreateOnlineStream"),
      destroy_stream: function!("SherpaOnnxDestroyOnlineStream"),
      accept_waveform: function!("SherpaOnnxOnlineStreamAcceptWaveform"),
      is_ready: function!("SherpaOnnxIsOnlineStreamReady"),
      decode: function!("SherpaOnnxDecodeOnlineStream"),
      result_as_json: function!("SherpaOnnxGetOnlineStreamResultAsJson"),
      destroy_result: function!("SherpaOnnxDestroyOnlineStreamResultJson"),
      _library: library,
    })
  }

  /// A recognizer of `model` that decodes by greedy search on the processor.
  pub fn recognizer(self, model: &Transducer) -> Result<Arc<Recognizer>, String> {
    let c_path = |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(|why| why.to_string());
    let (encoder, decoder) = (c_path(&model.encoder)?, c_path(&model.decoder)?);
    let (joiner, tokens) = (c_path(&model.joiner)?, c_path(&model.tokens)?);
    // SAFETY: integers, floats and pointers alone, for each of which all zeroes is the interface's "not set".
    let mut config: RecognizerConfig = unsafe { std::mem::zeroed() };

    config.feat_config = FeatureConfig {
      sample_rate: 16000,
      feature_dim: model.feature_dim,
    };
    config.model_config.transducer = TransducerConfig {
      encoder: encoder.as_ptr(),
      decoder: decoder.as_ptr(),
      joiner: joiner.as_ptr(),
    };
    config.model_config.tokens = tokens.as_ptr();
    config.model_config.num_threads = model.threads;
    config.model_config.provider = c"cpu".as_ptr();
    config.decoding_method = c"greedy_search".as_ptr();
    config.ctc_fst_decoder_config.max_active = 4;

    // SAFETY: a configuration whose strings live past the call.
    let recognizer = unsafe { (self.create_recognizer)(&config) };

    if recognizer.is_null() {
      return Err("the words-so-far model could not be opened".to_owned());
    }

    Ok(Arc::new(Recognizer {
      recognizer,
      sherpa: self,
    }))
  }
}

/// A model opened for recognition, which any thread may make streams of.
#[derive(Debug)]
pub struct Recognizer {
  recognizer: *const c_void,
  sherpa: Sherpa,
}

// SAFETY: sherpa-onnx lets one recognizer serve streams on several threads at once.
unsafe impl Send for Recognizer {}
unsafe impl Sync for Recognizer {}

impl Recognizer {
  /// A new hearing, which keeps the recognizer for as long as it stands.
  pub fn stream(self: Arc<Self>) -> Result<Stream, String> {
    // SAFETY: a recognizer that was made and is not yet destroyed.
    let stream = unsafe { (self.sherpa.create_stream)(self.recognizer) };

    if stream.is_null() {
      return Err("the words-so-far model made no stream".to_owned());
    }

    Ok(Stream {
      stream,
      recognizer: self,
    })
  }
}

impl Drop for Recognizer {
  fn drop(&mut self) {
    // SAFETY: made by the creating function and destroyed here alone, with no stream left that holds this.
    unsafe { (self.sherpa.destroy_recognizer)(self.recognizer) }
  }
}

/// One hearing.
#[derive(Debug)]
pub struct Stream {
  stream: *const c_void,
  recognizer: Arc<Recognizer>,
}

// SAFETY: a stream belongs to no thread, and `&mut self` keeps it to one at a time.
unsafe impl Send for Stream {}

#[derive(Deserialize)]
struct Heard {
  text: String,
}

impl Stream {
  /// The words heard so far, once `samples` at `rate` have followed what the stream has had.
  pub fn hear(&mut self, rate: i32, samples: &[f32]) -> Result<String, String> {
    let count = i32::try_from(samples.len()).map_err(|why| why.to_string())?;
    let (sherpa, recognizer) = (&self.recognizer.sherpa, self.recognizer.recognizer);

    // SAFETY: a standing stream of this recognizer, `count` samples read during the call, and a result that is a
    // NUL-ended string until it is destroyed, here.
    let result = unsafe {
      (sherpa.accept_waveform)(self.stream, rate, samples.as_ptr(), count);

      while (sherpa.is_ready)(recognizer, self.stream) != 0 {
        (sherpa.decode)(recognizer, self.stream);
      }

      let json = (sherpa.result_as_json)(recognizer, self.stream);

      if json.is_null() {
        return Err("the words-so-far model gave no result".to_owned());
      }

      let result = serde_json::from_slice::<Heard>(CStr::from_ptr(json).to_bytes());

      (sherpa.destroy_result)(json);
      result
    };

    result
      .map(|heard| heard.text.trim().to_owned())
      .map_err(|why| format!("the words-so-far model's result was not read: {why}"))
  }
}

impl Drop for Stream {
  fn drop(&mut self) {
    // SAFETY: made by the creating function and destroyed here alone, while its recognizer still stands.
    unsafe { (self.recognizer.sherpa.destroy_stream)(self.stream) }
  }
}
