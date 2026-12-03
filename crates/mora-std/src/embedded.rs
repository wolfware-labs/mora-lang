//! The embedded `.mr` files of `std/` and the project built from them.

use mora_span::{Db, Project, ProjectKind, SourceFile};

/// Every `.mr` file under `std/`, by its path from the repository root, in
/// sorted order, with its text. A file directly under `std/` is in `Std`,
/// and one under `std/<Folder>/` in `Std.<Folder>` (§4.2).
pub const FILES: &[(&str, &str)] = &[
    ("std/Console.mr", include_str!("../../../std/Console.mr")),
    ("std/Display.mr", include_str!("../../../std/Display.mr")),
    (
        "std/Formatter.mr",
        include_str!("../../../std/Formatter.mr"),
    ),
    ("std/Panic.mr", include_str!("../../../std/Panic.mr")),
    ("std/Runtime.mr", include_str!("../../../std/Runtime.mr")),
    ("std/Text.mr", include_str!("../../../std/Text.mr")),
];

/// The project of the standard library: a library named `std` whose root
/// namespace is `Std`, with no dependencies, the only project whose
/// [`Project::is_std`] is true (§14.15).
///
/// `file` makes the input of each file of [`FILES`] from its path in the
/// project, `src/` in place of `std/`, and its text, so that the caller
/// gives it a file id as it does any other file.
pub fn project(db: &dyn Db, mut file: impl FnMut(&str, &str) -> SourceFile) -> Project {
    let files = FILES
        .iter()
        .map(|(path, text)| file(&project_path(path), text))
        .collect();
    Project::new(
        db,
        "std".to_owned(),
        files,
        "Std".to_owned(),
        ProjectKind::Lib,
        // The manifest's default; a library has no entry point (§4.6).
        "src/Program.mr".to_owned(),
        Vec::new(),
        true,
    )
}

/// The path in the project of the file at `path` under `std/`: the same
/// path under `src/`, so that its folders give its namespace as they do
/// in any project (§4.2).
fn project_path(path: &str) -> String {
    // Every path of `FILES` starts with `std/`: `files_match_the_folder`.
    format!("src/{}", path.strip_prefix("std/").unwrap_or(path))
}

/// The path from the repository root of the file at `path` in the project
/// of the standard library, `src/<file>`: `std/<file>`, the path of
/// [`FILES`], which a label in it shows. The reverse of the path
/// [`project`] gives each file.
pub fn repository_path(path: &str) -> String {
    format!("std/{}", path.strip_prefix("src/").unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// The `.mr` files under `folder`, by their path from `root`, with `/`
    /// between the parts, in no particular order.
    fn sources(root: &Path, folder: &Path, out: &mut Vec<String>) {
        let entries = std::fs::read_dir(folder)
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()))
            .map(|entry| entry.unwrap_or_else(|error| panic!("{error}")).path());
        let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) =
            entries.partition(|path| path.is_dir());
        folders.iter().for_each(|folder| sources(root, folder, out));
        let is_source = |path: &&PathBuf| path.extension().is_some_and(|ext| ext == "mr");
        for path in files.iter().filter(is_source) {
            let relative = path
                .strip_prefix(root)
                .unwrap_or_else(|error| panic!("{error}"));
            let parts: Vec<_> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push(parts.join("/"));
        }
    }

    #[test]
    fn files_match_the_folder() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut found = Vec::new();
        sources(&root, &root.join("std"), &mut found);
        found.sort();
        let listed: Vec<&str> = FILES.iter().map(|(path, _)| *path).collect();
        assert_eq!(
            found, listed,
            "`FILES` must list every `.mr` file under `std/`"
        );
        assert!(!listed.is_empty(), "`std/` holds no `.mr` file");
        for (path, text) in FILES {
            let on_disk = std::fs::read_to_string(root.join(path))
                .unwrap_or_else(|error| panic!("{path}: {error}"));
            assert_eq!(*text, on_disk, "{path} embeds another file's text");
        }
    }

    #[test]
    fn project_paths_start_with_src() {
        assert_eq!(project_path("std/Console.mr"), "src/Console.mr");
        assert_eq!(project_path("std/Json/X.mr"), "src/Json/X.mr");
    }

    #[test]
    fn repository_paths_undo_project_paths() {
        assert_eq!(repository_path("src/Console.mr"), "std/Console.mr");
        assert_eq!(repository_path("src/Json/Macros.mr"), "std/Json/Macros.mr");
        for (path, _) in FILES {
            assert_eq!(repository_path(&project_path(path)), *path);
        }
    }
}
