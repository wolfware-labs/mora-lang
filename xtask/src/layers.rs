//! `cargo xtask layers`: the crate layering check (spec §14.2).
//!
//! Every workspace crate has a layer in [`LAYERS`], and an edge between
//! workspace crates must point to a strictly lower layer. The runtime crates
//! are isolated: `mora-rt-core` depends on no workspace crate and `mora-rt`
//! only on `mora-rt-core`. Any crate may take `mora-testkit` and
//! `mora-test-support` as a dev-dependency, only `mora-testkit` takes
//! `mora-test-support` as a dependency, and nothing may depend on `xtask`,
//! whose own edges are not restricted.
//!
//! The CommonMark parser (`pulldown-cmark`) is for tools and tests: the
//! `markdown` feature of `mora-diag` is off by default, and a test walks the
//! normal dependencies of every workspace crate but [`TESTKIT`] and [`XTASK`]
//! to check that the parser is not among them.

use std::fmt;

use cargo_metadata::{DependencyKind, Metadata};

/// The test kit. Dev-dependency edges to it are always allowed.
pub const TESTKIT: &str = "mora-testkit";

/// The helpers the crates' tests share. It depends on no workspace crate
/// (layer 0, outside [`RUNTIME_DEPS`]); any crate may take it as a
/// dev-dependency, and only [`TESTKIT`] as a dependency.
pub const TEST_SUPPORT: &str = "mora-test-support";

/// The repository tool. It sits outside the layers.
pub const XTASK: &str = "xtask";

/// Each workspace crate and its layer, from §14.2. The runtime crates are in
/// layer 0, below the compiler, and have the extra rules of [`RUNTIME_DEPS`].
pub const LAYERS: &[(&str, u8)] = &[
    ("mora-rt-core", 0),
    ("mora-rt", 0),
    ("mora-test-support", 0),
    ("mora-span", 1),
    ("mora-target", 1),
    ("mora-diag", 2),
    ("mora-std", 2),
    ("mora-syntax", 3),
    ("mora-pkg", 3),
    ("mora-hir", 4),
    ("mora-check", 5),
    ("mora-mir", 5),
    ("mora-codegen", 6),
    ("mora-fmt", 6),
    ("mora-link", 6),
    ("mora-macro", 7),
    ("mora-driver", 7),
    ("mora-lsp", 8),
    ("mora-repl", 8),
    ("mora-cli", 9),
    ("mora-testkit", 9),
];

/// The only workspace crates each runtime crate may depend on.
pub const RUNTIME_DEPS: &[(&str, &[&str])] =
    &[("mora-rt-core", &[]), ("mora-rt", &["mora-rt-core"])];

/// Which rule an edge of a [`Violation`] breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// An edge to a crate in the same or a higher layer.
    NotLower { from_layer: u8, to_layer: u8 },
    /// A runtime crate depending on a workspace crate outside [`RUNTIME_DEPS`].
    RuntimeIsolation,
    /// An edge to `xtask`.
    OnXtask,
    /// A normal or build edge to [`TEST_SUPPORT`] from a crate other than
    /// [`TESTKIT`].
    TestOnly,
}

/// A crate or an edge that breaks the layering rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    /// A workspace crate that [`LAYERS`] does not list.
    UnknownCrate { name: String },
    /// An edge between workspace crates, of a dependency kind (`normal`,
    /// `dev` or `build`), that breaks a rule.
    Edge {
        from: String,
        to: String,
        kind: &'static str,
        problem: Problem,
    },
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Violation::UnknownCrate { name } => {
                write!(f, "{name}: crate has no layer in xtask/src/layers.rs")
            }
            Violation::Edge {
                from,
                to,
                kind,
                problem,
            } => match problem {
                Problem::NotLower {
                    from_layer,
                    to_layer,
                } => write!(
                    f,
                    "{from} (layer {from_layer}) -> {to} (layer {to_layer}) ({kind}): a crate may only depend on lower layers"
                ),
                Problem::RuntimeIsolation => write!(
                    f,
                    "{from} -> {to} ({kind}): runtime crates may not depend on this crate"
                ),
                Problem::OnXtask => {
                    write!(f, "{from} -> {to} ({kind}): nothing may depend on xtask")
                }
                Problem::TestOnly => write!(
                    f,
                    "{from} -> {to} ({kind}): only tests and {TESTKIT} may depend on the test support"
                ),
            },
        }
    }
}

/// The layer of a workspace crate, if [`LAYERS`] lists it.
pub fn layer(name: &str) -> Option<u8> {
    lookup(LAYERS, name)
}

/// The value a table of crate names gives `name`.
fn lookup<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(crate_name, _)| *crate_name == name)
        .map(|(_, value)| *value)
}

/// How a violation names the kind of a dependency.
fn kind_name(kind: DependencyKind) -> &'static str {
    match kind {
        DependencyKind::Development => "dev",
        DependencyKind::Build => "build",
        _ => "normal",
    }
}

/// Checks every edge between workspace crates and returns the violations found.
pub fn check(metadata: &Metadata) -> Vec<Violation> {
    let packages = metadata.workspace_packages();
    let is_member = |name: &str| packages.iter().any(|p| p.name.as_str() == name);
    let mut violations = Vec::new();

    for package in &packages {
        let from = package.name.as_str();
        if from == XTASK {
            continue;
        }
        let Some(from_layer) = layer(from) else {
            violations.push(Violation::UnknownCrate {
                name: from.to_owned(),
            });
            continue;
        };
        let runtime_deps = lookup(RUNTIME_DEPS, from);

        for dep in &package.dependencies {
            let to = dep.name.as_str();
            if dep.path.is_none() || !is_member(to) {
                continue;
            }
            let violation = |problem| Violation::Edge {
                from: from.to_owned(),
                to: to.to_owned(),
                kind: kind_name(dep.kind),
                problem,
            };
            if to == XTASK {
                violations.push(violation(Problem::OnXtask));
                continue;
            }
            if dep.kind == DependencyKind::Development && to == TESTKIT {
                continue;
            }
            // A dev edge to itself only turns on features for its own tests and benchmarks.
            if dep.kind == DependencyKind::Development && to == from {
                continue;
            }
            if to == TEST_SUPPORT {
                if dep.kind != DependencyKind::Development && from != TESTKIT {
                    violations.push(violation(Problem::TestOnly));
                }
                continue;
            }
            if let Some(allowed) = runtime_deps {
                if !allowed.contains(&to) {
                    violations.push(violation(Problem::RuntimeIsolation));
                }
                continue;
            }
            // An unknown target crate is reported once, as its own violation.
            let Some(to_layer) = layer(to) else { continue };
            if to_layer >= from_layer {
                violations.push(violation(Problem::NotLower {
                    from_layer,
                    to_layer,
                }));
            }
        }
    }
    violations
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use serde_json::{Value, json};

    use super::*;

    /// `cargo metadata --no-deps` for this workspace, as JSON, fetched once.
    fn workspace_json() -> Value {
        static JSON: OnceLock<Value> = OnceLock::new();
        JSON.get_or_init(|| {
            let output = crate::metadata_command(&crate::paths::root())
                .cargo_command()
                .output()
                .expect("run cargo metadata");
            assert!(output.status.success(), "cargo metadata failed");
            serde_json::from_slice(&output.stdout).expect("parse cargo metadata")
        })
        .clone()
    }

    fn package<'a>(meta: &'a mut Value, name: &str) -> &'a mut Value {
        meta["packages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("no package {name}"))
    }

    /// Adds a path dependency `from -> to` of the given kind to the metadata.
    fn add_dep(meta: &mut Value, from: &str, to: &str, kind: Option<&str>) {
        let dir = if to == XTASK {
            to.to_owned()
        } else {
            format!("crates/{to}")
        };
        let path = format!("{}/{dir}", meta["workspace_root"].as_str().unwrap());
        let dep = json!({
            "name": to,
            "source": null,
            "req": "^0.0.0",
            "kind": kind,
            "rename": null,
            "optional": false,
            "uses_default_features": true,
            "features": [],
            "target": null,
            "registry": null,
            "path": path,
        });
        package(meta, from)["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(dep);
    }

    fn run(meta: Value) -> Vec<Violation> {
        check(&serde_json::from_value(meta).expect("metadata shape"))
    }

    fn single(meta: Value) -> Violation {
        let violations = run(meta);
        assert_eq!(violations.len(), 1, "{violations:?}");
        violations.into_iter().next().unwrap()
    }

    fn edge(from: &str, to: &str, kind: &'static str, problem: Problem) -> Violation {
        Violation::Edge {
            from: from.to_owned(),
            to: to.to_owned(),
            kind,
            problem,
        }
    }

    #[test]
    fn real_workspace_passes() {
        assert_eq!(run(workspace_json()), vec![]);
    }

    #[test]
    fn every_workspace_crate_has_a_layer() {
        let meta = workspace_json();
        for package in meta["packages"].as_array().unwrap() {
            let name = package["name"].as_str().unwrap();
            assert!(name == XTASK || layer(name).is_some(), "{name}");
        }
    }

    #[test]
    fn upward_edge_fails_and_names_the_edge() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-syntax", "mora-hir", None);
        let v = single(meta);
        assert_eq!(
            v,
            edge(
                "mora-syntax",
                "mora-hir",
                "normal",
                Problem::NotLower {
                    from_layer: 3,
                    to_layer: 4
                }
            )
        );
        assert_eq!(
            v.to_string(),
            "mora-syntax (layer 3) -> mora-hir (layer 4) (normal): a crate may only depend on lower layers"
        );
    }

    #[test]
    fn same_layer_edge_fails() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-mir", "mora-check", None);
        assert_eq!(
            single(meta),
            edge(
                "mora-mir",
                "mora-check",
                "normal",
                Problem::NotLower {
                    from_layer: 5,
                    to_layer: 5
                }
            )
        );
    }

    #[test]
    fn package_manifests_are_in_layer_three_without_compiler_dependencies() {
        assert_eq!(layer("mora-pkg"), Some(3));
        let mut meta = workspace_json();
        let manifest = package(&mut meta, "mora-pkg");
        for dep in manifest["dependencies"].as_array().unwrap() {
            let name = dep["name"].as_str().unwrap();
            assert!(!matches!(name, "mora-syntax" | "mora-hir"), "{name}");
        }
    }

    #[test]
    fn the_driver_may_link_and_the_linker_reads_targets() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-driver", "mora-link", None);
        add_dep(&mut meta, "mora-driver", "mora-target", None);
        add_dep(&mut meta, "mora-link", "mora-target", None);
        assert_eq!(run(meta), vec![]);
    }

    #[test]
    fn downward_edge_passes() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-mir", "mora-hir", None);
        add_dep(&mut meta, "mora-cli", "mora-driver", Some("build"));
        assert_eq!(run(meta), vec![]);
    }

    #[test]
    fn a_crates_dev_edge_to_itself_turns_on_its_features_and_passes() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-driver", "mora-driver", Some("dev"));
        assert_eq!(run(meta), vec![]);

        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-driver", "mora-driver", None);
        assert_eq!(
            run(meta),
            [edge(
                "mora-driver",
                "mora-driver",
                "normal",
                Problem::NotLower {
                    from_layer: 7,
                    to_layer: 7,
                }
            )]
        );
    }

    #[test]
    fn upward_build_and_dev_edges_fail() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-span", "mora-syntax", Some("build"));
        add_dep(&mut meta, "mora-diag", "mora-hir", Some("dev"));
        assert_eq!(
            run(meta),
            [
                edge(
                    "mora-span",
                    "mora-syntax",
                    "build",
                    Problem::NotLower {
                        from_layer: 1,
                        to_layer: 3
                    }
                ),
                edge(
                    "mora-diag",
                    "mora-hir",
                    "dev",
                    Problem::NotLower {
                        from_layer: 2,
                        to_layer: 4
                    }
                ),
            ]
        );
    }

    #[test]
    fn dev_edge_to_testkit_passes_from_any_layer() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-span", TESTKIT, Some("dev"));
        add_dep(&mut meta, "mora-syntax", TESTKIT, Some("dev"));
        assert_eq!(run(meta), vec![]);
    }

    #[test]
    fn dev_edge_to_testkit_passes_from_runtime_crates() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-rt-core", TESTKIT, Some("dev"));
        add_dep(&mut meta, "mora-rt", TESTKIT, Some("dev"));
        assert_eq!(run(meta), vec![]);
    }

    #[test]
    fn normal_edge_from_runtime_to_testkit_fails() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-rt-core", TESTKIT, None);
        assert_eq!(
            single(meta),
            edge("mora-rt-core", TESTKIT, "normal", Problem::RuntimeIsolation)
        );
    }

    #[test]
    fn normal_edge_to_testkit_fails() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-syntax", TESTKIT, None);
        assert_eq!(
            single(meta),
            edge(
                "mora-syntax",
                TESTKIT,
                "normal",
                Problem::NotLower {
                    from_layer: 3,
                    to_layer: 9
                }
            )
        );
    }

    #[test]
    fn dev_edge_to_test_support_passes_from_any_crate() {
        let mut meta = workspace_json();
        for from in ["mora-rt-core", "mora-rt", "mora-span", "mora-cli"] {
            add_dep(&mut meta, from, TEST_SUPPORT, Some("dev"));
        }
        assert_eq!(run(meta), vec![]);
    }

    #[test]
    fn only_the_testkit_takes_the_test_support_outside_its_tests() {
        let mut meta = workspace_json();
        add_dep(&mut meta, TESTKIT, TEST_SUPPORT, None);
        add_dep(&mut meta, "mora-link", TEST_SUPPORT, None);
        add_dep(&mut meta, "mora-rt", TEST_SUPPORT, Some("build"));
        let violations = run(meta);
        assert_eq!(
            violations,
            [
                edge("mora-rt", TEST_SUPPORT, "build", Problem::TestOnly),
                edge("mora-link", TEST_SUPPORT, "normal", Problem::TestOnly),
            ]
        );
        assert_eq!(
            violations[1].to_string(),
            "mora-link -> mora-test-support (normal): only tests and mora-testkit may depend on the test support"
        );
    }

    #[test]
    fn the_test_support_depends_on_no_workspace_crate() {
        let mut meta = workspace_json();
        add_dep(&mut meta, TEST_SUPPORT, "mora-span", None);
        add_dep(&mut meta, TEST_SUPPORT, "mora-rt-core", Some("dev"));
        assert_eq!(
            run(meta),
            [
                edge(
                    TEST_SUPPORT,
                    "mora-span",
                    "normal",
                    Problem::NotLower {
                        from_layer: 0,
                        to_layer: 1
                    }
                ),
                edge(
                    TEST_SUPPORT,
                    "mora-rt-core",
                    "dev",
                    Problem::NotLower {
                        from_layer: 0,
                        to_layer: 0
                    }
                ),
            ]
        );
    }

    #[test]
    fn runtime_core_depends_on_nothing() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-rt-core", "mora-span", None);
        let v = single(meta);
        assert_eq!(
            v,
            edge(
                "mora-rt-core",
                "mora-span",
                "normal",
                Problem::RuntimeIsolation
            )
        );
        assert_eq!(
            v.to_string(),
            "mora-rt-core -> mora-span (normal): runtime crates may not depend on this crate"
        );
    }

    #[test]
    fn hosted_runtime_depends_only_on_runtime_core() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-rt", "mora-target", None);
        assert_eq!(
            single(meta),
            edge(
                "mora-rt",
                "mora-target",
                "normal",
                Problem::RuntimeIsolation
            )
        );
    }

    #[test]
    fn edge_on_xtask_fails() {
        let mut meta = workspace_json();
        add_dep(&mut meta, "mora-cli", XTASK, Some("dev"));
        let v = single(meta);
        assert_eq!(v, edge("mora-cli", XTASK, "dev", Problem::OnXtask));
        assert_eq!(
            v.to_string(),
            "mora-cli -> xtask (dev): nothing may depend on xtask"
        );
    }

    #[test]
    fn edge_to_a_crate_outside_the_workspace_is_not_checked() {
        let mut meta = workspace_json();
        let id = package(&mut meta, "mora-hir")["id"].clone();
        meta["packages"]
            .as_array_mut()
            .unwrap()
            .retain(|p| p["name"] != "mora-hir");
        meta["workspace_members"]
            .as_array_mut()
            .unwrap()
            .retain(|member| *member != id);
        add_dep(&mut meta, "mora-syntax", "mora-hir", None);
        assert_eq!(run(meta), vec![]);
    }

    #[test]
    fn unknown_crate_fails() {
        let mut meta = workspace_json();
        let mut extra = package(&mut meta, "mora-span").clone();
        let id = format!("{}-extra", extra["id"].as_str().unwrap());
        extra["name"] = json!("mora-extra");
        extra["id"] = json!(id);
        meta["packages"].as_array_mut().unwrap().push(extra);
        meta["workspace_members"]
            .as_array_mut()
            .unwrap()
            .push(json!(id));
        let v = single(meta);
        assert_eq!(
            v,
            Violation::UnknownCrate {
                name: "mora-extra".to_owned()
            }
        );
        assert_eq!(
            v.to_string(),
            "mora-extra: crate has no layer in xtask/src/layers.rs"
        );
    }

    #[test]
    fn markdown_is_not_a_default_feature_of_the_diagnostics_crate() {
        let meta = workspace_json();
        let diag = meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "mora-diag")
            .unwrap();
        assert_eq!(diag["features"]["default"], json!([]));
        assert!(diag["features"]["markdown"].is_array());
    }

    #[test]
    fn no_crate_but_the_tools_depends_on_the_markdown_parser() {
        let meta = workspace_json();
        let names: Vec<&str> = meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .filter(|name| ![TESTKIT, XTASK].contains(name))
            .collect();
        assert!(names.contains(&"mora-cli"), "{names:?}");
        for name in names {
            // `cargo tree -p` resolves the features of that package alone,
            // not of the workspace, so the testkit's use of the parser is out.
            let output = std::process::Command::new(crate::tools::cargo())
                .current_dir(crate::paths::root())
                .args(["tree", "--locked", "--offline", "-e", "normal"])
                .args(["--prefix", "none", "-p", name])
                .output()
                .expect("run cargo tree");
            assert!(output.status.success(), "cargo tree -p {name} failed");
            let tree = String::from_utf8(output.stdout).unwrap();
            let found: Vec<_> = tree
                .lines()
                .filter(|line| line.starts_with("pulldown-cmark "))
                .collect();
            assert!(found.is_empty(), "{name} depends on {found:?}");
        }
    }
}
