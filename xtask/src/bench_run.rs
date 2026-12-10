//! The part of `cargo xtask bench-compare` that runs other programs: it
//! checks the base revision out with `git worktree` and runs `cargo bench`
//! on it and on the working tree. [`crate::bench_compare`] reads and judges
//! the results.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use cargo_metadata::Metadata;

use crate::bench_compare::{self, BASELINE, BenchTarget, Comparison, Options};
use crate::paths::error_at;
use crate::{metadata_command, tools};

/// Runs the comparison and returns each benchmark's result. `target_dir` is
/// the working tree's cargo target directory.
pub fn run(
    root: &Path,
    target_dir: &Path,
    metadata: &Metadata,
    options: &Options,
) -> Result<Vec<Comparison>, String> {
    let targets = bench_compare::targets(metadata);
    if targets.is_empty() {
        return Err("the workspace has no bench targets".to_owned());
    }
    let work = target_dir.join("bench-compare");
    let checkout = work.join("base");
    let base_target = work.join("base-target");
    let home = work.join("criterion");
    if home.exists() {
        fs::remove_dir_all(&home).map_err(error_at(&home))?;
    }
    fs::create_dir_all(&work).map_err(error_at(&work))?;
    add_worktree(root, &checkout, &options.base)?;
    let result = (|| {
        let base = metadata_command(&checkout)
            .exec()
            .map_err(|err| format!("cargo metadata on {}: {err}", options.base))?;
        let base_targets = bench_compare::targets(&base);
        let (_, added) = bench_compare::split_by_base(&base_targets, &targets);
        for target in added {
            println!(
                "bench-compare: {} has no {}/{}; its results are new",
                options.base, target.package, target.name
            );
        }
        let (_, removed) = bench_compare::split_by_base(&targets, &base_targets);
        for target in removed {
            println!(
                "bench-compare: the working tree has no {}/{}; its results are removed",
                target.package, target.name
            );
        }
        // Every target of the base runs, so a target the working tree
        // removed is reported as removed.
        for target in &base_targets {
            println!("bench-compare: {} on {}", target.name, options.base);
            bench(
                &checkout,
                &base_target,
                &home,
                target_dir,
                target,
                "--save-baseline",
            )?;
        }
        if home.exists() {
            bench_compare::clear_new(&home)?;
        }
        for target in &targets {
            println!("bench-compare: {} on the working tree", target.name);
            bench(
                root,
                target_dir,
                &home,
                target_dir,
                target,
                "--baseline-lenient",
            )?;
        }
        bench_compare::collect(&home)
    })();
    remove_worktree(root, &checkout);
    result
}

fn git(root: &Path, args: &[&str]) -> Result<(), String> {
    run_git(root, args, Stdio::inherit())
}

/// Runs git without its error output, for cleanup that may find nothing to
/// clean up.
fn git_quiet(root: &Path, args: &[&str]) {
    let _ = run_git(root, args, Stdio::null());
}

fn run_git(root: &Path, args: &[&str], stderr: Stdio) -> Result<(), String> {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stderr(stderr)
        .status()
        .map_err(|err| format!("git: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("git {} failed", args.join(" ")))
    }
}

fn add_worktree(root: &Path, checkout: &Path, base: &str) -> Result<(), String> {
    remove_worktree(root, checkout);
    let path = checkout.to_string_lossy();
    git(
        root,
        &["worktree", "add", "--detach", "--force", &path, base],
    )
}

/// Removes the base checkout. A failure leaves a directory that the next
/// run removes before it checks out again, so it is not an error.
fn remove_worktree(root: &Path, checkout: &Path) {
    let path = checkout.to_string_lossy();
    git_quiet(root, &["worktree", "remove", "--force", &path]);
    let _ = fs::remove_dir_all(checkout);
    git_quiet(root, &["worktree", "prune"]);
}

fn bench(
    dir: &Path,
    target_dir: &Path,
    home: &Path,
    toolchain_target: &Path,
    target: &BenchTarget,
    baseline_flag: &str,
) -> Result<(), String> {
    let status = bench_command(
        dir,
        target_dir,
        home,
        toolchain_target,
        target,
        baseline_flag,
    )
    .status()
    .map_err(|err| format!("cargo bench: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "cargo bench -p {} --bench {} failed in {}",
            target.package,
            target.name,
            dir.display()
        ))
    }
}

fn bench_command(
    dir: &Path,
    target_dir: &Path,
    home: &Path,
    toolchain_target: &Path,
    target: &BenchTarget,
    baseline_flag: &str,
) -> Command {
    let lib = std::env::var_os("MORA_LIB")
        .filter(|path| !path.is_empty())
        .map_or_else(
            || toolchain_target.join("sysroot"),
            std::path::PathBuf::from,
        );
    let mut command = Command::new(tools::cargo());
    command
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("MORA_LIB", lib)
        // Criterion names results by group and function only, so each
        // target gets its own directory, which also prefixes its ids.
        .env(
            "CRITERION_HOME",
            home.join(&target.package).join(&target.name),
        )
        .args([
            "bench",
            "--locked",
            "-p",
            &target.package,
            "--bench",
            &target.name,
        ]);
    if !target.required_features.is_empty() {
        command
            .arg("--features")
            .arg(target.required_features.join(","));
    }
    command.args(["--", baseline_flag, BASELINE, "--noplot"]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_command_enables_the_discovered_targets_required_features() {
        let root = crate::paths::root();
        let metadata = metadata_command(&root).exec().unwrap();
        let targets = bench_compare::targets(&metadata);
        let target = targets
            .iter()
            .find(|target| target.package == "mora-cli" && target.name == "std_cache")
            .unwrap();
        let command = bench_command(&root, &root, &root, &root, target, "--baseline-lenient");
        let args: Vec<_> = command.get_args().collect();
        assert!(
            args.windows(3)
                .any(|args| args == ["--features", "std-cache-fixture", "--"]),
            "{args:?}"
        );
    }

    #[test]
    fn the_base_benchmark_uses_the_working_trees_development_toolchain() {
        let root = Path::new("work");
        let artifact_target = root.join("bench-compare/base-target");
        let lib = std::env::var_os("MORA_LIB")
            .filter(|path| !path.is_empty())
            .map_or_else(|| root.join("sysroot"), std::path::PathBuf::from);
        let bench = BenchTarget {
            package: "mora-cli".into(),
            name: "commands".into(),
            source: "crates/mora-cli/benches/commands.rs".into(),
            required_features: Vec::new(),
        };
        let command = bench_command(
            &root.join("bench-compare/base"),
            &artifact_target,
            root,
            root,
            &bench,
            "--save-baseline",
        );
        assert!(!command.get_args().any(|arg| arg == "--features"));
        let environment: std::collections::HashMap<_, _> = command.get_envs().collect();
        assert_eq!(
            environment.get(std::ffi::OsStr::new("CARGO_TARGET_DIR")),
            Some(&Some(artifact_target.as_os_str()))
        );
        assert_eq!(
            environment.get(std::ffi::OsStr::new("MORA_LIB")),
            Some(&Some(lib.as_os_str()))
        );
    }
}
