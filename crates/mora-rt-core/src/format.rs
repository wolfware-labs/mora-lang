//! The text of numbers and characters (§15.2), written into any
//! [`fmt::Write`] sink through `core::fmt`, with no heap.
//!
//! Without a format specifier, a `float` or `double` prints the shortest
//! decimal digits that read back as the same value, never with an exponent,
//! `-0.0` as `-0`, and the non-finite values as `NaN`, `Infinity` and
//! `-Infinity`; an integer prints in decimal with a leading `-` when
//! negative.

use core::fmt;

/// Writes `value` in decimal, with a leading `-` when it is negative.
pub fn write_i64<W: fmt::Write + ?Sized>(out: &mut W, value: i64) -> fmt::Result {
    write!(out, "{value}")
}

/// Writes `value` in decimal.
pub fn write_u64<W: fmt::Write + ?Sized>(out: &mut W, value: u64) -> fmt::Result {
    write!(out, "{value}")
}

/// Writes `value` as a `float` prints without a format specifier.
pub fn write_f32<W: fmt::Write + ?Sized>(out: &mut W, value: f32) -> fmt::Result {
    match non_finite(
        value.is_nan(),
        value.is_infinite(),
        value.is_sign_negative(),
    ) {
        Some(name) => out.write_str(name),
        // `Display` with no precision prints the shortest digits that read
        // back as the same value, and never an exponent.
        None => write!(out, "{value}"),
    }
}

/// Writes `value` as a `double` prints without a format specifier.
pub fn write_f64<W: fmt::Write + ?Sized>(out: &mut W, value: f64) -> fmt::Result {
    match non_finite(
        value.is_nan(),
        value.is_infinite(),
        value.is_sign_negative(),
    ) {
        Some(name) => out.write_str(name),
        // As for `write_f32`.
        None => write!(out, "{value}"),
    }
}

/// The name of a value that is not a number when `nan`, or infinite and
/// negative when `negative`, its sign; `None` for a finite value.
fn non_finite(nan: bool, infinite: bool, negative: bool) -> Option<&'static str> {
    match (nan, infinite, negative) {
        (true, _, _) => Some("NaN"),
        (false, true, false) => Some("Infinity"),
        (false, true, true) => Some("-Infinity"),
        (false, false, _) => None,
    }
}

/// Writes the character of the code point `code` in UTF-8; a value that is
/// not a Unicode scalar value (a surrogate, or above U+10FFFF) writes
/// U+FFFD.
pub fn write_char<W: fmt::Write + ?Sized>(out: &mut W, code: u32) -> fmt::Result {
    out.write_char(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::String;

    use super::*;

    /// What `write` writes.
    fn text(write: impl FnOnce(&mut String) -> fmt::Result) -> String {
        let mut out = String::new();
        write(&mut out).unwrap();
        out
    }

    #[test]
    fn integers_print_in_decimal_at_their_extremes() {
        assert_eq!(text(|o| write_i64(o, i64::MIN)), "-9223372036854775808");
        assert_eq!(text(|o| write_i64(o, i64::MAX)), "9223372036854775807");
        assert_eq!(text(|o| write_i64(o, 0)), "0");
        assert_eq!(text(|o| write_i64(o, -7)), "-7");
        assert_eq!(text(|o| write_u64(o, u64::MAX)), "18446744073709551615");
        assert_eq!(text(|o| write_u64(o, 0)), "0");
    }

    #[test]
    fn floats_print_the_shortest_digits_that_read_back() {
        assert_eq!(text(|o| write_f32(o, 0.1)), "0.1");
        assert_eq!(text(|o| write_f32(o, 2.5)), "2.5");
        assert_eq!(text(|o| write_f64(o, 1.0)), "1");
        assert_eq!(text(|o| write_f64(o, 0.25)), "0.25");
        assert_eq!(text(|o| write_f64(o, 0.1 + 0.2)), "0.30000000000000004");
    }

    #[test]
    fn floats_never_print_an_exponent() {
        let max = text(|o| write_f64(o, f64::MAX));
        assert_eq!(max.len(), 309);
        assert!(max.starts_with("17976931348623157") && max.bytes().skip(17).all(|b| b == b'0'));
        let tiny = text(|o| write_f64(o, 1e-300));
        assert_eq!(tiny.len(), 302);
        assert!(tiny.starts_with("0.000") && tiny.ends_with("01"));
        // The smallest subnormal.
        let subnormal = text(|o| write_f64(o, f64::from_bits(1)));
        assert!(subnormal.starts_with("0.000") && subnormal.ends_with("5"));
        assert!(!subnormal.contains('e'));
        assert_eq!(
            text(|o| write_f32(o, 1e30)),
            "1000000000000000000000000000000"
        );
    }

    #[test]
    fn negative_zero_keeps_its_sign() {
        assert_eq!(text(|o| write_f64(o, -0.0)), "-0");
        assert_eq!(text(|o| write_f32(o, -0.0)), "-0");
        assert_eq!(text(|o| write_f64(o, 0.0)), "0");
    }

    #[test]
    fn non_finite_values_have_their_names() {
        assert_eq!(text(|o| write_f64(o, f64::NAN)), "NaN");
        assert_eq!(text(|o| write_f64(o, -f64::NAN)), "NaN");
        assert_eq!(text(|o| write_f64(o, f64::INFINITY)), "Infinity");
        assert_eq!(text(|o| write_f64(o, f64::NEG_INFINITY)), "-Infinity");
        assert_eq!(text(|o| write_f32(o, f32::NAN)), "NaN");
        assert_eq!(text(|o| write_f32(o, f32::INFINITY)), "Infinity");
        assert_eq!(text(|o| write_f32(o, f32::NEG_INFINITY)), "-Infinity");
    }

    #[test]
    fn a_character_prints_in_utf8_and_a_non_scalar_as_the_replacement() {
        assert_eq!(text(|o| write_char(o, 'a' as u32)), "a");
        assert_eq!(text(|o| write_char(o, 'é' as u32)), "é");
        assert_eq!(text(|o| write_char(o, 0x1F600)), "\u{1F600}");
        // A surrogate code point, and a value past the last code point.
        assert_eq!(text(|o| write_char(o, 0xD800)), "\u{FFFD}");
        assert_eq!(text(|o| write_char(o, 0x11_0000)), "\u{FFFD}");
    }
}
