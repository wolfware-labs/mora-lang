//! Portable names and paths in the project manifest (§17.2).

use mora_target::{is_portable_file_name, is_reserved_device_name};

/// Whether `name` is a project name of the manifest (§17.2): lowercase
/// ASCII letters, ASCII digits and `-`, starting with a letter or a digit,
/// no device name Windows reserves and at most 64 bytes
/// ([`is_portable_file_name`]). Such a name is one plain file name on every
/// host, which no path separator, `.` or `..` can turn into a path out of the
/// folder it is joined to and which never reads as an option.
pub fn is_project_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && is_portable_file_name(name)
}

/// Whether `path` is an entry path of the manifest (§17.2): plain file name
/// components below `src/`, ending in `.mr`, checked as written, before the
/// OS normalizes its components.
pub(crate) fn is_entry_path(path: &str) -> bool {
    let Some(below_src) = path.strip_prefix("src/") else {
        return false;
    };
    let plain = |part: &str| {
        !part.is_empty()
            && !part.ends_with(['.', ' '])
            && !part.contains(|c: char| c.is_control() || r#"\:<>"|?*"#.contains(c))
            && !is_reserved_device_name(part)
    };
    below_src.ends_with(".mr") && below_src.split('/').all(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_name_is_lowercase_letters_digits_and_dashes() {
        for name in ["users-api", "a", "2d", "a-1-b"] {
            assert!(is_project_name(name), "{name}");
        }
        for name in ["", "Users", "a_b", "a.b", "a b", "a/b", "é", "-x", "-"] {
            assert!(!is_project_name(name), "{name}");
        }
    }

    #[test]
    fn a_project_name_is_no_reserved_device_and_at_most_64_bytes() {
        let at_limit = "a".repeat(64);
        for name in ["coma", "com10", "com0", "lpt0", at_limit.as_str()] {
            assert!(is_project_name(name), "{name}");
        }
        let over = "a".repeat(65);
        for name in ["con", "nul", "com1", "lpt9", over.as_str()] {
            assert!(!is_project_name(name), "{name}");
        }
    }
}
