# Contributing to Mora

Everyone taking part in the project is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md). Report security problems privately, as described in [SECURITY.md](SECURITY.md), never in a public issue.

## Setup

The Cargo workspace, `rust-toolchain.toml` and `deny.toml` arrive with M0.2 ([#17](https://github.com/wolfware-labs/mora-lang/issues/17)). Until it is merged, the repository holds only documents, and the steps below apply from then on.

1. Install [rustup](https://rustup.rs).
2. Clone the repository. The toolchain version is pinned in `rust-toolchain.toml`, and `rustup` installs it with `rustfmt` and `clippy` the first time you run `cargo` in the repo.
3. Install `cargo-deny`:

   ```sh
   cargo install cargo-deny --locked
   ```

4. Install the development toolchain that the tests link executables with (§14.14): the pinned linker and C runtime, then both runtime libraries for the host's Mora target. Add that target's triple first: `x86_64-unknown-linux-musl` (listed in `rust-toolchain.toml`) or `aarch64-unknown-linux-musl` on Linux, `aarch64-apple-darwin` on macOS, `x86_64-pc-windows-gnullvm` or `aarch64-pc-windows-gnullvm` on Windows:

   ```sh
   rustup target add x86_64-unknown-linux-musl
   cargo xtask sysroot
   cargo xtask runtime
   ```

   Both install into `target/sysroot`, under `CARGO_TARGET_DIR` when it is set, which is where the tests look. Without them the tests that link fail at once and print these commands.

The design is in the [specification](docs/design/mora.md). Section 14.2 lists the crates and which crate may depend on which; `cargo xtask layers` enforces it.

## Checks

These are the checks CI runs on every pull request (§20.5 of the spec). They are added during milestone M0, so a check whose command does not exist yet is not required yet. Run them locally before pushing:

| Check | Command |
| --- | --- |
| Formatting | `cargo fmt --all --check` |
| Lints | `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo clippy -p mora-testkit --test spec_examples --locked -- -D warnings` for the spec-example target, which `--all-targets` leaves out |
| Tests | `cargo test --workspace --locked`, after installing the development toolchain (Setup, step 4) |
| Docs | `cargo doc --workspace --no-deps --locked` with `RUSTDOCFLAGS=-D warnings` |
| Crate layers and target names (§14.2, §19.4) | `cargo xtask layers` |
| Dependency policy | `cargo deny check`. To check both lockfiles for yanked crates, run `cargo deny --locked check advisories -D yanked` and `cargo deny --locked --manifest-path fuzz/Cargo.toml check -D yanked` (the nightly workflow runs them) |
| Spec and error-page examples | `cargo xtask spec-examples` (builds `jit-runner` and `jit-runner-debug` first) |
| Generated syntax code (§14.4): `SyntaxKind` and the AST views, from `crates/mora-syntax/mora.ungram` and §3.4 | `cargo xtask codegen`; CI runs `cargo xtask codegen --check` |
| Test coverage (§20.5) | `cargo llvm-cov --workspace --open` after `cargo install cargo-llvm-cov` and `rustup component add llvm-tools`; CI uploads it to Codecov, with a second report from the runtime crates' tests on the debug runtime |
| Mutation exclusions (§20.5) | Run `cargo xtask mutants-exclusions` after `cargo install cargo-mutants --version 27.1.0 --locked`. This is the version the mutation check on pull requests runs. Each `exclude_re` entry in `.cargo/mutants.toml` must name exactly one mutant of `cargo mutants --list --no-config`. If an `install-action` update changes CI's cargo-mutants version, wait until the mutation runner uses the same version. |
| Mutation testing (§20.5) | `git diff origin/main... > pr.diff && cargo mutants --in-diff pr.diff`, after `cargo install cargo-mutants --version 27.1.0 --locked`; the mutation check on every pull request runs it, and a surviving mutant fails it |
| Parser fuzzing (§20.1) | `cargo +nightly fuzz run parse corpus/parse seeds -- -max_total_time=600 -max_len=65536` in `fuzz/`, after `cargo install cargo-fuzz`; the nightly workflow runs it for 10 minutes. It starts from the parser test files and from deep seeds that the workflow's "Seed the corpus" step writes into `fuzz/seeds/`: each construct of `SHAPES` in `crates/mora-syntax/tests/nesting.rs` nested to its limit, one past it and far past it. The target also calls `check_depths` on every tree and panics when a tree exceeds `MAX_DEPTH` or `MAX_NODE_DEPTH`. The `std_cache` target runs with `-max_len` set to the larger of 65536 and its biggest seed in `fuzz/seeds/std_cache`. `fuzz/Cargo.lock` is committed, and `cargo xtask fuzz-lock --check` asks `cargo metadata` what the workspace and the fuzz crate resolve. It fails when `fuzz/Cargo.lock` does not match `fuzz/Cargo.toml`, or when the two builds differ on `mora-syntax` or any crate it reaches through normal and build dependencies, recursively and on any platform (a build dependency and what it is built on run on the host for a build script): the version, the source (the registry or git source, or a path crate's folder), or the dependencies it is built on. Other crates, such as the fuzzing runtime's or the workspace's tools, are not compared. Features those crates are built with are compared too, but a difference prints a warning and does not fail the check: cargo turns a feature on for every crate of a workspace build when one member asks for it, so tools and benchmarks turn on features the fuzz build has no need for. An optional dependency such a feature turns on belongs to the warning, which names the feature and the dependency; a dependency only one build has for any other reason fails the check. After changing `Cargo.lock` or a dependency of `mora-syntax`, run `cargo xtask fuzz-lock`, which rebuilds `fuzz/Cargo.lock` from `Cargo.lock`. On Dependabot cargo pull requests that change the root lockfile, `.github/workflows/dependabot-fuzz-lock.yml` commits the rebuilt `fuzz/Cargo.lock` if it changed and starts CI on the new head. If the rebuild fails, run `cargo xtask fuzz-lock` locally and push the rebuilt lockfile to the pull request branch with `[dependabot skip]` in the commit message. If the commit landed but CI did not start, run `gh workflow run dependabot-ci.yml --ref <branch>`. The workflow's commit also starts `pull_request` runs that wait for approval. Do not approve them: they would run ci.yml on the Dependabot code without the caller's cap, and the dispatched `dependabot-ci` run is the CI for that head. A Dependabot branch cut before `dependabot-ci.yml` reached main needs `@dependabot rebase` first. If the `commit` or `dispatch` job fails, choose **Re-run all jobs** on that workflow run because the rebuilt lockfile is kept for only one day. When a crate is still built differently after the rebuild, the rebuild leaves `fuzz/Cargo.lock` as it was, and the two builds resolve that crate differently: make `Cargo.toml` and `fuzz/Cargo.toml`, and the cargo config each build reads, resolve it the same way, for example with the same `[patch]` in both manifests, or move the workspace to the fuzz crate's version with the `cargo update -p <spec> --precise <version>` the message names, then run `cargo xtask fuzz-lock` again |
| Cranelift's frame limit (§13.5) | `cargo test -p mora-codegen --lib -- --ignored --exact cranelift::tests::a_frame_too_large_for_the_code_generator_is_reported_at_its_function`, which takes minutes; the nightly workflow runs it |
| Error-code registry | `cargo xtask error-codes` |
| Decisions register (§23) | `cargo xtask decisions` |
| Runtime libraries (§13.2) | `cargo xtask runtime [--test] [triple...]` builds both runtime libraries for each triple into `target/runtime/<triple>/` and installs them, with the `libmora_rt.libs` file of the system libraries they need, into `target/sysroot/rt/<target>/` as §19.2 lays out `lib/rt/`. When xtask adds runtime flags, Cargo's config-file rustflags do not reach that build. Without a triple it builds the host's Mora target (Setup, step 4), not rustc's host. `--test` links a C program against each library and checks how it ends; CI builds and tests every hosted target. With `--test`, set `CC` to a C compiler for the target, such as `musl-gcc` for `x86_64-unknown-linux-musl`, and `CFLAGS` to any flags it needs, such as `-arch x86_64` for `x86_64-apple-darwin` on an arm64 Mac |
| Linker and sysroots (§14.14) | `cargo xtask sysroot` installs the pinned `lld`, musl and MinGW-w64 pieces into `target/sysroot`. CI installs these and the host runtime before the tests. Add `--guest riscv64gc-linux` to install the guest sysroot as well |
| Portability guards (§19.4) | `rustup target add thumbv7em-none-eabihf`, then `cargo build -p mora-rt-core --target thumbv7em-none-eabihf`. On x86_64 Linux with `qemu-user` installed, run `cargo xtask sysroot --guest riscv64gc-linux`, then `cargo xtask runtime riscv64gc-unknown-linux-musl`, then `MORA_RUN_TARGET=riscv64gc-linux MORA_RUN_EMULATOR="$(command -v qemu-riscv64)" cargo test -p mora-testkit --test run --locked` |

CI sets `RUSTFLAGS=-D warnings`, so a warning fails the build. Set the same flags locally: `export RUSTFLAGS="-D warnings" RUSTDOCFLAGS="-D warnings"` in a Unix shell, or `$env:RUSTFLAGS="-D warnings"` and `$env:RUSTDOCFLAGS="-D warnings"` in PowerShell.

## Benchmarks

The CLI build and run benchmarks use the development toolchain from Setup,
step 4. `cargo xtask bench-compare` uses the working tree's prepared sysroot
for both revisions. Set `MORA_LIB` to the absolute path of an existing
toolchain to reuse it.

The criterion benchmarks in `crates/*/benches/` time the compiler on generated projects: the lexer and the parser on one file (`mora-syntax`), each query layer on its own, the whole front end from a fresh database, and the work after an edit (§14.3). Before opening a pull request that changes Rust code, compare it with `main`:

```sh
git fetch origin
cargo xtask bench-compare
```

It checks `origin/main` out under the target directory, runs every benchmark there and then on your working tree, and prints the change of each mean with its 95% confidence interval. A benchmark that is more than 10% slower, with the whole interval above zero, fails the command (§20.6). `--base <rev>` compares with another revision and `--threshold <percent>` changes the limit. Close other programs while it runs; the base build is kept in `target/bench-compare/base-target`, so later runs only rebuild what changed. A pull request that accepts a slowdown says why in its description. Run one suite directly with `cargo bench -p mora-hir --bench front_end`.

CI's `benchmarks` job builds every suite and runs each benchmark once without measuring it (`cargo bench --workspace --locked --no-fail-fast --bench '*' -- --test` is the command to run locally for the same check), so a benchmark that stops building or panics fails the pull request. CI's shared runners do not time them: `cargo xtask bench-compare`, above, is how a change's speed is judged.

A pull request that changes only Markdown no check reads skips the Rust build: the top-level `README.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md` and `CLA.md`, and the Markdown files directly in `.github/`, such as the pull request template. Any other change builds, Markdown included, since the spec, the error pages, `ROADMAP.md` and `LICENSES/README.md` all feed checks.

## Spec first

The specification, its examples and the golden files under `tests/` define how Mora behaves. A pull request that changes or settles behaviour updates `docs/design/mora.md` in the same pull request, before or with the code. If you find yourself deciding behaviour in code, write it into the spec first.

## Code rules

- `unsafe` Rust is allowed only in `mora-rt-core`, `mora-rt`, `mora-codegen` (calling JIT-compiled code) and `mora-macro` (running macros), and in `mora-driver`'s Windows file module `fs/windows.rs` (opening each project folder's children relative to its handle). Every `unsafe` block carries a `// SAFETY:` comment.
- `unwrap()` and `expect()` are denied in product code. Tests, benchmarks, `mora-testkit` and `xtask` may use them. An `expect` in product code that encodes an invariant needs `#[allow(clippy::expect_used)]` and a comment stating the invariant.
- No code outside `mora-target`, `mora-link` and the backends may branch on a target name, and no code outside `mora-target` may assume a pointer width or byte order (§19.4).
- Every compiler diagnostic has a registered `MR` code and a page in `docs/errors/` (§17.6).

## Dependencies

`deny.toml` defines the dependency policy. Third-party dependencies must use one of the allowed licenses, come from crates.io, and have no open security advisories. The nightly workflow fails on a yanked crate in either lockfile, while pull requests only warn about yanked crates in the workspace lockfile. Workspace crates depend on each other through `path` dependencies. A new dependency that fails `cargo deny check` needs a discussion in its pull request before the policy changes.

## Issues, milestones and labels

The [roadmap](ROADMAP.md) splits the work into milestones M0 to M13; M0 to M7 are the MVP. Each MVP deliverable has an ID such as `M1.4` and one issue, and each milestone has a tracking issue that lists its deliverables. An issue's "blocked by" field lists what has to land first.

Every issue has these labels:

| Prefix | Meaning | Example |
| --- | --- | --- |
| `kind/` | Kind of work: `feature`, `bug`, `test`, `docs`, `infra`, `spec`, `perf`, `security`, `tracking` | `kind/feature` |
| `area/` | Part of the code the work touches | `area/mir` |
| `platform/` | Only when the work is specific to an OS | `platform/windows` |

Reports from the issue forms also get `needs-triage` until a maintainer reviews them.

## Pull requests

- Keep one issue per pull request, and put `Closes #<number>` in the description.
- Write the title as a conventional commit with the roadmap ID at the end (see below). Pull requests are squash merged, and the title becomes the commit on `main`.
- Name the branch after the deliverable, for example `m1.4/parser-expressions`.
- Keep unrelated changes out, including drive-by formatting.
- Add or update tests for the behaviour you change.
- Every commit must be signed.
- Make sure every check above passes.

## Commit messages

Pull request titles and commits follow [Conventional Commits](https://www.conventionalcommits.org):

```
<type>(<scope>): <summary> (<roadmap ID>)
```

- `type` is one of `feat`, `fix`, `refactor`, `perf`, `test`, `docs`, `build`, `ci`, `style` or `chore`.
- `scope` is the crate without the `mora-` prefix (`syntax`, `mir`, `rt`), or `std`, `spec` or `ci`, and can be left out for repository-wide changes.
- The summary is in the imperative mood ("add", "fix", "remove"), lowercase, at most 72 characters, with no trailing period.
- Add a body after a blank line when the change needs explaining: what changed and why, wrapped at 72 characters.

```
feat(syntax): lex interpolated strings with nested holes (M1.1)

Holes can contain string literals that contain holes, so the lexer
keeps a mode stack inside strings instead of using one logos pattern.
```

## Contributor Licence Agreement

Every contributor signs the [Contributor Licence Agreement](CLA.md) once. You keep the copyright to your contribution, and Wolfware LLC can keep distributing the project, including under other licences.

When you open your first pull request, a bot comments with a link to the agreement. Reply with the sentence it asks for, and the `CLA` check passes. A pull request is merged only after every author has signed.

## License

By contributing, you agree that your contributions are dual licensed under the MIT and Apache 2.0 licenses, as described in the [README](README.md#license), and covered by the [Contributor Licence Agreement](CLA.md).
