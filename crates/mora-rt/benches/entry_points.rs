//! Benchmarks of the runtime's entry points that compiled code and process
//! startup call (§13.1), on the runtime the benchmark is built with: the
//! release runtime unless the `debug` feature is on.
//!
//! - `alloc-free/*` times `mora_rt_alloc`, which panics instead of returning
//!   null, and the free of its block, at the block sizes of the `pal`
//!   benchmarks.
//! - `string-concat/*` times `mora_rt_string_concat` of two strings whose
//!   result is longer than an inline string holds (15 bytes), so it is
//!   built on the heap, and the free of the result.
//! - `run-entry/64-args` times `run_entry` with a `main` that returns 0 and
//!   64 arguments: the stack-overflow setup, keeping the arguments, the
//!   first use of the streams, reading `MORA_BACKTRACE` and the flush after
//!   `main`. The handler is installed once a process, a thread's alternate
//!   stack once a thread and `MORA_BACKTRACE` read once a process, so after
//!   the first call this measures the checks that find them in place; the
//!   arguments of a later call are dropped, as only the first call keeps
//!   them.
//! - `stack-guard/main-thread` times how the first `run_entry` on a thread
//!   finds where the guard region of its stack is, on the thread a program
//!   starts on: on Linux the stack's size limit alone, since the handler
//!   reads the end of the `[stack]` mapping in `/proc/self/maps` only when a
//!   fault comes. On Unix only: Windows has no guard region to find.
//! - `stack-guard/main-thread-fault` times that read, which the handler
//!   makes when the main thread faults on Linux: `open`, `read` and `close`
//!   of `/proc/self/maps` and the scan for its `[stack]` line, whose cost
//!   grows with the mappings the process has. On Linux only.
//! - `stack-guard/previous-handler-mask` times what the handler does before
//!   it calls a handler installed before the runtime's, for a fault outside
//!   the guard region: it sets the thread's mask to the one the system would
//!   set, from the mask of the code that faulted and that handler's action.
//!   `stack-guard/previous-handler-reset` times the same for an action with
//!   `SA_RESETHAND`, which also sets the signal's action back to the default
//!   one; it runs on `SIGUSR2`, which nothing sends, so that the process
//!   keeps its fault handlers. The thread's own mask and the action are put
//!   back after each. On Unix only.
//! - `thread-setup/spawn-run-entry` times a new thread that calls
//!   `run_entry` with a `main` that returns 0, so it pays for the setup of
//!   a thread's first call (on Unix its guard region and alternate signal
//!   stack, on Windows the stack set aside for the handler);
//!   `thread-setup/spawn` times the same thread without it, the cost to
//!   take away.
//! - `args/*` times the conversion of 64 process arguments to text: from
//!   `argc` and `argv`, all valid UTF-8 or each with one invalid byte, and
//!   from UTF-16, as Windows gives them.
//! - `output/*` times `mora_rt_write_stdout` of a line and of text with no
//!   newline, which stays in the buffer, `mora_rt_write_stderr`,
//!   `mora_rt_flush` of an empty buffer, and the `Console.WriteLine`
//!   stand-in, which writes through the stdout entry point. On Unix only:
//!   stdout and stderr are pointed at the null device while each runs, so
//!   the writes reach a real stream without filling the report.
//! - `format/*` times the formatting `Std`'s `Formatter` does for an
//!   interpolated string: `mora_rt_format_begin`, one write and
//!   `mora_rt_format_end`, and the free of a result longer than an inline
//!   string holds (15 bytes). `i64` writes `-1234567890123` and `u64`
//!   `u64::MAX` (20 bytes, on the heap); `f32` writes `0.1`, and
//!   `f64-shortest` `0.1 + 0.2`, whose shortest digits are 17 (19 bytes, on
//!   the heap); `char` writes `é`; `string-inline` a string of 15 bytes and
//!   `string-heap` one of 64. `nested` formats a string inside another, as a
//!   type's `Format` that formats another value does, two levels of the
//!   thread's buffers. `print-line` times `mora_rt_format_begin`, a write
//!   and `mora_rt_format_print` of a line, on Unix only, with stdout pointed
//!   at the null device as for `output/*`.
//! - `string-length/*` times `mora_rt_string_length` of an inline string
//!   (15 bytes) and of a heap string (64 bytes).
//! - `panic-text/*` times how a panic's text is formatted through
//!   `mora_rt_core::line::Stream`, with no heap, before the panic ends the
//!   process: `short` fits in one buffer, `long` (1 KiB) hands several full
//!   buffers on. The buffers go to a closure that drops them, so the time is
//!   the formatting alone, not the write to stderr.
//!
//! The panic and stack-overflow handlers run once and end the process, so
//! they have no benchmark of their own; `stack-guard/main-thread-fault`
//! measures the one part of the handler whose cost depends on the process,
//! and `stack-guard/previous-handler-*` the work it adds before a handler
//! installed before the runtime's, which need not end the process;
//! `panic-text/*` measures how the panic path formats its text, which the
//! panic entries of `Std` (`mora_rt_panic_message`,
//! `mora_rt_panic_unreachable`, `mora_rt_panic_todo`) go through too.
//!
//! `cargo bench -p mora-rt --bench entry_points`, or `cargo xtask
//! bench-compare` to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// A benchmark of `mora-rt`, a crate allowed `unsafe` code (CONTRIBUTING.md).
#![allow(unsafe_code)]

use std::ffi::{CString, c_char};
use std::hint::black_box;
use std::ptr::NonNull;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_rt::args::{collect_c, text_of_utf16};
use mora_rt::format::{
    mora_rt_format_begin, mora_rt_format_char, mora_rt_format_end, mora_rt_format_f32,
    mora_rt_format_f64, mora_rt_format_i64, mora_rt_format_string, mora_rt_format_u64,
};
use mora_rt::string::{mora_rt_string_concat, mora_rt_string_length, new_string};
use mora_rt_core::alloc::mora_rt_alloc;
use mora_rt_core::line::Stream;
use mora_rt_core::pal;
use mora_rt_core::string::{BYTES_OFFSET, INLINE_MAX, MoraString, OBJECT_ALIGN};

/// The alignment of every block.
const ALIGN: usize = 8;

/// The block sizes, by name, those of the `pal` benchmarks.
const SIZES: [(&str, usize); 3] = [("16", 16), ("256", 256), ("4096", 4096)];

/// The number of process arguments: more than most programs get.
const ARGS: usize = 64;

fn alloc_free(c: &mut Criterion) {
    let mut group = c.benchmark_group("alloc-free");
    for (name, size) in SIZES {
        group.bench_function(name, |b| {
            // SAFETY: the size is not zero and the alignment a power of
            // two; the block is freed with the size and alignment it was
            // allocated with.
            b.iter(|| unsafe {
                let block = mora_rt_alloc(black_box(size), ALIGN);
                pal::free(NonNull::new(black_box(block)).unwrap(), size, ALIGN);
            });
        });
    }
    group.finish();
}

/// Frees the object of the heap string `string`.
fn free_string(string: MoraString) {
    assert!(!string.is_inline());
    let object = NonNull::new(string.object().cast_mut()).unwrap();
    // SAFETY: the object came from `mora_rt_alloc` with this size and
    // alignment, and nothing else refers to it.
    unsafe { pal::free(object, BYTES_OFFSET + string.len(), OBJECT_ALIGN) };
}

/// Frees the object of `string` when it is on the heap.
fn release(string: MoraString) {
    if !string.is_inline() {
        free_string(string);
    }
}

/// Ends the format buffer `handle` into a string.
fn end_format(handle: isize) -> MoraString {
    let mut out = MoraString::EMPTY;
    // SAFETY: `out` is a string to write.
    unsafe { mora_rt_format_end(handle, &mut out) };
    out
}

/// Adds the string `s` to the format buffer `handle`.
fn format_string(handle: isize, s: &MoraString) {
    // SAFETY: `s` is a live string.
    unsafe { mora_rt_format_string(handle, s) };
}

/// The string of one format buffer that `write` writes into.
fn formatted(write: impl Fn(isize)) -> MoraString {
    let handle = mora_rt_format_begin(0);
    write(handle);
    end_format(handle)
}

fn format(c: &mut Criterion) {
    let inline = new_string(&[b'a'; INLINE_MAX]);
    let heap = new_string(&[b'a'; 64]);
    let mut group = c.benchmark_group("format");
    type Write<'a> = Box<dyn Fn(isize) + 'a>;
    let cases: [(&str, Write, &str); 7] = [
        (
            "i64",
            Box::new(|h| mora_rt_format_i64(h, black_box(-1_234_567_890_123))),
            "-1234567890123",
        ),
        (
            "u64",
            Box::new(|h| mora_rt_format_u64(h, black_box(u64::MAX))),
            "18446744073709551615",
        ),
        (
            "f32",
            Box::new(|h| mora_rt_format_f32(h, black_box(0.1))),
            "0.1",
        ),
        (
            "f64-shortest",
            Box::new(|h| mora_rt_format_f64(h, black_box(0.1) + 0.2)),
            "0.30000000000000004",
        ),
        (
            "char",
            Box::new(|h| mora_rt_format_char(h, black_box('é' as i32))),
            "é",
        ),
        (
            "string-inline",
            Box::new(|h| format_string(h, black_box(&inline))),
            "aaaaaaaaaaaaaaa",
        ),
        (
            "string-heap",
            Box::new(|h| format_string(h, black_box(&heap))),
            &"a".repeat(64),
        ),
    ];
    for (name, write, expected) in cases {
        let once = formatted(&write);
        // SAFETY: the string was just built.
        assert_eq!(unsafe { once.as_bytes() }, expected.as_bytes(), "{name}");
        release(once);
        group.bench_function(name, |b| {
            b.iter(|| release(black_box(formatted(&write))));
        });
    }
    let nested = || {
        let outer = mora_rt_format_begin(8);
        format_string(outer, black_box(&inline));
        let inner = formatted(|h| mora_rt_format_i64(h, black_box(42)));
        format_string(outer, &inner);
        end_format(outer)
    };
    let once = nested();
    // SAFETY: the string was just built.
    assert_eq!(unsafe { once.as_bytes() }, b"aaaaaaaaaaaaaaa42");
    release(once);
    group.bench_function("nested", |b| b.iter(|| release(black_box(nested()))));
    group.finish();
    release(heap);
}

/// `format/print-line`; see the module doc.
#[cfg(unix)]
fn format_print(c: &mut Criterion) {
    use mora_rt::format::mora_rt_format_print;
    use silenced::Silenced;

    c.bench_function("format/print-line", |b| {
        let _silenced = Silenced::new();
        b.iter(|| {
            let handle = mora_rt_format_begin(0);
            mora_rt_format_i64(handle, black_box(-1_234_567));
            mora_rt_format_print(handle, 1);
        });
    });
}

/// `format/print-line` points stdout at the null device, which it does on
/// Unix only.
#[cfg(not(unix))]
fn format_print(_: &mut Criterion) {}

fn string_length(c: &mut Criterion) {
    let mut group = c.benchmark_group("string-length");
    for (name, len) in [("inline", INLINE_MAX), ("heap", 64)] {
        let string = new_string(&vec![b'a'; len]);
        // SAFETY: the string is alive.
        let length = || unsafe { mora_rt_string_length(black_box(&string)) };
        assert_eq!(length(), i32::try_from(len).unwrap());
        group.bench_function(name, |b| b.iter(length));
        release(string);
    }
    group.finish();
}

fn string_concat(c: &mut Criterion) {
    let mut group = c.benchmark_group("string-concat");
    // Results of 16 bytes, the shortest on the heap, and of 512 bytes.
    for (name, half) in [("16", 8), ("512", 256)] {
        let text = "a".repeat(half);
        let parts = [new_string(text.as_bytes()), new_string(text.as_bytes())];
        let mut out = MoraString::EMPTY;
        // SAFETY: both parts are alive and `out` is a string to write.
        unsafe { mora_rt_string_concat(parts.as_ptr(), parts.len(), &mut out) };
        assert!(out.len() > INLINE_MAX && out.len() == 2 * half);
        free_string(out);
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut out = MoraString::EMPTY;
                // SAFETY: as above.
                unsafe {
                    mora_rt_string_concat(black_box(parts.as_ptr()), parts.len(), &mut out);
                }
                free_string(black_box(out));
            });
        });
        for part in parts.into_iter().filter(|part| !part.is_inline()) {
            free_string(part);
        }
    }
    group.finish();
}

/// `ARGS` arguments as a program gets them: the program's path, then
/// options, each with `bad` inside when it is given.
fn arg_texts(bad: Option<&[u8]>) -> Vec<Vec<u8>> {
    (0..ARGS)
        .map(|index| {
            let mut arg = format!("--option-{index}=some/value/path").into_bytes();
            if let Some(bad) = bad {
                arg.splice(4..4, bad.iter().copied());
            }
            arg
        })
        .collect()
}

fn entry(c: &mut Criterion) {
    let args: Box<[Box<str>]> = arg_texts(None)
        .into_iter()
        .map(|arg| String::from_utf8(arg).unwrap().into_boxed_str())
        .collect();
    assert_eq!(mora_rt::run_entry(args.clone(), || 7), 7);
    c.bench_function("run-entry/64-args", |b| {
        b.iter_batched(
            || args.clone(),
            |args| mora_rt::run_entry(args, || black_box(0)),
            BatchSize::SmallInput,
        );
    });
}

fn args(c: &mut Criterion) {
    let mut group = c.benchmark_group("args");
    for (name, bad) in [("bytes-valid", None), ("bytes-invalid", Some(&b"\xFF"[..]))] {
        let args: Vec<CString> = arg_texts(bad)
            .into_iter()
            .map(|arg| CString::new(arg).unwrap())
            .collect();
        let mut argv: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
        argv.push(std::ptr::null());
        let argc = i32::try_from(ARGS).unwrap();
        // SAFETY: `argv` holds `argc` pointers to strings that end with a 0
        // byte, alive while the benchmark runs.
        let collected = unsafe { collect_c(argc, argv.as_ptr()) };
        assert_eq!(collected.len(), ARGS);
        assert_eq!(collected[0].contains('\u{FFFD}'), bad.is_some());
        group.bench_function(name, |b| {
            // SAFETY: as above.
            b.iter(|| unsafe { collect_c(argc, black_box(argv.as_ptr())) });
        });
    }
    let units: Vec<Vec<u16>> = arg_texts(None)
        .into_iter()
        .map(|arg| String::from_utf8(arg).unwrap().encode_utf16().collect())
        .collect();
    group.bench_function("utf16", |b| {
        b.iter(|| {
            black_box(&units)
                .iter()
                .map(|arg| text_of_utf16(arg))
                .collect::<Box<[Box<str>]>>()
        });
    });
    group.finish();
}

#[cfg(unix)]
mod silenced {
    //! Stdout and stderr pointed at the null device for a while.

    use std::ffi::c_int;

    use mora_rt::output::mora_rt_flush;

    /// While alive, stdout and stderr write to the null device; dropping it
    /// writes out what stdout holds there and puts the streams back.
    pub struct Silenced {
        /// Copies of the descriptors of stdout and stderr.
        saved: [c_int; 2],
    }

    /// The descriptors of stdout and stderr.
    const STREAMS: [c_int; 2] = [1, 2];

    impl Silenced {
        pub fn new() -> Silenced {
            mora_rt_flush();
            // SAFETY: plain descriptor calls on a path and descriptors this
            // process owns; each result is checked.
            unsafe {
                let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
                assert!(null >= 0);
                let saved = STREAMS.map(|fd| libc::dup(fd));
                assert!(saved.iter().all(|&fd| fd >= 0));
                for fd in STREAMS {
                    assert!(libc::dup2(null, fd) >= 0);
                }
                libc::close(null);
                Silenced { saved }
            }
        }
    }

    impl Drop for Silenced {
        fn drop(&mut self) {
            mora_rt_flush();
            // SAFETY: the copies came from `dup` and are put back once.
            unsafe {
                for (fd, saved) in STREAMS.into_iter().zip(self.saved) {
                    libc::dup2(saved, fd);
                    libc::close(saved);
                }
            }
        }
    }
}

#[cfg(unix)]
fn output(c: &mut Criterion) {
    use mora_rt::output::{mora_rt_flush, mora_rt_write_stderr, mora_rt_write_stdout};
    use mora_rt::standin::__mora_standin_write_line_i64;
    use silenced::Silenced;

    /// A line of 32 bytes, newline included, and 32 bytes with none.
    const LINE: &[u8; 32] = b"a line of output, as a program \n";
    const TEXT: &[u8; 32] = b"text with no newline, buffered..";

    let mut group = c.benchmark_group("output");
    let cases: [(&str, unsafe extern "C" fn(*const u8, usize), &[u8]); 3] = [
        ("stdout-line-32", mora_rt_write_stdout, LINE),
        ("stdout-text-32", mora_rt_write_stdout, TEXT),
        ("stderr-32", mora_rt_write_stderr, LINE),
    ];
    for (name, write, bytes) in cases {
        group.bench_function(name, |b| {
            let _silenced = Silenced::new();
            // SAFETY: the pointer and length come from a live slice.
            b.iter(|| unsafe { write(black_box(bytes.as_ptr()), bytes.len()) });
        });
    }
    group.bench_function("flush-empty", |b| {
        let _silenced = Silenced::new();
        b.iter(|| mora_rt_flush());
    });
    group.bench_function("standin-write-line-i64", |b| {
        let _silenced = Silenced::new();
        b.iter(|| __mora_standin_write_line_i64(black_box(-1234567)));
    });
    group.finish();
}

#[cfg(unix)]
fn stack_guard(c: &mut Criterion) {
    // Criterion runs each benchmark on the thread that calls it, the main
    // one.
    c.bench_function("stack-guard/main-thread", |b| {
        b.iter(|| black_box(mora_rt::guard_of_this_thread()));
    });
    // The read finds the line, so the benchmark measures the whole scan.
    #[cfg(target_os = "linux")]
    {
        assert!(mora_rt::read_stack_end().is_some(), "no [stack] line");
        c.bench_function("stack-guard/main-thread-fault", |b| {
            b.iter(|| black_box(mora_rt::read_stack_end()));
        });
    }
    for (name, signal, flags) in [
        ("stack-guard/previous-handler-mask", libc::SIGSEGV, 0),
        (
            "stack-guard/previous-handler-reset",
            libc::SIGUSR2,
            libc::SA_RESETHAND,
        ),
    ] {
        c.bench_function(name, |b| {
            // SAFETY: zeroed is a valid `sigaction`, with an empty mask.
            let mut previous: libc::sigaction = unsafe { std::mem::zeroed() };
            previous.sa_flags = flags;
            let mut had = std::mem::MaybeUninit::<libc::sigset_t>::zeroed();
            // SAFETY: a null new set only reads the thread's mask into `had`.
            unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), had.as_mut_ptr()) };
            // SAFETY: the call filled `had`.
            let had = unsafe { had.assume_init() };
            let mut action = std::mem::MaybeUninit::<libc::sigaction>::zeroed();
            // SAFETY: a null new action only reads the current one into
            // `action`.
            unsafe { libc::sigaction(signal, std::ptr::null(), action.as_mut_ptr()) };
            b.iter(|| {
                mora_rt::enter_handler_of(black_box(signal), black_box(&previous), black_box(had));
            });
            // SAFETY: `had` and `action` are the mask and the action the
            // calls above filled.
            unsafe {
                libc::pthread_sigmask(libc::SIG_SETMASK, &had, std::ptr::null_mut());
                libc::sigaction(signal, action.as_ptr(), std::ptr::null_mut());
            }
        });
    }
}

/// Windows has no guard region to find.
#[cfg(not(unix))]
fn stack_guard(_: &mut Criterion) {}

fn thread_setup(c: &mut Criterion) {
    let mut group = c.benchmark_group("thread-setup");
    group.bench_function("spawn", |b| {
        b.iter(|| std::thread::spawn(|| black_box(0)).join().unwrap());
    });
    group.bench_function("spawn-run-entry", |b| {
        b.iter(|| {
            std::thread::spawn(|| mora_rt::run_entry(Box::new([]), || black_box(0)))
                .join()
                .unwrap()
        });
    });
    group.finish();
}

/// The output benchmarks point stdout and stderr at the null device, which
/// they do on Unix only.
#[cfg(not(unix))]
fn output(_: &mut Criterion) {}

fn panic_text(c: &mut Criterion) {
    let long = "x".repeat(1024);
    let mut group = c.benchmark_group("panic-text");
    for (name, text) in [
        ("short", "index 5 is out of range"),
        ("long", long.as_str()),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut stream = Stream::new(|full: &[u8]| {
                    black_box(full);
                });
                std::fmt::Write::write_fmt(&mut stream, format_args!("{}", black_box(text)))
                    .unwrap();
                black_box(stream.rest().len())
            });
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    alloc_free,
    string_concat,
    entry,
    stack_guard,
    thread_setup,
    args,
    output,
    format,
    format_print,
    string_length,
    panic_text
);
criterion_main!(benches);
