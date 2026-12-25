//! The checked text of a source file (§3.1).

use std::fmt;
use std::ops::Deref;

use crate::LineIndex;

/// The text of a source file, checked once: valid UTF-8 and at most
/// [`LineIndex::MAX_LEN`] bytes (§3.1). Every `SourceFile` holds one, so code
/// that lexes, indexes or shows a file never meets a text that breaks either
/// rule. A leading [`BYTE_ORDER_MARK`] is kept; the lexer skips it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SourceText(String);

/// Why bytes are not a source text (§3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextError {
    /// The bytes are not UTF-8 (`MR0001`); the bytes before `valid_up_to` are.
    NotUtf8 { valid_up_to: usize },
    /// The text is `len` bytes, 4 GiB or more (`MR0003`).
    TooLarge { len: u64 },
}

impl SourceText {
    /// Checks `bytes`, without copying them: the length first, then UTF-8.
    ///
    /// # Errors
    ///
    /// [`TextError::TooLarge`] for 4 GiB or more, else
    /// [`TextError::NotUtf8`] for bytes that are not UTF-8.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, TextError> {
        Self::check_len(len_of(&bytes))?;
        String::from_utf8(bytes)
            .map(Self)
            .map_err(|error| TextError::NotUtf8 {
                valid_up_to: error.utf8_error().valid_up_to(),
            })
    }

    /// Checks the length of a text that is UTF-8 already.
    ///
    /// # Errors
    ///
    /// [`TextError::TooLarge`] for 4 GiB or more.
    pub fn new(text: String) -> Result<Self, TextError> {
        Self::check_len(len_of(text.as_bytes()))?;
        Ok(Self(text))
    }

    /// Checks a length before the text is read, as a file's size from its
    /// metadata.
    ///
    /// # Errors
    ///
    /// [`TextError::TooLarge`] when `len` is more than [`LineIndex::MAX_LEN`].
    pub fn check_len(len: u64) -> Result<(), TextError> {
        if len > max_len() {
            return Err(TextError::TooLarge { len });
        }
        Ok(())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for SourceText {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextError::NotUtf8 { valid_up_to } => {
                write!(
                    f,
                    "the text is not valid UTF-8 at byte offset {valid_up_to}"
                )
            }
            TextError::TooLarge { len } => write!(
                f,
                "the text is {len} bytes long; a source text must be smaller than 4 GiB"
            ),
        }
    }
}

impl std::error::Error for TextError {}

/// The byte order mark a source file may start with, which §3.1 accepts and
/// ignores: it is no token, no column and no part of a shown line.
pub const BYTE_ORDER_MARK: char = '\u{FEFF}';

/// `text` without its leading [`BYTE_ORDER_MARK`], if it has one. A mark
/// anywhere else is text.
pub fn without_bom(text: &str) -> &str {
    text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text)
}

/// The length in bytes of a newline at the start of the text (§3.1).
/// An iterator lets an edit supply characters across a replacement boundary.
pub fn newline_len(mut text: impl Iterator<Item = char>) -> Option<usize> {
    match text.next()? {
        '\n' => Some(1),
        '\r' if text.next() == Some('\n') => Some(2),
        _ => None,
    }
}

/// Whether source may contain this character (§3.1, D-178). The lexer
/// handles a leading [`BYTE_ORDER_MARK`] separately and checks that an
/// LF follows each CR, which a single character cannot tell us.
pub fn is_allowed_in_source(c: char) -> bool {
    !is_hidden(c) || matches!(c, '\t' | '\n' | '\r') || is_joiner(c)
}

/// Whether a character of an identifier passes the default-ignorable
/// check (§3.3, D-178). Only the two joiners are exempt.
pub fn is_allowed_in_identifier(c: char) -> bool {
    !is_default_ignorable(c) || is_joiner(c)
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}')
}

/// Whether `c` is a control, format, line separator or paragraph separator
/// character (Unicode categories Cc, Cf, Zl and Zp).
pub fn is_hidden(c: char) -> bool {
    c.is_control() || is_format(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

/// Unicode Default_Ignorable_Code_Point (§3.3) from the Unicode 16.0.0 table in
/// regex-syntax 0.8.11. Additions to Other_Default_Ignorable_Code_Point
/// outside its reserved ranges are unverified for Unicode 17 and 18.
pub fn is_default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// General category Cf, checked against Unicode 18.0.0. Recheck the list
/// when the Unicode version changes.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// The length of `bytes` as the `u64` [`SourceText::check_len`] takes.
pub(crate) fn len_of(bytes: &[u8]) -> u64 {
    // A `usize` fits in a `u64` on every target the toolchain supports.
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// The longest text in bytes: [`LineIndex::MAX_LEN`], or on this thread the
/// limit `with_text_limit` sets (compiled for tests only), so that tests
/// reach the error with a small text.
fn max_len() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(limit) = TEXT_LIMIT.get() {
        return limit;
    }
    LineIndex::MAX_LEN as u64
}

#[cfg(any(test, feature = "test-support"))]
std::thread_local! {
    /// The limit [`with_text_limit`] sets on this thread.
    static TEXT_LIMIT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with `limit` bytes in place of [`LineIndex::MAX_LEN`] for every
/// text check on this thread, for tests of what a text of 4 GiB or more
/// does. The limit before it comes back when `f` returns or panics, so a
/// harness that catches a case's panic runs its next case on the thread
/// with the real limit.
#[cfg(any(test, feature = "test-support"))]
pub fn with_text_limit<T>(limit: u64, f: impl FnOnce() -> T) -> T {
    /// Puts back the limit it holds when dropped.
    struct Restore(Option<u64>);

    impl Drop for Restore {
        fn drop(&mut self) {
            TEXT_LIMIT.set(self.0);
        }
    }

    let _restore = Restore(TEXT_LIMIT.replace(Some(limit)));
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lf_and_crlf_start_with_a_newline() {
        assert_eq!(newline_len("\ntext".chars()), Some(1));
        assert_eq!(newline_len("\r\ntext".chars()), Some(2));
        for text in ["", "\r", "\r\r\n", "é\n"] {
            assert_eq!(newline_len(text.chars()), None, "{text:?}");
        }
    }

    #[test]
    fn identifiers_allow_the_two_joiners_but_no_other_default_ignorable_character() {
        for c in ['a', 'é', '\u{200c}', '\u{200d}'] {
            assert!(is_allowed_in_identifier(c), "U+{:04X}", u32::from(c));
        }
        for c in ['\u{3164}', '\u{fe0f}', '\u{34f}', '\u{ad}'] {
            assert!(!is_allowed_in_identifier(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn only_tab_line_breaks_and_the_joiners_are_allowed_among_hidden_characters() {
        for c in ['a', 'é', '\u{a0}', '\t', '\n', '\r', '\u{200c}', '\u{200d}'] {
            assert!(is_allowed_in_source(c), "U+{:04X}", u32::from(c));
        }
        for c in [
            '\0',
            '\u{b}',
            '\u{c}',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{9f}',
            '\u{ad}',
            '\u{61c}',
            '\u{200b}',
            '\u{200e}',
            '\u{202e}',
            '\u{2066}',
            '\u{2069}',
            '\u{2028}',
            '\u{2029}',
            '\u{feff}',
            '\u{e0001}',
        ] {
            assert!(!is_allowed_in_source(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn valid_bytes_become_the_text_unchanged() {
        let text = SourceText::from_bytes(b"let x = 1;\n".to_vec()).unwrap();
        assert_eq!(text.as_str(), "let x = 1;\n");
    }

    #[test]
    fn a_byte_order_mark_is_kept() {
        let text = SourceText::from_bytes(b"\xEF\xBB\xBFlet x = 1;".to_vec()).unwrap();
        assert_eq!(text.as_str(), "\u{FEFF}let x = 1;");
    }

    #[test]
    fn without_bom_leaves_out_a_leading_mark_only() {
        assert_eq!(without_bom("\u{FEFF}let x;"), "let x;");
        assert_eq!(without_bom("let x;"), "let x;");
        assert_eq!(without_bom("\u{FEFF}"), "");
        assert_eq!(without_bom(""), "");
        // Only the first mark is the byte order mark; a second is text.
        assert_eq!(without_bom("\u{FEFF}\u{FEFF}x"), "\u{FEFF}x");
        assert_eq!(without_bom("x\u{FEFF}"), "x\u{FEFF}");
    }

    #[test]
    fn a_text_displays_as_its_string() {
        let text = SourceText::new("let x = 1;\n".to_owned()).unwrap();
        assert_eq!(text.to_string(), "let x = 1;\n");
    }

    #[test]
    fn invalid_utf8_names_the_first_bad_byte() {
        let error = SourceText::from_bytes(b"let \xFF = 1;".to_vec()).unwrap_err();
        assert_eq!(error, TextError::NotUtf8 { valid_up_to: 4 });
    }

    #[test]
    fn the_largest_text_is_four_gib_less_one_byte() {
        assert_eq!(SourceText::check_len(u64::from(u32::MAX)), Ok(()));
        assert_eq!(
            SourceText::check_len(u64::from(u32::MAX) + 1),
            Err(TextError::TooLarge { len: 4_294_967_296 })
        );
    }

    #[test]
    fn a_text_over_the_limit_is_too_large_before_its_bytes_are_checked() {
        with_text_limit(3, || {
            assert_eq!(
                SourceText::from_bytes(b"ab\xFF\xFF".to_vec()),
                Err(TextError::TooLarge { len: 4 })
            );
            assert_eq!(
                SourceText::new("abcd".to_owned()),
                Err(TextError::TooLarge { len: 4 })
            );
            assert!(SourceText::new("abc".to_owned()).is_ok());
        });
        assert!(SourceText::new("abcd".to_owned()).is_ok());
    }

    #[test]
    fn a_panic_inside_the_lowered_limit_puts_the_real_limit_back() {
        let caught = std::panic::catch_unwind(|| with_text_limit(3, || panic!("in the case")));
        assert!(caught.is_err());
        assert!(SourceText::new("abcd".to_owned()).is_ok());
    }

    #[test]
    fn a_nested_limit_puts_the_outer_one_back() {
        with_text_limit(3, || {
            with_text_limit(10, || assert!(SourceText::new("abcd".to_owned()).is_ok()));
            assert!(SourceText::new("abcd".to_owned()).is_err());
        });
    }

    #[test]
    fn errors_say_what_is_wrong_in_one_line() {
        assert_eq!(
            TextError::NotUtf8 { valid_up_to: 7 }.to_string(),
            "the text is not valid UTF-8 at byte offset 7"
        );
        assert_eq!(
            TextError::TooLarge { len: 4_294_967_296 }.to_string(),
            "the text is 4294967296 bytes long; a source text must be smaller than 4 GiB"
        );
    }
}
