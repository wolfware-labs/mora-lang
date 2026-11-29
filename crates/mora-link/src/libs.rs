//! The system libraries a runtime build records (§19.2).

use std::path::Path;

use crate::error::LinkError;

/// The file beside the runtime libraries in `rt/<target>/` that lists the
/// system libraries they need, as `-l<name>` arguments separated by white
/// space, one per line as `cargo xtask runtime` writes it (§19.2).
pub const LIBS_FILE: &str = "libmora_rt.libs";

/// The library names in `text`, the contents of the [`LIBS_FILE`] at
/// `path`, in order.
///
/// # Errors
///
/// [`LinkError::LibsLine`] for the first line that holds anything but
/// `-l<name>` arguments.
pub fn recorded_libs<'a>(path: &Path, text: &'a str) -> Result<Vec<&'a str>, LinkError> {
    let mut names = Vec::new();
    for line in text.lines() {
        for token in line.split_whitespace() {
            match token.strip_prefix("-l") {
                Some(name) if is_name(name) => names.push(name),
                _ => {
                    return Err(LinkError::LibsLine {
                        path: path.to_owned(),
                        line: line.trim().to_owned(),
                    });
                }
            }
        }
    }
    Ok(names)
}

/// Whether `name` can name a library: non-empty, of ASCII letters, digits,
/// `_`, `-` and `.`, so `lib<name>.a` stays one file in the sysroot folder.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}
