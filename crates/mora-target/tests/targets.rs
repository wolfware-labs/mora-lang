// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Built-in target descriptions, the rules every description follows, and
//! `--target` resolution (§19.4).

use std::path::Path;

use mora_target::{
    Capability, Endian, Error, Executable, MACOS_DEPLOYMENT_TARGET, Runtime, RuntimeBuild, Target,
    builtin_names, is_library_name, is_portable_file_name,
};
use mora_test_support::repo_root;

fn test32() -> String {
    std::fs::read_to_string(repo_root().join("tests/targets/test32.toml")).unwrap()
}

fn x86_64_linux() -> String {
    std::fs::read_to_string(repo_root().join("targets/x86_64-linux.toml")).unwrap()
}

/// The names of the files in `dir`, sorted.
fn file_names(dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    files
}

#[test]
fn every_file_in_targets_is_built_in() {
    let files = file_names(&repo_root().join("targets"));
    let mut names: Vec<String> = builtin_names().map(|name| format!("{name}.toml")).collect();
    names.sort();
    assert_eq!(files, names);
}

#[test]
fn every_builtin_parses_under_its_own_name() {
    for name in builtin_names() {
        let target = Target::builtin(name).unwrap();
        assert_eq!(target.name, name);
    }
}

#[test]
fn only_riscv64gc_linux_requests_a_static_executable() {
    for name in builtin_names() {
        let target = Target::builtin(name).unwrap();
        let expected = (name == "riscv64gc-linux").then_some(Executable::Static);
        assert_eq!(target.linker.executable, expected, "{name}");
    }
    let explicit = x86_64_linux() + "\nexecutable = \"static-pie\"\n";
    let target = Target::parse(&explicit).unwrap();
    assert_eq!(target.linker.executable, Some(Executable::StaticPie));
}

#[test]
fn descriptions_round_trip() {
    let mut targets: Vec<Target> = builtin_names()
        .map(|name| Target::builtin(name).unwrap())
        .collect();
    targets.push(Target::parse(&test32()).unwrap());
    for target in targets {
        let text = toml::to_string(&target).unwrap();
        assert_eq!(Target::parse(&text).unwrap(), target, "{text}");
    }
}

#[test]
fn test32_has_32_bit_pointers() {
    let target = Target::parse(&test32()).unwrap();
    assert_eq!(target.pointer_width, 32);
    assert_eq!(target.pointer_bytes(), 4);
    assert_eq!(target.align.pointer, 4);
}

#[test]
fn cfg_values_come_from_the_description() {
    let target = Target::builtin("riscv64gc-linux").unwrap();
    assert_eq!(target.cfg(), [("Os", "linux"), ("Arch", "riscv64")]);
    let target = Target::builtin("aarch64-macos").unwrap();
    assert_eq!(target.cfg(), [("Os", "macos"), ("Arch", "aarch64")]);
}

#[test]
fn has_reads_the_capability_list() {
    let target = Target::builtin("x86_64-windows").unwrap();
    assert!(target.has(Capability::Net));
    let target = Target::parse(&test32()).unwrap();
    assert!(target.has(Capability::Heap));
    assert!(!target.has(Capability::Stdio));
}

#[test]
fn an_unknown_key_is_an_error() {
    let text = x86_64_linux().replace("endian =", "colour = \"red\"\nendian =");
    let message = Target::parse(&text).unwrap_err();
    assert!(message.contains("colour"), "{message}");
}

#[test]
fn an_unknown_key_in_a_table_is_an_error() {
    let text = x86_64_linux().replace("[align]\n", "[align]\ni128 = 16\n");
    let message = Target::parse(&text).unwrap_err();
    assert!(message.contains("i128"), "{message}");
}

#[test]
fn a_missing_key_is_an_error() {
    let text = x86_64_linux().replace("endian = \"little\"\n", "");
    let message = Target::parse(&text).unwrap_err();
    assert!(message.contains("endian"), "{message}");
}

#[test]
fn rule_breaks_are_errors() {
    let cases = [
        (
            "pointer-width = 64",
            "pointer-width = 16",
            "`pointer-width` must be 32 or 64",
        ),
        ("i32 = 4", "i32 = 3", "`align.i32` must be a power of two"),
        (
            "i64 = 8",
            "i64 = 16",
            "`align.i64` must be a power of two no larger than 8",
        ),
        (
            "\"heap\", \"threads\"",
            "\"heap\", \"heap\"",
            "listed twice",
        ),
        ("\"heap\", \"threads\"", "\"heap\", \"gpu\"", "gpu"),
        (
            "flavor = \"ld.lld\"",
            "flavor = \"lld-link\"",
            "`object-format` is elf",
        ),
        (
            "flavor = \"ld.lld\"",
            "flavor = \"wasm-ld\"",
            "reads wasm objects",
        ),
        (
            "triple = \"x86_64-unknown-linux-musl\"",
            "triple = \"\"",
            "`triple` must start with",
        ),
        ("os = \"linux\"", "os = \"Linux\"", "`os` must be lowercase"),
        (
            "name = \"x86_64-linux\"",
            "name = \"\"",
            "`name` must start with",
        ),
        (
            "name = \"x86_64-linux\"",
            "name = \"-x86_64-linux\"",
            "`name` must start with a lowercase letter or a digit",
        ),
        ("backend = \"cranelift\"", "backend = \"llvm\"", "llvm"),
    ];
    for (from, to, expected) in cases {
        let text = x86_64_linux().replacen(from, to, 1);
        assert_ne!(text, x86_64_linux(), "{from}");
        let message = Target::parse(&text).unwrap_err();
        assert!(message.contains(expected), "{to}: {message}");
    }
}

/// The descriptions in `tests/targets/rejected/`, by file name, and a part of
/// the error each one gets.
const REJECTED: &[(&str, &str)] = &[
    (
        "aapcs-64-bit.toml",
        "`call-conv` aapcs needs a `pointer-width` of 32, not 64",
    ),
    (
        "aapcs-arch.toml",
        "`call-conv` aapcs is not a convention of `arch` `riscv32`",
    ),
    (
        "args-ld-lld-library.toml",
        r#"`linker.args` may not hold "-L/tmp" for ld.lld"#,
    ),
    (
        "args-ld-lld-output.toml",
        r#"`linker.args` may not hold "-o" for ld.lld"#,
    ),
    (
        "args-ld-lld-plugin.toml",
        r#"`linker.args` may not hold "--load-pass-plugin=pass.so" for ld.lld"#,
    ),
    (
        "args-ld-lld-positional.toml",
        r#"`linker.args` may not hold "extra.o" for ld.lld"#,
    ),
    (
        "args-ld-lld-response-file.toml",
        r#"`linker.args` may not hold "@link.rsp" for ld.lld"#,
    ),
    (
        "args-ld-lld-script.toml",
        r#"`linker.args` may not hold "--script=link.ld" for ld.lld"#,
    ),
    (
        "args-ld64-library.toml",
        r#"`linker.args` may not hold "-L/tmp" for ld64"#,
    ),
    (
        "args-ld64-output.toml",
        r#"`linker.args` may not hold "-o" for ld64"#,
    ),
    (
        "args-ld64-plugin.toml",
        r#"`linker.args` may not hold "-lto_library" for ld64"#,
    ),
    (
        "args-ld64-positional.toml",
        r#"`linker.args` may not hold "extra.o" for ld64"#,
    ),
    (
        "args-ld64-response-file.toml",
        r#"`linker.args` may not hold "@link.rsp" for ld64"#,
    ),
    (
        "args-ld64-script.toml",
        r#"`linker.args` may not hold "-exported_symbols_list" for ld64"#,
    ),
    (
        "args-lld-link-library.toml",
        r#"`linker.args` may not hold "-DEFAULTLIB:extra.lib" for lld-link"#,
    ),
    (
        "args-lld-link-output.toml",
        r#"`linker.args` may not hold "/OUT:program.exe" for lld-link"#,
    ),
    (
        "args-lld-link-plugin.toml",
        r#"`linker.args` may not hold "-lldltocache:cache" for lld-link"#,
    ),
    (
        "args-lld-link-positional.toml",
        r#"`linker.args` may not hold "extra.obj" for lld-link"#,
    ),
    (
        "args-lld-link-response-file.toml",
        r#"`linker.args` may not hold "@link.rsp" for lld-link"#,
    ),
    (
        "args-lld-link-script.toml",
        r#"`linker.args` may not hold "/def:exports.def" for lld-link"#,
    ),
    (
        "args-wasm-ld-library.toml",
        r#"`linker.args` may not hold "-L/tmp" for wasm-ld"#,
    ),
    (
        "args-wasm-ld-output.toml",
        r#"`linker.args` may not hold "-o" for wasm-ld"#,
    ),
    (
        "args-wasm-ld-plugin.toml",
        r#"`linker.args` may not hold "--mllvm=-load=pass.so" for wasm-ld"#,
    ),
    (
        "args-wasm-ld-positional.toml",
        r#"`linker.args` may not hold "extra.o" for wasm-ld"#,
    ),
    (
        "args-wasm-ld-response-file.toml",
        r#"`linker.args` may not hold "@link.rsp" for wasm-ld"#,
    ),
    (
        "args-wasm-ld-script.toml",
        r#"`linker.args` may not hold "--allow-undefined-file=symbols.txt" for wasm-ld"#,
    ),
    (
        "call-conv-arch.toml",
        "`call-conv` sysv64 is not a convention of `arch` `aarch64`",
    ),
    ("executable-bool.toml", "wanted string or table"),
    (
        "executable-lld-link-static-pie.toml",
        "`linker.executable` requires ld.lld",
    ),
    (
        "executable-lld-link-static.toml",
        "`linker.executable` requires ld.lld",
    ),
    ("executable-pie.toml", "unknown variant `pie`"),
    (
        "name-65-bytes.toml",
        "`name` must be at most 64 bytes, not 65",
    ),
    (
        "name-com1-uppercase.toml",
        "`name` must not be a device name Windows reserves",
    ),
    (
        "name-nul.toml",
        "`name` must not be a device name Windows reserves",
    ),
    (
        "pointer-width-x86_64-32.toml",
        "`call-conv` sysv64 needs a `pointer-width` of 64, not 32",
    ),
    (
        "triple-con-extension.toml",
        "`triple` must not be a device name Windows reserves",
    ),
    ("triple-control.toml", "`triple` must start with"),
    ("triple-dot-dot.toml", "`triple` must start with"),
    ("triple-leading-dash.toml", "`triple` must start with"),
    (
        "triple-lpt9-extension.toml",
        "`triple` must not be a device name Windows reserves",
    ),
    ("triple-slash.toml", "`triple` must start with"),
    ("triple-space.toml", "`triple` must start with"),
    ("triple-trailing-dot.toml", "`triple` must not end in `.`"),
    ("triple-uppercase.toml", "`triple` must start with"),
];

#[test]
fn every_rejected_description_names_its_rule() {
    let dir = repo_root().join("tests/targets/rejected");
    let files = file_names(&dir);
    let listed: Vec<&str> = REJECTED.iter().map(|(file, _)| *file).collect();
    assert_eq!(files, listed);
    for (file, expected) in REJECTED {
        let err = Target::load(&dir.join(file)).unwrap_err();
        assert!(matches!(err, Error::Invalid { .. }), "{file}: {err}");
        let message = err.to_string();
        assert!(message.contains(expected), "{file}: {message}");
    }
}

/// `x86_64-linux` linked by `flavor`, with the `object-format` it reads and
/// `linker.args` set to `args`.
fn with_linker(flavor: &str, args: &[&str]) -> String {
    let format = match flavor {
        "ld.lld" => "elf",
        "lld-link" => "coff",
        "ld64" => "macho",
        "wasm-ld" => "wasm",
        _ => panic!("no linker flavor {flavor}"),
    };
    let args = toml::Value::Array(
        args.iter()
            .map(|arg| toml::Value::String((*arg).to_owned()))
            .collect(),
    );
    x86_64_linux()
        .replacen(
            "object-format = \"elf\"",
            &format!("object-format = \"{format}\""),
            1,
        )
        .replacen("flavor = \"ld.lld\"", &format!("flavor = \"{flavor}\""), 1)
        .replacen("args = [\"-static\"]", &format!("args = {args}"), 1)
}

#[test]
fn a_description_passes_its_linker_the_listed_arguments() {
    let allowed: &[(&str, &[&str])] = &[
        ("ld.lld", &[]),
        ("ld.lld", &["-static", "--gc-sections", "-O0", "-O1", "-O2"]),
        (
            "ld.lld",
            &[
                "-z",
                "noexecstack",
                "-z",
                "relro",
                "-z",
                "now",
                "-z",
                "text",
                "-z",
                "separate-code",
            ],
        ),
        ("lld-link", &[]),
        (
            "lld-link",
            &[
                "-subsystem:console",
                "-subsystem:windows",
                "/SUBSYSTEM:Console,6.2",
                "-Subsystem:WINDOWS,10.0",
                "/subsystem:console,10.0",
            ],
        ),
        (
            "lld-link",
            &[
                "-stack:8388608",
                "/STACK:8388608,4096",
                "-Stack:1",
                "/stack:0",
            ],
        ),
        ("ld64", &[]),
        ("ld64", &["-dead_strip"]),
        ("wasm-ld", &[]),
        ("wasm-ld", &["--gc-sections", "--strip-debug"]),
    ];
    for (flavor, args) in allowed {
        let target = Target::parse(&with_linker(flavor, args))
            .unwrap_or_else(|message| panic!("{flavor} {args:?}: {message}"));
        assert_eq!(target.linker.args, *args, "{flavor}");
    }
}

#[test]
fn every_other_linker_argument_is_refused() {
    // Each case: the flavor, its `linker.args`, and the argument refused.
    let refused: &[(&str, &[&str], &str)] = &[
        ("ld.lld", &["-o", "out"], "-o"),
        ("ld.lld", &["-oout"], "-oout"),
        ("ld.lld", &["--output=out"], "--output=out"),
        ("ld.lld", &["-static", "@link.rsp"], "@link.rsp"),
        ("ld.lld", &["--plugin", "x.so"], "--plugin"),
        ("ld.lld", &["-plugin-opt=O3"], "-plugin-opt=O3"),
        ("ld.lld", &["--plugin-opt=O3"], "--plugin-opt=O3"),
        (
            "ld.lld",
            &["--load-pass-plugin=x.so"],
            "--load-pass-plugin=x.so",
        ),
        ("ld.lld", &["-T", "link.ld"], "-T"),
        ("ld.lld", &["--script", "link.ld"], "--script"),
        ("ld.lld", &["-L", "/tmp"], "-L"),
        ("ld.lld", &["-lc"], "-lc"),
        ("ld.lld", &["-Map", "out.map"], "-Map"),
        ("ld.lld", &["--reproduce", "out.tar"], "--reproduce"),
        ("ld.lld", &["extra.o"], "extra.o"),
        ("ld.lld", &["-O3"], "-O3"),
        ("ld.lld", &["-STATIC"], "-STATIC"),
        ("ld.lld", &["--static"], "--static"),
        ("ld.lld", &["-zrelro"], "-zrelro"),
        ("ld.lld", &[" -static"], " -static"),
        ("ld.lld", &["-static\n"], "-static\n"),
        ("ld.lld", &[""], ""),
        ("ld.lld", &["-dead_strip"], "-dead_strip"),
        ("lld-link", &["-out:program.exe"], "-out:program.exe"),
        ("lld-link", &["/OUT:program.exe"], "/OUT:program.exe"),
        ("lld-link", &["@link.rsp"], "@link.rsp"),
        ("lld-link", &["/lldltocache:cache"], "/lldltocache:cache"),
        ("lld-link", &["/libpath:C:\\lib"], "/libpath:C:\\lib"),
        (
            "lld-link",
            &["/defaultlib:extra.lib"],
            "/defaultlib:extra.lib",
        ),
        (
            "lld-link",
            &["-subsystem:console", "extra.obj"],
            "extra.obj",
        ),
        ("lld-link", &["-subsystem:native"], "-subsystem:native"),
        (
            "lld-link",
            &["-subsystem:console,6"],
            "-subsystem:console,6",
        ),
        (
            "lld-link",
            &["-subsystem:console,6."],
            "-subsystem:console,6.",
        ),
        (
            "lld-link",
            &["-subsystem:console,.2"],
            "-subsystem:console,.2",
        ),
        (
            "lld-link",
            &["-subsystem:console,6.2,1"],
            "-subsystem:console,6.2,1",
        ),
        ("lld-link", &["-subsystem:"], "-subsystem:"),
        ("lld-link", &["-subsystem"], "-subsystem"),
        ("lld-link", &["-stack:"], "-stack:"),
        ("lld-link", &["-stack:0x100"], "-stack:0x100"),
        ("lld-link", &["-stack:1,"], "-stack:1,"),
        ("lld-link", &["-stack:1,2,3"], "-stack:1,2,3"),
        ("lld-link", &["-stack:-1"], "-stack:-1"),
        ("lld-link", &["--subsystem:console"], "--subsystem:console"),
        ("lld-link", &["subsystem:console"], "subsystem:console"),
        ("lld-link", &["\\subsystem:console"], "\\subsystem:console"),
        ("lld-link", &["-subsystem:console "], "-subsystem:console "),
        ("lld-link", &["-static"], "-static"),
        ("ld64", &["-o", "out"], "-o"),
        ("ld64", &["@link.rsp"], "@link.rsp"),
        ("ld64", &["-lto_library", "libLTO.dylib"], "-lto_library"),
        ("ld64", &["-filelist", "inputs.txt"], "-filelist"),
        ("ld64", &["-L/tmp"], "-L/tmp"),
        ("ld64", &["-lSystem"], "-lSystem"),
        ("ld64", &["-dead_strip", "extra.o"], "extra.o"),
        ("ld64", &["-DEAD_STRIP"], "-DEAD_STRIP"),
        ("ld64", &["-static"], "-static"),
        ("wasm-ld", &["-o", "out"], "-o"),
        ("wasm-ld", &["@link.rsp"], "@link.rsp"),
        (
            "wasm-ld",
            &["--mllvm=-load=pass.so"],
            "--mllvm=-load=pass.so",
        ),
        ("wasm-ld", &["-L/tmp"], "-L/tmp"),
        ("wasm-ld", &["--gc-sections", "extra.o"], "extra.o"),
        ("wasm-ld", &["--GC-SECTIONS"], "--GC-SECTIONS"),
        ("wasm-ld", &["-S"], "-S"),
        ("wasm-ld", &["-static"], "-static"),
    ];
    for (flavor, args, arg) in refused {
        let message = Target::parse(&with_linker(flavor, args)).unwrap_err();
        assert!(
            message.contains(&format!(
                "`linker.args` may not hold {arg:?} for {flavor}, which a description may \
                 pass only "
            )),
            "{flavor} {args:?}: {message}"
        );
    }
}

#[test]
fn z_takes_one_listed_keyword_as_the_next_argument() {
    for (args, refused) in [
        (&["-z", "execstack"][..], r#""-z" followed by "execstack""#),
        (&["-z", "-static"][..], r#""-z" followed by "-static""#),
        (&["-z", "NOW"][..], r#""-z" followed by "NOW""#),
        (&["-static", "-z"][..], r#""-z" with nothing after it"#),
    ] {
        let message = Target::parse(&with_linker("ld.lld", args)).unwrap_err();
        assert!(
            message.contains(&format!("`linker.args` may not hold {refused} for ld.lld")),
            "{args:?}: {message}"
        );
    }
}

#[test]
fn a_refused_linker_argument_names_what_the_linker_may_take() {
    let cases = [
        (
            "ld.lld",
            "-o",
            "`-static`, `--gc-sections`, `-O0`, `-O1`, `-O2`, and `-z` followed by \
             `noexecstack`, `relro`, `now`, `text` or `separate-code`",
        ),
        (
            "lld-link",
            "-out:x",
            "`-subsystem:console` and `-subsystem:windows`, each optionally followed by \
             `,<major>.<minor>`, and `-stack:<reserve>`, optionally followed by `,<commit>`, \
             with decimal numbers, each spelled with `-` or `/` and in any letter case",
        ),
        ("ld64", "-o", "`-dead_strip`"),
        ("wasm-ld", "-o", "`--gc-sections` and `--strip-debug`"),
    ];
    for (flavor, arg, allowed) in cases {
        let message = Target::parse(&with_linker(flavor, &[arg])).unwrap_err();
        assert_eq!(
            message,
            format!(
                "`linker.args` may not hold {arg:?} for {flavor}, which a description may pass \
                 only {allowed}"
            )
        );
    }
}

#[test]
fn a_triple_is_lowercase_letters_digits_and_separators() {
    for triple in ["x86_64-unknown-linux-musl", "thumbv8m.main-none-eabi", "0x"] {
        let text = x86_64_linux().replacen("x86_64-unknown-linux-musl", triple, 1);
        assert_eq!(Target::parse(&text).unwrap().triple, triple);
    }
    let delete = format!("x{}", char::from(0x7f));
    for triple in ["", ".", "_x", "x/y", "x y", &delete, "xé"] {
        let text = x86_64_linux().replacen(
            "\"x86_64-unknown-linux-musl\"",
            &toml::Value::String(triple.to_owned()).to_string(),
            1,
        );
        let message = Target::parse(&text).unwrap_err();
        assert!(
            message.contains(
                "`triple` must start with a lowercase letter or a digit and hold only \
                 lowercase letters, digits, `_`, `.` and `-`"
            ),
            "{triple:?}: {message}"
        );
    }
}

/// `x86_64-linux` with `name` and `triple` replaced, for the path rules.
fn with_name_and_triple(name: &str, triple: &str) -> String {
    let quoted = |s: &str| toml::Value::String(s.to_owned()).to_string();
    x86_64_linux()
        .replacen("\"x86_64-linux\"", &quoted(name), 1)
        .replacen("\"x86_64-unknown-linux-musl\"", &quoted(triple), 1)
}

#[test]
fn a_reserved_device_name_is_refused_in_any_case_and_with_an_extension() {
    let mut reserved: Vec<String> = ["con", "prn", "aux", "nul"].map(str::to_owned).to_vec();
    for prefix in ["com", "lpt"] {
        reserved.extend((1..=9).map(|n| format!("{prefix}{n}")));
        // The superscript digits one, two and three of ISO-8859-1 too.
        reserved.extend(['\u{b9}', '\u{b2}', '\u{b3}'].map(|digit| format!("{prefix}{digit}")));
    }
    for word in &reserved {
        let upper = word.to_ascii_uppercase();
        let mixed = format!("{}{}", &upper[..1], &word[1..]);
        for name in [word.clone(), upper, mixed] {
            let message = Target::parse(&with_name_and_triple(&name, "x86_64-unknown-linux-musl"))
                .unwrap_err();
            assert!(
                message.contains("`name` must not be a device name Windows reserves"),
                "{name}: {message}"
            );
            for triple in [name.clone(), format!("{name}.txt"), format!("{name}.a.b")] {
                let message =
                    Target::parse(&with_name_and_triple("x86_64-linux", &triple)).unwrap_err();
                assert!(
                    message.contains("`triple` must not be a device name Windows reserves"),
                    "{triple}: {message}"
                );
            }
        }
    }
}

#[test]
fn a_name_that_only_starts_like_a_device_is_accepted() {
    for name in [
        "com10",
        "lpt",
        "nulx",
        "auxiliary",
        "con-x",
        "con_x",
        "xcon",
        // Three letters of a device and a fourth that is no digit.
        "coma",
        // Zero is no device number.
        "com0",
        "lpt0",
    ] {
        let target =
            Target::parse(&with_name_and_triple(name, "x86_64-unknown-linux-musl")).unwrap();
        assert_eq!(target.name, name);
    }
    for triple in [
        "com10.txt",
        "conx.y",
        "x.con",
        "a.nul",
        "comx.y",
        "com0.txt",
        "lpt0",
    ] {
        let target = Target::parse(&with_name_and_triple("x86_64-linux", triple)).unwrap();
        assert_eq!(target.triple, triple);
    }
    // Upper case is refused as upper case, not as a device.
    let message =
        Target::parse(&with_name_and_triple("LPTX", "x86_64-unknown-linux-musl")).unwrap_err();
    assert!(
        message.contains("`name` must start with a lowercase letter"),
        "{message}"
    );
}

#[test]
fn a_triple_must_not_end_in_a_dot() {
    for triple in ["a.", "x86_64.", "a.b."] {
        let message = Target::parse(&with_name_and_triple("x86_64-linux", triple)).unwrap_err();
        assert!(
            message.contains(&format!("`triple` must not end in `.`, not {triple:?}")),
            "{triple}: {message}"
        );
    }
}

#[test]
fn a_name_or_triple_is_at_most_64_bytes() {
    let at_limit = "a".repeat(64);
    let target = Target::parse(&with_name_and_triple(&at_limit, &at_limit)).unwrap();
    assert_eq!((target.name.len(), target.triple.len()), (64, 64));
    let over = "a".repeat(65);
    let message =
        Target::parse(&with_name_and_triple(&over, "x86_64-unknown-linux-musl")).unwrap_err();
    assert!(
        message.contains("`name` must be at most 64 bytes, not 65"),
        "{message}"
    );
    let message = Target::parse(&with_name_and_triple("x86_64-linux", &over)).unwrap_err();
    assert!(
        message.contains("`triple` must be at most 64 bytes, not 65"),
        "{message}"
    );
    // A value that also breaks the character rule is reported by its length,
    // so the message never quotes an over-long value.
    let upper = "A".repeat(65);
    let message =
        Target::parse(&with_name_and_triple(&upper, "x86_64-unknown-linux-musl")).unwrap_err();
    assert!(
        message.contains("`name` must be at most 64 bytes, not 65"),
        "{message}"
    );
    assert!(!message.contains(&upper), "{message}");
    // So is an over-long value that is also a device name before its `.`.
    let device = format!("con.{}", "a".repeat(200));
    let message = Target::parse(&with_name_and_triple("x86_64-linux", &device)).unwrap_err();
    assert!(
        message.contains("`triple` must be at most 64 bytes, not 204"),
        "{message}"
    );
    assert!(!message.contains(&device), "{message}");
    // A device name of exactly 64 bytes is within the limit, so it is
    // reported as a device name.
    let device = format!("con.{}", "a".repeat(60));
    let message = Target::parse(&with_name_and_triple("x86_64-linux", &device)).unwrap_err();
    assert!(
        message.contains("`triple` must not be a device name Windows reserves"),
        "{message}"
    );
}

#[test]
fn each_runtime_names_its_library_file() {
    assert_eq!(
        Runtime::Hosted.library(RuntimeBuild::Release),
        "libmora_rt.a"
    );
    assert_eq!(
        Runtime::Hosted.library(RuntimeBuild::Debug),
        "libmora_rt_debug.a"
    );
    assert_eq!(
        Runtime::Core.library(RuntimeBuild::Release),
        "libmora_rt_core.a"
    );
    assert_eq!(
        Runtime::Core.library(RuntimeBuild::Debug),
        "libmora_rt_core.a"
    );
}

#[test]
fn a_library_name_is_one_file_name_and_one_argument() {
    for name in [
        "c",
        "unwind",
        "ws2_32",
        "System",
        "clang_rt.builtins-x86_64",
    ] {
        assert!(is_library_name(name), "{name:?}");
    }
    for name in [
        "",
        "sub/x",
        "sub\\x",
        "../x",
        ":libc.a",
        "c -static",
        "c\n",
        "é",
    ] {
        assert!(!is_library_name(name), "{name:?}");
    }
}

/// A name the toolchain makes one file name of, such as a project's, is no
/// device name Windows reserves and is at most 64 bytes, on every host.
#[test]
fn a_portable_file_name_is_no_reserved_device_and_at_most_64_bytes() {
    let at_limit = "a".repeat(64);
    for name in [
        "users-api",
        "coma",
        "com10",
        "lpt",
        "nuls",
        "com0",
        "LPT0.txt",
        at_limit.as_str(),
    ] {
        assert!(is_portable_file_name(name), "{name:?}");
    }
    let over = "a".repeat(65);
    for name in [
        "con",
        "nul",
        "com1",
        "lpt9",
        "COM1",
        "aux.txt",
        "com\u{b9}",
        "LPT\u{b3}.txt",
        over.as_str(),
    ] {
        assert!(!is_portable_file_name(name), "{name:?}");
    }
}

#[test]
fn macos_executables_run_on_macos_11() {
    assert_eq!(MACOS_DEPLOYMENT_TARGET, "11.0");
}

#[test]
fn each_convention_fits_one_pointer_width_and_its_arch() {
    let cases = [
        ("sysv64", "x86_64", 64),
        ("win64", "x86_64", 64),
        ("aapcs64", "aarch64", 64),
        ("apple-aapcs64", "aarch64", 64),
        ("win-arm64", "aarch64", 64),
        ("lp64d", "riscv64", 64),
        ("aapcs", "arm", 32),
        ("aapcs", "armv7", 32),
        ("aapcs", "thumbv7em", 32),
    ];
    let with = |conv: &str, arch: &str, width: u32| {
        x86_64_linux()
            .replacen(
                "call-conv = \"sysv64\"",
                &format!("call-conv = \"{conv}\""),
                1,
            )
            .replacen("arch = \"x86_64\"", &format!("arch = \"{arch}\""), 1)
            .replacen("pointer-width = 64", &format!("pointer-width = {width}"), 1)
            .replacen("pointer = 8", &format!("pointer = {}", width / 8), 1)
    };
    for (conv, arch, width) in cases {
        Target::parse(&with(conv, arch, width)).unwrap();
        let other = if width == 64 { 32 } else { 64 };
        let message = Target::parse(&with(conv, arch, other)).unwrap_err();
        assert!(
            message.contains(&format!(
                "`call-conv` {conv} needs a `pointer-width` of {width}, not {other}"
            )),
            "{conv}: {message}"
        );
        for wrong in [
            "x86_64", "aarch64", "riscv64", "riscv32", "arm", "arm64", "arm64_32", "xarm", "wasm32",
        ] {
            let fits = wrong == arch || (conv == "aapcs" && wrong == "arm");
            let parsed = Target::parse(&with(conv, wrong, width));
            if fits {
                parsed.unwrap();
            } else {
                let message = parsed.unwrap_err();
                assert!(
                    message.contains(&format!(
                        "`call-conv` {conv} is not a convention of `arch` `{wrong}`"
                    )),
                    "{conv} on {wrong}: {message}"
                );
            }
        }
    }
}

#[test]
fn errors_spell_values_as_the_file_does() {
    for (flavor, reads, format) in [
        ("ld.lld", "elf", "macho"),
        ("ld64", "macho", "coff"),
        ("lld-link", "coff", "wasm"),
        ("wasm-ld", "wasm", "elf"),
    ] {
        let text = x86_64_linux()
            .replacen("flavor = \"ld.lld\"", &format!("flavor = \"{flavor}\""), 1)
            .replacen(
                "object-format = \"elf\"",
                &format!("object-format = \"{format}\""),
                1,
            );
        let message = Target::parse(&text).unwrap_err();
        assert!(
            message.contains(&format!(
                "linker {flavor} reads {reads} objects, but `object-format` is {format}"
            )),
            "{flavor}: {message}"
        );
    }
    for capability in [
        "heap", "threads", "fs", "net", "stdio", "clock", "random", "process", "env",
    ] {
        let text = x86_64_linux().replacen(
            "capabilities = [",
            &format!("capabilities = [\"{capability}\", "),
            1,
        );
        let message = Target::parse(&text).unwrap_err();
        assert!(
            message.contains(&format!("capability {capability} is listed twice")),
            "{capability}: {message}"
        );
    }
}

#[test]
fn a_byte_order_is_named_as_the_file_spells_it() {
    for endian in [Endian::Little, Endian::Big] {
        let text = x86_64_linux().replacen(
            "endian = \"little\"",
            &format!("endian = \"{}\"", endian.name()),
            1,
        );
        assert_eq!(Target::parse(&text).unwrap().endian, endian);
    }
}

#[test]
fn a_core_runtime_may_list_hosted_capabilities() {
    let text = test32().replacen("[\"heap\"]", "[\"heap\", \"fs\", \"net\", \"threads\"]", 1);
    let target = Target::parse(&text).unwrap();
    assert!(target.has(Capability::Fs));
    assert!(target.has(Capability::Threads));
}

#[test]
fn resolve_takes_a_name_or_a_path() {
    assert_eq!(
        Target::resolve("x86_64-linux").unwrap().triple,
        "x86_64-unknown-linux-musl"
    );
    let path = repo_root().join("tests/targets/test32.toml");
    assert_eq!(
        Target::resolve(path.to_str().unwrap()).unwrap().name,
        "test32"
    );
}

#[test]
fn an_unknown_name_lists_the_builtins() {
    let err = Target::resolve("x86_64-freebsd").unwrap_err();
    assert!(matches!(err, Error::Unknown(_)));
    let message = err.to_string();
    assert!(
        message.contains("unknown target `x86_64-freebsd`"),
        "{message}"
    );
    assert!(message.contains("aarch64-macos"), "{message}");
}

#[test]
fn a_bad_file_names_its_path() {
    let err = Target::resolve("no/such/target.toml").unwrap_err();
    assert!(matches!(err, Error::Read { .. }));
    assert!(
        err.to_string().starts_with("no/such/target.toml: "),
        "{err}"
    );
    let source = std::error::Error::source(&err)
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .expect("a read error keeps its I/O error as the source");
    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
    assert!(std::error::Error::source(&Target::resolve("x86_64-freebsd").unwrap_err()).is_none());

    let dir = mora_test_support::Scratch::new(env!("CARGO_TARGET_TMPDIR"), "bad-target");
    let path = dir.join("bad.toml");
    std::fs::write(
        &path,
        x86_64_linux().replace("pointer-width = 64", "pointer-width = 8"),
    )
    .unwrap();
    let message = Target::load(&path).unwrap_err().to_string();
    assert!(
        message.starts_with(&format!("{}: ", path.display())),
        "{message}"
    );
    assert!(message.contains("pointer-width"), "{message}");
}

#[test]
fn every_builtin_is_found_by_its_arch_and_os() {
    for name in builtin_names() {
        let t = Target::builtin(name).unwrap();
        assert_eq!(Target::for_platform(&t.arch, &t.os).unwrap(), t);
    }
}

#[test]
fn an_unknown_platform_is_an_error() {
    assert!(
        matches!(Target::for_platform("sparc", "linux"), Err(Error::Unknown(n)) if n == "sparc-linux")
    );
}

#[test]
fn the_host_is_a_builtin() {
    assert_eq!(Target::host().unwrap().arch, std::env::consts::ARCH);
}
