//! Formatting (§7.13, §13.4): the entry points `Std`'s `Formatter` calls to
//! build the text of an interpolated string, or of a line to print, in a
//! buffer the runtime keeps for the thread and reuses, so that a whole
//! interpolated string allocates once, its result.
//!
//! Each thread keeps a stack of buffers. [`mora_rt_format_begin`] takes the
//! next one and returns its handle, its depth in the stack; the writes add
//! text to it; [`mora_rt_format_end`] or [`mora_rt_format_print`] gives the
//! text out and frees the buffer for the next `begin` at that depth. A
//! buffer reserves at most 4 KiB when it begins and keeps at most 4 KiB
//! once it ends: one that grew past that for a long text is shrunk back,
//! so a thread never holds a large buffer after one long line. A
//! second level serves a type's `Format` that formats another value while
//! the caller's buffer is open. Only the innermost buffer may be used: a
//! handle that is not the top of the stack, or a stack with none begun, is
//! a compiler bug and an internal error (§10.11).

use std::cell::RefCell;
use std::fmt;

use mora_rt_core::format;
use mora_rt_core::string::MoraString;

use crate::output::{write_stdout, write_stdout_line};
use crate::pal::misuse;
use crate::string::new_string;

/// The most bytes a buffer reserves when it begins, and keeps once it
/// ends: a longer text grows its buffer as it is written, and the buffer
/// is shrunk back to this capacity when it ends.
const BUFFER_BYTES: usize = 4096;

/// The buffers of one thread: those below `depth` are begun, the others
/// are kept to be reused.
struct Stack {
    /// Every buffer the thread has used, by depth.
    buffers: Vec<Vec<u8>>,
    /// The buffers begun and not yet ended.
    depth: usize,
}

std::thread_local! {
    /// The calling thread's buffers.
    static STACK: RefCell<Stack> = const {
        RefCell::new(Stack {
            buffers: Vec::new(),
            depth: 0,
        })
    };
}

/// A buffer as a sink for `core::fmt`; writing to it never fails.
struct Sink<'a>(&'a mut Vec<u8>);

impl fmt::Write for Sink<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}

/// The body of [`mora_rt_format_begin`].
fn begin(capacity: isize) -> isize {
    STACK.with_borrow_mut(|stack| {
        let depth = stack.depth;
        if stack.buffers.len() == depth {
            stack.buffers.push(Vec::new());
        }
        let buffer = &mut stack.buffers[depth];
        buffer.clear();
        buffer.reserve(usize::try_from(capacity).unwrap_or(0).min(BUFFER_BYTES));
        stack.depth += 1;
        // A stack deeper than `isize::MAX` buffers cannot be allocated.
        depth as isize
    })
}

/// The depth of the buffer `handle` in `stack`, which is the innermost one
/// begun; any other handle is an internal error, reported as an attempt to
/// do `what` with it.
fn top(stack: &Stack, handle: isize, what: &str) -> usize {
    let depth = stack.depth;
    let top = depth
        .checked_sub(1)
        .filter(|top| usize::try_from(handle) == Ok(*top));
    let Some(top) = top else {
        misuse(format_args!(
            "{what} formatter {handle} while {depth} are begun"
        ))
    };
    top
}

/// Adds to the buffer `handle`, the innermost one, what `add` adds.
fn add<R>(handle: isize, add: impl FnOnce(&mut Vec<u8>) -> R) -> R {
    STACK.with_borrow_mut(|stack| {
        let top = top(stack, handle, "wrote to");
        add(&mut stack.buffers[top])
    })
}

/// Ends the buffer `handle`, the innermost one, giving its text to `take`,
/// then shrinks it to [`BUFFER_BYTES`] when it grew past them; `what` names
/// the attempt in the internal error of any other handle.
fn end<R>(handle: isize, what: &str, take: impl FnOnce(&[u8]) -> R) -> R {
    STACK.with_borrow_mut(|stack| {
        let top = top(stack, handle, what);
        stack.depth = top;
        let buffer = &mut stack.buffers[top];
        let taken = take(buffer);
        if buffer.capacity() > BUFFER_BYTES {
            buffer.clear();
            buffer.shrink_to(BUFFER_BYTES);
        }
        taken
    })
}

/// Adds what `write` writes to the buffer `handle`.
fn write(handle: isize, write: impl FnOnce(&mut Sink<'_>) -> fmt::Result) {
    // Writing to a buffer never fails.
    let _ = add(handle, |buffer| write(&mut Sink(buffer)));
}

/// Begins formatting into the thread's next buffer, which reserves
/// `capacity` bytes, the length of the literal parts, up to 4 KiB; a
/// negative capacity is 0. Returns the buffer's handle.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_begin(capacity: isize) -> isize {
    begin(capacity)
}

/// Adds the text of `value` to the buffer `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_i64(handle: isize, value: i64) {
    write(handle, |sink| format::write_i64(sink, value));
}

/// Adds the text of `value` to the buffer `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_u64(handle: isize, value: u64) {
    write(handle, |sink| format::write_u64(sink, value));
}

/// Adds the text of the `float` `value` to the buffer `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_f32(handle: isize, value: f32) {
    write(handle, |sink| format::write_f32(sink, value));
}

/// Adds the text of the `double` `value` to the buffer `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_f64(handle: isize, value: f64) {
    write(handle, |sink| format::write_f64(sink, value));
}

/// Adds the `char` of the code point `value`, in UTF-8, to the buffer
/// `handle`; a value that is not a Unicode scalar value adds U+FFFD.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_char(handle: isize, value: i32) {
    // A negative value is above U+10FFFF once read as unsigned.
    write(handle, |sink| format::write_char(sink, value as u32));
}

/// Adds the text of the string at `s` to the buffer `handle`.
///
/// # Safety
///
/// `s` points to a string that is inline or has a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_format_string(handle: isize, s: *const MoraString) {
    // SAFETY: the caller guarantees the string and its object.
    let bytes = unsafe { (*s).as_bytes() };
    add(handle, |buffer| buffer.extend_from_slice(bytes));
}

/// Writes to `out` the string of the text in the buffer `handle`, and ends
/// it.
///
/// # Safety
///
/// `out` is valid for a write of a string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_format_end(handle: isize, out: *mut MoraString) {
    let string = end(handle, "ended", new_string);
    // SAFETY: the caller guarantees `out` is valid for a write.
    unsafe { out.write(string) };
}

/// Writes the text in the buffer `handle` to stdout, followed by a newline
/// when `line` is not 0, with no other thread's output between them, and
/// ends it.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_format_print(handle: isize, line: i32) {
    let print = if line == 0 {
        write_stdout
    } else {
        write_stdout_line
    };
    end(handle, "printed", print);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{aborts_with, child, last_allocation, only_in_child};

    /// The text of `string`.
    fn text(string: &MoraString) -> String {
        // SAFETY: a built string is alive.
        String::from_utf8(unsafe { string.as_bytes() }.to_vec()).unwrap()
    }

    /// Ends the buffer `handle` into a string.
    fn finish(handle: isize) -> MoraString {
        let mut out = MoraString::EMPTY;
        // SAFETY: `out` is a string to write.
        unsafe { mora_rt_format_end(handle, &mut out) };
        out
    }

    /// Adds `bytes` to the buffer `handle` as a string part.
    fn part(handle: isize, bytes: &[u8]) {
        let string = new_string(bytes);
        // SAFETY: `string` was just built.
        unsafe { mora_rt_format_string(handle, &string) };
    }

    #[test]
    fn a_short_text_ends_as_an_inline_string() {
        let handle = mora_rt_format_begin(4);
        part(handle, b"n=");
        mora_rt_format_i64(handle, -42);
        mora_rt_format_char(handle, 'é' as i32);
        let string = finish(handle);
        assert!(string.is_inline());
        assert_eq!(text(&string), "n=-42é");
    }

    #[test]
    fn a_long_text_ends_as_a_heap_string() {
        let handle = mora_rt_format_begin(16);
        part(handle, b"max ");
        mora_rt_format_u64(handle, u64::MAX);
        part(handle, b", ");
        mora_rt_format_f64(handle, 0.1 + 0.2);
        part(handle, b", ");
        mora_rt_format_f32(handle, 0.1);
        mora_rt_format_char(handle, 0xD800);
        let string = finish(handle);
        assert!(!string.is_inline());
        assert_eq!(
            text(&string),
            "max 18446744073709551615, 0.30000000000000004, 0.1\u{FFFD}"
        );
    }

    #[test]
    fn exactly_fifteen_bytes_stay_inline_and_sixteen_go_to_the_heap() {
        let fifteen = mora_rt_format_begin(0);
        part(fifteen, &[b'a'; 15]);
        let fifteen = finish(fifteen);
        assert!(fifteen.is_inline());
        assert_eq!(fifteen.len(), 15);
        let sixteen = mora_rt_format_begin(0);
        part(sixteen, &[b'a'; 15]);
        mora_rt_format_i64(sixteen, 1);
        let sixteen = finish(sixteen);
        assert!(!sixteen.is_inline());
        assert_eq!(text(&sixteen), format!("{}1", "a".repeat(15)));
    }

    #[test]
    fn an_empty_buffer_ends_as_the_empty_string() {
        let string = finish(mora_rt_format_begin(0));
        assert_eq!(string.raw(), MoraString::EMPTY.raw());
    }

    #[test]
    fn a_buffer_begun_inside_another_is_the_next_level() {
        let outer = mora_rt_format_begin(8);
        part(outer, b"outer ");
        let inner = mora_rt_format_begin(8);
        assert_eq!((outer, inner), (0, 1));
        part(inner, b"inner ");
        mora_rt_format_i64(inner, 2);
        assert_eq!(text(&finish(inner)), "inner 2");
        mora_rt_format_i64(outer, 1);
        assert_eq!(text(&finish(outer)), "outer 1");
        // Both levels are free again, and a reused buffer starts empty.
        let again = mora_rt_format_begin(0);
        assert_eq!(again, 0);
        assert_eq!(text(&finish(again)), "");
    }

    #[test]
    fn the_reserved_capacity_is_capped_at_4_kib() {
        std::thread::spawn(|| {
            let handle = mora_rt_format_begin(isize::MAX);
            assert_eq!(last_allocation(), (4096, 1));
            finish(handle);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_negative_capacity_reserves_nothing() {
        std::thread::spawn(|| {
            let handle = mora_rt_format_begin(-3);
            // The last block taken is the stack's, not a buffer's.
            assert_eq!(last_allocation().1, align_of::<Vec<u8>>());
            assert_eq!(text(&finish(handle)), "");
        })
        .join()
        .unwrap();
    }

    /// The capacity of the thread's buffer at `depth`.
    fn kept_capacity(depth: usize) -> usize {
        STACK.with_borrow(|stack| stack.buffers[depth].capacity())
    }

    #[test]
    fn a_buffer_grown_past_the_limit_is_shrunk_when_it_ends() {
        std::thread::spawn(|| {
            let handle = mora_rt_format_begin(0);
            part(handle, &[b'a'; 3 * 4096]);
            assert!(kept_capacity(0) >= 3 * 4096);
            assert_eq!(finish(handle).len(), 3 * 4096);
            assert!(kept_capacity(0) <= 4096, "{}", kept_capacity(0));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_buffer_grown_past_the_limit_is_shrunk_when_it_is_printed() {
        let out = child("format::tests::child_prints_a_long_line");
        assert!(out.status.success(), "{}", out.status);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains(&format!("{}\n", "a".repeat(3 * 4096))));
        assert!(stdout.contains("kept: small"), "{stdout}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_prints_a_long_line() {
        only_in_child(|| {
            let handle = mora_rt_format_begin(0);
            part(handle, &[b'a'; 3 * 4096]);
            mora_rt_format_print(handle, 1);
            let kept = if kept_capacity(0) <= 4096 {
                "small"
            } else {
                "large"
            };
            println!("kept: {kept}");
        });
    }

    #[test]
    fn a_small_buffer_is_reused_without_reallocating() {
        std::thread::spawn(|| {
            let handle = mora_rt_format_begin(64);
            part(handle, &[b'a'; 40]);
            let first = STACK.with_borrow(|stack| stack.buffers[0].as_ptr());
            finish(handle);
            let again = mora_rt_format_begin(64);
            part(again, &[b'b'; 60]);
            let second = STACK.with_borrow(|stack| stack.buffers[0].as_ptr());
            assert_eq!(first, second);
            assert_eq!(text(&finish(again)), "b".repeat(60));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn ending_a_buffer_that_is_not_the_innermost_is_an_internal_error() {
        aborts_with(
            "format::tests::child_ends_the_outer_buffer_first",
            "internal error: ended formatter 0 while 2 are begun",
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_ends_the_outer_buffer_first() {
        only_in_child(|| {
            let outer = mora_rt_format_begin(0);
            mora_rt_format_begin(0);
            finish(outer);
        });
    }

    #[test]
    fn writing_with_no_buffer_begun_is_an_internal_error() {
        aborts_with(
            "format::tests::child_writes_with_none_begun",
            "internal error: wrote to formatter 0 while 0 are begun",
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_writes_with_none_begun() {
        only_in_child(|| mora_rt_format_i64(0, 1));
    }

    #[test]
    fn printing_a_buffer_that_is_not_the_innermost_is_an_internal_error() {
        aborts_with(
            "format::tests::child_prints_a_handle_past_the_top",
            "internal error: printed formatter 1 while 1 are begun",
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_prints_a_handle_past_the_top() {
        only_in_child(|| {
            mora_rt_format_begin(0);
            mora_rt_format_print(1, 1);
        });
    }

    #[test]
    fn print_writes_a_line_or_text_to_stdout() {
        let out = child("format::tests::child_prints");
        assert!(out.status.success(), "{}", out.status);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("x = 3\ntail.\n"), "{stdout}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_prints() {
        only_in_child(|| {
            let line = mora_rt_format_begin(0);
            part(line, b"x = ");
            mora_rt_format_i64(line, 3);
            mora_rt_format_print(line, 1);
            let text = mora_rt_format_begin(0);
            part(text, b"tail");
            mora_rt_format_print(text, 0);
            let rest = mora_rt_format_begin(0);
            part(rest, b".");
            mora_rt_format_print(rest, 1);
        });
    }

    /// The lines each thread of [`child_prints_lines_from_two_threads`]
    /// writes: enough that a newline written apart from its text lands
    /// after the other thread's text in nearly every run.
    const LINES_PER_THREAD: usize = 20_000;

    #[test]
    fn lines_printed_from_two_threads_never_mix() {
        let out = child("format::tests::child_prints_lines_from_two_threads");
        assert!(out.status.success(), "{}", out.status);
        let stdout = String::from_utf8_lossy(&out.stdout);
        // The test harness writes its own lines too, and the first of the
        // child's lines lands after its `test <name> ... `. A newline
        // written apart from its text leaves one line with both threads'
        // text, which ends with only one of them.
        let count = |text| stdout.lines().filter(|l| l.ends_with(text)).count();
        assert_eq!(
            (count("111111"), count("222222")),
            (LINES_PER_THREAD, LINES_PER_THREAD)
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_prints_lines_from_two_threads() {
        only_in_child(|| {
            let lines = |v| {
                move || {
                    (0..LINES_PER_THREAD).for_each(|_| {
                        let handle = mora_rt_format_begin(0);
                        mora_rt_format_i64(handle, v);
                        mora_rt_format_print(handle, 1);
                    })
                }
            };
            let other = std::thread::spawn(lines(222_222));
            lines(111_111)();
            other.join().unwrap();
        });
    }
}
