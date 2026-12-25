//! The tool's reading of its request: the base's, with this tool's own sentence for another protocol.

use bmo_app_call::{Handed, PROTOCOL, Unread};
use serde_json::Value;

/// The request read off `input`, or why it does not read. The session record says whom the call acts as,
/// which is what decides where a sound of the call's may stand (`ground`).
pub fn read_handed(input: impl std::io::Read) -> Result<Handed<Option<Value>>, String> {
  bmo_app_call::read_handed(input).map_err(|unread| match unread {
    Unread::Protocol(spoken) => {
      format!("the request is in protocol {spoken}; this tool speaks protocol {PROTOCOL}")
    }
    unread => unread.to_string(),
  })
}
