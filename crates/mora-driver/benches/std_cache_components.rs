//! Standard library cache costs for the codec, folder, checked read,
//! atomic publication and the full miss path.

#![allow(clippy::unwrap_used)]

#[cfg(unix)]
mod unix {
    use std::fs::{self, DirBuilder, Permissions};
    use std::hint::black_box;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    use criterion::{BatchSize, Criterion};
    use mora_driver::test_support::{
        CacheFixture, RemovalSample, StdCacheSample, executable_producer,
    };
    use mora_test_support::Scratch;

    /// The size of a release `mora` executable (`ls -l target/release/mora`).
    const RELEASE_EXECUTABLE_BYTES: usize = 16_445_032;

    struct Directories {
        scratch: Scratch,
        project: PathBuf,
        cache: CacheFixture,
    }

    impl Directories {
        fn new() -> Self {
            let scratch = Scratch::in_temp("mora-std-cache-component");
            fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
            let project = scratch.join("project");
            fs::create_dir(&project).unwrap();
            let base = scratch.join("base");
            DirBuilder::new().mode(0o700).create(&base).unwrap();
            let cache = CacheFixture::new([63; 32], base);
            Self {
                scratch,
                project,
                cache,
            }
        }

        fn with_old_entries() -> Self {
            let dirs = Self::new();
            dirs.cache.prepare_folder(&dirs.project).unwrap();
            let folder = dirs.scratch.join("base/mora/std");
            for i in 0..32 {
                fs::File::create(folder.join(format!("{i:064x}")))
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH)
                    .unwrap();
            }
            for i in 0..4 {
                let file = fs::File::create(folder.join(format!("tmp-{i:032x}"))).unwrap();
                if i < 2 {
                    file.set_modified(std::time::UNIX_EPOCH).unwrap();
                }
            }
            fs::File::create(folder.join("odd")).unwrap();
            fs::create_dir(folder.join(format!("{:064x}", 32))).unwrap();
            symlink("odd", folder.join(format!("{:064x}", 33))).unwrap();
            dirs
        }
    }

    fn unavailable_folder(std_sample: &StdCacheSample) -> Directories {
        let dirs = Directories::new();
        dirs.cache.prepare_folder(&dirs.project).unwrap();
        fs::set_permissions(
            dirs.scratch.join("base/mora/std"),
            Permissions::from_mode(0o750),
        )
        .unwrap();
        let report = dirs.cache.read_entry(&dirs.project, std_sample);
        assert_eq!(
            report.unavailable,
            Some("cache folder unavailable (cache folder is not private)".to_owned())
        );
        assert_eq!((report.hits, report.misses, report.rejected), (0, 0, 0));
        dirs
    }

    pub(super) fn main() {
        let mut criterion = Criterion::default().configure_from_args();
        let mut group = criterion.benchmark_group("std-cache");
        let payload = StdCacheSample::default().encode().unwrap();
        let std_sample = StdCacheSample::default();
        std_sample.decode(&payload).unwrap();

        group.bench_function("encode-cold", |b| {
            b.iter_batched_ref(
                StdCacheSample::default,
                |std| black_box(std.encode().unwrap()),
                BatchSize::PerIteration,
            );
        });
        group.bench_function("decode-checked", |b| {
            b.iter_batched_ref(
                StdCacheSample::default,
                |std| black_box(std.decode(black_box(&payload)).unwrap()),
                BatchSize::PerIteration,
            );
        });

        let (source, app) = StdCacheSample::constant_sources();
        let constants = StdCacheSample::with_source(&source).encode().unwrap();
        group.bench_function("encode-constants", |b| {
            b.iter_batched_ref(
                || StdCacheSample::with_source(&source),
                |std| black_box(std.encode().unwrap()),
                BatchSize::PerIteration,
            );
        });
        group.bench_function("decode-constants", |b| {
            b.iter_batched_ref(
                || StdCacheSample::with_source(&source),
                |std| black_box(std.decode(black_box(&constants)).unwrap()),
                BatchSize::PerIteration,
            );
        });
        group.bench_function("cached-constant-read", |b| {
            b.iter_batched_ref(
                || {
                    StdCacheSample::with_source(&source)
                        .prepare_consumer(&app, &constants)
                        .unwrap()
                },
                |lower| black_box(lower().unwrap()),
                BatchSize::PerIteration,
            );
        });

        let existing = Directories::new();
        existing.cache.prepare_folder(&existing.project).unwrap();
        group.bench_function("open-cache-folder", |b| {
            b.iter(|| {
                existing
                    .cache
                    .prepare_folder(black_box(&existing.project))
                    .unwrap()
            });
        });
        drop(existing);
        group.bench_function("create-cache-folder", |b| {
            b.iter_batched_ref(
                Directories::new,
                |dirs| dirs.cache.prepare_folder(black_box(&dirs.project)).unwrap(),
                BatchSize::PerIteration,
            );
        });

        let dirs = unavailable_folder(&std_sample);
        group.bench_function("unavailable-folder", |b| {
            b.iter(|| black_box(dirs.cache.read_entry(black_box(&dirs.project), &std_sample)));
        });
        drop(dirs);

        for (name, rejected) in [("read-valid", false), ("read-rejected", true)] {
            let dirs = Directories::new();
            let mut entry = dirs.cache.stage_entry(&dirs.project, &payload).unwrap();
            if rejected {
                entry.damage_tag();
            }
            entry.publish().unwrap();
            let report = dirs.cache.read_entry(&dirs.project, &std_sample);
            assert_eq!(
                (report.hits, report.rejected),
                (u8::from(!rejected), u8::from(rejected))
            );
            group.bench_function(name, |b| {
                b.iter_batched_ref(
                    StdCacheSample::default,
                    |std| black_box(dirs.cache.read_entry(black_box(&dirs.project), std)),
                    BatchSize::PerIteration,
                );
            });
        }

        // The running executable is hashed once per build. A release `mora`
        // is 16,445,032 bytes at this commit; the file here has that size.
        let executable = Directories::new();
        let image = executable.project.join("mora");
        fs::write(&image, vec![0x5a_u8; RELEASE_EXECUTABLE_BYTES]).unwrap();
        assert_eq!(
            fs::metadata(&image).unwrap().len(),
            RELEASE_EXECUTABLE_BYTES as u64
        );
        group.bench_function("hash-compiler-executable", |b| {
            b.iter(|| executable_producer(black_box(&image)).unwrap());
        });
        drop(executable);

        group.bench_function("rank-removals", |b| {
            let rank = RemovalSample::prepare(4096);
            b.iter(|| black_box(rank()));
        });

        for (name, prepare) in [
            ("publish-entry", Directories::new as fn() -> Directories),
            ("publish-evicting", Directories::with_old_entries),
        ] {
            group.bench_function(name, |b| {
                b.iter_batched(
                    || {
                        let dirs = prepare();
                        let entry = dirs.cache.stage_entry(&dirs.project, &payload).unwrap();
                        (dirs, entry)
                    },
                    |(dirs, entry)| {
                        entry.publish().unwrap();
                        dirs
                    },
                    BatchSize::PerIteration,
                );
            });
        }
        group.bench_function("publish-after-miss", |b| {
            b.iter_batched_ref(
                Directories::new,
                |dirs| {
                    let publish = dirs.cache.prepare_publish(&dirs.project, &std_sample);
                    let report = publish();
                    assert_eq!(report.unavailable, None);
                    assert_eq!(report.misses, 1);
                },
                BatchSize::PerIteration,
            );
        });
        group.finish();
        criterion.final_summary();
    }
}

#[cfg(unix)]
fn main() {
    unix::main();
}

#[cfg(not(unix))]
fn main() {
    eprintln!("standard library cache publication is unavailable on this platform");
}
