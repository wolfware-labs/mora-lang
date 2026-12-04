//! The repository root, which the tests read files of the repository
//! against.

use std::path::Path;

/// The root of the repository: the folder of the workspace's `Cargo.toml`,
/// two levels above this crate's.
///
/// # Panics
///
/// When this crate's folder has no grandparent, which the layout of the
/// workspace rules out: the crate sits at `crates/mora-test-support`.
pub fn repo_root() -> &'static Path {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(root) = manifest_dir.ancestors().nth(2) else {
        panic!("{} has no grandparent", manifest_dir.display());
    };
    root
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_root_holds_the_workspace_manifest_and_the_roadmap() {
        let root = repo_root();
        let manifest = fs::read_to_string(root.join("Cargo.toml"))
            .unwrap_or_else(|error| panic!("{}: {error}", root.display()));
        assert!(
            manifest.lines().any(|line| line.trim() == "[workspace]"),
            "{}",
            root.display()
        );
        assert!(root.join("ROADMAP.md").is_file(), "{}", root.display());
    }
}
