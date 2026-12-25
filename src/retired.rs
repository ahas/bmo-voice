//! `bmo-voice drop-settings`: tables and keys a release no longer reads, taken out of the settings file
//! before the release reads it, which refuses a key it does not know (`docs/layout.md`, 「Settings」).

use std::path::Path;

use toml_edit::{DocumentMut, TableLike};

// Whether the key stood under the table and was taken out.
fn taken(table: &mut dyn TableLike, key: &str) -> bool {
  match key.split_once('.') {
    Some((head, rest)) => table
      .get_mut(head)
      .and_then(|item| item.as_table_like_mut())
      .is_some_and(|inner| taken(inner, rest)),
    None => table.remove(key).is_some(),
  }
}

/// Takes `keys`, each a table's name or a `table.key`, out of the settings file and answers those that stood.
/// The file as it was is kept beside it, for the release before this one. A file that does not stand holds none.
pub fn drop_settings<'a>(file: &Path, keys: &'a [String]) -> Result<Vec<&'a str>, String> {
  let failed = |why: String| format!("{}: {why}", file.display());
  if !file.exists() {
    return Ok(Vec::new());
  }
  // The file a link names is the one written, so the link stands.
  let target = file.canonicalize().map_err(|why| failed(why.to_string()))?;
  let text = std::fs::read_to_string(&target).map_err(|why| failed(why.to_string()))?;
  let mut held: DocumentMut = text.parse().map_err(|why: toml_edit::TomlError| failed(why.to_string()))?;
  let dropped: Vec<&str> =
    keys.iter().map(String::as_str).filter(|key| taken(held.as_table_mut(), key)).collect();
  if dropped.is_empty() {
    return Ok(dropped);
  }
  // Each copy first, so both files keep the mode the settings stood in.
  let kept = target.with_extension("toml.before-drop");
  let writing = target.with_extension("writing");
  std::fs::copy(&target, kept).map_err(|why| failed(why.to_string()))?;
  std::fs::copy(&target, &writing).map_err(|why| failed(why.to_string()))?;
  std::fs::write(&writing, held.to_string()).map_err(|why| failed(why.to_string()))?;
  std::fs::rename(&writing, &target).map_err(|why| failed(why.to_string()))?;
  Ok(dropped)
}
