//! Text formatted on the stack, with no heap: the runtime writes its panics
//! (§11.4) and its internal errors (§10.11) this way, since either may
//! happen when memory has run out or inside the allocator.

use core::fmt;

/// The bytes of a [`Line`], its newline included.
pub const LINE_BYTES: usize = 256;

/// What ends a [`Line`] whose text did not fit, in place of the newline.
pub const CUT: &str = "...\n";

/// The bytes of text a [`Line`] holds, which leaves room for [`CUT`].
pub const LINE_TEXT: usize = LINE_BYTES - CUT.len();

/// A line of text formatted into a fixed buffer, with no heap. Text that
/// does not fit is cut between two characters, and nothing is added after
/// the cut. An internal error is one such line, written at once, so that no
/// other output lands inside it.
pub struct Line {
    /// The text, then room for [`CUT`].
    bytes: [u8; LINE_BYTES],
    /// The bytes of text written.
    len: usize,
    /// Whether some text did not fit.
    cut: bool,
}

impl Line {
    /// An empty line.
    pub const fn new() -> Self {
        Self {
            bytes: [0; LINE_BYTES],
            len: 0,
            cut: false,
        }
    }

    /// The text, ended by a newline, or by [`CUT`] when some text did not
    /// fit.
    pub fn finish(&mut self) -> &[u8] {
        let end: &[u8] = if self.cut { CUT.as_bytes() } else { b"\n" };
        let len = self.len + end.len();
        self.bytes[self.len..len].copy_from_slice(end);
        &self.bytes[..len]
    }
}

impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Write for Line {
    /// Adds what fits of `text`; an error once some of it does not, which
    /// stops the formatting.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.cut {
            return Err(fmt::Error);
        }
        let room = LINE_TEXT - self.len;
        let fits = text.floor_char_boundary(room);
        self.bytes[self.len..self.len + fits].copy_from_slice(&text.as_bytes()[..fits]);
        self.len += fits;
        self.cut = fits < text.len();
        if self.cut { Err(fmt::Error) } else { Ok(()) }
    }
}

/// Text of any length formatted through the buffer of a [`Line`], with no
/// heap: each time the buffer is full and more text comes, `write` takes
/// the whole buffer, and [`rest`](Self::rest) gives what is left at the
/// end. Nothing is cut, so a panic prints its whole message (§11.4).
pub struct Stream<W: FnMut(&[u8])> {
    /// The buffer; its `cut` is never set.
    line: Line,
    /// Takes each full buffer.
    write: W,
}

impl<W: FnMut(&[u8])> Stream<W> {
    /// An empty stream whose full buffers go to `write`.
    pub const fn new(write: W) -> Self {
        Self {
            line: Line::new(),
            write,
        }
    }

    /// The text not yet given to `write`: empty only when no text came at
    /// all.
    pub fn rest(&self) -> &[u8] {
        &self.line.bytes[..self.line.len]
    }
}

impl<W: FnMut(&[u8])> fmt::Write for Stream<W> {
    /// Adds `text`, handing the buffer to `write` each time it is full and
    /// more of `text` is left. The bytes of a character may be split
    /// between two writes, which go to the stream one after the other.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut text = text.as_bytes();
        loop {
            let taken = text.len().min(LINE_BYTES - self.line.len);
            self.line.bytes[self.line.len..self.line.len + taken].copy_from_slice(&text[..taken]);
            self.line.len += taken;
            text = &text[taken..];
            if text.is_empty() {
                return Ok(());
            }
            // Text is left only when it filled the buffer.
            (self.write)(&self.line.bytes);
            self.line.len = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::fmt::Write;
    use std::format;
    use std::string::String;
    use std::vec::Vec;

    use super::*;

    /// The text of `line` once finished.
    fn finished(mut line: Line) -> String {
        String::from_utf8(line.finish().to_vec()).unwrap()
    }

    #[test]
    fn a_line_that_fits_ends_with_a_newline() {
        let mut line = Line::new();
        write!(line, "misused {} times", 3).unwrap();
        assert_eq!(finished(line), "misused 3 times\n");
    }

    #[test]
    fn a_default_line_is_empty() {
        assert_eq!(finished(Line::default()), "\n");
    }

    #[test]
    fn a_line_that_fills_the_buffer_exactly_is_not_cut() {
        let text = "x".repeat(LINE_TEXT);
        let mut line = Line::new();
        line.write_str(&text).unwrap();
        assert_eq!(finished(line), format!("{text}\n"));
    }

    #[test]
    fn a_line_too_long_is_cut_and_marked() {
        let mut line = Line::new();
        assert!(line.write_str(&"x".repeat(LINE_TEXT + 1)).is_err());
        assert_eq!(finished(line), format!("{}{CUT}", "x".repeat(LINE_TEXT)));
    }

    #[test]
    fn a_cut_line_fills_the_whole_buffer() {
        // Counted from the buffer, not from `LINE_TEXT`: the text runs up to
        // the room `CUT` needs at the end, and no further.
        let mut line = Line::new();
        assert!(line.write_str(&"x".repeat(LINE_BYTES + 1)).is_err());
        assert_eq!(
            finished(line),
            format!("{}{CUT}", "x".repeat(LINE_BYTES - CUT.len()))
        );
    }

    #[test]
    fn nothing_is_added_to_a_line_once_it_is_cut() {
        let mut line = Line::new();
        let _ = line.write_str(&"x".repeat(LINE_TEXT - 2));
        assert!(line.write_str("yyy").is_err());
        assert!(line.write_str("z").is_err());
        assert_eq!(
            finished(line),
            format!("{}yy{CUT}", "x".repeat(LINE_TEXT - 2))
        );
    }

    #[test]
    fn a_line_is_cut_between_characters() {
        // A three-byte character that would straddle the end of the room.
        let mut line = Line::new();
        let _ = line.write_str(&"x".repeat(LINE_TEXT - 2));
        assert!(line.write_str("\u{20ac}").is_err());
        // The two bytes left would hold this, but the line is cut.
        assert!(line.write_str("z").is_err());
        assert_eq!(
            finished(line),
            format!("{}{CUT}", "x".repeat(LINE_TEXT - 2))
        );
    }

    /// The writes a [`Stream`] made for `parts`, written one after the
    /// other, then its rest.
    fn streamed(parts: &[&str]) -> (Vec<Vec<u8>>, Vec<u8>) {
        let mut writes = Vec::new();
        let mut stream = Stream::new(|full: &[u8]| writes.push(full.to_vec()));
        for part in parts {
            stream.write_str(part).unwrap();
        }
        let rest = stream.rest().to_vec();
        (writes, rest)
    }

    #[test]
    fn a_stream_that_fits_the_buffer_writes_nothing_before_its_rest() {
        assert_eq!(
            streamed(&["panic: ", "boom\n"]),
            (Vec::new(), b"panic: boom\n".to_vec())
        );
        assert_eq!(streamed(&[]), (Vec::new(), Vec::new()));
        let full = "x".repeat(LINE_BYTES);
        assert_eq!(streamed(&[&full]), (Vec::new(), full.into_bytes()));
    }

    #[test]
    fn a_long_stream_writes_whole_buffers_and_keeps_every_byte() {
        let text: String = (0..1000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let (writes, rest) = streamed(&["panic: ", &text, "\n"]);
        assert_eq!(writes.len(), 1007 / LINE_BYTES);
        assert!(writes.iter().all(|write| write.len() == LINE_BYTES));
        let all: Vec<u8> = writes
            .concat()
            .into_iter()
            .chain(rest.iter().copied())
            .collect();
        assert_eq!(all, format!("panic: {text}\n").into_bytes());
        assert_eq!(rest.len(), 1008 - writes.len() * LINE_BYTES);
    }

    #[test]
    fn a_stream_one_byte_over_the_buffer_writes_it_once() {
        let text = "y".repeat(LINE_BYTES + 1);
        let (writes, rest) = streamed(&[&text]);
        assert_eq!(writes, [text.as_bytes()[..LINE_BYTES].to_vec()]);
        assert_eq!(rest, b"y");
    }

    #[test]
    fn a_stream_may_split_a_character_between_writes() {
        let text = format!("{}\u{20ac}", "x".repeat(LINE_BYTES - 1));
        let (writes, rest) = streamed(&[&text]);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0][LINE_BYTES - 1], 0xE2);
        assert_eq!(rest, [0x82, 0xAC]);
    }
}
