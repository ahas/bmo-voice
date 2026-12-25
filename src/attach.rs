//! What the service tells the account service it offers (bmo-app-sdk's `docs/attach.md`), stated as it serves.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use bmo_app_attach::{Account, Fill, Offer};

use crate::units::Filler;

/// How often the cards slot is read again for what the attachment states.
pub const REREAD: Duration = Duration::from_secs(60);

/// The attachment, whole: `speaks` where a card can be had, which every line spoken or heard is on.
pub fn offer(speaks: bool) -> Offer {
  let speech = Fill {
    slot: "receiver/speech".to_owned(),
    settings: Default::default(),
  };

  Offer {
    name: BTreeMap::from([("en".to_owned(), "Voice".to_owned())]),
    icon: "i-material-symbols-graphic-eq".to_owned(),
    links: Vec::new(),
    fills: speaks.then_some(speech).into_iter().collect(),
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
        .announce_when_answered(&address, &offer(speaks), pause)
        .await
        .map_err(|why| why.to_string())?;
      stated = Some(speaks);
    }

    tokio::time::sleep(every).await;
  }
}
