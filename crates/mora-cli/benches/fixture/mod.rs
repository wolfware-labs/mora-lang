use std::env;
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use criterion::Criterion;
use mora_test_support::Scratch;

const SOURCE: &str = "Console.WriteLine(\"cache fixture\");\nreturn 7;\n";
const MANIFEST: &str = "
[project]
name = 'sample'

[profile.release]
overflow-checks = true
runtime = 'release'
";

#[derive(Clone, Copy)]
enum Case {
    SourceOnly,
    FirstPopulation,
    Warm,
}

impl Case {
    const ALL: [Self; 3] = [Self::SourceOnly, Self::FirstPopulation, Self::Warm];

    fn name(self) -> &'static str {
        match self {
            Self::SourceOnly => "source-only",
            Self::FirstPopulation => "first-population",
            Self::Warm => "warm",
        }
    }

    fn counters(self) -> &'static str {
        match self {
            Self::SourceOnly => "std cache: 0 hit, 0 miss, 0 rejected",
            Self::FirstPopulation => "std cache: 0 hit, 1 miss, 0 rejected",
            Self::Warm => "std cache: 1 hit, 0 miss, 0 rejected",
        }
    }
}

pub(super) fn main() {
    let mut criterion = Criterion::default().configure_from_args();
    // The compiler as shipped: its own identity hashes the executable, and
    // it uses a home folder of the bench's own.
    let executable = Path::new(env!("CARGO_BIN_EXE_mora"));
    let override_lib = env::var_os("MORA_LIB").filter(|path| !path.is_empty());
    let lib = crate::support::development_lib(override_lib.as_deref().map(Path::new)).unwrap();
    let mut group = criterion.benchmark_group("std-cache");
    for case in Case::ALL {
        group.bench_function(case.name(), |b| {
            b.iter_custom(|iterations| {
                let mut measured = Duration::ZERO;
                for _ in 0..iterations {
                    let fixture = Fixture::prepare(executable, &lib, case);
                    let mut command = fixture.compiler(executable, &lib, case);
                    let start = Instant::now();
                    let result = command.output();
                    measured += start.elapsed();
                    fixture.verify(result.unwrap(), case);
                    assert_eq!(fixture.has_entry(), !matches!(case, Case::SourceOnly));
                }
                measured
            });
        });
    }
    group.finish();
    criterion.final_summary();
}

struct Fixture {
    _scratch: Scratch,
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn prepare(executable: &Path, lib: &Path, case: Case) -> Self {
        let scratch = Scratch::in_temp("mora-bench-std-cache");
        fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
        let project = scratch.join("consumer");
        let home = scratch.join("home");
        fs::create_dir_all(project.join("src")).unwrap();
        DirBuilder::new().mode(0o700).create(&home).unwrap();
        fs::write(project.join("mora.toml"), MANIFEST).unwrap();
        fs::write(project.join("src/Program.mr"), SOURCE).unwrap();
        let fixture = Self {
            _scratch: scratch,
            project,
            home,
        };

        // Give every sample the same ordinary artifacts and one fresh-process prebuild.
        let prebuild = match case {
            Case::SourceOnly | Case::FirstPopulation => Case::SourceOnly,
            Case::Warm => Case::FirstPopulation,
        };
        let built = fixture
            .compiler(executable, lib, prebuild)
            .output()
            .unwrap();
        fixture.verify(built, prebuild);
        assert_eq!(fixture.has_entry(), matches!(case, Case::Warm));
        fixture
    }

    /// The shipped `mora build` with a private home folder, or no home at
    /// all for the source-only case.
    fn compiler(&self, executable: &Path, lib: &Path, case: Case) -> Command {
        let mut command = Command::new(executable);
        command
            .current_dir(&self.project)
            .env("MORA_LIB", lib)
            .args(["--verbose", "--color", "never", "build", "--release"])
            .args(["--emit", "obj"]);
        match case {
            Case::SourceOnly => {
                command.env_remove("HOME").env_remove("XDG_CACHE_HOME");
            }
            Case::FirstPopulation | Case::Warm => {
                command.env("HOME", &self.home).env_remove("XDG_CACHE_HOME");
            }
        }
        command
    }

    fn has_entry(&self) -> bool {
        let base = if cfg!(target_os = "macos") {
            self.home.join("Library/Caches")
        } else {
            self.home.join(".cache")
        };
        let entries = match fs::read_dir(base.join("mora/std")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(error) => panic!("cannot list cache entries: {error}"),
        };
        entries.map(Result::unwrap).any(|entry| {
            let name = entry.file_name();
            let bytes = name.as_encoded_bytes();
            bytes.len() == 64
                && bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && entry.file_type().unwrap().is_file()
        })
    }

    fn verify(&self, compiled: Output, case: Case) {
        let stderr = String::from_utf8(compiled.stderr).unwrap();
        assert!(compiled.status.success(), "{stderr}");
        assert!(compiled.stdout.is_empty());
        let cache_lines: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("std cache: "))
            .collect();
        assert_eq!(cache_lines.first(), Some(&case.counters()), "{stderr}");
        // Without a home the cache has no base folder and says so.
        assert_eq!(
            cache_lines.len(),
            1 + usize::from(matches!(case, Case::SourceOnly)),
            "{stderr}"
        );
        if matches!(case, Case::SourceOnly) {
            assert!(
                cache_lines[1].starts_with("std cache: cache identity unavailable"),
                "{stderr}"
            );
        }
        let artifact = self.project.join("target/release");
        assert!(artifact.join("sample.o").is_file());
        let run = Command::new(artifact.join(format!("sample{}", env::consts::EXE_SUFFIX)))
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(7), "{run:?}");
        assert_eq!(run.stdout, b"cache fixture\n");
        assert!(run.stderr.is_empty(), "{run:?}");
    }
}
