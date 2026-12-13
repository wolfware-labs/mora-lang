//! Symbol names (§13.7): the grammar of a mangled symbol, written once for
//! the compiler that mangles and for the demangler that reads it back, which
//! the `mora demangle` command and the backtrace printer share.
//!
//! The demangler reads names the program does not control: any bytes on the
//! command line, and the names of an executable's symbols. It accepts one
//! form only, checks the whole input before it writes anything, and gives
//! `None` for the rest, which the caller prints unchanged. It needs no heap,
//! so the printer can use it after the heap is exhausted (§11.4).

#![forbid(unsafe_code)]

use core::fmt;

/// What starts a symbol.
pub const PREFIX: &str = "_M";

/// The byte that marks a hash, which follows the last segment.
pub const HASH: u8 = b'H';

/// The hexadecimal digits of a hash, 64 bits.
pub const HASH_DIGITS: usize = 16;

/// The byte that ends a symbol.
pub const END: u8 = b'E';

/// A symbol that follows the grammar of §13.7, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demangled<'a> {
    /// The segments, each with its length in front, up to the hash or the
    /// end.
    segments: &'a [u8],
}

/// The names of the segments of `symbol`, when it is a symbol: `_M` (or
/// `__M`, as Mach-O spells it), one or more segments, then optionally `H` and
/// [`HASH_DIGITS`] lowercase hexadecimal digits, then [`END`] as the last
/// byte. Any other input, and every part of one that is cut short, is `None`.
pub fn demangle(symbol: &[u8]) -> Option<Demangled<'_>> {
    let body = symbol
        .strip_prefix(PREFIX.as_bytes())
        .or_else(|| symbol.strip_prefix(b"_")?.strip_prefix(PREFIX.as_bytes()))?;
    let mut rest = body;
    let mut count = 0_usize;
    while rest.first().is_some_and(u8::is_ascii_digit) {
        rest = segment(rest)?.1;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let segments = body.get(..body.len() - rest.len())?;
    if let Some((&HASH, digits)) = rest.split_first() {
        let hash = digits.get(..HASH_DIGITS)?;
        if !hash
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        rest = digits.get(HASH_DIGITS..)?;
    }
    (rest == [END]).then_some(Demangled { segments })
}

/// The first segment of `bytes`, its length in decimal digits and then that
/// many bytes of UTF-8, and what follows it. `None` for a length that starts
/// with `0` or overflows, a segment that passes the end and bytes that are
/// not UTF-8.
fn segment(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let (number, rest) = bytes.split_at_checked(digits)?;
    if number.first()? == &b'0' {
        return None;
    }
    let mut length = 0_usize;
    for digit in number {
        length = length
            .checked_mul(10)?
            .checked_add(usize::from(digit - b'0'))?;
    }
    let text = core::str::from_utf8(rest.get(..length)?).ok()?;
    Some((text, rest.get(length..)?))
}

impl fmt::Display for Demangled<'_> {
    /// The segments joined by `.`, without the hash.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut rest = self.segments;
        let mut first = true;
        while !rest.is_empty() {
            let (text, after) = segment(rest).ok_or(fmt::Error)?;
            if !first {
                f.write_str(".")?;
            }
            f.write_str(text)?;
            first = false;
            rest = after;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::fmt::Write;
    use std::format;
    use std::string::{String, ToString};
    use std::vec::Vec;

    use super::*;
    use crate::line::Line;

    /// What `demangle` prints for `symbol`.
    fn shown(symbol: &str) -> Option<String> {
        demangle(symbol.as_bytes()).map(|name| name.to_string())
    }

    #[test]
    fn the_symbols_of_the_spec_print_their_names() {
        // §13.7: a member, a function with a tuple, the top-level statements,
        // the entry point, a local function, extension members and a `file`
        // function.
        for (symbol, name) in [
            (
                "_M8UsersApi9UserStore18Add(UsersApi.User)E",
                "UsersApi.UserStore.Add(UsersApi.User)",
            ),
            ("_M8UsersApi6F(int)E", "UsersApi.F(int)"),
            ("_M8UsersApi15F((int,string))E", "UsersApi.F((int,string))"),
            ("_M8UsersApi3G()E", "UsersApi.G()"),
            ("_M8UsersApi9top-levelE", "UsersApi.top-level"),
            ("_M8UsersApi4MainE", "UsersApi.Main"),
            ("_M8UsersApi9top-level6HelperE", "UsersApi.top-level.Helper"),
            (
                "_M3Std17extension(string)6LengthE",
                "Std.extension(string).Length",
            ),
            (
                "_M8UsersApi18file(src/Tools.mr)11Helper(int)E",
                "UsersApi.file(src/Tools.mr).Helper(int)",
            ),
        ] {
            assert_eq!(shown(symbol).as_deref(), Some(name), "{symbol}");
        }
    }

    #[test]
    fn a_hash_is_read_and_left_out_of_the_name() {
        assert_eq!(
            shown("_M8UsersApi4MainH0123456789abcdefE").as_deref(),
            Some("UsersApi.Main")
        );
    }

    #[test]
    fn a_segment_holds_any_text_that_does_not_start_with_a_digit() {
        assert_eq!(shown("_M2a.3b\u{1}c1xE").as_deref(), Some("a..b\u{1}c.x"));
        assert_eq!(shown("_M5ÜnïE").as_deref(), Some("Ünï"));
        assert_eq!(shown("_M4a123E").as_deref(), Some("a123"));
    }

    #[test]
    fn one_extra_leading_underscore_is_read_as_the_plain_symbol() {
        assert_eq!(
            shown("__M8UsersApi4MainE"),
            shown("_M8UsersApi4MainE"),
            "Mach-O spells every symbol with one more `_`"
        );
        assert!(shown("__M8UsersApi4MainE").is_some());
    }

    #[test]
    fn a_second_extra_underscore_is_not_a_symbol() {
        assert_eq!(shown("___M8UsersApi4MainE"), None);
    }

    #[test]
    fn what_is_not_a_symbol_is_refused() {
        for (case, input) in [
            ("empty", &b""[..]),
            ("the prefix alone", b"_M"),
            ("no segment", b"_ME"),
            ("no end", b"_M3abc"),
            ("no prefix", b"3abcE"),
            ("lower-case prefix", b"_m3abcE"),
            ("an empty segment", b"_M0E"),
            ("an empty segment among others", b"_M3abc0E"),
            ("a leading zero", b"_M03abcE"),
            ("a length past the end", b"_M9abcE"),
            ("a length one past the end", b"_M4abcE"),
            (
                "a length of usize::MAX plus one",
                b"_M18446744073709551616E",
            ),
            (
                "a length of u128 digits",
                b"_M340282366920938463463374607431768211456xE",
            ),
            (
                "many digits with no end",
                b"_M99999999999999999999999999999999999999999999999999",
            ),
            ("bytes that are not UTF-8", b"_M2\xff\xfeE"),
            ("a segment that cuts a character", b"_M1\xc3E"),
            ("a cut character before the next segment", b"_M1\xc31xE"),
            ("a short hash", b"_M3abcH0123456789abcdeE"),
            ("a long hash", b"_M3abcH0123456789abcdef0E"),
            ("an upper-case hash", b"_M3abcH0123456789ABCDEFE"),
            ("a hash with a letter past f", b"_M3abcH0123456789abcdegE"),
            ("a hash and no end", b"_M3abcH0123456789abcdef"),
            ("a segment after the hash", b"_M3abcH0123456789abcdef1xE"),
            ("two hashes", b"_M3abcH0123456789abcdefH0123456789abcdefE"),
            ("a marker with no digits", b"_M3abcHE"),
            ("bytes after the end", b"_M3abcEx"),
            ("two ends", b"_M3abcEE"),
            ("a space", b"_M3abc E"),
            ("a sign in the length", b"_M+3abcE"),
        ] {
            assert_eq!(demangle(input), None, "{case}");
        }
    }

    #[test]
    fn the_printer_needs_no_heap() {
        // `Line` is a buffer on the stack, as the panic path writes into.
        let name = demangle(b"_M8UsersApi4MainE").unwrap();
        let mut line = Line::new();
        write!(line, "{name}").unwrap();
        assert_eq!(line.finish(), b"UsersApi.Main\n");
    }

    /// A reader written another way, to check `demangle` against: it works
    /// on the whole input, counts in 128 bits and builds each segment's
    /// text. The segments, or `None`.
    fn oracle(input: &[u8]) -> Option<Vec<String>> {
        let mut text = input;
        if text.starts_with(b"__M") {
            text = &text[1..];
        }
        let text = text.strip_prefix(b"_M")?;
        let (body, end) = text.split_at(text.len().checked_sub(1)?);
        if end != b"E" {
            return None;
        }
        let mut at = 0;
        let mut names = Vec::new();
        while body.get(at).is_some_and(|byte| byte.is_ascii_digit()) {
            if body[at] == b'0' {
                return None;
            }
            let mut length: u128 = 0;
            while let Some(digit) = body.get(at).filter(|byte| byte.is_ascii_digit()) {
                length = length
                    .checked_mul(10)?
                    .checked_add(u128::from(digit - b'0'))?;
                at += 1;
            }
            let stop = at.checked_add(usize::try_from(length).ok()?)?;
            let name = String::from_utf8(body.get(at..stop)?.to_vec()).ok()?;
            names.push(name);
            at = stop;
        }
        if names.is_empty() {
            return None;
        }
        let tail = &body[at..];
        let hash_ok = tail.is_empty()
            || (tail.len() == 17
                && tail[0] == b'H'
                && tail[1..]
                    .iter()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        hash_ok.then_some(names)
    }

    /// A fixed-seed generator, as `mora-hir`'s `defs.rs` tests use.
    struct Xorshift(u64);

    impl Xorshift {
        fn below(&mut self, bound: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 % u64::try_from(bound).unwrap()).unwrap()
        }
    }

    /// The text of the segments a symbol is built from.
    const POOL: [&str; 9] = [
        "UsersApi",
        "Add(int,string)",
        "top-level",
        "Ünï",
        "a.b",
        "a1",
        "z9",
        "x\u{1}y",
        "日本",
    ];

    /// A valid symbol made of random segments, with an optional hash and an
    /// optional extra underscore.
    fn symbol(random: &mut Xorshift) -> Vec<u8> {
        let mut bytes = Vec::new();
        if random.below(4) == 0 {
            bytes.push(b'_');
        }
        bytes.extend_from_slice(PREFIX.as_bytes());
        for _ in 0..=random.below(4) {
            let segment = POOL[random.below(POOL.len())];
            bytes.extend_from_slice(format!("{}{segment}", segment.len()).as_bytes());
        }
        if random.below(3) == 0 {
            bytes.push(HASH);
            for _ in 0..HASH_DIGITS {
                bytes.push(b"0123456789abcdef"[random.below(16)]);
            }
        }
        bytes.push(END);
        bytes
    }

    /// Every input must give the oracle's answer, and a symbol its names.
    fn agrees(input: &[u8]) {
        let expected = oracle(input).map(|names| names.join("."));
        let found = demangle(input).map(|name| name.to_string());
        assert_eq!(found, expected, "{input:?}");
    }

    #[test]
    fn demangle_agrees_with_an_independent_reader_on_random_input() {
        let mut random = Xorshift(0x9e37_79b9_7f4a_7c15);
        let alphabet: &[u8] = b"_M_EH0123456789abcdefABCDEF()., \xc3\xa9\xff\x80";
        let mut accepted = 0;
        for _ in 0..4000 {
            // Bytes that start like a symbol, so the later checks run.
            let mut input = b"_M".to_vec();
            for _ in 0..random.below(24) {
                input.push(alphabet[random.below(alphabet.len())]);
            }
            agrees(&input);
            // Valid symbols, whole and with one byte changed, cut or added.
            let mut input = symbol(&mut random);
            if oracle(&input).is_some() {
                accepted += 1;
            }
            agrees(&input);
            let at = random.below(input.len());
            let byte = alphabet[random.below(alphabet.len())];
            match random.below(3) {
                0 => input[at] = byte,
                1 => {
                    input.remove(at);
                }
                _ => input.insert(at, byte),
            }
            agrees(&input);
            input.truncate(at);
            agrees(&input);
        }
        assert!(
            accepted > 3000,
            "the generator must reach valid symbols: {accepted}"
        );
    }

    #[test]
    fn demangle_agrees_with_an_independent_reader_on_lengths_at_the_limits() {
        let max = usize::MAX.to_string();
        let past = "18446744073709551616";
        for length in [
            "1",
            "2",
            "3",
            "4",
            "5",
            "99",
            "100",
            "0",
            "00",
            "01",
            "007",
            "4294967295",
            "4294967296",
            &max,
            past,
            "184467440737095516150",
            "99999999999999999999",
        ] {
            for tail in ["", "abc", "abcd", "x"] {
                agrees(format!("_M{length}{tail}E").as_bytes());
                agrees(format!("_M3abc{length}{tail}E").as_bytes());
            }
        }
        assert_eq!(demangle(format!("_M{past}xE").as_bytes()), None);
    }
}
