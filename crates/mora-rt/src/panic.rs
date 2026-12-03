//! Panics (§11.4): the entry points compiled code calls when it must stop.

use std::{fmt, slice};

use mora_rt_core::panic::{Location, Lossy, panic_at, panic_without_location};
use mora_rt_core::string::MoraString;

/// The exit code of a panic (§11.4, D-26).
pub const PANIC_EXIT_CODE: i32 = 101;

/// The operation of an overflow panic. Generated code passes it as a
/// `u32`, so the values are part of the interface.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowOp {
    /// `+`.
    Add = 0,
    /// `-`.
    Sub = 1,
    /// `*`.
    Mul = 2,
    /// `/`, of the minimum of a signed type by -1.
    Div = 3,
    /// `%`, of the minimum of a signed type by -1.
    Rem = 4,
    /// Unary `-`.
    Neg = 5,
}

/// Each operation with the operator it prints.
const OPERATIONS: [(OverflowOp, &str); 6] = [
    (OverflowOp::Add, "+"),
    (OverflowOp::Sub, "-"),
    (OverflowOp::Mul, "*"),
    (OverflowOp::Div, "/"),
    (OverflowOp::Rem, "%"),
    (OverflowOp::Neg, "-"),
];

/// The message of an overflow of the operation `op` (an [`OverflowOp`]),
/// the text constant evaluation reports too. Each operand arrives
/// extended to 64 bits, and prints as an `i64` when `signed` and as a `u64`
/// otherwise. Formatted with no heap, so that it prints when memory has run
/// out.
#[derive(Clone, Copy, Debug)]
pub struct Overflow {
    /// The operation, an [`OverflowOp`] as generated code passes it.
    pub op: u32,
    /// Whether the operands are signed.
    pub signed: bool,
    /// The left operand, or the only one.
    pub left: u64,
    /// The right operand; unused for a negation.
    pub right: u64,
}

/// An operand of an [`Overflow`], extended to 64 bits.
struct Operand {
    /// The bits.
    bits: u64,
    /// Whether they print as an `i64`.
    signed: bool,
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.signed {
            write!(f, "{}", self.bits as i64)
        } else {
            write!(f, "{}", self.bits)
        }
    }
}

impl fmt::Display for Overflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let operand = |bits| Operand {
            bits,
            signed: self.signed,
        };
        let (left, right) = (operand(self.left), operand(self.right));
        let symbol = match OPERATIONS
            .iter()
            .find(|(known, _)| *known as u32 == self.op)
        {
            Some((OverflowOp::Neg, _)) => return write!(f, "arithmetic overflow: -({left})"),
            Some((_, symbol)) => symbol,
            None => "?",
        };
        write!(f, "arithmetic overflow: {left} {symbol} {right}")
    }
}

/// The `len` bytes at `ptr`.
///
/// # Safety
///
/// `ptr` points to `len` readable bytes, or `len` is 0.
pub(crate) unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: the caller guarantees `len` readable bytes at `ptr`.
    unsafe { slice::from_raw_parts(ptr, len) }
}

/// Panics with `message` at `file:line:column`, or with no location when
/// `file` is empty (§11.4).
fn raise(file: &[u8], line: u32, column: u32, message: fmt::Arguments<'_>) -> ! {
    if file.is_empty() {
        panic_without_location(message)
    }
    panic_at(Location { file, line, column }, message)
}

/// Panics with `message` at the source location `file:line:column`; an
/// empty `file` means none. An invalid sequence in either prints as U+FFFD.
///
/// # Safety
///
/// `file` points to `file_len` readable bytes and `message` to
/// `message_len` readable bytes, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_panic(
    file: *const u8,
    file_len: usize,
    line: u32,
    column: u32,
    message: *const u8,
    message_len: usize,
) -> ! {
    // SAFETY: the caller upholds the pointers and lengths.
    let (file, message) = unsafe { (bytes(file, file_len), bytes(message, message_len)) };
    raise(file, line, column, format_args!("{}", Lossy(message)))
}

/// Panics with the overflow of the operation `op`, an [`OverflowOp`], on the
/// operands `left` and `right` extended to 64 bits, which are signed when
/// `signed` is not 0.
///
/// # Safety
///
/// `file` points to `file_len` readable bytes, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_panic_overflow(
    file: *const u8,
    file_len: usize,
    line: u32,
    column: u32,
    op: u32,
    signed: u32,
    left: u64,
    right: u64,
) -> ! {
    // SAFETY: the caller upholds the pointer and length.
    let file = unsafe { bytes(file, file_len) };
    let overflow = Overflow {
        op,
        signed: signed != 0,
        left,
        right,
    };
    raise(file, line, column, format_args!("{overflow}"))
}

/// `panic(message)` of `Std` (§11.4): panics with the text of the string
/// at `message`, at the source location of the call, which the compiler
/// passes first.
///
/// # Safety
///
/// `file` points to `file_len` readable bytes, or the length is 0, and
/// `message` points to a string that is inline or has a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_panic_message(
    file: *const u8,
    file_len: usize,
    line: u32,
    column: u32,
    message: *const MoraString,
) -> ! {
    // SAFETY: the caller upholds the pointer, the length and the string.
    let (file, message) = unsafe { (bytes(file, file_len), (*message).as_bytes()) };
    raise(file, line, column, format_args!("{}", Lossy(message)))
}

/// `Unreachable()` of `Std` (§11.4): panics with `entered unreachable code`
/// at the source location of the call.
///
/// # Safety
///
/// `file` points to `file_len` readable bytes, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_panic_unreachable(
    file: *const u8,
    file_len: usize,
    line: u32,
    column: u32,
) -> ! {
    // SAFETY: the caller upholds the pointer and length.
    let file = unsafe { bytes(file, file_len) };
    raise(file, line, column, format_args!("entered unreachable code"))
}

/// `Todo()` of `Std` (§11.4): panics with `not yet implemented` at the
/// source location of the call.
///
/// # Safety
///
/// `file` points to `file_len` readable bytes, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_panic_todo(
    file: *const u8,
    file_len: usize,
    line: u32,
    column: u32,
) -> ! {
    // SAFETY: the caller upholds the pointer and length.
    let file = unsafe { bytes(file, file_len) };
    raise(file, line, column, format_args!("not yet implemented"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEBUG;
    use crate::test_util::{
        aborts_silently, child, child_with_one_stream, only_in_child, panic_text, panics_with,
    };

    #[test]
    fn overflow_messages_print_unsigned_and_64_bit_operands() {
        let message = |op: OverflowOp, signed, left, right| {
            Overflow {
                op: op as u32,
                signed,
                left,
                right,
            }
            .to_string()
        };
        assert_eq!(
            message(OverflowOp::Add, true, 2147483647, 1),
            "arithmetic overflow: 2147483647 + 1"
        );
        assert_eq!(
            message(OverflowOp::Add, false, u64::MAX, 1),
            "arithmetic overflow: 18446744073709551615 + 1"
        );
        assert_eq!(
            message(OverflowOp::Sub, true, (-3i64) as u64, 4),
            "arithmetic overflow: -3 - 4"
        );
        assert_eq!(
            message(OverflowOp::Mul, true, 5, (-6i64) as u64),
            "arithmetic overflow: 5 * -6"
        );
        assert_eq!(
            message(
                OverflowOp::Div,
                true,
                (-2147483648i64) as u64,
                (-1i64) as u64
            ),
            "arithmetic overflow: -2147483648 / -1"
        );
        assert_eq!(
            message(OverflowOp::Rem, false, 7, 0),
            "arithmetic overflow: 7 % 0"
        );
        assert_eq!(
            message(OverflowOp::Neg, true, (-2147483648i64) as u64, 0),
            "arithmetic overflow: -(-2147483648)"
        );
        let unknown = Overflow {
            op: 99,
            signed: true,
            left: 1,
            right: 2,
        };
        assert_eq!(unknown.to_string(), "arithmetic overflow: 1 ? 2");
    }

    #[test]
    fn a_panic_flushes_stdout_and_exits_with_101() {
        let out = child("panic::tests::child_panics");
        assert_eq!(out.status.code(), Some(101));
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic at src/Program.mr:3:9: boom\n"
        );
        assert!(String::from_utf8_lossy(&out.stdout).ends_with("before"));
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics() {
        only_in_child(|| {
            // No newline: only a flush gets the text out of the buffer.
            print!("before");
            let (file, message) = ("src/Program.mr", "boom");
            // SAFETY: both pointers and lengths come from live string slices.
            unsafe {
                mora_rt_panic(
                    file.as_ptr(),
                    file.len(),
                    3,
                    9,
                    message.as_ptr(),
                    message.len(),
                )
            }
        });
    }

    #[test]
    fn a_panic_without_a_location_prints_only_the_message() {
        panics_with("panic::tests::child_panics_without_location", "boom");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_without_location() {
        only_in_child(|| {
            let message = "boom";
            // SAFETY: the message pointer and length come from a live slice;
            // a file of length 0 is not read.
            unsafe { mora_rt_panic(std::ptr::null(), 0, 0, 0, message.as_ptr(), message.len()) }
        });
    }

    #[test]
    fn an_overflow_panic_formats_its_operands() {
        let out = child("panic::tests::child_overflows");
        assert_eq!(out.status.code(), Some(101));
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic at a.mr:1:2: arithmetic overflow: 2147483647 + 1\n"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_overflows() {
        only_in_child(|| {
            let file = "a.mr";
            // SAFETY: the file pointer and length come from a live slice.
            unsafe {
                mora_rt_panic_overflow(
                    file.as_ptr(),
                    file.len(),
                    1,
                    2,
                    OverflowOp::Add as u32,
                    1,
                    2147483647,
                    1,
                )
            }
        });
    }

    #[test]
    fn an_overflow_panic_prints_signed_and_unsigned_operands() {
        let out = child("panic::tests::child_overflows_signed");
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic at a.mr:1:2: arithmetic overflow: -1 - 5\n"
        );
        let out = child("panic::tests::child_overflows_unsigned");
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic at a.mr:1:2: arithmetic overflow: 18446744073709551615 - 5\n"
        );
    }

    /// Overflows a subtraction of `-1` as 64 bits and 5, in the signedness
    /// `signed`.
    fn overflow_minus_one(signed: u32) -> ! {
        let file = "a.mr";
        // SAFETY: the file pointer and length come from a live slice.
        unsafe {
            mora_rt_panic_overflow(
                file.as_ptr(),
                file.len(),
                1,
                2,
                OverflowOp::Sub as u32,
                signed,
                u64::MAX,
                5,
            )
        }
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_overflows_signed() {
        only_in_child(|| overflow_minus_one(1));
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_overflows_unsigned() {
        only_in_child(|| overflow_minus_one(0));
    }

    #[test]
    fn panic_entries_of_std_print_their_message_at_the_call() {
        for (test, message) in [
            ("panic::tests::child_panics_with_a_message", "boom é"),
            (
                "panic::tests::child_reaches_unreachable_code",
                "entered unreachable code",
            ),
            ("panic::tests::child_reaches_a_todo", "not yet implemented"),
        ] {
            let out = child(test);
            assert_eq!(out.status.code(), Some(101), "{test}");
            assert_eq!(
                panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
                format!("panic at f.mr:1:2: {message}\n"),
                "{test}"
            );
        }
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_with_a_message() {
        only_in_child(|| {
            let (file, message) = ("f.mr", crate::string::new_string("boom é".as_bytes()));
            // SAFETY: the file pointer and length come from a live slice, and
            // the message is a live string.
            unsafe { mora_rt_panic_message(file.as_ptr(), file.len(), 1, 2, &message) }
        });
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_reaches_unreachable_code() {
        only_in_child(|| {
            let file = "f.mr";
            // SAFETY: the file pointer and length come from a live slice.
            unsafe { mora_rt_panic_unreachable(file.as_ptr(), file.len(), 1, 2) }
        });
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_reaches_a_todo() {
        only_in_child(|| {
            let file = "f.mr";
            // SAFETY: the file pointer and length come from a live slice.
            unsafe { mora_rt_panic_todo(file.as_ptr(), file.len(), 1, 2) }
        });
    }

    /// A message longer than the buffer a panic is formatted in.
    fn long_message() -> String {
        (0..1000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect()
    }

    #[test]
    fn a_long_panic_prints_whole_after_the_output_before_it() {
        let (status, written) = child_with_one_stream("panic::tests::child_panics_at_length");
        assert_eq!(status.code(), Some(101));
        let expected = format!("before\u{20ac}panic at a.mr:1:2: {}\n", long_message());
        assert!(
            panic_text(&written, DEBUG).ends_with(&expected),
            "{written}"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_at_length() {
        only_in_child(|| {
            // No newline: only a flush gets the text out of the buffer.
            print!("before\u{20ac}");
            let (file, message) = ("a.mr", long_message());
            // SAFETY: both pointers and lengths come from live strings.
            unsafe {
                mora_rt_panic(
                    file.as_ptr(),
                    file.len(),
                    1,
                    2,
                    message.as_ptr(),
                    message.len(),
                )
            }
        });
    }

    /// Panics again when it is printed.
    struct PanicsAgain;

    impl std::fmt::Display for PanicsAgain {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            mora_rt_core::panic::panic_without_location(format_args!("second"))
        }
    }

    #[test]
    fn a_second_panic_while_the_first_is_printed_aborts_at_once() {
        aborts_silently("panic::tests::child_panics_twice");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_twice() {
        only_in_child(|| {
            mora_rt_core::panic::panic_without_location(format_args!("first {PanicsAgain}"))
        });
    }
}
