//! What the service tells the account service it offers (bmo-app-sdk's `docs/attach.md`), stated as it serves.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use bmo_app_attach::{Account, Fill, Offer};

use crate::units::Filler;

/// The variable naming the directory the service's card declarations stand under: the deployment's stable path.
pub const DECLARATIONS_VARIABLE: &str = "BMO_VOICE_CARD_DECLARATIONS";

/// How often the cards slot is read again for what the attachment states.
pub const REREAD: Duration = Duration::from_secs(60);

/// The attachment, whole: `speaks` where a card can be had, which every line spoken or heard is on, and
/// `declarations`, the directory the card declarations stand under, stated whether or not a card can be had.
pub fn offer(speaks: bool, declarations: Option<&str>) -> Offer {
  let speech = Fill {
    slot: "receiver/speech".to_owned(),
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
    fills: speaks.then_some(speech).into_iter().chain(declared).collect(),
    section: None,
    removal: Some("/accounts".to_owned()),
    words: BTreeMap::new(),
  }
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
