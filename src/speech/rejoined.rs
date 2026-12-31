//! A line's sound made again after its first call broke off (`docs/boundary-api.md`, 「The speech API」): what was
//! already handed on is matched and dropped, and only what follows it is new. An Ogg stream made again differs in its
//! serial number, so each of its pages takes the first stream's, its checksum written anew.

use std::fmt;

use crc::{Algorithm, Crc};
use ogg::reading::PageParser;

const OGG_CRC: Crc<u32> = Crc::<u32>::new(&Algorithm {
  width: 32,
  poly: 0x04c1_1db7,
  init: 0,
  refin: false,
  refout: false,
  xorout: 0,
  check: 0x89a1_897f,
  residue: 0,
});

// An Ogg page's header up to its segment table, and where its serial number and checksum stand in it.
const HEADER: usize = 27;
const SERIAL: std::ops::Range<usize> = 14..18;
const CHECKSUM: std::ops::Range<usize> = 22..26;

/// Why a sound made again cannot go on from what was handed on.
#[derive(Debug, PartialEq, Eq)]
pub enum Differs {
  /// It is not the same sound up to where the first one broke off.
  Sound,
  /// It ended before reaching there, or inside a page.
  Short,
}

impl fmt::Display for Differs {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      Self::Sound => "the sound made again differs from what was already heard",
      Self::Short => "the sound made again ended short",
    })
  }
}

/// What of a line's sound has been handed on, across the calls that make it.
#[derive(Default)]
pub struct Rejoined {
  handed: Vec<u8>,
  // How much of `handed` the present call has come to again.
  matched: usize,
  // The part of a page not whole yet, where the present call makes an Ogg sound again.
  page: Option<Vec<u8>>,
  // Set once the present call's sound has differed, from where nothing of it is taken.
  differs: bool,
}

impl Rejoined {
  /// Whether nothing was handed on.
  pub fn is_empty(&self) -> bool {
    self.handed.is_empty()
  }

  /// The sound is made again from its start.
  pub fn restart(&mut self) {
    self.matched = 0;
    self.differs = false;
    self.page = self.handed.starts_with(b"OggS").then(Vec::new);
  }

  /// The next bytes of the present call, answered with those of them not handed on yet.
  pub fn take(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Differs> {
    if self.differs {
      return Err(Differs::Sound);
    }

    let taken = self.take_on(bytes);

    self.differs = taken.is_err();
    taken
  }

  fn take_on(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Differs> {
    let Some(mut page) = self.page.take() else {
      return self.after_handed(bytes);
    };
    let mut fresh = Vec::new();

    page.extend_from_slice(bytes);

    while let Some(length) = page_length(&page)? {
      let mut whole: Vec<u8> = page.drain(..length).collect();

      self.take_serial(&mut whole);
      fresh.append(&mut self.after_handed(&whole)?);
    }

    self.page = Some(page);

    Ok(fresh)
  }

  /// Whether the present call's sound, now at its end, came past what was handed on.
  pub fn end(&self) -> Result<(), Differs> {
    let whole = self.page.as_ref().is_none_or(Vec::is_empty);

    if whole && self.matched == self.handed.len() { Ok(()) } else { Err(Differs::Short) }
  }

  fn after_handed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Differs> {
    let again = bytes.len().min(self.handed.len() - self.matched);

    if bytes[..again] != self.handed[self.matched..self.matched + again] {
      return Err(Differs::Sound);
    }

    let fresh = bytes[again..].to_vec();

    self.handed.extend_from_slice(&fresh);
    self.matched += bytes.len();

    Ok(fresh)
  }

  // The first stream's serial number, as much of it as was handed on, written over a whole page's own.
  fn take_serial(&self, page: &mut [u8]) {
    let known = self.handed.get(SERIAL.start..self.handed.len().min(SERIAL.end)).unwrap_or_default();

    page[SERIAL.start..SERIAL.start + known.len()].copy_from_slice(known);
    page[CHECKSUM].fill(0);

    let checksum = OGG_CRC.checksum(page);

    page[CHECKSUM].copy_from_slice(&checksum.to_le_bytes());
  }
}

// How long the page at the start of `bytes` is, where the whole of it is there.
fn page_length(bytes: &[u8]) -> Result<Option<usize>, Differs> {
  let Some(header) = bytes.first_chunk::<HEADER>() else {
    return Ok(None);
  };

  if !header.starts_with(b"OggS") {
    return Err(Differs::Sound);
  }

  let (mut parser, segments) = PageParser::new(*header).map_err(|_| Differs::Sound)?;
  let Some(table) = bytes.get(HEADER..HEADER + segments) else {
    return Ok(None);
  };
  let length = HEADER + segments + parser.parse_segments(table.to_vec());

  Ok((bytes.len() >= length).then_some(length))
}
