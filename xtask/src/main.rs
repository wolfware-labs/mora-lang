//! Run repository tools with `cargo xtask <command>`. They check layering,
//! error codes, the decisions register, mutation exclusions and spec
//! examples (a test target of mora-testkit). They also generate code,
//! maintain the fuzz lockfile, build the runtime and sysroot, and compare
//! benchmarks. See [`USAGE`].
//! No command builds the compiler into xtask, so a generator bug that leaves
//! the compiler unbuildable never locks `cargo xtask codegen` out.

// Test and tooling code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod bench_compare;
mod bench_run;
mod codegen;
mod decisions;
mod error_codes;
mod fuzz_lock;
mod layers;
mod mutants_exclusions;
mod paths;
mod runtime;
mod sysroot;
mod target_names;
mod tools;

use std::path::Path;
use std::process::{Command, ExitCode};

use cargo_metadata::MetadataCommand;
use mora_diag::registry;

use crate::paths::root;

const USAGE: &str = "usage: cargo xtask <layers | error-codes | decisions | mutants-exclusions | spec-examples | codegen [--check] | fuzz-lock [--check] | runtime [--test] [triple...] | sysroot [--guest <target>]... | bench-compare [--base <rev>] [--threshold <percent>]>\n  runtime builds both runtime libraries for each triple (the host's Mora target by default) and installs them into target/sysroot/rt/<target>/";

/// What a command ends with: its exit code, or the reason it could not run,
/// which `main` prints after the command's name.
type CommandResult = Result<ExitCode, String>;

/// `cargo metadata --no-deps` for the workspace at `root`.
fn metadata_command(root: &Path) -> MetadataCommand {
    let mut command = MetadataCommand::new();
    command
        .manifest_path(root.join(paths::ROOT_MANIFEST))
        .no_deps();
    command
}

fn run_layers() -> CommandResult {
    let metadata = metadata_command(&root())
        .exec()
        .map_err(|err| format!("cargo metadata failed: {err}"))?;
    let violations = layers::check(&metadata);
    for violation in &violations {
        eprintln!("{violation}");
    }
    let hits = target_names::check(&root()).map_err(|err| format!("cannot scan crates/: {err}"))?;
    for hit in &hits {
        eprintln!("{hit}");
    }
    let count = violations.len() + hits.len();
    if count == 0 {
        println!(
            "layers: {} crates, no target names outside mora-target, mora-link and mora-codegen, ok",
            metadata.workspace_packages().len()
        );
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!("layers: {count} violation(s)");
        Ok(ExitCode::FAILURE)
    }
}

fn run_error_codes() -> CommandResult {
    let repo = error_codes::load(&root()).map_err(|err| err.to_string())?;
    let problems = error_codes::check(
        &repo,
        registry::RANGES,
        registry::CODES,
        error_codes::NOT_TEXT,
    );
    for problem in &problems {
        eprintln!("{problem}");
    }
    if problems.is_empty() {
        println!(
            "error-codes: {} codes, {} pages, {} uses, ok",
            registry::CODES.len(),
            repo.code_pages().count(),
            repo.uses.len()
        );
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!("error-codes: {} problem(s)", problems.len());
        Ok(ExitCode::FAILURE)
    }
}

fn run_decisions() -> CommandResult {
    let root = root();
    let read = |file: &str| {
        std::fs::read_to_string(root.join(file)).map_err(paths::error_at(Path::new(file)))
    };
    let register = read(paths::DECISIONS)?;
    let spec = read(paths::SPEC)?;
    let (count, problems) = decisions::check(&register, &spec);
    for problem in &problems {
        eprintln!("{problem}");
    }
    if problems.is_empty() {
        println!("decisions: {count} decisions, ok");
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!("decisions: {} problem(s)", problems.len());
        Ok(ExitCode::FAILURE)
    }
}

fn run_mutants_exclusions() -> CommandResult {
    let root = root();
    let config = Path::new(paths::MUTANTS_CONFIG);
    let text = std::fs::read_to_string(root.join(config)).map_err(paths::error_at(config))?;
    let entries = mutants_exclusions::entries(&text)?;
    let version = mutants_exclusions::version_line(&tools::stdout_of(
        &mut mutants_exclusions::version_command(&root),
    )?);
    let listing = tools::stdout_of(&mut mutants_exclusions::listing_command(&root))?;
    match mutants_exclusions::check(&entries, &listing) {
        Err(unreadable) => {
            eprintln!("{unreadable}");
            eprintln!("{}", mutants_exclusions::unreadable_summary(&version));
            Ok(ExitCode::FAILURE)
        }
        Ok(problems) if problems.is_empty() => {
            println!(
                "{}",
                mutants_exclusions::ok_summary(entries.len(), listing.lines().count(), &version)
            );
            Ok(ExitCode::SUCCESS)
        }
        Ok(problems) => {
            for problem in &problems {
                eprintln!("{problem}");
            }
            eprintln!(
                "{}",
                mutants_exclusions::failed_summary(&problems, &version)
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Runs the spec-example check, a test target of mora-testkit that only
/// runs when named, so that xtask builds without the compiler. Cargo builds
/// `jit-runner` for it, the target builds `jit-runner-debug` and prints the
/// report.
fn run_spec_examples() -> CommandResult {
    let status = Command::new(tools::cargo())
        .args([
            "test",
            "-p",
            "mora-testkit",
            "--test",
            "spec_examples",
            "--locked",
        ])
        .current_dir(root())
        .status()
        .map_err(|err| format!("cannot run cargo: {err}"))?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Builds both runtime variants for each target triple, by default the
/// triple of the built-in target of this machine, installs them into
/// `target/sysroot/rt/<target>/`, and with `--test` checks each with the C
/// test programs.
fn run_runtime(args: &[&str]) -> CommandResult {
    let test = args.contains(&"--test");
    let mut triples: Vec<String> = args
        .iter()
        .filter(|arg| **arg != "--test")
        .map(|arg| (*arg).to_owned())
        .collect();
    if triples.is_empty() {
        let host = mora_target::Target::host().map_err(|err| err.to_string())?;
        triples.push(host.triple);
    }
    let root = root();
    let target_dir = paths::target_dir(&root);
    for triple in &triples {
        let target = runtime::builtin_for_triple(triple)?;
        let mut first_libs: Option<Vec<String>> = None;
        for variant in runtime::VARIANTS {
            let built = runtime::build(&root, &target, variant)?;
            // Both variants share one libs file, so they must agree on it.
            if let Some(libs) = &first_libs
                && *libs != built.native_libs
            {
                return Err(format!(
                    "{triple}: the runtime variants need different native libraries ({} and {})",
                    libs.join(" "),
                    built.native_libs.join(" ")
                ));
            }
            if test {
                runtime::test(&root, triple, &built)?;
            }
            let dir = runtime::install(&target_dir, &target.name, variant.file, &built)?;
            println!(
                "runtime: {triple} {}{} (links {}), installed into {}",
                variant.file,
                if test { ", test passed" } else { "" },
                built.native_libs.join(" "),
                dir.display()
            );
            first_libs.get_or_insert(built.native_libs);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Installs the pinned linker and C runtime pieces for this host into
/// `target/sysroot`.
fn run_sysroot(args: &[&str]) -> CommandResult {
    let guests = match sysroot::parse_args(args) {
        Ok(names) => names,
        Err(err) => {
            eprintln!("sysroot: {err}\n{USAGE}");
            return Ok(ExitCode::from(2));
        }
    };
    let root = root();
    let mut archives = sysroot::archives(std::env::consts::ARCH, std::env::consts::OS)?;
    archives.extend(sysroot::guest_archives(&guests)?);
    let target_dir = paths::target_dir(&root);
    let out = target_dir.join("sysroot");
    match sysroot::install(&archives, &root.join("LICENSES"), &target_dir)? {
        sysroot::Installed::UpToDate => println!("sysroot: {} is up to date", out.display()),
        sysroot::Installed::Fresh(lld) => {
            println!("sysroot: installed into {} ({lld})", out.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Writes the generated syntax code whose files are stale.
fn run_codegen() -> CommandResult {
    let root = root();
    let outputs = codegen::outputs(&root)?;
    let stale = codegen::stale(&outputs);
    for (path, text) in outputs.iter().filter(|(path, _)| stale.contains(path)) {
        let shown = paths::relative(&root, path);
        let parent = path.parent().unwrap_or(path);
        std::fs::create_dir_all(parent)
            .and_then(|()| std::fs::write(path, text))
            .map_err(|err| format!("{shown}: {err}"))?;
        println!("codegen: wrote {shown}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Reports the generated syntax files that differ from what the generator
/// would write.
fn run_codegen_check() -> CommandResult {
    let root = root();
    let outputs = codegen::outputs(&root)?;
    let stale = codegen::stale(&outputs);
    for path in &stale {
        eprintln!(
            "codegen: {} is stale; run `cargo xtask codegen`",
            paths::relative(&root, path)
        );
    }
    if stale.is_empty() {
        println!("codegen: {} files, up to date", outputs.len());
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

/// Rebuilds `fuzz/Cargo.lock` from `Cargo.lock` and checks it; see
/// [`fuzz_lock::rebuild`].
fn run_fuzz_lock() -> CommandResult {
    let (changed, checked) = fuzz_lock::rebuild(&root())?;
    if checked.problems.is_empty() {
        println!("{}", fuzz_lock::rebuilt(changed));
    }
    report_fuzz_lock(&checked, fuzz_lock::rebuild_summary(&checked.problems))
}

/// Prints the feature warnings, then the problems the check found and the
/// summary and fails, or, with no summary, prints that the fuzz crate is ok.
fn report_fuzz_lock(checked: &fuzz_lock::Checked, summary: Option<String>) -> CommandResult {
    for features in &checked.warnings {
        eprintln!("{}", fuzz_lock::warning(features));
    }
    let Some(summary) = summary else {
        let warnings = checked.warnings.len();
        println!("{}", fuzz_lock::ok_summary(checked.packages, warnings));
        return Ok(ExitCode::SUCCESS);
    };
    for problem in &checked.problems {
        eprintln!("{problem}");
    }
    eprintln!("{summary}");
    Ok(ExitCode::FAILURE)
}

/// Fails when `fuzz/Cargo.lock` does not match the fuzz manifest, or the
/// fuzz crate builds `mora-syntax` or a crate it is built on differently
/// from the workspace; see [`fuzz_lock::check`].
fn run_fuzz_lock_check() -> CommandResult {
    let checked = fuzz_lock::check(&root()).map_err(|failed| failed.to_string())?;
    report_fuzz_lock(&checked, fuzz_lock::check_summary(&checked.problems))
}

/// Benchmarks a base revision and the working tree, and fails when a
/// benchmark regresses by more than the threshold.
fn run_bench_compare(args: &[&str]) -> CommandResult {
    let options = match bench_compare::parse_args(args) {
        Ok(options) => options,
        Err(err) => {
            // A bad argument is a usage error, like an unknown command.
            eprintln!("bench-compare: {err}\n{USAGE}");
            return Ok(ExitCode::from(2));
        }
    };
    let metadata = metadata_command(&root())
        .exec()
        .map_err(|err| format!("cargo metadata failed: {err}"))?;
    let target_dir = metadata.target_directory.as_std_path();
    let comparisons = bench_run::run(&root(), target_dir, &metadata, &options)?;
    let (text, regressions) = bench_compare::report(&comparisons, &options);
    println!(
        "\nbench-compare: the working tree against {}, failing over {:.0}%\n\n{text}",
        options.base,
        options.threshold * 100.0
    );
    if regressions == 0 {
        println!(
            "bench-compare: {} benchmarks, no regression, ok",
            comparisons.len()
        );
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!("bench-compare: {regressions} regression(s)");
        Ok(ExitCode::FAILURE)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some((&command, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = match (command, rest) {
        ("layers", []) => run_layers(),
        ("error-codes", []) => run_error_codes(),
        ("decisions", []) => run_decisions(),
        ("mutants-exclusions", []) => run_mutants_exclusions(),
        ("spec-examples", []) => run_spec_examples(),
        ("codegen", []) => run_codegen(),
        ("codegen", ["--check"]) => run_codegen_check(),
        ("fuzz-lock", []) => run_fuzz_lock(),
        ("fuzz-lock", ["--check"]) => run_fuzz_lock_check(),
        ("runtime", rest) => run_runtime(rest),
        ("sysroot", rest) => run_sysroot(rest),
        ("bench-compare", rest) => run_bench_compare(rest),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    result.unwrap_or_else(|err| {
        eprintln!("{command}: {err}");
        ExitCode::FAILURE
    })
}
