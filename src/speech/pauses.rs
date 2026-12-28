//! Where in a part's words a pause of it stands (`docs/boundary-api.md`, 「Spoken talk」).

/// The place in `text`, in UTF-16 code units, of a pause before which `heard` had been said: after as many letters and
/// figures as `heard` holds, at the start of the next word. None where that is the text's start or end.
pub fn place(text: &str, heard: &str) -> Option<u64> {
  let said = letters(heard);
  let (last, letter) = text
    .char_indices()
    .filter(|(_, letter)| letter.is_alphanumeric())
    .nth(said.checked_sub(1)?)?;
  let end = last + letter.len_utf8();
  let next = end + text[end..].find(char::is_alphanumeric)?;
  let gap = &text[end..next];
  let at = if gap.contains(char::is_whitespace) {
    end + gap.trim_end_matches(|mark: char| !mark.is_whitespace()).len()
  } else if gap.contains(['。', '、', '！', '？', '，', '：', '；', '．']) {
    next
  } else {
    nearest_word(text, end)
  };

  (at > 0 && at < text.len()).then(|| text[..at].encode_utf16().count() as u64)
}

// The start of a word nearest `at`, which stands within one; the text's end counts as one.
fn nearest_word(text: &str, at: usize) -> usize {
  let before = text[..at].trim_end_matches(|letter: char| !letter.is_whitespace()).len();
  let rest = text[at..].trim_start_matches(|letter: char| !letter.is_whitespace()).trim_start();
  let after = text.len() - rest.len();

  if letters(&text[before..at]) < letters(&text[at..after]) { before } else { after }
}

fn letters(words: &str) -> usize {
  words.chars().filter(|letter| letter.is_alphanumeric()).count()
}
