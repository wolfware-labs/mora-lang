use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output};
use std::time::{Duration, Instant};

use criterion::Criterion;
use mora_cli::test_support::run_project_with_fixture;
use mora_cli::{MessageFormat, OutputOptions, ProjectCommand};
use mora_driver::test_support::CacheFixture;
use mora_driver::{Emit, ProfileName};
use mora_test_support::Scratch;

const WORKER: &str = "--std-cache-fixture-worker";
const PRODUCER: [u8; 32] = [102; 32];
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

    fn worker_mode(self) -> &'static str {
        match self {
            Self::SourceOnly => "source",
            Self::FirstPopulation | Self::Warm => "cache",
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
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    if let [switch, mode, key_base] = args.as_slice()
        && switch == WORKER
    {
        let fixture = match mode.to_str() {
            Some("source") => None,
            Some("cache") => Some(CacheFixture::new(PRODUCER, PathBuf::from(key_base))),
            _ => panic!("unknown cache fixture mode: {mode:?}"),
        };
        process::exit(run_project_with_fixture(
            &env::current_dir().unwrap(),
            ProjectCommand::Build {
                profile: ProfileName::Release,
                target: None,
                emit: Some(Emit::Object),
            },
            OutputOptions {
                format: MessageFormat::Human,
                color: false,
                verbose: true,
            },
            &mut std::io::stderr(),
            fixture,
        ));
    }

    let mut criterion = Criterion::default().configure_from_args();
    let executable = env::current_exe().unwrap();
    let override_lib = env::var_os("MORA_LIB").filter(|path| !path.is_empty());
    let lib = crate::support::development_lib(override_lib.as_deref().map(Path::new)).unwrap();
    let parent = env::temp_dir().canonicalize().unwrap();
    let mut group = criterion.benchmark_group("std-cache");
    for case in Case::ALL {
        group.bench_function(case.name(), |b| {
            b.iter_custom(|iterations| {
                let mut measured = Duration::ZERO;
                for _ in 0..iterations {
                    let fixture = Fixture::prepare(&parent, &executable, &lib, case);
                    let mut command = fixture.compiler(&executable, &lib, case);
                    let start = Instant::now();
                    let result = command.output();
                    measured += start.elapsed();
                    fixture.verify(result.unwrap(), case);
                    assert_eq!(
                        fixture.cache.has_entry(&fixture.project).unwrap(),
                        !matches!(case, Case::SourceOnly)
                    );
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
    keys: PathBuf,
    cache: CacheFixture,
}

impl Fixture {
    fn prepare(parent: &Path, executable: &Path, lib: &Path, case: Case) -> Self {
        let scratch = Scratch::new(parent, "mora-bench-std-cache");
        fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
        let project = scratch.join("consumer");
        let keys = scratch.join("keys");
        fs::create_dir_all(project.join("src")).unwrap();
        DirBuilder::new().mode(0o700).create(&keys).unwrap();
        fs::write(project.join("mora.toml"), MANIFEST).unwrap();
        fs::write(project.join("src/Program.mr"), SOURCE).unwrap();
        let cache = CacheFixture::new(PRODUCER, keys.clone());
        cache.prepare_key(&project).unwrap();
        let fixture = Self {
            _scratch: scratch,
            project,
            keys,
            cache,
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
        assert_eq!(
            fixture.cache.has_entry(&fixture.project).unwrap(),
            matches!(case, Case::Warm)
        );
        fixture
    }

    fn compiler(&self, executable: &Path, lib: &Path, case: Case) -> Command {
        let mut command = Command::new(executable);
        command
            .current_dir(&self.project)
            .env("MORA_LIB", lib)
            .args([WORKER, case.worker_mode()])
            .arg(&self.keys);
        command
    }

    fn verify(&self, compiled: Output, case: Case) {
        let stderr = String::from_utf8(compiled.stderr).unwrap();
        assert!(compiled.status.success(), "{stderr}");
        assert!(compiled.stdout.is_empty());
        let cache_lines: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("std cache: "))
            .collect();
        assert_eq!(cache_lines, [case.counters()], "{stderr}");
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
