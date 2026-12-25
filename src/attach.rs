//! What the service tells the account service it offers (bmo-app-sdk's `docs/attach.md`), stated as it serves.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use bmo_app_attach::{Account, Fill, Offer};

use crate::units::Filler;

/// The variable naming the directory the service's card declarations stand under: the deployment's stable path.
pub const DECLARATIONS_VARIABLE: &str = "BMO_VOICE_CARD_DECLARATIONS";

/// The sentences the console shows of the service, from the packs under `lang/attached/`.
const WORDS: [(&str, &str); 4] = [
  ("en", include_str!("../lang/attached/en.toml")),
  ("ja", include_str!("../lang/attached/ja.toml")),
  ("ko", include_str!("../lang/attached/ko.toml")),
  ("zh-CN", include_str!("../lang/attached/zh-CN.toml")),
];

/// How often the cards slot is read again for what the attachment states.
pub const REREAD: Duration = Duration::from_secs(60);

/// The attachment, whole: `speaks` where a card can be had, which every line spoken or heard is on, and
/// `declarations`, the directory the card declarations stand under, stated whether or not a card can be had. The count of a room's records is stated either way.
pub fn offer(speaks: bool, declarations: Option<&str>) -> Offer {
  let speech = Fill {
    slot: "receiver/speech".to_owned(),
    settings: Default::default(),
  };

  let rooms = Fill {
    slot: "receiver/room-holder".to_owned(),
    settings: Default::default(),
  };

  let declared = declarations.map(|root| Fill {
    slot: "agency/card-declarations".to_owned(),
    settings: [("root".to_owned(), root.into())].into_iter().collect(),
  });

  Offer {
    name: BTreeMap::from([("en".to_owned(), "Voice".to_owned())]),
    icon: "i-material-symbols-graphic-eq".to_owned(),
    links: Vec::new(),
    fills: speaks.then_some(speech).into_iter().chain(declared).chain([rooms]).collect(),
    section: None,
    removal: Some("/accounts".to_owned()),
    words: words(),
  }
}

// The sentences the console shows of this service, by key and then language.
fn words() -> BTreeMap<String, BTreeMap<String, String>> {
  let mut words = BTreeMap::<String, BTreeMap<String, String>>::new();

  for (language, text) in WORDS {
    let mut pack: BTreeMap<String, BTreeMap<String, String>> =
      toml::from_str(text).expect("the words compiled in read");

    for (key, sentence) in pack.remove("words").unwrap_or_default() {
      words.entry(key).or_default().insert(language.to_owned(), sentence);
    }
  }

  words
}

/// States the attachment of a service listening at `listening`, and states it again each time the cards slot, read
/// every `every`, fills or empties; asked again after `pause` while the account service does not answer. A list that
/// could not be read changes nothing, and a refused statement is the error.
pub async fn keep(
  account: &Account,
  mut listening: SocketAddr,
  cards: &Filler,
  declarations: Option<&str>,
  pause: Duration,
  every: Duration,
) -> Result<(), String> {
  if listening.ip().is_unspecified() {
    listening.set_ip(Ipv4Addr::LOCALHOST.into());
  }

  let address = format!("http://{listening}");
  let mut stated = None;

  loop {
    let speaks = cards.address().await.ok().map(|filled| filled.is_some());

    if let Some(speaks) = speaks.filter(|speaks| stated != Some(*speaks)) {
      account
        .announce_when_answered(&address, &offer(speaks, declarations), pause)
        .await
        .map_err(|why| why.to_string())?;
      stated = Some(speaks);
    }

    tokio::time::sleep(every).await;
  }
}
