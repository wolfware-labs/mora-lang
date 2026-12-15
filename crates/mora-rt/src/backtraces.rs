//! Backtraces (§11.4): a panic prints one after its text in the debug
//! runtime, or when the process started with `MORA_BACKTRACE=1`, unless it
//! is for out of memory.

use std::ffi::OsStr;
use std::fmt;
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

use backtrace::{Backtrace, BacktraceFmt, BytesOrWideString, PrintFmt, SymbolName};
use mora_rt_core::DEBUG;
use mora_rt_core::panic::panicking_for_out_of_memory;
use mora_rt_core::symbol::demangle;

/// The environment variable that asks for backtraces (§11.4); tests that
/// expect a panic's exact text clear it in the processes they start.
pub const BACKTRACE_SETTING: &str = "MORA_BACKTRACE";

/// Whether the process started with backtraces asked for, set by the first
/// [`read_setting`].
static REQUESTED: OnceLock<bool> = OnceLock::new();

/// Reads `MORA_BACKTRACE` once, as the process starts (§13.1): a change
/// the program makes to its environment later does not count, and neither
/// does one made before a later entry, as the JIT runs one program after
/// another in the same process.
pub(crate) fn read_setting() {
    REQUESTED.get_or_init(|| requested(std::env::var_os(BACKTRACE_SETTING).as_deref()));
}

/// Whether `value`, the setting's value, asks for backtraces: only `1`
/// does (§11.4).
fn requested(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// Whether the panic being raised prints a backtrace: in the debug runtime
/// or when the process started asking for one, unless the panic is for out
/// of memory, since symbolizing a backtrace needs the heap.
pub(crate) fn wanted() -> bool {
    (DEBUG || REQUESTED.get() == Some(&true)) && !panicking_for_out_of_memory()
}

/// Writes a symbolized backtrace of the calling thread to stderr, after a
/// `backtrace:` line, in one write so that other output does not land
/// inside it.
pub(crate) fn print() {
    let text = backtrace_text();
    // Nothing is left to report a failed write to.
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// The text [`print`] writes: a `backtrace:` line and one entry for each
/// frame of the calling thread, where a frame whose symbol is a mangled
/// Mora name (§13.7) shows the name it stands for, and every other frame
/// shows what the `backtrace` crate gives it.
#[doc(hidden)]
pub fn backtrace_text() -> String {
    format!("backtrace:\n{}", Frames(&Backtrace::new()))
}

/// Drops the compilation folder prefix from a source path, keeping a lone dot.
fn frame_path(path: &Path) -> &Path {
    match path.strip_prefix(".") {
        Ok(rest) if !rest.as_os_str().is_empty() => rest,
        _ => path,
    }
}

/// A backtrace written in the `backtrace` crate's short format, with Mora
/// names demangled.
struct Frames<'a>(&'a Backtrace);

impl fmt::Display for Frames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // As the crate's own `Debug` does, a path under the working folder
        // is shown relative to it.
        let cwd = std::env::current_dir();
        let mut print_path = move |f: &mut fmt::Formatter<'_>, path: BytesOrWideString<'_>| {
            let path = path.into_path_buf();
            let path = frame_path(&path);
            match cwd
                .as_ref()
                .ok()
                .and_then(|cwd| path.strip_prefix(cwd).ok())
            {
                Some(suffix) => fmt::Display::fmt(&suffix.display(), f),
                None => fmt::Display::fmt(&path.display(), f),
            }
        };
        let mut out = BacktraceFmt::new(f, PrintFmt::Short, &mut print_path);
        out.add_context()?;
        for frame in self.0.frames() {
            let mut entry = out.frame();
            for symbol in frame.symbols() {
                let name = symbol
                    .name()
                    .and_then(|name| demangle(name.as_bytes()))
                    .map(|name| name.to_string());
                let file = symbol
                    .filename()
                    .and_then(|path| Some(BytesOrWideString::Bytes(path.to_str()?.as_bytes())));
                let (line, column) = (symbol.lineno(), symbol.colno());
                match name {
                    Some(name) => {
                        let name = Some(SymbolName::new(name.as_bytes()));
                        entry.print_raw_with_column(frame.ip(), name, file, line, column)?;
                    }
                    None => entry.backtrace_symbol(frame, symbol)?,
                }
            }
            if frame.symbols().is_empty() {
                entry.print_raw(frame.ip(), None, None, None)?;
            }
        }
        out.finish()
    }
}

#[cfg(test)]
mod tests {
    use mora_rt_core::alloc::mora_rt_alloc;
    use mora_rt_core::panic::panic_without_location;

    use super::*;
    use crate::entry::run_entry;
    use crate::panic::PANIC_EXIT_CODE;
    use crate::test_util::{child, child_with_backtraces, only_in_child, panic_text};

    #[test]
    fn the_frame_path_drops_only_a_leading_dot_before_another_component() {
        let absolute = std::env::current_dir().unwrap().join("file");
        for (input, want) in [
            (std::path::Path::new("."), std::path::Path::new(".")),
            (
                std::path::Path::new("./src/x"),
                std::path::Path::new("src/x"),
            ),
            (absolute.as_path(), absolute.as_path()),
        ] {
            assert_eq!(frame_path(input).as_os_str(), want.as_os_str());
        }
    }

    // backtrace 0.3.77, src/print.rs:239-272 and 289-301. A null IP skips
    // its index. Later symbols and source locations have their own indentation.
    fn unnamed_frames(frames: &str) -> bool {
        let mut saw_index = false;
        for line in frames.lines() {
            if line == "      <unknown>" {
                continue;
            }
            if let Some(location) = line.strip_prefix("             at ") {
                let valid = location.rsplit_once(':').is_some_and(|(path, number)| {
                    !path.is_empty() && number.parse::<u32>().is_ok_and(|n| n.to_string() == number)
                });
                if !valid {
                    return false;
                }
                continue;
            }
            let index = line
                .strip_suffix(": <unknown>")
                .and_then(|field| field.trim_start().parse::<usize>().ok());
            if !index.is_some_and(|n| line == format!("{n:4}: <unknown>")) {
                return false;
            }
            saw_index = true;
        }
        saw_index
    }

    #[test]
    fn unnamed_frames_match_the_short_backtrace_format() {
        let indexed = "   2: <unknown>\n";
        for line in [
            "      <unknown>",
            "             at src/main.rs:42",
            r"             at C:\src\main.rs:42:7",
            "10000: <unknown>",
        ] {
            assert!(unnamed_frames(&format!("{indexed}{line}\n")), "{line:?}");
        }
        for line in [
            "2: <unknown>",
            "   2: named",
            "     <unknown>",
            " at main.rs:7",
            "             at main.rs:x",
        ] {
            assert!(!unnamed_frames(&format!("{indexed}{line}\n")), "{line:?}");
        }
        assert!(!unnamed_frames(""));
        assert!(!unnamed_frames(
            "      <unknown>\n             at main.rs:1\n"
        ));
    }

    fn capture_is_as_expected(text: &str, msvc: bool, all_unnamed: bool, test_name: &str) -> bool {
        let Some(frames) = text.strip_prefix("backtrace:\n") else {
            return false;
        };
        // DbgHelp can return no names for a whole capture in CI. Linux and
        // macOS check Mora frame names in tests/backtrace_names.rs.
        if msvc && all_unnamed {
            unnamed_frames(frames)
        } else {
            frames.contains(test_name)
        }
    }

    #[test]
    fn only_an_unnamed_msvc_capture_can_omit_the_test_name() {
        let unnamed = "backtrace:\n   0: <unknown>\n";
        let named = "backtrace:\n   0: test_frame\n";
        for (msvc, all_unnamed, text, expected) in [
            (true, true, unnamed, true),
            (true, true, named, false),
            (false, false, named, true),
            (false, true, unnamed, false),
            (true, false, named, true),
            (true, false, unnamed, false),
            (true, true, "   0: <unknown>\n", false),
        ] {
            assert_eq!(
                capture_is_as_expected(text, msvc, all_unnamed, "test_frame"),
                expected,
                "msvc={msvc}, all_unnamed={all_unnamed}, text={text:?}"
            );
        }
    }

    #[test]
    fn a_frame_that_is_not_a_symbol_prints_as_before() {
        let trace = Backtrace::new();
        let text = format!("backtrace:\n{}", Frames(&trace));
        let all_unnamed = trace
            .frames()
            .iter()
            .flat_map(|frame| frame.symbols())
            .all(|symbol| symbol.name().is_none());
        assert!(
            capture_is_as_expected(
                &text,
                cfg!(all(windows, target_env = "msvc")),
                all_unnamed,
                "a_frame_that_is_not_a_symbol_prints_as_before",
            ),
            "{text}"
        );
    }

    #[test]
    fn the_setting_is_the_variable_the_spec_names() {
        // Every test that starts a process reads the name from the
        // constant, so this is the one check of the name itself (§11.4).
        assert_eq!(BACKTRACE_SETTING, "MORA_BACKTRACE");
    }

    #[test]
    fn only_the_value_1_asks_for_backtraces() {
        assert!(requested(Some(OsStr::new("1"))));
        for value in ["0", "", "true", " 1", "1 ", "01"] {
            assert!(!requested(Some(OsStr::new(value))), "{value:?}");
        }
        assert!(!requested(None));
    }

    #[test]
    fn a_panic_prints_a_backtrace_when_the_process_starts_asking_for_one() {
        let out = child_with_backtraces("backtraces::tests::child_panics_after_startup");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(panic_text(&stderr, true), "panic: boom\n");
        // The frames name the functions the panic came through.
        assert!(stderr.contains("child_panics_after_startup"), "{stderr}");
    }

    #[test]
    fn only_the_debug_runtime_prints_a_backtrace_unasked() {
        let out = child("backtraces::tests::child_panics_after_startup");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic: boom\n"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_after_startup() {
        only_in_child(|| {
            run_entry(Box::new([]), || {
                panic_without_location(format_args!("boom"))
            });
        });
    }

    #[test]
    fn a_later_entry_keeps_the_setting_the_process_started_with() {
        let out = child_with_backtraces(
            "backtraces::tests::child_panics_in_a_second_entry_after_dropping_the_setting",
        );
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), true),
            "panic: boom\n"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_in_a_second_entry_after_dropping_the_setting() {
        only_in_child(|| {
            run_entry(Box::new([]), || 0);
            // SAFETY: the child runs this one test, and the harness's other
            // thread only waits for it, so no thread reads or writes the
            // environment meanwhile.
            unsafe { std::env::remove_var(BACKTRACE_SETTING) };
            run_entry(Box::new([]), || {
                panic_without_location(format_args!("boom"))
            });
        });
    }

    #[test]
    fn a_setting_made_after_the_first_entry_does_not_count() {
        let out = child("backtraces::tests::child_panics_in_a_second_entry_after_asking");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic: boom\n"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_in_a_second_entry_after_asking() {
        only_in_child(|| {
            run_entry(Box::new([]), || 0);
            // SAFETY: the child runs this one test, and the harness's other
            // thread only waits for it, so no thread reads or writes the
            // environment meanwhile.
            unsafe { std::env::set_var(BACKTRACE_SETTING, "1") };
            run_entry(Box::new([]), || {
                panic_without_location(format_args!("boom"))
            });
        });
    }

    #[test]
    fn an_out_of_memory_panic_prints_no_backtrace_even_when_asked() {
        let out = child_with_backtraces("backtraces::tests::child_runs_out_of_memory");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("panic: out of memory allocating {} bytes\n", usize::MAX - 4)
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_runs_out_of_memory() {
        only_in_child(|| {
            run_entry(Box::new([]), || {
                // SAFETY: the size is not zero and the alignment a power of
                // two; the platform refuses a request too large for a layout.
                let _ = unsafe { mora_rt_alloc(usize::MAX - 4, 8) };
                0
            });
        });
    }
}
