//! The arguments a target description may pass its linker (§19.4 rule 1).
//!
//! Each flavor has a list of the arguments it may take, and every other
//! argument is refused, so a description cannot name an output, a response
//! file, a plugin, a script, a library or another input. The lists say what
//! is allowed, never what is refused: a new spelling of a refused option is
//! refused because it is not listed.

use crate::target::LinkerFlavor;

/// The keywords `ld.lld` may take after `-z`.
const LD_LLD_Z: [&str; 5] = ["noexecstack", "relro", "now", "text", "separate-code"];

/// Checks `args`, a description's `linker.args` for `flavor`, against the
/// arguments that flavor may take, and names the first one it may not.
pub(crate) fn check(flavor: LinkerFlavor, args: &[String]) -> Result<(), String> {
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        let refused = match flavor {
            LinkerFlavor::LdLld => match arg {
                "-static" | "--gc-sections" | "-O0" | "-O1" | "-O2" => None,
                "-z" => match rest.next() {
                    Some(keyword) if LD_LLD_Z.contains(&keyword) => None,
                    Some(other) => Some(format!("\"-z\" followed by {other:?}")),
                    None => Some("\"-z\" with nothing after it".to_owned()),
                },
                _ => Some(format!("{arg:?}")),
            },
            LinkerFlavor::LldLink => (!is_lld_link_arg(arg)).then(|| format!("{arg:?}")),
            LinkerFlavor::Ld64 => (arg != "-dead_strip").then(|| format!("{arg:?}")),
            LinkerFlavor::WasmLd => {
                (!matches!(arg, "--gc-sections" | "--strip-debug")).then(|| format!("{arg:?}"))
            }
        };
        if let Some(refused) = refused {
            return Err(format!(
                "`linker.args` may not hold {refused} for {}, which a description may pass only \
                 {}",
                flavor.name(),
                allowed(flavor)
            ));
        }
    }
    Ok(())
}

/// The arguments `flavor` may take, as the error lists them.
fn allowed(flavor: LinkerFlavor) -> &'static str {
    match flavor {
        LinkerFlavor::LdLld => {
            "`-static`, `--gc-sections`, `-O0`, `-O1`, `-O2`, and `-z` followed by \
             `noexecstack`, `relro`, `now`, `text` or `separate-code`"
        }
        LinkerFlavor::LldLink => {
            "`-subsystem:console` and `-subsystem:windows`, each optionally followed by \
             `,<major>.<minor>`, and `-stack:<reserve>`, optionally followed by `,<commit>`, \
             with decimal numbers, each spelled with `-` or `/` and in any letter case"
        }
        LinkerFlavor::Ld64 => "`-dead_strip`",
        LinkerFlavor::WasmLd => "`--gc-sections` and `--strip-debug`",
    }
}

/// Whether `lld-link` may take `arg`: `-subsystem:console` or
/// `-subsystem:windows`, with an optional `,<major>.<minor>`, or
/// `-stack:<reserve>` with an optional `,<commit>`, each starting with `-`
/// or `/` and in any letter case, as `lld-link` reads them.
fn is_lld_link_arg(arg: &str) -> bool {
    let Some(option) = arg.strip_prefix(['-', '/']) else {
        return false;
    };
    let option = option.to_ascii_lowercase();
    if let Some(value) = option.strip_prefix("subsystem:") {
        let (name, version) = match value.split_once(',') {
            Some((name, version)) => (name, Some(version)),
            None => (value, None),
        };
        matches!(name, "console" | "windows") && version.is_none_or(is_version)
    } else if let Some(value) = option.strip_prefix("stack:") {
        match value.split_once(',') {
            Some((reserve, commit)) => is_number(reserve) && is_number(commit),
            None => is_number(value),
        }
    } else {
        false
    }
}

/// Whether `s` is `<major>.<minor>`, two decimal numbers.
fn is_version(s: &str) -> bool {
    s.split_once('.')
        .is_some_and(|(major, minor)| is_number(major) && is_number(minor))
}

/// Whether `s` is a decimal number: one or more ASCII digits.
fn is_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
