//! Helpers shared by the tests of this crate: a test whose entry point ends
//! the process, as a panic does, or writes to stdout, runs in a child
//! process that re-executes the test binary. The test binary's allocator
//! records the layout of the last block each thread asked for, the last
//! block it resized and the last block it freed, and aborts the process when
//! a thread that forbade allocating asks for memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::panic::PANIC_EXIT_CODE;
use crate::{DEBUG, block_prefix};

mod abort_status;

use abort_status::aborted;

std::thread_local! {
    /// The size and alignment of the last block this thread asked the
    /// allocator for.
    static LAST_ALLOCATION: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    /// The address, old size and alignment of the last block this thread
    /// resized.
    static LAST_RESIZE: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
    /// The address, size and alignment of the last block this thread freed.
    static LAST_FREE: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
    /// Whether this thread forbade allocating, see [`forbid_allocation`].
    static FORBIDDEN: Cell<bool> = const { Cell::new(false) };
}

/// Aborts the process when the calling thread forbade allocating.
fn check_allowed() {
    if FORBIDDEN.try_with(Cell::get).unwrap_or(false) {
        std::process::abort();
    }
}

/// Makes every later request for memory from this thread abort the process,
/// for the tests of the paths that must not allocate. An abort ends the
/// process before any output a test expects.
pub(crate) fn forbid_allocation() {
    FORBIDDEN.set(true);
}

/// The system allocator, recording the layout of each block it hands out,
/// the old layout of each block it resizes and of each block it takes back,
/// and refusing a thread that forbade allocating.
struct Recording;

// SAFETY: every call goes to `System` as it came.
unsafe impl GlobalAlloc for Recording {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        check_allowed();
        // A thread being torn down has no record to keep.
        let _ = LAST_ALLOCATION.try_with(|last| last.set((layout.size(), layout.align())));
        // SAFETY: the caller's contract for `alloc` is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        check_allowed();
        let _ = LAST_ALLOCATION.try_with(|last| last.set((layout.size(), layout.align())));
        // SAFETY: the caller's contract for `alloc_zeroed` is `System`'s.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        check_allowed();
        let _ = LAST_ALLOCATION.try_with(|last| last.set((new_size, layout.align())));
        let _ = LAST_RESIZE.try_with(|last| last.set(memory(ptr, layout)));
        // SAFETY: the block came from `System` with this layout, and the
        // caller's contract for `realloc` is `System`'s.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = LAST_FREE.try_with(|last| last.set(memory(ptr, layout)));
        // SAFETY: the block came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// The address, size and alignment of the memory at `ptr` with `layout`.
fn memory(ptr: *mut u8, layout: Layout) -> (usize, usize, usize) {
    (ptr as usize, layout.size(), layout.align())
}

#[global_allocator]
static ALLOCATOR: Recording = Recording;

/// The size and alignment of the last block this thread asked the
/// allocator for.
pub(crate) fn last_allocation() -> (usize, usize) {
    LAST_ALLOCATION.get()
}

/// The address, old size and alignment of the last block this thread
/// resized.
pub(crate) fn last_resize() -> (usize, usize, usize) {
    LAST_RESIZE.get()
}

/// The address, size and alignment of the last block this thread freed.
pub(crate) fn last_free() -> (usize, usize, usize) {
    LAST_FREE.get()
}

/// The size and alignment of the memory the platform layer asks the global
/// allocator for to hold a block of `size` bytes aligned to `align`: the
/// block alone in the release runtime, and the block behind the prefix of
/// its record, aligned to the prefix, in the debug runtime.
pub(crate) fn memory_layout(size: usize, align: usize) -> (usize, usize) {
    let prefix = block_prefix(align);
    (prefix + size, if DEBUG { prefix } else { align })
}

/// Set in the child process of a test.
const CHILD_ENV: &str = "MORA_RT_CHILD";

/// The command that runs the ignored test `test` of this crate in a child
/// process.
fn child_command(test: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            test,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        // Only the tests that ask for backtraces get them.
        .env_remove("MORA_BACKTRACE");
    command
}

/// Runs the ignored test `test` of this crate in a child process, and
/// returns what it wrote and how it ended.
pub(crate) fn child(test: &str) -> Output {
    child_command(test).output().unwrap()
}

/// Runs the ignored test `test` of this crate in a child process started
/// with `MORA_BACKTRACE=1`, and returns what it wrote and how it ended.
pub(crate) fn child_with_backtraces(test: &str) -> Output {
    child_command(test)
        .env("MORA_BACKTRACE", "1")
        .output()
        .unwrap()
}

/// Runs the ignored test `test` of this crate in a child process whose
/// stdout and stderr are one pipe, and returns how it ended and what it
/// wrote to either, in the order the writes reached the pipe.
pub(crate) fn child_with_one_stream(test: &str) -> (ExitStatus, String) {
    let (mut reader, writer) = std::io::pipe().unwrap();
    let mut command = child_command(test);
    command.stdout(writer.try_clone().unwrap()).stderr(writer);
    let mut process = command.spawn().unwrap();
    // The pipe ends only once no process holds its writing end.
    drop(command);
    let mut written = String::new();
    reader.read_to_string(&mut written).unwrap();
    (process.wait().unwrap(), written)
}

/// The line a backtrace starts with, after the panic's text.
const BACKTRACE_LINE: &str = "\nbacktrace:\n";

/// What a panicking process wrote, up to the end of the panic's text: the
/// backtrace the debug runtime prints after it is left out. Checks that a
/// backtrace follows the text exactly when the runtime prints one, which
/// `backtrace` says.
pub(crate) fn panic_text(written: &str, backtrace: bool) -> &str {
    match written.split_once(BACKTRACE_LINE) {
        Some((text, frames)) => {
            assert!(backtrace, "a backtrace no one asked for: {written}");
            assert!(!frames.is_empty(), "a backtrace with no frames: {written}");
            // The split took the text's newline.
            &written[..text.len() + 1]
        }
        None => {
            assert!(!backtrace, "no backtrace: {written}");
            written
        }
    }
}

/// Runs the ignored test `test` of this crate in a child process, and
/// checks that it ends in a panic with no source location that prints
/// `message`, then a backtrace in the debug runtime.
pub(crate) fn panics_with(test: &str, message: &str) {
    let out = child(test);
    assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE), "{test}");
    assert_eq!(
        panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
        format!("panic: {message}\n"),
        "{test}"
    );
}

/// Runs the ignored test `test` of this crate in a child process, and
/// checks that it ends in an out-of-memory panic for `size` bytes, which
/// prints no backtrace in any runtime (§11.4).
pub(crate) fn panics_for_out_of_memory(test: &str, size: usize) {
    let out = child(test);
    assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE), "{test}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("panic: out of memory allocating {size} bytes\n"),
        "{test}"
    );
}

/// The writes to the diagnostic stream so far in this process.
static DIAGNOSTIC_WRITES: AtomicUsize = AtomicUsize::new(0);

/// What a child process prints on stdout, before the count of its writes to
/// the diagnostic stream, when it aborts.
const WRITES_LINE: &str = "diagnostic writes: ";

/// Counts a write to the diagnostic stream.
pub(crate) fn count_diagnostic_write() {
    DIAGNOSTIC_WRITES.fetch_add(1, Ordering::Relaxed);
}

/// Prints the writes to the diagnostic stream so far on stdout, as the
/// process is about to abort, for [`aborts_with`] to read.
pub(crate) fn print_diagnostic_writes() {
    let mut stdout = std::io::stdout();
    let writes = DIAGNOSTIC_WRITES.load(Ordering::Relaxed);
    let _ = writeln!(stdout, "{WRITES_LINE}{writes}");
    let _ = stdout.flush();
}

/// Runs the ignored test `test` of this crate in a child process, and
/// checks that it aborts after printing `message` and nothing else, in a
/// single write so that no other output lands inside it, as the runtime
/// reports its own bugs (§10.11).
pub(crate) fn aborts_with(test: &str, message: &str) {
    let out = child(test);
    assert!(aborted(out.status), "{test}: {}", out.status);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("{message}\n"),
        "{test}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let writes = stdout
        .rsplit_once(WRITES_LINE)
        .map(|(_, count)| count.trim_end());
    assert_eq!(writes, Some("1"), "{test}: {stdout}");
}

/// Runs the ignored test `test` of this crate in a child process, and
/// checks that it aborts without writing to stderr and without a write to
/// the diagnostic stream, as a second panic does (§11.4).
pub(crate) fn aborts_silently(test: &str) {
    let out = child(test);
    assert!(aborted(out.status), "{test}: {}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{test}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let writes = stdout
        .rsplit_once(WRITES_LINE)
        .map(|(_, count)| count.trim_end());
    assert_eq!(writes, Some("0"), "{test}: {stdout}");
}

/// Runs `body` in the child process of [`child`] only, so that the ignored
/// test that holds it returns at once when it runs on its own.
pub(crate) fn only_in_child(body: impl FnOnce()) {
    if std::env::var_os(CHILD_ENV).is_some() {
        body();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_body_does_not_run_in_the_parent() {
        only_in_child(|| panic!("ran outside a child process"));
    }

    #[test]
    fn a_thread_that_forbade_allocating_aborts_when_it_allocates() {
        let out = child("test_util::tests::child_allocates_after_forbidding");
        assert!(aborted(out.status), "{}", out.status);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!stdout.contains("allocated"), "{stdout}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_allocates_after_forbidding() {
        only_in_child(|| {
            forbid_allocation();
            let block = std::hint::black_box(Box::new(1u8));
            print!("allocated {block}");
        });
    }
}
