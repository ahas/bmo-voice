//! What tests share: a data root of a test's own, the keys kept in it, and the Python tests' interpreter.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use bmo_voice::settings::Settings;
use serde_json::{Value, json};

static MADE: AtomicU32 = AtomicU32::new(0);

/// A data root of this test's own, with its `env/` made, removed when the test ends.
pub(crate) struct DataRoot(pub(crate) PathBuf);

impl DataRoot {
  pub(crate) fn new(name: &str) -> Self {
    let made = MADE.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("bmo_voice_{name}_{}_{made}", std::process::id()));

    std::fs::create_dir_all(root.join("env")).expect("the data root is made");

    Self(root)
  }
}

impl Drop for DataRoot {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// Where no unit answers.
pub(crate) const NOWHERE: &str = "http://[::1]:9";

/// A test's settings file, part by part: as made, a service on no port of its own whose units answer nothing.
pub(crate) struct SettingsText<'a> {
  pub(crate) address: &'a str,
  pub(crate) token_file: &'a str,
  pub(crate) database: &'a str,
  /// Further lines above the tables.
  pub(crate) top: &'a str,
  pub(crate) web: &'a str,
  pub(crate) web_token: Option<&'a str>,
  /// Further tables.
  pub(crate) more: &'a str,
}

impl Default for SettingsText<'_> {
  fn default() -> Self {
    Self {
      address: "http://127.0.0.1:0",
      token_file: "voice.token",
      database: "postgres:///unused",
      top: "",
      web: NOWHERE,
      web_token: None,
      more: "",
    }
  }
}

impl SettingsText<'_> {
  /// Written as `env/voice.toml` of the data root it names, and read as the service reads it.
  pub(crate) fn read(&self, data_root: &Path) -> Settings {
    Settings::read(&self.write(data_root)).expect("the settings read")
  }

  /// Written as `env/voice.toml` of the data root it names.
  pub(crate) fn write(&self, data_root: &Path) -> PathBuf {
    let token =
      |named: Option<&str>| named.map_or_else(String::new, |file| format!("token_file = \"{file}\"\n"));
    let text = format!(
      r#"listen = "127.0.0.1:0"
address = "{}"
token_file = "{}"
database = "{}"
data_root = "{}"
{}
[units.web]
address = "{}"
{}
{}"#,
      self.address,
      self.token_file,
      self.database,
      data_root.display(),
      self.top,
      self.web,
      token(self.web_token),
      self.more,
    );
    let path = data_root.join("env/voice.toml");

    std::fs::create_dir_all(data_root.join("env")).expect("the data root is made");
    std::fs::write(&path, text).expect("the settings are written");

    path
  }
}

/// The Python tests' own interpreter: the one `BMO_VOICE_PYTHON` names, else `tests/.venv`, which the declaration's
/// setup makes from `tests/python-requirements.txt` (README.md, 「Tests」).
pub(crate) fn voice_python() -> PathBuf {
  match std::env::var_os("BMO_VOICE_PYTHON") {
    Some(named) => PathBuf::from(named),
    None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.venv/bin/python"),
  }
}

/// Links the ONNX runtime the declaration's setup laid (README.md, 「Tests」) to where the running binary looks for
/// its release's.
pub(crate) fn lay_onnx_runtime() {
  static LAID: Once = Once::new();

  LAID.call_once(|| {
    let laid = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.onnxruntime/libonnxruntime.so");
    let folder = Settings::release_folder().expect("the release folder").join("lib/onnxruntime");
    let making = folder.join(format!("making_{}", std::process::id()));

    std::fs::create_dir_all(&folder).expect("the folder is made");
    std::os::unix::fs::symlink(laid, &making).expect("the runtime is linked");
    std::fs::rename(making, folder.join("libonnxruntime.so")).expect("the runtime is laid");
  });
}

/// Lays the sherpa-onnx libraries the setup step keeps in `tests/.sherpa-onnx` in the release folder, as
/// `lay_onnx_runtime` lays the runtime.
pub(crate) fn lay_sherpa_onnx() {
  static LAID: Once = Once::new();

  LAID.call_once(|| {
    let kept = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.sherpa-onnx");
    let folder = Settings::release_folder().expect("the release folder").join("lib/sherpa-onnx");

    std::fs::create_dir_all(&folder).expect("the folder is made");

    for library in ["libonnxruntime.so", "libsherpa-onnx-c-api.so"] {
      let making = folder.join(format!("making_{}_{library}", std::process::id()));

      std::os::unix::fs::symlink(kept.join(library), &making).expect("the library is linked");
      std::fs::rename(making, folder.join(library)).expect("the library is laid");
    }
  });
}

/// The key `unit` calls under, kept where the data root's identity keys stand.
pub(crate) fn keep_key(root: &Path, unit: &str, key: &str) {
  let folder = root.join("env/identity");

  std::fs::create_dir_all(&folder).expect("the folder is made");
  std::fs::write(folder.join(format!("{unit}.token")), key).expect("the key is kept");
}

/// Who fills each slot as the stand-in account service lists it, which a test empties and fills as it goes.
pub(crate) type Fillers = Arc<Mutex<BTreeMap<&'static str, String>>>;

/// A stand-in account service: its address, who fills each slot, and every attachment stated to it.
#[derive(Clone, Default)]
pub(crate) struct Accounts {
  pub(crate) address: String,
  pub(crate) fillers: Fillers,
  pub(crate) stated: Arc<Mutex<Vec<Value>>>,
}

async fn listed(State(accounts): State<Accounts>) -> Json<Value> {
  let attachments: Vec<Value> = accounts
    .fillers
    .lock()
    .expect("the fillers")
    .iter()
    .map(|(slot, address)| {
      json!({ "service": slot, "address": address, "name": {}, "icon": "", "fills": [{ "slot": slot }] })
    })
    .collect();

  Json(json!({ "attachments": attachments }))
}

async fn state(State(accounts): State<Accounts>, Json(body): Json<Value>) -> Json<Value> {
  accounts.stated.lock().expect("the statements").push(body);

  Json(json!({}))
}

/// The stand-in account service listing `fillers`, and the voice's key kept in `root`, which every slot is asked
/// under.
pub(crate) fn accounts(root: &Path, fillers: &[(&'static str, &str)]) -> Accounts {
  let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");

  listener.set_nonblocking(true).expect("the port does not block");

  let accounts = Accounts {
    address: format!("http://{}", listener.local_addr().expect("its address")),
    ..Accounts::default()
  };

  *accounts.fillers.lock().expect("the fillers") =
    fillers.iter().map(|(slot, at)| (*slot, (*at).to_owned())).collect();

  let router = Router::new().route("/attachments", get(listed).put(state)).with_state(accounts.clone());
  let listener = tokio::net::TcpListener::from_std(listener).expect("the listener");

  tokio::spawn(async move { axum::serve(listener, router).await });
  keep_key(root, "voice", "key-voice");

  accounts
}
