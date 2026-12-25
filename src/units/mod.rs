//! The other units the voice calls, each a client of only the routes its document states (`docs/boundary-api.md`,
//! 「What the voice calls」): the core's by the address the settings name, the rest as whoever fills a slot.

pub mod cards;
pub mod documents;
pub mod hub;
pub mod machines;
pub mod receiver;
pub mod web;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use bmo_app_attach::{Account, Slots};
use bmo_chain::CALLER_KEY;
use serde::de::DeserializeOwned;

use crate::declared;
use crate::settings::{Settings, Unit};

/// How many idle connections the one client keeps to each unit.
const IDLE_PER_UNIT: usize = 8;

/// How often the transport probes a connection to a unit that has gone quiet.
const KEEP_ALIVE: Duration = Duration::from_secs(30);

/// How long one read of who fills each slot is reused.
const SLOTS_REUSED: Duration = Duration::from_secs(60);

/// Every unit the voice calls: the core's at the address the settings name, and whoever fills each slot.
#[derive(Clone, Debug)]
pub struct Units {
  /// `agency/machines`: how each voice node is reached.
  pub machines: machines::Machines,
  /// `agency/cards`: which node's card a forwarded speech line is spoken on.
  pub cards: cards::Cards,
  /// `common/documents`: where a document's narration is attached.
  pub documents: Filler,
  /// The account service the script studio signs a person in against.
  pub web: web::Web,
  /// The rooms; none where the deployment names no receiver, and no screen is then told of any.
  pub receiver: Option<receiver::Receiver>,
}

/// A client for calls to `address`, on the road the base's transport gives the unit standing there:
/// its socket where one answers beside the port on this machine, the address itself everywhere else.
pub fn road_client(address: &str) -> Result<reqwest::Client, UnitError> {
  bmo_app_transport::apply(
    reqwest::Client::builder()
      .pool_max_idle_per_host(IDLE_PER_UNIT)
      .tcp_keepalive(KEEP_ALIVE),
    address,
  )
  .build()
  .map_err(|why| UnitError::Unreached {
    unit: "voice",
    why: format!("the HTTP client did not stand: {why}"),
  })
}

impl Units {
  /// The units the settings name, each called through a client on its own road.
  pub fn new(settings: &Settings) -> Result<Self, UnitError> {
    Self::reading_slots_every(settings, SLOTS_REUSED)
  }

  /// The same units, each read of who fills a slot reused for `reused`.
  pub fn reading_slots_every(settings: &Settings, reused: Duration) -> Result<Self, UnitError> {
    // One client per named unit, its idle connections kept to a bound; a call waits for its answer
    // however long it takes, and the transport's keep-alive probes tell a unit gone without closing the
    // connection. Each client takes the road the base's transport gives its unit: the unit's socket where
    // one answers beside the port of its address on this machine, the address itself everywhere else.
    let road = road_client;
    let units = &settings.units;
    let caller = |name: &'static str, unit: &Unit| Caller::new(name, settings, unit, road(&unit.address)?);

    let token = settings.unit_token(&units.web).map_err(|why| UnitError::Unreached {
      unit: "web",
      why: why.to_string(),
    })?;
    let directory = Arc::new(Directory {
      account: units.web.address.clone(),
      token: token.unwrap_or_default(),
      data_root: settings.data_root.clone(),
      reused,
      slots: OnceLock::new(),
    });
    let filler = |slot| Filler {
      slot,
      directory: Arc::clone(&directory),
      client: Arc::default(),
    };

    Ok(Self {
      machines: machines::Machines::new(filler("agency/machines")),
      cards: cards::Cards::new(filler("agency/cards")),
      documents: filler("common/documents"),
      web: web::Web::new(caller("web", &units.web)?),
      receiver: units
        .receiver
        .as_ref()
        .map(|unit| caller("receiver", unit).map(receiver::Receiver::new))
        .transpose()?,
    })
  }
}

/// Why a unit did not give what was asked: its refusal, or no answer at all.
#[derive(Debug)]
pub enum UnitError {
  /// The unit answered with a refusal: its status, its code where it gave one, and its sentence.
  Refused {
    unit: &'static str,
    status: u16,
    code: Option<String>,
    error: String,
  },
  /// The unit could not be reached or its answer did not read.
  Unreached { unit: &'static str, why: String },
  /// Nothing fills the slot, so there is nobody to ask.
  Unfilled { slot: &'static str },
}

impl std::fmt::Display for UnitError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Refused { unit, error, .. } => write!(f, "{unit} refused: {error}"),
      Self::Unreached { unit, why } => write!(f, "{unit} did not answer: {why}"),
      Self::Unfilled { slot } => write!(f, "nothing fills {slot}"),
    }
  }
}

impl std::error::Error for UnitError {}

// The account service's list of who fills each slot, read under the voice's key.
#[derive(Debug)]
struct Directory {
  account: String,
  token: String,
  data_root: PathBuf,
  reused: Duration,
  slots: OnceLock<Slots>,
}

impl Directory {
  fn slots(&self) -> Result<&Slots, String> {
    if let Some(slots) = self.slots.get() {
      return Ok(slots);
    }
    let key = declared::key(&self.data_root).ok_or("the voice has no key of its own")?;
    let account = Account::new(&self.account, &self.token, &key);

    Ok(self.slots.get_or_init(|| Slots::new(account).reusing(self.reused)))
  }
}

/// A slot the voice calls: whoever fills it, first by name, asked under the voice's key alone.
#[derive(Clone, Debug)]
pub struct Filler {
  slot: &'static str,
  directory: Arc<Directory>,
  client: Arc<Mutex<Option<(String, reqwest::Client)>>>,
}

impl Filler {
  /// The address of whoever fills the slot, none where nothing does; an error is a list that was never read.
  pub async fn address(&self) -> Result<Option<String>, UnitError> {
    let unread = |why| UnitError::Unreached {
      unit: self.slot,
      why,
    };
    let slots = self.directory.slots().map_err(unread)?;
    let filled = slots
      .first(self.slot)
      .await
      .map_err(|why| unread(format!("who fills it could not be read: {why}")))?;

    Ok(filled.map(|one| one.address))
  }

  /// A caller of whoever fills the slot now.
  pub async fn caller(&self) -> Result<Caller, UnitError> {
    let address = self.address().await?.ok_or(UnitError::Unfilled { slot: self.slot })?;
    let kept = self
      .client
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .filter(|(at, _)| *at == address)
      .map(|(_, client)| client.clone());
    let http = match kept {
      Some(client) => client,
      None => {
        let client = road_client(&address)?;
        *self.client.lock().unwrap_or_else(PoisonError::into_inner) =
          Some((address.clone(), client.clone()));
        client
      }
    };

    Ok(Caller {
      unit: self.slot,
      address: address.trim_end_matches('/').to_owned(),
      token: None,
      alone: true,
      http,
      data_root: self.directory.data_root.clone(),
    })
  }
}

/// One unit's base address, the token it is called with and where the voice's own key stands.
#[derive(Clone, Debug)]
pub struct Caller {
  unit: &'static str,
  address: String,
  token: Option<String>,
  // A slot's filler is asked under the voice's key and nothing else.
  alone: bool,
  http: reqwest::Client,
  data_root: PathBuf,
}

#[derive(serde::Deserialize)]
struct Refusal {
  error: Option<String>,
  code: Option<String>,
}

impl Caller {
  /// A caller of the unit the settings name, with its token read from its file.
  pub fn new(
    unit: &'static str,
    settings: &Settings,
    of: &Unit,
    http: reqwest::Client,
  ) -> Result<Self, UnitError> {
    let token = settings.unit_token(of).map_err(|why| UnitError::Unreached {
      unit,
      why: why.to_string(),
    })?;

    Ok(Self {
      unit,
      address: of.address.trim_end_matches('/').to_owned(),
      token,
      alone: false,
      http,
      data_root: settings.data_root.clone(),
    })
  }

  // The address of a path, each part one segment of it, escaped as a path segment escapes: a mark a segment may
  // hold, such as the `@` and `:` of a session's id, stands as it is, since a unit reads its segments unescaped.
  fn url(&self, path: &[&str]) -> String {
    if let Ok(mut url) = url::Url::parse(&self.address) {
      let extended = match url.path_segments_mut() {
        Ok(mut segments) => {
          segments.pop_if_empty().extend(path);
          true
        }
        Err(()) => false,
      };

      if extended {
        return url.to_string();
      }
    }

    let mut url = self.address.clone();

    for part in path {
      url.push('/');
      url.push_str(&urlencoding::encode(part));
    }

    url
  }

  fn unreached(&self, why: impl std::fmt::Display) -> UnitError {
    UnitError::Unreached {
      unit: self.unit,
      why: why.to_string(),
    }
  }

  /// A request to a path; who it is sent as is settled as it is sent.
  pub fn request(&self, method: reqwest::Method, path: &[&str]) -> reqwest::RequestBuilder {
    self.http.request(method, self.url(path))
  }

  // The request with the unit's token as its bearer, where the unit takes one.
  fn tokened(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match &self.token {
      Some(token) => request.bearer_auth(token),
      None => request,
    }
  }

  /// A request sent under the voice's key, and to a unit of the core made once more with its token where the key is
  /// refused; its answer where it is a success, else the unit's refusal.
  pub async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, UnitError> {
    if self.alone {
      let key =
        declared::key(&self.data_root).ok_or_else(|| self.unreached("the voice has no key of its own"))?;
      let answer = request.bearer_auth(key).send().await.map_err(|why| self.unreached(why))?;

      return self.taken(answer).await;
    }

    let keyed = declared::key(&self.data_root)
      .and_then(|key| request.try_clone().map(|request| request.bearer_auth(key)));

    self.sent(keyed, self.tokened(request)).await
  }

  /// A request sent with the unit's token alone, for a route that judges what the request itself carries.
  pub async fn send_tokened(
    &self,
    request: reqwest::RequestBuilder,
  ) -> Result<reqwest::Response, UnitError> {
    self.sent(None, self.tokened(request)).await
  }

  /// A request of the account service's: its token the bearer and the voice's key beside it in `Caller-Key`, the
  /// same request made once more without the key where it is refused.
  pub async fn send_beside(
    &self,
    request: reqwest::RequestBuilder,
  ) -> Result<reqwest::Response, UnitError> {
    let request = self.tokened(request);
    let keyed = declared::key(&self.data_root)
      .and_then(|key| request.try_clone().map(|request| request.header(CALLER_KEY, key)));

    self.sent(keyed, request).await
  }

  // `keyed` sent first where there is one, and `request` where the unit refused it or there is none.
  async fn sent(
    &self,
    keyed: Option<reqwest::RequestBuilder>,
    request: reqwest::RequestBuilder,
  ) -> Result<reqwest::Response, UnitError> {
    if let Some(keyed) = keyed {
      let answer = keyed.send().await.map_err(|why| self.unreached(why))?;

      if !matches!(answer.status().as_u16(), 401 | 403) {
        return self.taken(answer).await;
      }

      say_refused(&self.address);
    }

    let answer = request.send().await.map_err(|why| self.unreached(why))?;

    self.taken(answer).await
  }

  // The answer where it is a success, else the unit's refusal.
  async fn taken(&self, answer: reqwest::Response) -> Result<reqwest::Response, UnitError> {
    let status = answer.status();

    if status.is_success() {
      return Ok(answer);
    }

    let text = answer.text().await.unwrap_or_default();
    let refusal = serde_json::from_str::<Refusal>(&text).ok();
    let error = refusal
      .as_ref()
      .and_then(|refusal| refusal.error.clone())
      .unwrap_or_else(|| format!("{} answered {}", self.unit, status.as_u16()));

    Err(UnitError::Refused {
      unit: self.unit,
      status: status.as_u16(),
      code: refusal.and_then(|refusal| refusal.code),
      error,
    })
  }

  /// A request sent and its JSON answer read.
  pub async fn json<T: DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T, UnitError> {
    self.send(request).await?.json::<T>().await.map_err(|why| self.unreached(why))
  }
}

// Says once for each address that it refused the voice's key.
fn say_refused(address: &str) {
  static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

  if SAID.lock().is_ok_and(|mut said| said.insert(address.to_owned())) {
    eprintln!("voice: {address} refused the unit's key; asked without it");
  }
}
