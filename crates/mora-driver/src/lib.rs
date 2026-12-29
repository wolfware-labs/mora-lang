//! Projects, profiles, targets, the build graph and standard library loading (§14.15), and the
//! order of the passes that check and compile a project (§14.1).
//!
//! # Building
//!
//! Keep the result of [`load()`] with the database that loaded it.
//! The builders borrow it, so checking and building can share a load.
//!
//! ```no_run
//! # use mora_driver::*;
//! # use mora_link::Toolchain;
//! # use mora_span::ProjectKind;
//! # use mora_target::Target;
//! # use std::path::Path;
//! # let mut db = Database::new();
//! # let input = ProjectInput {
//! #     name: "demo".into(),
//! #     namespace: None,
//! #     kind: ProjectKind::App,
//! #     entry: "src/Program.mr".into(),
//! #     files: vec![ProjectFile {
//! #         path: "src/Program.mr".into(),
//! #         shown: "src/Program.mr".into(),
//! #         bytes: b"return 0;".to_vec(),
//! #     }],
//! #     name_span: None,
//! #     namespace_span: None,
//! # };
//! # let loaded = load(&mut db, input).unwrap();
//! # let target = Target::host().unwrap();
//! # let profile = Profile::dev();
//! # let toolchain = Toolchain::at(Path::new("lib").to_path_buf());
//! # let out = Path::new("out");
//! let _ = loaded.project();
//! let _ = loaded.diagnostics();
//! let _ = jit(&db, &loaded, &Profile::dev());
//! let _ = object(&db, &loaded, &target, &profile);
//! let _ = build(&db, &loaded, &target, &profile, &toolchain, out);
//! ```
//!
//! A project alone cannot be compiled.
//!
//! ```compile_fail
//! # use mora_driver::*;
//! # use mora_link::Toolchain;
//! # use mora_span::ProjectKind;
//! # use mora_target::Target;
//! # use std::path::Path;
//! # let mut db = Database::new();
//! # let input = ProjectInput {
//! #     name: "demo".into(),
//! #     namespace: None,
//! #     kind: ProjectKind::App,
//! #     entry: "src/Program.mr".into(),
//! #     files: vec![ProjectFile {
//! #         path: "src/Program.mr".into(),
//! #         shown: "src/Program.mr".into(),
//! #         bytes: b"return 0;".to_vec(),
//! #     }],
//! #     name_span: None,
//! #     namespace_span: None,
//! # };
//! # let loaded = load(&mut db, input).unwrap();
//! # let target = Target::host().unwrap();
//! # let profile = Profile::dev();
//! # let toolchain = Toolchain::at(Path::new("lib").to_path_buf());
//! # let out = Path::new("out");
//! let _ = loaded.project();
//! let _ = loaded.diagnostics();
//! let _ = jit(&db, loaded.project(), &Profile::dev());
//! let _ = object(&db, &loaded, &target, &profile);
//! let _ = build(&db, &loaded, &target, &profile, &toolchain, out);
//! ```
//!
//! Loading diagnostics are read through the accessor. The field is private.
//!
//! ```compile_fail
//! # use mora_driver::*;
//! # use mora_link::Toolchain;
//! # use mora_span::ProjectKind;
//! # use mora_target::Target;
//! # use std::path::Path;
//! # let mut db = Database::new();
//! # let input = ProjectInput {
//! #     name: "demo".into(),
//! #     namespace: None,
//! #     kind: ProjectKind::App,
//! #     entry: "src/Program.mr".into(),
//! #     files: vec![ProjectFile {
//! #         path: "src/Program.mr".into(),
//! #         shown: "src/Program.mr".into(),
//! #         bytes: b"return 0;".to_vec(),
//! #     }],
//! #     name_span: None,
//! #     namespace_span: None,
//! # };
//! # let loaded = load(&mut db, input).unwrap();
//! # let target = Target::host().unwrap();
//! # let profile = Profile::dev();
//! # let toolchain = Toolchain::at(Path::new("lib").to_path_buf());
//! # let out = Path::new("out");
//! let _ = loaded.project();
//! let _ = loaded.diagnostics();
//! let _ = jit(&db, &loaded, &Profile::dev());
//! let _ = object(&db, &loaded, &target, &profile);
//! let _ = build(&db, &loaded, &target, &profile, &toolchain, out);
//! let _ = &loaded.diagnostics;
//! ```
//!
//! A caller cannot pair a project with a different list of diagnostics.
//!
//! ```compile_fail
//! # use mora_driver::*;
//! # use mora_link::Toolchain;
//! # use mora_span::ProjectKind;
//! # use mora_target::Target;
//! # use std::path::Path;
//! # let mut db = Database::new();
//! # let input = ProjectInput {
//! #     name: "demo".into(),
//! #     namespace: None,
//! #     kind: ProjectKind::App,
//! #     entry: "src/Program.mr".into(),
//! #     files: vec![ProjectFile {
//! #         path: "src/Program.mr".into(),
//! #         shown: "src/Program.mr".into(),
//! #         bytes: b"return 0;".to_vec(),
//! #     }],
//! #     name_span: None,
//! #     namespace_span: None,
//! # };
//! # let loaded = load(&mut db, input).unwrap();
//! # let target = Target::host().unwrap();
//! # let profile = Profile::dev();
//! # let toolchain = Toolchain::at(Path::new("lib").to_path_buf());
//! # let out = Path::new("out");
//! let _ = loaded.project();
//! let _ = loaded.diagnostics();
//! let _ = jit(&db, &loaded, &Profile::dev());
//! let _ = object(&db, &loaded, &target, &profile);
//! let _ = build(&db, &loaded, &target, &profile, &toolchain, out);
//! let _ = Loaded { project: loaded.project(), diagnostics: Vec::new() };
//! ```

mod build_folders;
mod cache;
mod compile;
mod db;
mod discover;
mod fix;
mod fs;
mod load;
mod profile;
mod project_root;
mod session;
mod stack;
#[cfg(any(test, feature = "test-support", feature = "std-cache-fixture"))]
#[doc(hidden)]
pub mod test_support;
#[cfg(unix)]
mod trust;

pub use build_folders::{Artifact, BuildFolders, BuiltProject, Sidecars, WorkFolder};
pub use cache::{CacheReport, pin_running_executable};
pub use compile::{
    BuildError, Unrestored, build, check, check_loaded, jit, object, std_dependency,
};
pub use db::Database;
pub use discover::{Discovery, ProjectIoError, discover, parse_manifest, read_manifest};
pub use fix::{FixOutcome, FixReport, FixRequest, LastCheck, NotApplied, fix};
pub use load::{Loaded, ProjectFile, ProjectInput, load};
pub use profile::{Profile, ProfileName};
pub use project_root::find_project;
pub use session::{BuildReport, DiskBuild, Emit, Session, TargetChoice};
pub use stack::{COMPILER_STACK_SIZE, on_compiler_stack};
