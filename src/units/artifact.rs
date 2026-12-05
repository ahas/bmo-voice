//! bmo-artifact, the archive, as its `docs/api.md` states it (「Attachments」): a file attached to a document, or put
//! in place of the one it keeps under the same name, for the account or the organisation unit the calling program
//! acts for.

use base64::Engine;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::{Caller, UnitError};

/// A file to attach to a document.
pub struct NewAttachment<'a> {
  /// The name it is shown and named by.
  pub name: &'a str,
  pub media_type: &'a str,
  /// The archive's word for its part in the document, where it has one.
  pub role: Option<&'a str>,
  pub content: &'a [u8],
}

/// A file a document keeps, as far as the voice reads it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
  pub id: i64,
  pub name: String,
}

// One page of a document's attachments, as the archive answers it.
#[derive(Deserialize)]
struct Page {
  items: Vec<Attachment>,
  more: bool,
}

/// What became of a file handed to [`Artifact::keep`]: attached anew, or put in place of the one of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
  Attached,
  Replaced,
}

impl Kept {
  /// The word a person is told what became of the file in.
  pub fn word(self) -> &'static str {
    match self {
      Self::Attached => "attached",
      Self::Replaced => "replaced",
    }
  }
}

/// The variable of a program's environment naming the account it acts for.
pub const OWNER_ACCOUNT: &str = "BMO_OWNER_ACCOUNT";

/// The variable of a program's environment naming the organisation unit it acts for.
pub const OWNER_UNIT: &str = "BMO_OWNER_UNIT";

/// Whom a call on the archive acts for: an account or an organisation unit, each by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
  Account(u64),
  Unit(u64),
}

impl Owner {
  /// The owner a program acts for, from the two variables of its environment as `read` gives them: the one that
  /// holds a value, a decimal number; neither, both, or one that is not a number is refused with the sentence why.
  pub fn of_program(read: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
    let held =
      |name: &str| read(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let number = |name: &str, value: String| {
      value
        .parse::<u64>()
        .map_err(|_| format!("{name} holds {value:?}, which is no decimal number"))
    };

    match (held(OWNER_ACCOUNT), held(OWNER_UNIT)) {
      (Some(account), None) => number(OWNER_ACCOUNT, account).map(Self::Account),
      (None, Some(unit)) => number(OWNER_UNIT, unit).map(Self::Unit),
      (Some(_), Some(_)) => Err(format!(
        "the program names both {OWNER_ACCOUNT} and {OWNER_UNIT}, and acts for one account or one unit alone"
      )),
      (None, None) => Err(format!(
        "the program acts for no account or unit: neither {OWNER_ACCOUNT} nor {OWNER_UNIT} is set, so the \
         archive is not called"
      )),
    }
  }

  /// The header naming this owner to the archive, with its value.
  pub fn header(self) -> (&'static str, String) {
    match self {
      Self::Account(account) => ("Owner-Key", account.to_string()),
      Self::Unit(unit) => ("Owner-Unit", unit.to_string()),
    }
  }
}

/// The archive, called for one owner.
#[derive(Clone, Debug)]
pub struct Artifact {
  caller: Caller,
  owner: Owner,
}

impl Artifact {
  pub fn new(caller: Caller, owner: Owner) -> Self {
    Self { caller, owner }
  }

  /// `POST /documents/{documentId}/attachments`: the file kept by the document, its bytes sent in base64.
  pub async fn attach(&self, document_id: i64, file: &NewAttachment<'_>) -> Result<Attachment, UnitError> {
    let (header, owner) = self.owner.header();
    let request = self
      .caller
      .request(Method::POST, &["documents", &document_id.to_string(), "attachments"])
      .header(header, owner)
      .json(&json!({
        "name": file.name,
        "mediaType": file.media_type,
        "role": file.role,
        "content": base64::engine::general_purpose::STANDARD.encode(file.content),
      }));

    self.caller.json(request).await
  }

  /// The file kept by the document under its name: put in place of the file the document already keeps under that
  /// name, which keeps its number, else attached anew.
  pub async fn keep(
    &self,
    document_id: i64,
    file: &NewAttachment<'_>,
  ) -> Result<(Attachment, Kept), UnitError> {
    match self.named(document_id, file.name).await? {
      Some(held) => Ok((self.replace(document_id, held.id, file).await?, Kept::Replaced)),
      None => Ok((self.attach(document_id, file).await?, Kept::Attached)),
    }
  }

  /// `GET /documents/{documentId}/attachments`, page after page: the attachment the document keeps under `name`.
  pub async fn named(&self, document_id: i64, name: &str) -> Result<Option<Attachment>, UnitError> {
    let (header, owner) = self.owner.header();
    let mut after: Option<i64> = None;

    loop {
      let mut request = self
        .caller
        .request(Method::GET, &["documents", &document_id.to_string(), "attachments"])
        .header(header, owner.clone())
        .query(&[("limit", "200")]);

      if let Some(after) = after {
        request = request.query(&[("after", after.to_string())]);
      }

      let page: Page = self.caller.json(request).await?;
      let last = page.items.last().map(|attachment| attachment.id);

      if let Some(found) = page.items.into_iter().find(|attachment| attachment.name == name) {
        return Ok(Some(found));
      }

      match (page.more, last) {
        (true, Some(last)) => after = Some(last),
        _ => return Ok(None),
      }
    }
  }

  /// `PUT /documents/{documentId}/attachments/{attachmentId}`: the kept file's bytes replaced under its number and
  /// name, sent in base64.
  pub async fn replace(
    &self,
    document_id: i64,
    attachment_id: i64,
    file: &NewAttachment<'_>,
  ) -> Result<Attachment, UnitError> {
    let (header, owner) = self.owner.header();
    let request = self
      .caller
      .request(
        Method::PUT,
        &["documents", &document_id.to_string(), "attachments", &attachment_id.to_string()],
      )
      .header(header, owner)
      .json(&json!({
        "mediaType": file.media_type,
        "role": file.role,
        "content": base64::engine::general_purpose::STANDARD.encode(file.content),
      }));

    self.caller.json(request).await
  }
}
