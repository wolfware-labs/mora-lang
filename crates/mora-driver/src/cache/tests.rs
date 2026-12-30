//! The standard library declarations that the cache can represent.

use mora_span::TextRange;
use mora_syntax::ast::{AstNode, Attribute, Param};
use mora_syntax::{lexer::ident_name, parse};

#[derive(Debug, PartialEq, Eq)]
enum UnsupportedDeclaration {
    ParameterDefault,
    ConditionalCompilation,
}

fn unsupported_declaration(source: &str) -> Option<(UnsupportedDeclaration, TextRange)> {
    let parsed = parse(source);
    assert!(parsed.errors().is_empty(), "{:?}", parsed.errors());
    parsed.syntax().descendants().find_map(|node| {
        if Param::cast(node).is_some_and(|param| param.default().is_some()) {
            return Some((UnsupportedDeclaration::ParameterDefault, node.text_range()));
        }
        let attribute = Attribute::cast(node)?;
        let name = attribute
            .path()?
            .path_segments()
            .last()?
            .name_ref()?
            .ident_token()?;
        (ident_name(name.text()) == "Cfg").then_some((
            UnsupportedDeclaration::ConditionalCompilation,
            node.text_range(),
        ))
    })
}

#[test]
fn std_has_no_parameter_defaults() {
    for (file, text) in mora_std::FILES {
        assert_eq!(unsupported_declaration(text), None, "{file}");
    }
}

#[test]
fn the_std_read_graph_reaches_every_field_initializer() {
    let db = crate::Database::new();
    let project = db.unlisted()[0].project;
    mora_mir::StdBodies::encode(&db, project, crate::cache::envelope::MAX_PAYLOAD)
        .expect("the embedded standard library must provide every initializer");
}

#[test]
fn parameter_defaults_are_detected_in_each_declaration_kind() {
    let fixtures = [
        "F(value: int = 1): int => value;",
        "extern F(value: int = 1): int;",
        "class C { F(value: int = 1): int => value; }",
        "extension(x: int) { F(value: int = 1): int => value; }",
        "F(): int { G(value: int = 1): int => value; return G(); }",
    ];
    for source in fixtures {
        let (kind, span) = unsupported_declaration(source)
            .unwrap_or_else(|| panic!("parameter default missed in {source}"));
        assert_eq!(kind, UnsupportedDeclaration::ParameterDefault, "{source}");
        let range: std::ops::Range<usize> = span.into();
        assert_eq!(&source[range], "value: int = 1", "{source}");
    }
}

#[test]
fn local_initializers_and_comments_are_not_parameter_defaults() {
    let source = "F(value: int): int { /* = */ let local = value; return local; }";
    assert_eq!(unsupported_declaration(source), None);
}

#[test]
fn conditional_compilation_is_detected_on_declarations() {
    let source = "@Cfg(Debug = true) F(value: int): int => value;";
    let (kind, span) = unsupported_declaration(source).expect("conditional declaration");
    assert_eq!(kind, UnsupportedDeclaration::ConditionalCompilation);
    let range: std::ops::Range<usize> = span.into();
    assert_eq!(&source[range], "@Cfg(Debug = true)");
}

/// The published table does not depend on the target or the profile because
/// nothing that builds it takes either: `StdBodies::encode` reads the checked
/// `Std` project through MIR queries, and those take no target input (§14.15).
/// What could make the table differ is conditional compilation, and the
/// `@Cfg` check above keeps `Std` free of it. This test pins the rest: the
/// table, and so the entry, is a pure function of the embedded source.
#[test]
fn the_published_table_is_a_pure_function_of_the_embedded_source() {
    use crate::Database;
    use crate::cache::envelope;

    let encoded: Vec<_> = (0..3)
        .map(|_| {
            let db = Database::new();
            let project = db.unlisted()[0].project;
            mora_mir::StdBodies::encode(&db, project, envelope::MAX_PAYLOAD).unwrap()
        })
        .collect();
    assert!(!encoded[0].is_empty());
    assert!(encoded.windows(2).all(|pair| pair[0] == pair[1]));
}

#[cfg(unix)]
mod producer {
    use std::fs;

    use mora_test_support::Scratch;

    use super::super::ProducerId;

    #[test]
    fn the_entry_name_is_the_producer_in_lowercase_hex() {
        use super::super::store::entry_name;

        assert_eq!(entry_name(ProducerId([0xaf; 32])), "af".repeat(32));
        assert_eq!(entry_name(ProducerId([1; 32])), "01".repeat(32));
    }

    #[test]
    fn the_producer_is_the_hash_of_the_executable_bytes() {
        let scratch = Scratch::in_temp("cache-producer");
        let write = |name: &str, bytes: &[u8]| {
            let path = scratch.join(name);
            fs::write(&path, bytes).unwrap();
            path
        };
        let one = write("one", b"an executable image");
        let same = write("same", b"an executable image");
        let other = write("other", b"an executable imagE");
        let longer = write("longer", b"an executable image\0");
        let empty = write("empty", b"");
        let id = |path| ProducerId::of_file(path).unwrap();
        assert_eq!(id(&one), id(&same));
        for different in [&other, &longer, &empty] {
            assert_ne!(id(&one), id(different), "{}", different.display());
        }
        // Reads past one read buffer, in every chunk.
        let large: Vec<u8> = (0..3_000_000_u32).map(|n| (n % 251) as u8).collect();
        let mut changed = large.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_ne!(id(&write("large", &large)), id(&write("changed", &changed)));
        assert!(ProducerId::of_file(&scratch.join("absent")).is_err());
        assert!(ProducerId::of_file(scratch.path()).is_err());
    }

    /// Tells [`running_executable_producer_in_child`] it runs in the child.
    const CHILD: &str = "MORA_PRODUCER_TEST_CHILD";

    #[test]
    #[ignore = "runs in a child process"]
    fn running_executable_producer_in_child() {
        use std::io::Write;

        mora_test_support::only_in_child(CHILD, || {
            let flag =
                std::path::PathBuf::from(std::env::var_os("MORA_PRODUCER_TEST_FLAG").unwrap());
            if std::env::var_os("MORA_PRODUCER_TEST_PIN").is_some() {
                crate::pin_running_executable();
            }
            let mut out = std::io::stdout();
            writeln!(out, "child ready").unwrap();
            out.flush().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !flag.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the parent never answered"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let id = ProducerId::of_running_executable().unwrap();
            writeln!(out, "child producer {}", blake3::Hash::from(id.0).to_hex()).unwrap();
        });
    }

    /// Starts a hard link of the test binary, renames another file over the
    /// link, and returns what the child hashed beside the original's hash.
    fn replaced_while_running(pin_first: bool) -> (String, String) {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};

        let exe = std::env::current_exe().unwrap();
        // Next to the test binary, so a link to it needs no copy of its bytes.
        let scratch = Scratch::new(
            exe.parent().unwrap(),
            &format!("producer-replaced-{pin_first}"),
        );
        let copy = scratch.join("running");
        fs::hard_link(&exe, &copy).unwrap();
        let flag = scratch.join("renamed");
        let template = mora_test_support::child_test(
            "cache::platform::tests::producer::running_executable_producer_in_child",
            CHILD,
        );
        let mut command = Command::new(&copy);
        command.args(template.get_args());
        for (name, value) in template.get_envs() {
            command.env(name, value.unwrap());
        }
        if pin_first {
            command.env("MORA_PRODUCER_TEST_PIN", "1");
        }
        let mut child = command
            .env("MORA_PRODUCER_TEST_FLAG", &flag)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let started = lines.find(|line| {
            line.as_ref()
                .is_ok_and(|line| line.ends_with("child ready"))
        });
        assert!(started.is_some(), "the child never started");

        let original = ProducerId::of_file(&exe).unwrap();
        let other = scratch.join("other");
        fs::write(&other, b"a different image").unwrap();
        fs::rename(&other, &copy).unwrap();
        assert_ne!(ProducerId::of_file(&copy).unwrap(), original);
        fs::write(&flag, b"").unwrap();

        let reported = lines
            .find_map(|line| {
                let line = line.unwrap();
                let (_, hash) = line.split_once("child producer ")?;
                Some(hash.to_owned())
            })
            .expect("the child reported no producer");
        assert!(child.wait().unwrap().success());
        (
            reported,
            blake3::Hash::from(original.0).to_hex().to_string(),
        )
    }

    /// Where the image is read at the first hash, long after the rename:
    /// only a handle that names the inode can still find the original.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_replaced_executable_keeps_the_identity_of_the_running_image() {
        let (reported, original) = replaced_while_running(false);
        assert_eq!(reported, original);
    }

    /// Where the path is read once, up front, as on systems with no procfs.
    #[test]
    fn a_replaced_executable_keeps_its_identity_when_the_image_was_pinned_first() {
        let (reported, original) = replaced_while_running(true);
        assert_eq!(reported, original);
    }

    #[test]
    fn the_running_executable_has_a_producer() {
        let first = ProducerId::of_running_executable().unwrap();
        assert_eq!(first, ProducerId::of_running_executable().unwrap());
        assert_ne!(first, ProducerId([0; 32]));
    }
}

#[cfg(all(unix, feature = "test-support"))]
mod untrusted_entries {
    use super::super::StdCacheSample;
    use super::super::envelope::{MAX_PAYLOAD, write_entry};
    use super::super::fixture::FUZZ_PRODUCER;

    #[test]
    fn the_fuzz_seeds_are_what_the_fuzz_reader_accepts() {
        let sample = StdCacheSample::default();
        let payload = sample.encode().unwrap();
        let seeds = sample.fuzz_seeds().unwrap();
        // A payload to frame, then a whole entry, each after its mode byte.
        let entry = write_entry(FUZZ_PRODUCER, &payload).unwrap();
        assert_eq!(
            seeds,
            [[&[0][..], &payload].concat(), [&[1][..], &entry].concat()]
        );
        for seed in &seeds {
            assert!(sample.accepts_entry_bytes(seed));
            assert!(StdCacheSample::accepts_fuzz_input(seed));
        }
        assert!(!StdCacheSample::accepts_fuzz_input(&[]));
    }

    #[test]
    fn the_fuzz_reader_checks_the_values_of_the_constant_sample() {
        let sample = StdCacheSample::constants();
        let [mut payload, entry] = sample.fuzz_seeds().unwrap();
        assert_eq!([payload[0], entry[0]], [2, 3]);
        assert!(StdCacheSample::accepts_fuzz_input(&payload));
        assert!(StdCacheSample::accepts_fuzz_input(&entry));

        let primitive = payload.last_mut().unwrap();
        *primitive = u8::MAX;
        assert!(!StdCacheSample::accepts_fuzz_input(&payload));

        let custom = StdCacheSample::with_source(&StdCacheSample::constant_sources().0);
        let [payload, entry] = custom.fuzz_seeds().unwrap();
        assert_eq!([payload[0], entry[0]], [0, 1]);
    }

    #[test]
    fn the_untrusted_entry_reader_accepts_only_what_a_build_would() {
        let sample = StdCacheSample::default();
        let payload = sample.encode().unwrap();
        let with_mode = |mode: u8, bytes: &[u8]| [&[mode], bytes].concat();

        // An even first byte frames and hashes the rest as a payload.
        assert!(sample.accepts_entry_bytes(&with_mode(0, &payload)));
        assert!(!sample.accepts_entry_bytes(&with_mode(0, &payload[..payload.len() - 1])));
        assert!(!sample.accepts_entry_bytes(&with_mode(2, &[0, 0, 0])));
        assert!(!sample.accepts_entry_bytes(&with_mode(0, &vec![0; MAX_PAYLOAD + 1])));
        // An odd one reads the rest as the stored entry.
        let entry = write_entry(FUZZ_PRODUCER, &payload).unwrap();
        assert!(sample.accepts_entry_bytes(&with_mode(1, &entry)));
        let mut forged = entry;
        let last = forged.len() - 1;
        forged[last] ^= 1;
        assert!(!sample.accepts_entry_bytes(&with_mode(1, &forged)));
        assert!(!sample.accepts_entry_bytes(&[]));
        assert!(!sample.accepts_entry_bytes(&[1]));
    }
}

#[cfg(all(unix, feature = "test-support"))]
mod fixture_entries {
    use std::fs::{self, DirBuilder, Permissions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    use mora_test_support::Scratch;

    use super::super::envelope::MAX_PAYLOAD;
    use super::super::{CacheFixture, ProducerId, StdCacheSample, executable_producer};

    fn private_folders(name: &str) -> (Scratch, std::path::PathBuf, CacheFixture) {
        let scratch = Scratch::in_temp(name);
        fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
        let project = scratch.join("project");
        fs::create_dir(&project).unwrap();
        let base = scratch.join("base");
        DirBuilder::new().mode(0o700).create(&base).unwrap();
        (scratch, project, CacheFixture::new([63; 32], base))
    }

    #[test]
    fn a_staged_entry_is_published_and_read_back_like_a_build_reads_it() {
        let (_scratch, project, cache) = private_folders("cache-fixture-entry");
        let sample = StdCacheSample::default();
        let payload = sample.encode().unwrap();
        cache.prepare_folder(&project).unwrap();
        assert!(!cache.has_entry(&project).unwrap());
        cache
            .stage_entry(&project, &payload)
            .unwrap()
            .publish()
            .unwrap();
        assert!(cache.has_entry(&project).unwrap());
        let report = cache.read_entry(&project, &sample);
        assert_eq!((report.hits, report.rejected), (1, 0));
        assert!(sample.decode(&payload).is_ok());
        assert!(sample.decode(&payload[..payload.len() - 1]).is_err());
    }

    #[test]
    fn a_damaged_entry_is_rejected_and_an_oversized_payload_is_not_staged() {
        let (_scratch, project, cache) = private_folders("cache-fixture-damage");
        let sample = StdCacheSample::default();
        let payload = sample.encode().unwrap();
        let mut entry = cache.stage_entry(&project, &payload).unwrap();
        entry.damage_tag();
        entry.publish().unwrap();
        let report = cache.read_entry(&project, &sample);
        assert_eq!((report.hits, report.rejected), (0, 1));
        let oversized = vec![0; MAX_PAYLOAD + 1];
        let error = cache.stage_entry(&project, &oversized).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn the_producer_of_an_executable_is_the_hash_of_its_file() {
        let scratch = Scratch::in_temp("cache-fixture-producer");
        let image = scratch.join("image");
        fs::write(&image, b"an executable image").unwrap();
        assert_eq!(
            executable_producer(&image).unwrap(),
            ProducerId::of_file(&image).unwrap().0
        );
        assert!(executable_producer(&scratch.join("absent")).is_err());
    }
}
