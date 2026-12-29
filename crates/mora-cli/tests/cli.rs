#![allow(clippy::unwrap_used)]
// Helpers below unwrap too, and `allow-unwrap-in-tests` covers only test functions.

//! Runs the `mora` executable as a user would (§20.1, CLI layer).

use std::process::{Command, Output, Stdio};

mod support;

fn mora(args: &[&str]) -> Output {
    mora_into(args, Stdio::piped())
}

/// Runs `mora` with its stdout sent to `stdout`.
fn mora_into(args: &[&str], stdout: impl Into<Stdio>) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mora"))
        .args(args)
        .env_remove("NO_COLOR")
        .stdout(stdout)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// The escape that starts every color sequence.
const ESC: char = '\u{1b}';

/// How an error report starts when it is colored.
const COLORED_ERROR: &str = "\u{1b}[1;31merror\u{1b}[0m:";

/// The MVP commands of §17.1.
const COMMANDS: &[&str] = &[
    "new", "build", "run", "check", "fix", "test", "fmt", "repl", "explain", "lsp", "demangle",
    "version",
];

#[test]
fn help_lists_every_command_and_global_option() {
    let output = mora(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let help = stdout(&output);
    for command in COMMANDS {
        assert!(
            help.lines()
                .any(|line| line.trim_start().starts_with(command)),
            "{command} missing from:\n{help}"
        );
    }
    assert!(help.contains("--color <COLOR>"), "{help}");
    assert!(help.contains("--message-format <MESSAGE_FORMAT>"), "{help}");
}

#[test]
fn version_prints_the_version_commit_and_runtime_targets() {
    let output = mora(&["version"]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], format!("mora {}", env!("CARGO_PKG_VERSION")));
    let commit = lines[1].strip_prefix("commit: ").unwrap();
    assert!(!commit.is_empty(), "{text}");
    // Under target/, beside no toolchain lib/, nothing is installed.
    assert_eq!(lines[2], "runtime targets: none");
}

#[test]
fn version_in_json_is_one_object() {
    let output = mora(&["version", "--message-format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    let line = text.trim_end();
    assert!(!line.contains('\n'), "{text}");
    assert!(
        line.starts_with(&format!(
            "{{\"schema\":\"mora.version/1\",\"version\":\"{}\",\"commit\":\"",
            env!("CARGO_PKG_VERSION")
        )),
        "{text}"
    );
    assert!(line.ends_with(",\"runtime_targets\":[]}"), "{text}");
}

#[test]
fn an_unknown_command_is_a_usage_error() {
    let output = mora(&["frobnicate"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("unrecognized subcommand 'frobnicate'"));
}

#[test]
fn post_mvp_commands_are_unknown() {
    for command in ["fetch", "publish", "caps"] {
        assert_eq!(mora(&[command]).status.code(), Some(2), "{command}");
    }
}

#[test]
fn a_bad_option_value_is_a_usage_error() {
    let calls: &[&[&str]] = &[
        &["--color", "purple", "version"],
        &["new", "app", "--template", "purple"],
        &["build", "--emit", "purple"],
    ];
    for args in calls {
        let output = mora(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            stderr(&output).contains("invalid value 'purple'"),
            "{args:?}"
        );
    }
}

#[test]
fn commands_not_built_yet_say_so_and_exit_2() {
    let calls: &[&[&str]] = &[
        &["new", "app", "--template", "web"],
        &["test", "parses"],
        &["fmt", "--check"],
        &["repl"],
        &["explain", "MR0310"],
        &["lsp"],
    ];
    // The line is plain text in either message format (§17.1). The option
    // goes first, because everything after `run --` belongs to the program.
    for format in ["human", "json"] {
        for args in calls {
            let mut full = vec!["--message-format", format];
            full.extend_from_slice(args);
            let output = mora(&full);
            assert_eq!(output.status.code(), Some(2), "{full:?}");
            assert_eq!(
                stderr(&output),
                format!("error: `mora {}` is not implemented yet\n", args[0]),
                "{full:?}"
            );
        }
    }
}

#[test]
fn check_reports_an_unknown_manifest_key() {
    let root = mora_test_support::Scratch::new(env!("CARGO_TARGET_TMPDIR"), "unknown-manifest-key");
    let manifest = "[project]\nname = \"hello\"\nversoin = \"1.0.0\"\n";
    let manifest_path = root.join("mora.toml");
    std::fs::write(&manifest_path, manifest).unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/Program.mr"),
        "Console.WriteLine(\"Hello, world!\");\n",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mora"))
        .current_dir(&*root)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    let diagnostics = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "{diagnostics}");
    assert!(output.stdout.is_empty());
    let lines: Vec<_> = diagnostics.lines().collect();
    assert_eq!(lines.len(), 1, "{diagnostics}");
    let diagnostic: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(diagnostic["code"], "MR0500");
    let span = &diagnostic["primary"]["span"];
    let file = std::path::Path::new(span["file"].as_str().unwrap());
    assert_eq!(file.file_name(), manifest_path.file_name());
    let start = span["byte_start"].as_u64().unwrap() as usize;
    let end = span["byte_end"].as_u64().unwrap() as usize;
    assert_eq!(&manifest[start..end], "versoin");
    assert!(!root.join("target").exists());
}

#[test]
fn color_follows_the_option() {
    let colored = stderr(&mora(&["--color", "always", "repl"]));
    assert!(colored.starts_with(COLORED_ERROR), "{colored:?}");
    let plain = stderr(&mora(&["--color", "never", "repl"]));
    assert!(!plain.contains(ESC), "{plain:?}");
    // Not a terminal: auto means no color.
    let auto = stderr(&mora(&["repl"]));
    assert!(!auto.contains(ESC), "{auto:?}");
}

#[test]
fn version_lists_the_runtimes_installed_beside_the_executable() {
    let root = mora_test_support::Scratch::new(env!("CARGO_TARGET_TMPDIR"), "toolchain");
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_mora"));
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let installed = bin.join(exe.file_name().unwrap());
    // A hard link, not a copy: a copy is a file this test writes and then
    // runs, which fails with "Text file busy" when another test thread
    // starts a process while the copy is still open.
    std::fs::hard_link(exe, &installed)
        .or_else(|_| std::fs::copy(exe, &installed).map(drop))
        .unwrap();
    for target in ["alpha-os", "beta-os"] {
        let dir = root.join("lib/rt").join(target);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("libmora_rt.a"), "").unwrap();
    }
    // A directory without the library is not an installed runtime.
    std::fs::create_dir_all(root.join("lib/rt/gamma-os")).unwrap();

    let run = |args: &[&str]| Command::new(&installed).args(args).output().unwrap();
    let text = stdout(&run(&["version"]));
    assert_eq!(
        text.lines().nth(2),
        Some("runtime targets: alpha-os, beta-os"),
        "{text}"
    );
    let json = stdout(&run(&["version", "--message-format", "json"]));
    assert!(
        json.trim_end()
            .ends_with(",\"runtime_targets\":[\"alpha-os\",\"beta-os\"]}"),
        "{json}"
    );

    let hidden = root.join("lib/rt/delta\u{85}\u{202e}\u{2028}");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::write(hidden.join("libmora_rt.a"), "").unwrap();
    let json = stdout(&run(&["version", "--message-format", "json"]));
    assert!(json.contains(r"delta\u0085\u202e\u2028"), "{json:?}");
}

/// Command lines that write to stdout: `mora version` in both formats,
/// `mora demangle` of a symbol and of a text that is not one, and the
/// `--version` and `--help` options clap answers itself.
const WRITERS: &[&[&str]] = &[
    &["--message-format", "human", "version"],
    &["--message-format", "json", "version"],
    &["demangle", "_M8UsersApi4MainE"],
    &["demangle", "_M3Foo"],
    &["--version"],
    &["--help"],
];

/// What `mora demangle <symbol>` prints, with its exit code and stderr
/// checked: it exits 0 and writes nothing to stderr, a symbol or not.
fn demangled(symbol: &str) -> String {
    let output = mora(&["demangle", symbol]);
    assert_eq!(output.status.code(), Some(0), "{symbol}");
    assert_eq!(stderr(&output), "", "{symbol}");
    stdout(&output)
}

#[test]
fn demangle_prints_the_name_of_a_symbol() {
    assert_eq!(demangled("_M8UsersApi4MainE"), "UsersApi.Main\n");
    assert_eq!(
        demangled("_M8UsersApi9UserStore18Add(UsersApi.User)E"),
        "UsersApi.UserStore.Add(UsersApi.User)\n"
    );
    assert_eq!(demangled("__M8UsersApi4MainE"), "UsersApi.Main\n");
}

#[test]
fn demangle_prints_what_is_not_a_symbol_unchanged() {
    for text in [
        "_M3Foo", "hello", "", "_M0E", "_M9abcE", "___M1xE", "_M1xEE",
    ] {
        assert_eq!(demangled(text), format!("{text}\n"), "{text:?}");
    }
}

#[cfg(unix)]
#[test]
fn demangle_returns_an_argument_that_is_not_utf_8_byte_for_byte() {
    use std::os::unix::ffi::OsStrExt;

    let bytes = b"_M2\xff\xfeE";
    let output = Command::new(env!("CARGO_BIN_EXE_mora"))
        .arg("demangle")
        .arg(std::ffi::OsStr::from_bytes(bytes))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr, b"");
    assert_eq!(output.stdout, [&bytes[..], b"\n"].concat());
}

#[test]
fn output_into_a_closed_pipe_exits_0_quietly() {
    for args in WRITERS {
        let (reader, writer) = std::io::pipe().unwrap();
        // Closed before the process starts, so its first write fails.
        drop(reader);
        let output = mora_into(args, writer);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert_eq!(stderr(&output), "", "{args:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn output_into_a_full_disk_is_a_failure() {
    for args in WRITERS {
        let full = std::fs::File::create("/dev/full").unwrap();
        let output = mora_into(args, full);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let text = stderr(&output);
        assert!(
            text.starts_with("error: cannot write to stdout: "),
            "{args:?}: {text}"
        );
        assert!(!text.contains("panicked"), "{args:?}: {text}");
    }
}

#[test]
fn the_version_option_prints_the_first_line_only() {
    let output = mora(&["--version"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output),
        format!("mora {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn a_usage_error_prints_nothing_on_stdout() {
    let output = mora(&["--color"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).starts_with("error: "),
        "{}",
        stderr(&output)
    );
}

#[test]
fn help_and_usage_errors_follow_the_color_option() {
    for color in ["--color=always", "--color always"] {
        let mut args: Vec<&str> = color.split(' ').collect();
        args.push("--help");
        let help = stdout(&mora(&args));
        assert!(help.contains(ESC), "{args:?}: {help:?}");
        args.pop();
        args.push("frobnicate");
        let error = stderr(&mora(&args));
        assert!(error.contains(ESC), "{args:?}: {error:?}");
    }
    for args in [
        &["--color", "never", "--help"][..],
        &["--help"],
        &["--color", "always", "--color", "never", "--help"],
    ] {
        let help = stdout(&mora(args));
        assert!(!help.contains(ESC), "{args:?}: {help:?}");
    }
    for args in [
        &["--color", "never", "frobnicate"][..],
        &["frobnicate"],
        // After `--` the words are arguments, not options.
        &["frobnicate", "--", "--color", "always"],
    ] {
        let error = stderr(&mora(args));
        assert!(error.starts_with("error:"), "{args:?}: {error:?}");
        assert!(!error.contains(ESC), "{args:?}: {error:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_write_error_report_follows_the_color_option() {
    let colored = stderr(&mora_into(
        &["--color", "always", "--help"],
        std::fs::File::create("/dev/full").unwrap(),
    ));
    assert!(colored.starts_with(COLORED_ERROR), "{colored:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_usage_error_into_a_full_stderr_still_exits_2() {
    let output = Command::new(env!("CARGO_BIN_EXE_mora"))
        .arg("nosuch")
        .stderr(std::fs::File::create("/dev/full").unwrap())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

const MANIFEST: &str = "[project]\nname = 'hello'\n";
const HELLO: &str = "Console.WriteLine(\"Hello, world!\");\n";

fn project(name: &str, manifest: &str, source: &str) -> mora_test_support::Scratch {
    let root = mora_test_support::Scratch::new(env!("CARGO_TARGET_TMPDIR"), name);
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("mora.toml"), manifest).unwrap();
    std::fs::write(root.join("src/Program.mr"), source).unwrap();
    searchable(&root);
    searchable(&root.join("src"));
    root
}

/// A private folder that stands for the user's home and cache folder, so the
/// builds of a test keep their entries out of the real one. Each test gets
/// its own, made on first use and removed when the test's thread ends.
#[cfg(unix)]
fn cache_home() -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static HOME: mora_test_support::Scratch = {
            let key = NEXT.fetch_add(1, Ordering::Relaxed);
            // Under the system temporary folder, whose parents the cache trusts.
            let home = mora_test_support::Scratch::in_temp(&format!("cli-cache-home-{key}"));
            std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            home
        };
    }
    HOME.with(|home| home.path().to_owned())
}

/// Clears the group's write bit on `folder`, which an umask of 002 leaves
/// set: the project search climbs through a group-writable folder only when
/// the group is the user's private group (folder table row 1, §17.11), which depends on the
/// machine. A test that climbs to a project expects to get there.
fn searchable(folder: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = folder;
}

fn project_command(root: &std::path::Path) -> Command {
    project_command_of(env!("CARGO_BIN_EXE_mora"), root)
}

fn project_command_of(program: impl AsRef<std::ffi::OsStr>, root: &std::path::Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .env_remove("MORA_LIB")
        .env_remove("NO_COLOR")
        .env_remove(mora_rt::BACKTRACE_SETTING);
    #[cfg(unix)]
    command
        .env("HOME", cache_home())
        .env("XDG_CACHE_HOME", cache_home());
    command
}

fn project_command_with_runtime(root: &std::path::Path) -> Command {
    let lib = support::development_lib(None).unwrap_or_else(|problem| panic!("{problem}"));
    let mut command = project_command(root);
    command.env("MORA_LIB", lib);
    command
}

#[test]
fn the_project_command_runs_without_the_developers_backtrace_setting() {
    let command = project_command(std::path::Path::new("."));
    let setting = mora_rt::BACKTRACE_SETTING;
    let backtrace = command.get_envs().find(|(name, _)| *name == setting);
    // Removed, so a project's exact stderr does not depend on it.
    assert_eq!(backtrace, Some((setting.as_ref(), None)));
}

fn diagnostic_codes(output: &Output) -> Vec<String> {
    stderr(output)
        .lines()
        .map(|line| {
            let diagnostic: serde_json::Value = serde_json::from_str(line).unwrap();
            diagnostic["code"].as_str().unwrap().to_owned()
        })
        .collect()
}

#[test]
fn project_check_from_a_subfolder_succeeds_without_output_files() {
    let root = project("cli-check-subfolder", MANIFEST, HELLO);
    let subfolder = root.join("src/deeper/subfolder");
    std::fs::create_dir_all(&subfolder).unwrap();
    searchable(&root.join("src/deeper"));
    let mut command = project_command(&subfolder);
    #[cfg(windows)]
    command.env("USERPROFILE", root.path());
    let result = command.arg("check").output().unwrap();
    assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));
    assert!(result.stdout.is_empty());
    assert!(result.stderr.is_empty());
    assert!(!root.join("target").exists());
}

/// The `std cache:` counters line of a verbose build.
#[cfg(unix)]
fn std_cache_line(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(0), "{}", stderr(output));
    stderr(output)
        .lines()
        .find(|line| line.starts_with("std cache: "))
        .unwrap_or_else(|| panic!("no std cache line in:\n{}", stderr(output)))
        .to_owned()
}

#[cfg(unix)]
#[test]
fn a_second_build_process_reads_the_cache_the_first_one_wrote() {
    let root = project("cli-std-cache-processes", MANIFEST, HELLO);
    let build = || {
        project_command_with_runtime(&root)
            .args(["build", "--verbose"])
            .output()
            .unwrap()
    };
    assert_eq!(
        std_cache_line(&build()),
        "std cache: 0 hit, 1 miss, 0 rejected"
    );
    assert_eq!(
        std_cache_line(&build()),
        "std cache: 1 hit, 0 miss, 0 rejected"
    );
    let ran = project_command_with_runtime(&root)
        .args(["run", "--verbose"])
        .output()
        .unwrap();
    assert_eq!(std_cache_line(&ran), "std cache: 1 hit, 0 miss, 0 rejected");
}

/// The `std cache:` lines of a verbose build, in order.
#[cfg(any(unix, windows))]
fn std_cache_lines(output: &Output) -> Vec<String> {
    assert_eq!(output.status.code(), Some(0), "{}", stderr(output));
    stderr(output)
        .lines()
        .filter(|line| line.starts_with("std cache: "))
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
#[test]
fn a_build_with_no_home_says_why_the_cache_is_unavailable() {
    let root = project("cli-std-cache-no-home", MANIFEST, HELLO);
    let output = project_command_with_runtime(&root)
        .env_remove("HOME")
        .env_remove("XDG_CACHE_HOME")
        .args(["build", "--verbose"])
        .output()
        .unwrap();
    assert_eq!(
        std_cache_lines(&output),
        [
            "std cache: 0 hit, 0 miss, 0 rejected",
            "std cache: cache identity unavailable (no absolute HOME or XDG_CACHE_HOME)",
        ]
    );
    // The build itself went on from source.
    assert!(root.join("target/dev/hello").exists() || root.join("target/dev/hello.exe").exists());
    assert!(!root.join("target/mora/std-cache").exists());
}

#[cfg(windows)]
#[test]
fn a_windows_build_says_the_cache_is_not_available_on_this_platform() {
    let root = project("cli-std-cache-windows", MANIFEST, HELLO);
    let output = project_command_with_runtime(&root)
        .args(["build", "--verbose"])
        .output()
        .unwrap();
    assert_eq!(
        std_cache_lines(&output),
        [
            "std cache: 0 hit, 0 miss, 0 rejected",
            "std cache: not available on this platform",
        ]
    );
    assert!(!root.join("target/mora/std-cache").exists());
}

#[cfg(unix)]
#[test]
fn each_compiler_executable_keeps_its_own_entry() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let root = project("cli-std-cache-producers", MANIFEST, HELLO);
    // Inside the project folder, so it goes with the scratch even when the test fails.
    let other = root.join("other-compiler");
    std::fs::copy(env!("CARGO_BIN_EXE_mora"), &other).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&other)
        .unwrap()
        .write_all(b"another build")
        .unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();

    let line = |program: &std::path::Path| {
        let output = project_command_of(program, &root)
            .env("MORA_LIB", support::development_lib(None).unwrap())
            .args(["build", "--verbose"])
            .output()
            .unwrap();
        std_cache_line(&output)
    };
    let own = std::path::Path::new(env!("CARGO_BIN_EXE_mora"));
    assert_eq!(line(own), "std cache: 0 hit, 1 miss, 0 rejected");
    assert_eq!(line(&other), "std cache: 0 hit, 1 miss, 0 rejected");
    assert_eq!(line(&other), "std cache: 1 hit, 0 miss, 0 rejected");
    assert_eq!(line(own), "std cache: 1 hit, 0 miss, 0 rejected");
    let base = if cfg!(target_os = "macos") {
        cache_home().join("Library/Caches")
    } else {
        cache_home()
    };
    let entries = std::fs::read_dir(base.join("mora/std"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|entry| entry.file_type().unwrap().is_file())
    );
}

#[test]
fn project_hello_builds_and_runs_in_both_profiles() {
    let root = project("cli-build-and-run", MANIFEST, HELLO);
    for (profile, flags) in [("dev", &[][..]), ("release", &["--release"][..])] {
        let built = project_command_with_runtime(&root)
            .arg("build")
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
        let executable = format!("hello{}", std::env::consts::EXE_SUFFIX);
        let executable = root.join("target").join(profile).join(executable);
        assert!(executable.is_file(), "{}", executable.display());
        let direct = Command::new(&executable).output().unwrap();
        assert_eq!(stdout(&direct).trim_end(), "Hello, world!");
        let ran = project_command_with_runtime(&root)
            .arg("run")
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(0), "{}", stderr(&ran));
        assert_eq!(ran.stdout, direct.stdout);
        assert!(ran.stderr.is_empty(), "{}", stderr(&ran));
    }
}

/// The lines of a backtrace under the frame of `function`, up to the next
/// frame: the place the frame is at.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn place_of_frame(backtrace: &str, function: &str) -> String {
    let lines: Vec<&str> = backtrace.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.trim_end().ends_with(function))
        .unwrap_or_else(|| panic!("no frame {function} in:\n{backtrace}"));
    lines
        .get(at + 1)
        .copied()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// A panic below `Main` names the line and column of each frame of Mora code
/// in the debug build, as the panic's own message names its place, whether
/// the program is started directly or by `mora run` (§11.4, §13.7).
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_backtrace_names_the_source_place_of_each_mora_frame() {
    let source = "F(): int => panic(\"boom\");\nMain(): int { return F(); }\n";
    let root = project("cli-backtrace-places", MANIFEST, source);
    let built = project_command_with_runtime(&root)
        .arg("build")
        .output()
        .unwrap();
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let executable = root
        .join("target/dev")
        .join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    let direct = Command::new(&executable).output().unwrap();
    let ran = project_command_with_runtime(&root)
        .arg("run")
        .output()
        .unwrap();
    for (how, output) in [("directly", direct), ("by mora run", ran)] {
        assert_eq!(output.status.code(), Some(101), "{how}");
        let text = stderr(&output);
        // The panic's own place, and the frames of the two functions: `F` at
        // the panic call, `Main` at the call of `F`.
        assert!(
            text.starts_with("panic at src/Program.mr:1:13: boom\n"),
            "{how}: {text}"
        );
        // The whole place line: the path is the panic line's, with no
        // compilation folder in front of it.
        assert_eq!(
            place_of_frame(&text, "Hello.F()"),
            "at src/Program.mr:1:13",
            "{how}: {text}"
        );
        assert_eq!(
            place_of_frame(&text, "Hello.Main"),
            "at src/Program.mr:2:22",
            "{how}: {text}"
        );
    }
}

/// On Windows a release program prints a backtrace only when the setting
/// requests one (§11.4). This checks that the runtime reads it there.
#[cfg(windows)]
#[test]
fn a_windows_backtrace_reports_the_panic_place() {
    let source = "F(): int => panic(\"boom\");\nMain(): int { return F(); }\n";
    let root = project("cli-windows-backtrace", MANIFEST, source);
    let built = project_command_with_runtime(&root)
        .args(["build", "--release"])
        .output()
        .unwrap();
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let output = Command::new(root.join("target/release/hello.exe"))
        .env(mora_rt::BACKTRACE_SETTING, "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101), "{}", stderr(&output));
    let trace = stderr(&output);
    let mut lines = trace.lines();
    assert_eq!(
        lines.next(),
        Some("panic at src/Program.mr:1:13: boom"),
        "{trace}"
    );
    assert_eq!(lines.next(), Some("backtrace:"), "{trace}");
}

/// The debug map of a macOS executable names each object file relative to
/// the build's folder (`-oso_prefix`), so the executable holds no path of the
/// machine that built it (§14.14, D-119). The map's entries are the `OSO`
/// stabs `nm -ap` lists.
///
/// Expected to hold for the executable's own object, `hello.o`. It fails if
/// the toolchain's runtime archive carries DWARF too: `ld64` then records
/// `<toolchain>/lib/rt/<target>/libmora_rt.a(<member>.o)`, which lies outside
/// the prefix and stays absolute; the runtime is built without debug
/// information, so no entry is expected, and the failure would name the entry.
#[cfg(target_os = "macos")]
#[test]
fn a_macos_debug_map_names_no_object_by_an_absolute_path() {
    let root = project("cli-debug-map", MANIFEST, HELLO);
    let built = project_command_with_runtime(&root)
        .arg("build")
        .output()
        .unwrap();
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let executable = root.join("target/dev/hello");
    let listing = Command::new("nm")
        .arg("-ap")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(listing.status.success(), "{}", stderr(&listing));
    let listing = stdout(&listing);
    let objects: Vec<&str> = listing
        .lines()
        .filter(|line| line.contains(" OSO "))
        .filter_map(|line| line.split(" OSO ").nth(1))
        .collect();
    assert!(
        !objects.is_empty(),
        "no OSO entry in the debug map:\n{listing}"
    );
    let absolute: Vec<&&str> = objects
        .iter()
        .filter(|path| path.starts_with('/'))
        .collect();
    assert!(absolute.is_empty(), "absolute OSO entries: {absolute:?}");
}

#[test]
fn project_selects_targets_and_publishes_object_and_mir() {
    let root = project("cli-emit-formats", MANIFEST, "Main(): int { return 7; }\n");
    let target = mora_target::Target::host().unwrap();
    let path = root.join("custom.toml");
    let host = mora_test_support::repo_root().join("targets");
    std::fs::copy(host.join(format!("{}.toml", target.name)), &path).unwrap();
    for (selected, emit) in [(&*target.name, "obj"), ("custom.toml", "mir")] {
        let built = project_command_with_runtime(&root)
            .args(["build", "--target", selected, "--emit", emit])
            .output()
            .unwrap();
        assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
        let published = root.join("target").join(&target.name).join("dev");
        assert!(
            published
                .join(format!("hello{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        );
        let artifact = std::fs::read(published.join(format!(
            "hello.{suffix}",
            suffix = if emit == "obj" { "o" } else { emit }
        )))
        .unwrap();
        if emit == "obj" {
            assert!(!artifact.is_empty());
        } else {
            let mir = String::from_utf8(artifact).unwrap();
            assert!(mir.contains("Hello.Main"), "{mir}");
        }
    }
    let result = project_command_with_runtime(&root)
        .arg("run")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(7), "{}", stderr(&result));
}

#[test]
fn failed_executable_publication_preserves_the_previous_object() {
    let root = project("cli-publish-failure", MANIFEST, HELLO);
    let output = root.join("target/dev");
    let executable = output.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(&executable).unwrap();
    let object = output.join("hello.o");
    std::fs::write(&object, b"previous object").unwrap();

    let result = project_command_with_runtime(&root)
        .args(["build", "--emit", "obj"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
    assert!(executable.is_dir());
    assert!(std::fs::read(object).unwrap() == b"previous object");
    assert_eq!(
        std::fs::read_dir(root.join("target/mora/tmp"))
            .unwrap()
            .count(),
        0
    );
}

/// A project with a work folder that a killed build left with its backup.
fn project_with_a_kept_folder(name: &str) -> (mora_test_support::Scratch, std::path::PathBuf) {
    let root = project(name, MANIFEST, HELLO);
    let kept = root.join("target/mora/tmp/999999-1");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join(".previous"), b"previous executable").unwrap();
    (root, kept)
}

/// Checks that `output` names the kept folder `999999-1` in exactly one
/// `note:` line, and that the folder and its backup are still there.
fn assert_one_kept_note(output: &Output, kept: &std::path::Path, context: &str) {
    let text = stderr(output);
    let notes: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("note: "))
        .collect();
    assert_eq!(notes.len(), 1, "{context}: {text}");
    assert!(notes[0].contains("999999-1"), "{context}: {text}");
    assert!(
        notes[0].ends_with(
            "holds the artifact an earlier build replaced; remove it when it is no \
             longer needed"
        ),
        "{context}: {text}"
    );
    assert!(kept.join(".previous").is_file(), "{context}");
}

#[test]
fn each_build_names_the_work_folders_kept_for_a_backup() {
    let (root, kept) = project_with_a_kept_folder("cli-kept-backup");
    for format in ["human", "json", "human"] {
        let built = project_command_with_runtime(&root)
            .args(["--message-format", format, "build"])
            .output()
            .unwrap();
        assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
        assert_one_kept_note(&built, &kept, format);
    }
}

#[test]
fn a_build_that_fails_after_its_clean_up_still_names_the_kept_folders() {
    let (root, kept) = project_with_a_kept_folder("cli-kept-backup-failed");
    // An empty toolchain folder: the build gets past the clean-up and then
    // fails to link.
    let lib = root.join("empty-lib");
    std::fs::create_dir(&lib).unwrap();
    for format in ["human", "json"] {
        let failed = project_command(&root)
            .env("MORA_LIB", &lib)
            .args(["--message-format", format, "build"])
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));
        assert!(stderr(&failed).contains("error: "), "{}", stderr(&failed));
        assert_one_kept_note(&failed, &kept, format);
    }
}

#[test]
fn a_build_that_stops_on_a_program_error_still_names_the_kept_folders() {
    let (root, kept) = project_with_a_kept_folder("cli-kept-backup-program-error");
    std::fs::write(root.join("src/Program.mr"), "let x = y;\n").unwrap();
    let lib = root.join("empty-lib");
    std::fs::create_dir(&lib).unwrap();
    for format in ["human", "json"] {
        let failed = project_command(&root)
            .env("MORA_LIB", &lib)
            .args(["--message-format", format, "build"])
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));
        assert!(
            stderr(&failed).contains("MR0"),
            "{format}: {}",
            stderr(&failed)
        );
        assert_one_kept_note(&failed, &kept, format);
        // Nothing but the folder the test made is under the build's folders.
        assert!(!root.join("target/dev").exists(), "{format}");
    }
}

#[test]
fn a_build_refused_before_it_starts_names_no_kept_folder() {
    let (root, kept) = project_with_a_kept_folder("cli-kept-backup-refused");
    // An unknown target, and a toolchain folder that is not a full path.
    let unknown_target = project_command(&root)
        .args(["build", "--target", "bogus"])
        .output()
        .unwrap();
    let no_toolchain = project_command(&root)
        .env("MORA_LIB", "relative")
        .arg("run")
        .output()
        .unwrap();
    for refused in [unknown_target, no_toolchain] {
        assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
        assert!(stderr(&refused).contains("error: "), "{}", stderr(&refused));
        assert!(!stderr(&refused).contains("note: "), "{}", stderr(&refused));
    }
    assert!(kept.join(".previous").is_file());
}

#[test]
fn a_build_without_an_emit_keeps_the_last_requested_object() {
    let root = project("cli-retain-object", MANIFEST, "return 7;\n");
    let result = project_command_with_runtime(&root)
        .args(["build", "--emit", "obj"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));
    let object = root.join("target/dev/hello.o");
    let previous = std::fs::read(&object).unwrap();

    std::fs::write(root.join("src/Program.mr"), "return 9;\n").unwrap();
    let result = project_command_with_runtime(&root)
        .arg("run")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(9), "{}", stderr(&result));
    assert_eq!(std::fs::read(object).unwrap(), previous);
}

#[test]
fn disk_projects_match_run_fixtures_with_manifest_profiles() {
    for (name, case, release, backtrace) in [
        (
            "overflow",
            include_str!("../../../tests/run/manifest_overflow.mr"),
            true,
            false,
        ),
        (
            "runtime-dev",
            include_str!("../../../tests/run/manifest_runtime.mr"),
            false,
            false,
        ),
        (
            "runtime-release",
            include_str!("../../../tests/run/manifest_runtime.mr"),
            true,
            true,
        ),
    ] {
        let mut manifest = String::new();
        let mut source = String::new();
        for line in case.lines() {
            if let Some(value) = line.strip_prefix("//@ manifest ") {
                manifest.push_str(value);
                manifest.push('\n');
            } else {
                source.push_str(line);
            }
            source.push('\n');
        }
        let root = project(name, &manifest, &source);
        let mut command = project_command_with_runtime(&root);
        command.arg("run");
        if release {
            command.arg("--release");
        }
        let result = command.output().unwrap();
        let stderr = stderr(&result);
        let panic = if name == "overflow" {
            "panic at src/Program.mr:10:11: arithmetic overflow: 2147483647 + 1"
        } else {
            "panic at src/Program.mr:9:1: selected runtime"
        };
        assert_eq!(result.status.code(), Some(101), "{stderr}");
        assert!(result.stdout.is_empty());
        assert_eq!(stderr.lines().next(), Some(panic));
        assert_eq!(
            stderr.lines().any(|line| line == "backtrace:"),
            backtrace,
            "{stderr}"
        );
    }
}

fn project_with_three_errors(name: &str) -> mora_test_support::Scratch {
    let root = project(name, MANIFEST, "let z = missing;\n");
    std::fs::write(root.join("src/B.mr"), "B(): int { return \"bad\"; }\n").unwrap();
    std::fs::write(root.join("src/A.mr"), "A() { let x = 1; x = 2; }\n").unwrap();
    root
}

const BOTH_FIXES: &str = "struct Q { public public X: int; const K: int => 1; }\n";
const SAFE_FIXED: &str = "struct Q { public X: int; const K: int => 1; }\n";
const BOTH_FIXED: &str = "struct Q { public X: int; K: int => 1; }\n";

#[test]
fn fix_default_applies_only_safe_edits_before_reporting_remaining_errors() {
    let root = project("cli-fix-default", MANIFEST, BOTH_FIXES);
    let run = project_command(&root)
        .args(["fix", "--message-format", "json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
    assert!(run.stdout.is_empty());
    let lines: Vec<serde_json::Value> = stderr(&run)
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[0],
        serde_json::json!({
            "schema":"mora.fix/1", "file":"src/Program.mr", "code":"MR0111",
            "message":"remove the repeated `public`", "applied":true
        })
    );
    assert_eq!(lines[1]["schema"], "mora.diagnostic/1");
    assert_eq!(lines[1]["code"], "MR0113");
    assert_eq!(lines[1]["fixes"][0]["applicability"], "review");
    assert_eq!(
        std::fs::read_to_string(root.join("src/Program.mr")).unwrap(),
        SAFE_FIXED
    );
}

#[test]
fn fix_reports_a_waiting_fix_in_human_and_json() {
    let source = "struct Q { public public public X: int; }\n";
    let fixed = "struct Q { public X: int; }\n";
    let root = project(
        "cli-fix-waits",
        &format!("{MANIFEST}kind = 'lib'\n"),
        source,
    );
    let path = root.join("src/Program.mr");
    let run = project_command(&root)
        .args(["fix", "--message-format", "json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{}", stderr(&run));
    assert!(run.stdout.is_empty());
    let lines: Vec<serde_json::Value> = stderr(&run)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let applied = serde_json::json!({
        "schema":"mora.fix/1", "file":"src/Program.mr", "code":"MR0111",
        "message":"remove the repeated `public`", "applied":true
    });
    let waiting = serde_json::json!({
        "schema":"mora.fix/1", "file":"src/Program.mr", "code":"MR0111",
        "message":"remove the repeated `public`", "applied":false,
        "reason":"waits for a fix selected earlier in this round"
    });
    assert_eq!(lines, [applied.clone(), waiting, applied]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), fixed);

    std::fs::write(&path, source).unwrap();
    let run = project_command(&root).arg("fix").output().unwrap();
    assert_eq!(run.status.code(), Some(0), "{}", stderr(&run));
    assert!(run.stdout.is_empty());
    assert_eq!(
        stderr(&run).lines().nth(1),
        Some(
            "src/Program.mr: skipped MR0111: remove the repeated `public` (waits for a fix selected earlier in this round)"
        )
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), fixed);
}

#[test]
fn fix_review_includes_safe_edits_and_repeated_code_filters_form_a_set() {
    let root = project(
        "cli-fix-review",
        &format!("{MANIFEST}kind = 'lib'\n"),
        BOTH_FIXES,
    );
    let path = root.join("src/Program.mr");
    for (args, expected, exit) in [
        (&[][..], BOTH_FIXED, 0),
        (&["--code", "MR0111", "--code", "MR0111"], SAFE_FIXED, 1),
        (&["--code", "MR0113", "--code", "MR0111"], BOTH_FIXED, 0),
    ] {
        std::fs::write(&path, BOTH_FIXES).unwrap();
        let run = project_command(&root)
            .args(["fix", "--applicability", "review"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(exit), "{}", stderr(&run));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert!(run.stdout.is_empty());
        let text = stderr(&run);
        assert_eq!(text.matches("applied MR0111").count(), 1, "{text}");
        assert_eq!(text.contains("applied MR0113"), exit == 0, "{text}");
    }
}

#[test]
fn fix_rejects_bad_or_unregistered_codes_and_unknown_levels_before_writing() {
    let root = project("cli-fix-usage", MANIFEST, BOTH_FIXES);
    for args in [
        ["--code", "mr0111"],
        ["--code", "MR111"],
        ["--code", "MR11110"],
        ["--code", "MR0111,MR0112"],
        ["--code", "MR9999"],
        ["--applicability", "placeholder"],
    ] {
        let run = project_command(&root)
            .arg("fix")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(2), "{args:?}");
        assert!(stderr(&run).contains(args[1]), "{}", stderr(&run));
        assert_eq!(
            std::fs::read_to_string(root.join("src/Program.mr")).unwrap(),
            BOTH_FIXES
        );
    }
}

#[test]
fn fix_writes_only_loaded_project_sources() {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut entries = BTreeMap::new();
        let mut pending = vec![root.to_owned()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let data = if entry.file_type().unwrap().is_dir() {
                    pending.push(path.clone());
                    None
                } else {
                    Some(fs::read(&path).unwrap())
                };
                entries.insert(path, data);
            }
        }
        entries
    }

    let parent = project("cli-fix-snapshot", MANIFEST, BOTH_FIXES);
    let root = parent.join("app");
    for folder in ["", "src", "src/lib", "tests", "target"] {
        let dir = root.join(folder);
        fs::create_dir(&dir).unwrap();
        searchable(&dir);
    }
    fs::write(root.join("mora.toml"), MANIFEST).unwrap();
    fs::write(root.join("src/Program.mr"), HELLO).unwrap();
    for path in [
        "src/lib/Q.mr",
        "src/More.tests.mr",
        "src/data.txt",
        "tests/Q.mr",
        "target/Q.mr",
        "Q.mr",
    ] {
        fs::write(root.join(path), BOTH_FIXES).unwrap();
    }
    let mut expected = snapshot(&parent);
    expected.insert(
        root.join("src/lib/Q.mr"),
        Some(SAFE_FIXED.as_bytes().to_vec()),
    );
    let run = project_command(&root).arg("fix").output().unwrap();
    assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
    assert_eq!(snapshot(&parent), expected);
}

#[cfg(unix)]
#[test]
fn fix_refuses_a_source_link_and_keeps_the_outside_file() {
    let outside = project("cli-fix-link-out", MANIFEST, BOTH_FIXES);
    let root = project("cli-fix-link", MANIFEST, HELLO);
    let path = root.join("src/Program.mr");
    let target = outside.join("src/Program.mr");
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let run = project_command(&root)
        .args(["fix", "--message-format", "json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
    assert!(diagnostic_codes(&run).iter().any(|code| code == "MR0507"));
    assert!(path.is_symlink());
    assert_eq!(std::fs::read_to_string(target).unwrap(), BOTH_FIXES);
}

#[cfg(windows)]
#[test]
fn fix_reports_a_busy_file_and_leaves_the_source_alone() {
    let root = project("cli-fix-busy", MANIFEST, BOTH_FIXES);
    let path = root.join("src/Program.mr");
    let writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let run = project_command(&root)
        .args(["fix", "--message-format", "json"])
        .output()
        .unwrap();
    drop(writer);
    assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
    let output = stderr(&run);
    let outcome: serde_json::Value = serde_json::from_str(output.lines().next().unwrap()).unwrap();
    assert_eq!(outcome["schema"], "mora.fix/1");
    assert_eq!(outcome["applied"], false);
    assert_eq!(outcome["reason"], "file is open elsewhere");
    assert_eq!(std::fs::read_to_string(path).unwrap(), BOTH_FIXES);
}

#[cfg(windows)]
#[test]
fn fix_refuses_a_source_junction_and_keeps_the_outside_file() {
    let outside = project("cli-fix-junction-out", MANIFEST, BOTH_FIXES);
    let root = project("cli-fix-junction", MANIFEST, HELLO);
    mora_test_support::junction(&root.join("src").join("lib"), &outside.join("src"));
    let run = project_command(&root)
        .args(["fix", "--message-format", "json"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
    assert!(diagnostic_codes(&run).iter().any(|code| code == "MR0507"));
    assert_eq!(
        std::fs::read_to_string(outside.join("src/Program.mr")).unwrap(),
        BOTH_FIXES
    );
}

#[cfg(unix)]
#[test]
fn fix_escapes_a_refused_file_in_human_and_json_outcomes() {
    let root = project("cli-fix-escapes", MANIFEST, HELLO);
    let file = "src/Q\u{1b}\u{2028}.mr";
    let path = root.join(file);
    std::fs::write(&path, BOTH_FIXES).unwrap();
    let _mode = mora_test_support::ModeGuard::set(&path, 0o400);
    for format in ["human", "json"] {
        let run = project_command(&root)
            .args(["fix", "--message-format", format])
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
        let text = stderr(&run);
        assert!(!text.contains([ESC, '\u{2028}']));
        let first = text.lines().next().unwrap();
        if format == "json" {
            let value: serde_json::Value = serde_json::from_str(first).unwrap();
            assert_eq!(value["schema"], "mora.fix/1");
            assert_eq!(value["applied"], false);
            assert_eq!(value["code"], "MR0111");
            assert_eq!(value["file"], file);
            assert_eq!(value["reason"], "file is read-only");
        } else {
            assert!(first.contains("Q\\u{1b}\\u{2028}.mr"), "{text}");
            assert!(first.contains("skipped MR0111"), "{text}");
            assert!(first.contains("file is read-only"), "{text}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), BOTH_FIXES);
    }
}

#[test]
fn project_check_marks_a_repeated_modifier_fix_safe_in_json() {
    let root = project(
        "cli-safe-modifier",
        MANIFEST,
        "struct Q { public public X: int; }\n",
    );
    let result = project_command(&root)
        .args(["check", "--message-format", "json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
    let diagnostic: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(diagnostic["code"], "MR0111");
    assert_eq!(diagnostic["fixes"][0]["applicability"], "safe");
}

#[test]
fn project_check_orders_json_diagnostics_identically_across_runs() {
    let root = project_with_three_errors("cli-order-json");
    let check = || {
        let result = project_command(&root)
            .args(["check", "--message-format", "json"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
        result
    };
    let first = check();
    assert_eq!(first.stderr, check().stderr);
    let paths: Vec<_> = stderr(&first)
        .lines()
        .map(|line| {
            let diagnostic: serde_json::Value = serde_json::from_str(line).unwrap();
            diagnostic["primary"]["span"]["file"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(paths, ["src/A.mr", "src/B.mr", "src/Program.mr"]);
}

#[test]
fn project_check_orders_human_diagnostics_by_path() {
    let root = project_with_three_errors("cli-order-human");
    let result = project_command(&root).arg("check").output().unwrap();
    let shown = stderr(&result);
    assert_eq!(result.status.code(), Some(1), "{shown}");
    let a = shown.find("src/A.mr:").unwrap();
    let b = shown.find("src/B.mr:").unwrap();
    let program = shown.find("src/Program.mr:").unwrap();
    assert!(a < b && b < program, "{shown}");
}

#[test]
fn project_check_reports_namespace_and_source_diagnostics_together() {
    let root = project(
        "cli-namespace",
        "[project]\nname = 'hello'\nnamespace = 'Std'\n",
        "let x: int = \"wrong\";\n",
    );
    let result = project_command(&root)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
    assert_eq!(diagnostic_codes(&result), ["MR0503", "MR0203"]);
    assert!(!root.join("target").exists());
}

#[test]
fn project_check_names_invalid_manifest_fields_before_any_write() {
    for (case, manifest, code) in [
        ("bad-name", "[project]\nname = '-bad'\n", "MR0504"),
        (
            "bad-namespace",
            "[project]\nname = 'hello'\nnamespace = 'Bad..Name'\n",
            "MR0504",
        ),
        (
            "bad-entry",
            "[project]\nname = 'hello'\nentry = 'src/../x.mr'\n",
            "MR0505",
        ),
        (
            "absolute-entry",
            "[project]\nname = 'hello'\nentry = '/src/a.mr'\n",
            "MR0505",
        ),
        (
            "dependencies",
            "[project]\nname = 'hello'\n[dependencies]\n",
            "MR0508",
        ),
    ] {
        let root = project(&format!("cli-{case}"), manifest, HELLO);
        for command in ["check", "build", "run"] {
            let result = project_command(&root)
                .args(["--message-format", "json", command])
                .output()
                .unwrap();
            assert_eq!(
                result.status.code(),
                Some(1),
                "{command}: {}",
                stderr(&result)
            );
            assert_eq!(diagnostic_codes(&result), [code]);
        }
        assert!(!root.join("target").exists());
    }
}

#[test]
fn project_entry_is_required_only_for_an_app_without_a_main() {
    let root = project("cli-missing-entry", MANIFEST, "Helper() {}\n");
    for command in ["check", "build", "run"] {
        let result = project_command(&root)
            .args(["--message-format", "json", command])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(1),
            "{command}: {}",
            stderr(&result)
        );
        assert_eq!(diagnostic_codes(&result), ["MR0511"]);
        assert!(!root.join("target").exists());
    }
    let explicit = format!("{MANIFEST}entry = 'src/Unavailable.mr'\n");
    std::fs::write(root.join("mora.toml"), explicit).unwrap();
    let result = project_command(&root)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    let diagnostic: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(diagnostic["primary"]["span"]["line_start"], 3);
    std::fs::write(root.join("src/A.mr"), "Main(): int { return 7; }\n").unwrap();
    let result = project_command(&root).arg("check").output().unwrap();
    assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));

    std::fs::write(root.join("mora.toml"), format!("{MANIFEST}kind = 'lib'\n")).unwrap();
    std::fs::remove_file(root.join("src/A.mr")).unwrap();
    let result = project_command(&root).arg("check").output().unwrap();
    assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));
    for command in ["build", "run"] {
        let result = project_command(&root)
            .args(["--message-format", "json", command])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(1),
            "{command}: {}",
            stderr(&result)
        );
        assert_eq!(diagnostic_codes(&result), ["MR0508"]);
        assert!(stderr(&result).contains("M3.14"));
    }
    assert!(!root.join("target").exists());
}

#[test]
fn project_build_publishes_the_clif_it_is_asked_for() {
    let root = project("cli-emit-clif", MANIFEST, HELLO);
    let built = project_command_with_runtime(&root)
        .args(["build", "--emit", "clif"])
        .output()
        .unwrap();
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let clif = std::fs::read_to_string(root.join("target/dev/hello.clif")).unwrap();
    assert!(clif.contains("function "), "{clif}");
    assert!(clif.contains("; __mora_main"), "{clif}");
}

#[test]
fn project_build_refuses_a_relative_toolchain_before_writing() {
    let root = project("cli-invalid-toolchain", MANIFEST, HELLO);
    let result = project_command(&root)
        .env("MORA_LIB", "relative")
        .arg("build")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
    assert!(stderr(&result).contains("MORA_LIB"), "{}", stderr(&result));
    assert!(!root.join("target").exists());
}

#[test]
fn an_empty_toolchain_folder_variable_means_it_is_unset() {
    let root = project("cli-empty-toolchain", MANIFEST, HELLO);
    let unset = project_command(&root).arg("build").output().unwrap();
    let empty = project_command(&root)
        .env("MORA_LIB", "")
        .arg("build")
        .output()
        .unwrap();
    assert_eq!(empty.status.code(), unset.status.code());
    assert_eq!(stderr(&empty), stderr(&unset));
    assert!(
        !stderr(&empty).contains("absolute path"),
        "{}",
        stderr(&empty)
    );
}

#[cfg(unix)]
#[test]
fn a_linked_manifest_in_a_parent_folder_is_refused() {
    use std::os::unix::fs::symlink;
    let root = project("cli-linked-parent-manifest", MANIFEST, HELLO);
    let real = root.join("real.toml");
    std::fs::rename(root.join("mora.toml"), &real).unwrap();
    symlink(&real, root.join("mora.toml")).unwrap();
    let child = root.join("child");
    std::fs::create_dir(&child).unwrap();
    let result = project_command(&child)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
    assert_eq!(diagnostic_codes(&result), ["MR0507"]);
}

#[test]
fn project_verbose_output_is_only_on_stderr() {
    let root = project("cli-verbose", MANIFEST, HELLO);
    for format in ["human", "json"] {
        let result = project_command(&root)
            .args(["--verbose", "--message-format", format, "check"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));
        assert!(result.stdout.is_empty());
        assert!(
            stderr(&result).contains("source file"),
            "{}",
            stderr(&result)
        );
    }
}

#[cfg(unix)]
#[test]
fn project_diagnostics_quote_control_characters_on_the_terminal() {
    let root = project(
        "cli-terminal-controls",
        MANIFEST,
        "Helper(): int { return unknown; }\n",
    );
    std::fs::rename(root.join("src/Program.mr"), root.join("src/A\u{1b}.mr")).unwrap();
    let human = project_command(&root)
        .args(["--color", "never", "check"])
        .output()
        .unwrap();
    assert_eq!(human.status.code(), Some(1));
    assert!(!stderr(&human).contains(ESC), "{}", stderr(&human));
    assert!(stderr(&human).contains("A\\u{1b}.mr"), "{}", stderr(&human));

    let json = project_command(&root)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    assert_eq!(json.status.code(), Some(1));
    assert!(stderr(&json).contains("A\\u001b.mr"), "{}", stderr(&json));
}

#[cfg(unix)]
#[test]
fn project_diagnostics_quote_line_separators_and_zero_width_characters() {
    let root = project(
        "cli-terminal-hidden",
        MANIFEST,
        "Helper(): int { return unknown; }\n",
    );
    std::fs::rename(
        root.join("src/Program.mr"),
        root.join("src/B\u{2028}x\u{200b}.mr"),
    )
    .unwrap();
    let human = project_command(&root)
        .args(["--color", "never", "--verbose", "check"])
        .output()
        .unwrap();
    assert_eq!(human.status.code(), Some(1));
    assert!(!stderr(&human).contains(['\u{2028}', '\u{200b}']));
    assert!(
        stderr(&human).contains("B\\u{2028}x\\u{200b}.mr"),
        "{}",
        stderr(&human)
    );

    let json = project_command(&root)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    assert_eq!(json.status.code(), Some(1));
    assert!(!stderr(&json).contains(['\u{2028}', '\u{200b}']));
    assert!(
        stderr(&json).contains("B\\u2028x\\u200b.mr"),
        "{}",
        stderr(&json)
    );
}

#[cfg(unix)]
#[test]
fn project_search_stops_before_an_others_writable_ancestor() {
    use std::os::unix::fs::PermissionsExt;
    let root = project("cli-unsafe-parent", MANIFEST, HELLO);
    let child = root.join("child");
    std::fs::create_dir(&child).unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let result = project_command(&child).arg("check").output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(stderr(&result).contains(root.file_name().unwrap().to_str().unwrap()));
    assert_eq!(
        project_command(&root)
            .arg("check")
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
}

/// The search passes an ancestor its group can write only when that group is
/// the user's private group and the folder has no access ACL (folder table row 1, §17.11). Which
/// one the test folder gets depends on the machine (a private group on most
/// Linux systems, the shared `staff` on macOS), so the expectation is read the
/// way the search reads it, and either outcome is asserted.
#[cfg(unix)]
#[test]
fn project_search_passes_a_group_writable_ancestor_only_for_the_users_own_group() {
    use std::os::unix::fs::PermissionsExt;
    let root = project("cli-group-writable-parent", MANIFEST, HELLO);
    let child = root.join("child/deeper");
    std::fs::create_dir_all(&child).unwrap();
    // Only the project folder is group-writable, so a stop names it.
    searchable(&root.join("child"));
    searchable(&child);
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o775)).unwrap();
    let private = mora_driver::test_support::group_may_write_ancestor(root.path()).unwrap();
    let result = project_command(&child).arg("check").output().unwrap();
    if private {
        assert_eq!(result.status.code(), Some(0), "{}", stderr(&result));
    } else {
        // A group with other members could put a manifest there.
        assert_eq!(result.status.code(), Some(1), "{}", stderr(&result));
        let stopped = format!(
            "cannot read {}: no project found; stopped here",
            root.display()
        );
        assert!(stderr(&result).contains(&stopped), "{}", stderr(&result));
    }
    // The folder the search starts in is searched whatever its mode.
    let here = project_command(&root).arg("check").output().unwrap();
    assert_eq!(here.status.code(), Some(0), "{}", stderr(&here));
}

#[cfg(windows)]
#[test]
fn project_search_stops_at_an_ancestor_outside_the_user_profile() {
    let root = project("cli-outside-profile", MANIFEST, HELLO);
    let child = root.join("child");
    std::fs::create_dir(&child).unwrap();
    let elsewhere = mora_test_support::Scratch::in_temp("cli-profile-elsewhere");
    let inside = project_command(&child)
        .env("USERPROFILE", root.path())
        .arg("check")
        .output()
        .unwrap();
    assert_eq!(inside.status.code(), Some(0), "{}", stderr(&inside));
    let outside = project_command(&child)
        .env("USERPROFILE", elsewhere.path())
        .arg("check")
        .output()
        .unwrap();
    assert_eq!(outside.status.code(), Some(1), "{}", stderr(&outside));
    assert!(stderr(&outside).contains("stopped"), "{}", stderr(&outside));
    let missing = project_command(&child)
        .env("USERPROFILE", root.join("no-such-profile"))
        .arg("check")
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1), "{}", stderr(&missing));
    assert!(stderr(&missing).contains("stopped"), "{}", stderr(&missing));
}

#[cfg(unix)]
#[test]
fn project_commands_refuse_a_fifo_manifest_and_cyclic_source_link() {
    use std::os::unix::fs::symlink;
    let root = project("cli-special-inputs", MANIFEST, HELLO);
    symlink(root.join("src"), root.join("src/Cycle")).unwrap();
    let output = project_command(&root)
        .args(["--message-format", "json", "check"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(diagnostic_codes(&output), ["MR0507"]);

    let manifest = root.join("mora.toml");
    std::fs::remove_file(&manifest).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(manifest)
            .status()
            .unwrap()
            .success()
    );
    let mut child = project_command(&root)
        .args(["--message-format", "json", "check"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("a FIFO manifest blocked check");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(diagnostic_codes(&output), ["MR0507"]);
    assert!(!root.join("target").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn project_write_failures_do_not_change_the_diagnostic_failure_status() {
    let root = project(
        "cli-closed-diagnostic-stream",
        MANIFEST,
        "let a = unknown;\n",
    );
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let result = project_command(&root)
        .arg("check")
        .stderr(writer)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
}

#[test]
fn project_build_refuses_unsafe_linker_arguments_before_writing() {
    use mora_target::{LinkerFlavor, ObjectFormat, Target};

    let root = project("cli-target-arguments", MANIFEST, HELLO);
    let output = root.join("outside");
    for (flavor, format, arguments) in [
        (
            LinkerFlavor::LdLld,
            ObjectFormat::Elf,
            ["--output=outside", "@args", "--plugin=ext.so"],
        ),
        (
            LinkerFlavor::Ld64,
            ObjectFormat::Macho,
            ["-o", "@args", "-plugin"],
        ),
        (
            LinkerFlavor::LldLink,
            ObjectFormat::Coff,
            ["/out:outside", "@args", "/load:ext.dll"],
        ),
        (
            LinkerFlavor::WasmLd,
            ObjectFormat::Wasm,
            ["--output=outside", "@args", "--plugin=ext.so"],
        ),
    ] {
        for argument in arguments {
            let mut target = Target::host().unwrap();
            target.linker.flavor = flavor;
            target.linker.args = vec![argument.to_owned()];
            target.object_format = format;
            std::fs::write(root.join("target.toml"), toml::to_string(&target).unwrap()).unwrap();
            let result = project_command(&root)
                .args(["build", "--target", "target.toml"])
                .output()
                .unwrap();
            assert_eq!(
                result.status.code(),
                Some(1),
                "{flavor:?} {argument}: {}",
                stderr(&result)
            );
            assert!(stderr(&result).contains(argument), "{}", stderr(&result));
            assert!(!root.join("target").exists());
            assert!(!output.exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn a_removed_current_directory_is_an_actionable_failure() {
    let root = mora_test_support::Scratch::new(env!("CARGO_TARGET_TMPDIR"), "cli-removed-cwd");
    let current = root.join("current");
    std::fs::create_dir(&current).unwrap();
    let output = Command::new("/bin/sh")
        .current_dir(&current)
        .args(["-c", "rmdir \"$1\" && exec \"$2\" check", "mora-test"])
        .arg(&current)
        .arg(env!("CARGO_BIN_EXE_mora"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot read the current directory"),
        "{}",
        stderr(&output)
    );
}

/// A process limit of one makes the compiler's thread impossible to start
/// for any user without the privilege to exceed it. Only Linux counts a
/// thread against that limit; macOS counts processes alone, so its thread
/// would start.
#[cfg(target_os = "linux")]
#[test]
fn a_project_command_says_so_when_the_compiler_thread_cannot_start() {
    let privileged = Command::new("id").arg("-u").output().unwrap().stdout == b"0\n";
    let root = project("cli-no-compiler-thread", MANIFEST, HELLO);
    let output = Command::new("bash")
        .current_dir(&root)
        .args(["-c", "ulimit -u 1 && exec \"$0\" check"])
        .arg(env!("CARGO_BIN_EXE_mora"))
        .output()
        .unwrap();
    if !privileged {
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        assert!(
            stderr(&output).contains("cannot start the compiler"),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn a_link_failure_names_the_missing_toolchain_file_and_cleans_up() {
    let root = project("cli-uninstalled-linker", MANIFEST, HELLO);
    let lib = root.join("lib");
    std::fs::create_dir(&lib).unwrap();
    let output = project_command(&root)
        .env("MORA_LIB", &lib)
        .arg("build")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("libmora_rt"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        std::fs::read_dir(root.join("target/mora/tmp"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn a_rejected_codegen_target_is_an_ordinary_build_failure() {
    let root = project("cli-unsupported-codegen", MANIFEST, HELLO);
    let mut target = mora_target::Target::host().unwrap();
    target.triple = format!("{}-unknown-none", target.arch);
    let description = toml::to_string(&target).unwrap();
    std::fs::write(root.join("custom.toml"), description).unwrap();
    let output = project_command(&root)
        .args(["build", "--target", "custom.toml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("not supported"),
        "{}",
        stderr(&output)
    );
    assert!(!root.join("target").exists());
}

#[test]
fn a_mir_emit_includes_every_reachable_function() {
    let root = project(
        "cli-mir-functions",
        MANIFEST,
        "Helper(value: int): int => value;\nMain(): int => Helper(7);\n",
    );
    let output = project_command_with_runtime(&root)
        .args(["build", "--emit", "mir"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let mir = std::fs::read_to_string(root.join("target/dev/hello.mir")).unwrap();
    assert!(mir.contains("fn Hello.Main"), "{mir}");
    assert!(mir.contains("fn Hello.Helper"), "{mir}");
}

#[test]
fn a_benchmark_can_reuse_the_prepared_toolchain_location() {
    let lib = support::development_lib(None).unwrap();
    assert_eq!(support::development_lib(Some(&lib)).unwrap(), lib);
}
