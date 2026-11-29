// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The linker driver's command lines and runs (§14.14). `lines/` holds the
//! command line of each Tier 1 and Tier 2 hosted target, one argument per
//! line; after a deliberate change, run
//! `MORA_BLESS=1 cargo test -p mora-link --test link` and review the diff.
//! `libs/` holds the `libmora_rt.libs` each runtime build recorded, which
//! the benchmarks read too.

mod command;
mod fake;
mod run;
