//! Numbers, percents and money said in a language's own words, by ICU4C's C interface, loaded at run time from the
//! folder the release keeps it in (`scripts/icu.sh`). A language ICU holds no data for is answered with nothing,
//! since ICU would say it in another's words. The writing systems and English names of languages are ICU's too.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};

use libloading::Library;

// The major version of the pinned build, which ICU writes into its file names and its symbols.
const MAJOR: &str = "79";

// ICU's `UNumberFormatStyle`, `ULocDataLocaleType`, `UNumberFormatSymbol` and `UCurrNameStyle` values used here.
const DECIMAL: i32 = 1;
const SPELLOUT: i32 = 5;
const ORDINAL: i32 = 6;
const VALID_LOCALE: i32 = 1;
const DECIMAL_SEPARATOR: i32 = 0;
const GROUPING_SEPARATOR: i32 = 1;
const SYMBOL_NAME: i32 = 0;

// The soft hyphens some languages' words are spelled with, which are no part of what is said.
const SOFT_HYPHEN: char = '\u{AD}';

// How many writing systems one language is asked for.
const MOST_SCRIPTS: usize = 8;

// Room for one spelled number or one formatted phrase, in UTF-16 units.
const ROOM: usize = 1024;

type Open = unsafe extern "C" fn(i32, *const u16, i32, *const c_char, *mut c_void, *mut i32) -> *mut c_void;
type Close = unsafe extern "C" fn(*mut c_void);
type FormatDecimal =
  unsafe extern "C" fn(*const c_void, *const c_char, i32, *mut u16, i32, *mut c_void, *mut i32) -> i32;
type Symbol = unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32;
type LocaleByType = unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char;
type OpenFormatter = unsafe extern "C" fn(*const u16, i32, *const c_char, *mut i32) -> *mut c_void;
type OpenResult = unsafe extern "C" fn(*mut i32) -> *mut c_void;
type FormatInto = unsafe extern "C" fn(*const c_void, *const c_char, i32, *mut c_void, *mut i32);
type ResultText = unsafe extern "C" fn(*const c_void, *mut u16, i32, *mut i32) -> i32;
type CurrencyName =
  unsafe extern "C" fn(*const u16, *const c_char, i32, *mut i8, *mut i32, *mut i32) -> *const u16;

type DigitValue = unsafe extern "C" fn(i32) -> i32;
type ScriptOf = unsafe extern "C" fn(i32, *mut i32) -> i32;
type ScriptsOf = unsafe extern "C" fn(*const c_char, *mut i32, i32, *mut i32) -> i32;
type CountAvailable = unsafe extern "C" fn() -> i32;
type Available = unsafe extern "C" fn(i32) -> *const c_char;
type DisplayLanguage = unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32;

/// The marks a language writes a number with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Separators {
  pub decimal: String,
  pub grouping: String,
}

// Every language ICU holds data for, by its English name in small letters.
fn names(
  count: CountAvailable,
  available: Available,
  display: DisplayLanguage,
) -> BTreeMap<String, String> {
  let mut names = BTreeMap::new();

  // SAFETY: the count of the locales ICU holds, then each by its place, a NUL-ended name ICU keeps.
  let locales = (0..unsafe { count() })
    .filter_map(|at| unsafe { (!available(at).is_null()).then(|| CStr::from_ptr(available(at))) });

  for locale in locales {
    let locale = locale.to_string_lossy();
    let code = locale.split('_').next().unwrap_or_default();
    let Ok(named) = CString::new(code) else { continue };
    let mut held = [0; 64];
    let mut status = 0;
    // SAFETY: NUL-ended locales, a buffer with its room and a status to write.
    let length = unsafe { display(named.as_ptr(), c"en".as_ptr(), held.as_mut_ptr(), 64, &mut status) };

    if let Some(name) = (!failed(status)).then(|| text(&held, length)).flatten() {
      names.entry(name.to_lowercase()).or_insert_with(|| code.to_owned());
    }
  }

  names
}

/// ICU, opened.
pub struct Spelling {
  open: Open,
  close: Close,
  format_decimal: FormatDecimal,
  symbol: Symbol,
  locale_by_type: LocaleByType,
  open_formatter: OpenFormatter,
  close_formatter: Close,
  open_result: OpenResult,
  close_result: Close,
  format_into: FormatInto,
  result_text: ResultText,
  currency_name: CurrencyName,
  digit_value: DigitValue,
  script_of: ScriptOf,
  scripts_of: ScriptsOf,
  // Each language code by its English name in small letters.
  named: BTreeMap<String, String>,
  // Held so the functions above stay loaded, each after the ones it needs.
  _libraries: [Library; 3],
}

impl std::fmt::Debug for Spelling {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Spelling")
  }
}

// One ICU object, closed as it goes out of hand.
struct Held {
  object: *mut c_void,
  close: Close,
}

impl Drop for Held {
  fn drop(&mut self) {
    // SAFETY: `object` came from the opening function `close` closes, and is closed here alone.
    unsafe { (self.close)(self.object) }
  }
}

// ICU's `U_FAILURE`: zero and the warnings below it are successes.
fn failed(status: i32) -> bool {
  status > 0
}

// What a call left in its buffer of UTF-16 units.
fn text(buffer: &[u16], length: i32) -> Option<String> {
  let held = buffer.get(..usize::try_from(length).ok()?)?;

  Some(String::from_utf16(held).ok()?.replace(SOFT_HYPHEN, ""))
}

// A number as `number`, `percent` and `money` take it: figures with no leading zero, and at most one point.
fn plain_decimal(decimal: &str) -> bool {
  let (whole, part) = decimal.split_once('.').map_or((decimal, None), |(whole, part)| (whole, Some(part)));
  let figures = |run: &str| !run.is_empty() && run.bytes().all(|byte| byte.is_ascii_digit());

  figures(whole) && (whole.len() == 1 || !whole.starts_with('0')) && part.is_none_or(figures)
}

impl Spelling {
  /// ICU as `folder` holds it, or why it did not open.
  pub fn open(folder: &Path) -> Result<Self, String> {
    let library = |name: &str| {
      let file = folder.join(format!("lib{name}.so.{MAJOR}"));

      // SAFETY: the libraries of the pinned ICU build, whose loading runs no code of ours.
      unsafe { Library::new(&file) }
        .map_err(|why| format!("ICU did not load from {}: {why}", file.display()))
    };
    // The data and the common library first: the internationalisation library needs both, found once loaded.
    let libraries = [library("icudata")?, library("icuuc")?, library("icui18n")?];
    let [_, common, i18n] = &libraries;

    macro_rules! function {
      ($library:expr, $name:literal) => {
        // SAFETY: the function of this name has the signature of the field it is kept in, as ICU's headers give it.
        *unsafe { $library.get(concat!($name, "_79").as_bytes()) }
          .map_err(|why| format!("ICU has no {}: {why}", $name))?
      };
    }

    let count_available: CountAvailable = function!(common, "uloc_countAvailable");
    let available: Available = function!(common, "uloc_getAvailable");
    let display_language: DisplayLanguage = function!(common, "uloc_getDisplayLanguage");
    let named = names(count_available, available, display_language);

    Ok(Self {
      named,
      digit_value: function!(common, "u_charDigitValue"),
      script_of: function!(common, "uscript_getScript"),
      scripts_of: function!(common, "uscript_getCode"),
      open: function!(i18n, "unum_open"),
      close: function!(i18n, "unum_close"),
      format_decimal: function!(i18n, "unum_formatDecimal"),
      symbol: function!(i18n, "unum_getSymbol"),
      locale_by_type: function!(i18n, "unum_getLocaleByType"),
      open_formatter: function!(i18n, "unumf_openForSkeletonAndLocale"),
      close_formatter: function!(i18n, "unumf_close"),
      open_result: function!(i18n, "unumf_openResult"),
      close_result: function!(i18n, "unumf_closeResult"),
      format_into: function!(i18n, "unumf_formatDecimal"),
      result_text: function!(i18n, "unumf_resultToString"),
      currency_name: function!(common, "ucurr_getName"),
      _libraries: libraries,
    })
  }

  // A number format of `language`, where ICU holds that language's own.
  fn format(&self, style: i32, language: &str) -> Option<Held> {
    let locale = CString::new(language).ok()?;
    let mut status = 0;
    // SAFETY: a style with no pattern, a NUL-ended locale and a status to write.
    let object = unsafe { (self.open)(style, null(), 0, locale.as_ptr(), null_mut(), &mut status) };

    if failed(status) || object.is_null() {
      return None;
    }

    let held = Held {
      object,
      close: self.close,
    };
    // SAFETY: an open format; the answer is a NUL-ended name ICU keeps as long as the format.
    let answered = unsafe {
      let name = (self.locale_by_type)(held.object, VALID_LOCALE, &mut status);

      (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned())?
    };

    (answered.split(['_', '@']).next() == language.split('@').next()).then_some(held)
  }

  /// A number in `language`'s words.
  pub fn number(&self, language: &str, decimal: &str) -> Option<String> {
    self.formatted(SPELLOUT, language, decimal)
  }

  /// The ordinal `language` writes a whole number as, in figures and what it adds to them.
  pub fn ordinal(&self, language: &str, figures: &str) -> Option<String> {
    self.formatted(ORDINAL, language, figures)
  }

  /// The value of a decimal digit of any writing system.
  pub fn digit(&self, character: char) -> Option<u32> {
    // SAFETY: a code point, answered by its value alone.
    u32::try_from(unsafe { (self.digit_value)(u32::from(character) as i32) }).ok()
  }

  /// The writing system of a character, as ICU numbers them.
  pub fn script(&self, character: char) -> Option<i32> {
    let mut status = 0;
    // SAFETY: a code point and a status to write.
    let script = unsafe { (self.script_of)(u32::from(character) as i32, &mut status) };

    (!failed(status)).then_some(script)
  }

  /// The writing systems `language` is written in, as ICU numbers them.
  pub fn scripts(&self, language: &str) -> Vec<i32> {
    let Ok(locale) = CString::new(language) else {
      return vec![];
    };
    let mut scripts = [0; MOST_SCRIPTS];
    let mut status = 0;
    // SAFETY: a NUL-ended locale, a buffer with its room and a status to write.
    let count =
      unsafe { (self.scripts_of)(locale.as_ptr(), scripts.as_mut_ptr(), MOST_SCRIPTS as i32, &mut status) };

    if failed(status) {
      return vec![];
    }

    scripts.into_iter().take(usize::try_from(count).unwrap_or_default()).collect()
  }

  /// The code of the language of an English name, such as `German`.
  pub fn language_named(&self, name: &str) -> Option<&str> {
    self.named.get(&name.to_lowercase()).map(String::as_str)
  }

  /// The decimal point and the thousands mark `language` writes beside Latin digits.
  pub fn separators(&self, language: &str) -> Option<Separators> {
    let format = self.format(DECIMAL, &format!("{language}@numbers=latn"))?;
    let symbol = |which| {
      let mut held = [0; 8];
      let mut status = 0;
      // SAFETY: an open format and a buffer with its room.
      let length = unsafe { (self.symbol)(format.object, which, held.as_mut_ptr(), 8, &mut status) };

      (!failed(status)).then(|| text(&held, length))?
    };

    Some(Separators {
      decimal: symbol(DECIMAL_SEPARATOR)?,
      grouping: symbol(GROUPING_SEPARATOR)?,
    })
  }

  /// A percent in `language`'s words, the number spelled and the unit named.
  pub fn percent(&self, language: &str, decimal: &str) -> Option<String> {
    self.named(language, "percent", decimal)
  }

  /// An amount of `currency`, an ISO 4217 code, in `language`'s words.
  pub fn money(&self, language: &str, currency: &str, decimal: &str) -> Option<String> {
    let code = currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_uppercase());

    code.then(|| self.named(language, &format!("currency/{currency}"), decimal))?
  }

  // A number as `language`'s format of `style` writes it.
  fn formatted(&self, style: i32, language: &str, decimal: &str) -> Option<String> {
    if !plain_decimal(decimal.strip_prefix('-').unwrap_or(decimal)) {
      return None;
    }

    let format = self.format(style, language)?;
    let mut said = [0; ROOM];
    let mut status = 0;
    // SAFETY: an open format, the number's bytes with their length, and a buffer with its room.
    let length = unsafe {
      (self.format_decimal)(
        format.object,
        decimal.as_ptr().cast(),
        i32::try_from(decimal.len()).ok()?,
        said.as_mut_ptr(),
        ROOM as i32,
        null_mut(),
        &mut status,
      )
    };

    (!failed(status)).then(|| text(&said, length))?
  }

  // The phrase ICU writes for a number of a unit, its figures swapped for the number's words.
  fn named(&self, language: &str, unit: &str, decimal: &str) -> Option<String> {
    // ICU writes a fraction with no trailing zero, so the number is handed to it without one.
    let decimal = if decimal.contains('.') {
      decimal.trim_end_matches('0').trim_end_matches('.')
    } else {
      decimal
    };
    let number = self.number(language, decimal)?;
    let decimal_mark = self.separators(language)?.decimal;
    let skeleton: Vec<u16> = format!("{unit} unit-width-full-name latin group-off precision-unlimited")
      .encode_utf16()
      .collect();
    let locale = CString::new(language).ok()?;
    let mut status = 0;
    // SAFETY: a skeleton with its length, a NUL-ended locale and a status to write.
    let formatter = Held {
      object: unsafe {
        (self.open_formatter)(skeleton.as_ptr(), skeleton.len() as i32, locale.as_ptr(), &mut status)
      },
      close: self.close_formatter,
    };
    // SAFETY: a status to write.
    let result = Held {
      object: unsafe { (self.open_result)(&mut status) },
      close: self.close_result,
    };

    if failed(status) {
      return None;
    }

    let mut phrase = [0; ROOM];
    // SAFETY: an open formatter and result, the number's bytes with their length, and a buffer with its room.
    let length = unsafe {
      (self.format_into)(
        formatter.object,
        decimal.as_ptr().cast(),
        i32::try_from(decimal.len()).ok()?,
        result.object,
        &mut status,
      );
      (self.result_text)(result.object, phrase.as_mut_ptr(), ROOM as i32, &mut status)
    };

    if failed(status) {
      return None;
    }

    let phrase = text(&phrase, length)?;
    let written = decimal.replace('.', &decimal_mark);

    phrase.contains(&written).then(|| phrase.replacen(&written, &number, 1))
  }

  /// The sign `language` writes `currency`, an ISO 4217 code, with.
  pub fn currency_symbol(&self, language: &str, currency: &str) -> Option<String> {
    let code: Vec<u16> = currency.encode_utf16().chain([0]).collect();
    let locale = CString::new(language).ok()?;
    let (mut choice, mut length, mut status) = (0, 0, 0);

    if code.len() != 4 || self.format(DECIMAL, language).is_none() {
      return None;
    }

    // SAFETY: a NUL-ended code and locale; the answer is `length` units ICU keeps for the process.
    let name = unsafe {
      let name = (self.currency_name)(
        code.as_ptr(),
        locale.as_ptr(),
        SYMBOL_NAME,
        &mut choice,
        &mut length,
        &mut status,
      );

      if failed(status) || name.is_null() {
        return None;
      }

      std::slice::from_raw_parts(name, usize::try_from(length).ok()?)
    };

    text(name, length)
  }
}
