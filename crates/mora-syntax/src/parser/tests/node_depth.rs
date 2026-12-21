//! Check the wrapper counts used by the parser against the committed grammar.

use std::collections::BTreeMap;

use ungrammar::{Grammar, Node, Rule};

use crate::SyntaxKind as K;
use crate::parser::is_level;

fn children(rule: &Rule, out: &mut Vec<Node>) {
    match rule {
        Rule::Node(node) => out.push(*node),
        Rule::Token(_) => {}
        Rule::Labeled { rule, .. } | Rule::Opt(rule) | Rule::Rep(rule) => children(rule, out),
        Rule::Seq(rules) | Rule::Alt(rules) => {
            for rule in rules {
                children(rule, out);
            }
        }
    }
}

struct Production {
    kind: Option<K>,
    children: Vec<Node>,
}

/// An alternation of nodes becomes an AST enum. Its variants appear
/// directly under the enclosing node, as in xtask's enum_variants.
fn productions(grammar: &Grammar) -> BTreeMap<Node, Production> {
    let kinds: BTreeMap<_, _> = K::ALL
        .iter()
        .copied()
        .filter(|k| k.is_node())
        .map(|kind| (format!("{kind:?}"), kind))
        .collect();
    grammar
        .iter()
        .map(|node| {
            let rule = &grammar[node].rule;
            let kind = match rule {
                Rule::Alt(alts) if alts.iter().all(|alt| matches!(alt, Rule::Node(_))) => None,
                _ => {
                    let name = &grammar[node].name;
                    Some(
                        *kinds
                            .get(name)
                            .unwrap_or_else(|| panic!("no SyntaxKind for {name}")),
                    )
                }
            };
            let mut nodes = Vec::new();
            children(rule, &mut nodes);
            (
                node,
                Production {
                    kind,
                    children: nodes,
                },
            )
        })
        .collect()
}

#[derive(Default)]
struct Runs {
    to_level: usize,
    to_leaf: usize,
}

struct Walk<'a> {
    grammar: &'a Grammar,
    rules: BTreeMap<Node, Production>,
}

impl Walk<'_> {
    /// Stop each path at its next level. Keeping the concrete parent through
    /// enum rules lets is_level recognize the fields of a case pattern.
    fn visit(
        &self,
        node: Node,
        parent: Option<K>,
        count: usize,
        path: &mut Vec<Node>,
        runs: &mut Runs,
    ) {
        let rule = &self.rules[&node];
        if rule.kind.is_some_and(|kind| is_level(kind, parent)) {
            runs.to_level = runs.to_level.max(count);
            return;
        }
        if let Some(start) = path.iter().position(|&n| n == node) {
            let cycle: Vec<_> = path[start..]
                .iter()
                .chain([&node])
                .map(|&n| self.grammar[n].name.as_str())
                .collect();
            panic!("non-level cycle: {}", cycle.join(" -> "));
        }
        path.push(node);
        let count = count + usize::from(rule.kind.is_some());
        runs.to_leaf = runs.to_leaf.max(count);
        for &child in &rule.children {
            self.visit(child, rule.kind.or(parent), count, path, runs);
        }
        path.pop();
    }
}

/// Longest runs of non-level nodes, including recovery.
struct Wrappers {
    top: usize,
    between: usize,
    below: usize,
}

fn wrapper_runs(grammar: &Grammar) -> Wrappers {
    let walk = Walk {
        grammar,
        rules: productions(grammar),
    };
    let mut top = Runs::default();
    let mut inner = Runs::default();
    let mut path = Vec::new();
    for (&node, rule) in &walk.rules {
        match rule.kind {
            Some(K::SourceFile) => walk.visit(node, None, 0, &mut path, &mut top),
            Some(kind) if is_level(kind, None) => {
                for &child in &rule.children {
                    walk.visit(child, Some(kind), 0, &mut path, &mut inner);
                }
            }
            _ => walk.visit(node, None, 0, &mut path, &mut Runs::default()),
        }
    }
    assert!(top.to_level > 0, "no path from SourceFile to a level");
    // A missing declaration or accessor can wrap attributes and modifiers
    // in Error. An invalid accessor body can wrap its initializer. Each
    // reaches a level before another such wrapper. At the leaf add room
    // for a run of rejected tokens inside an Error (Sink::add_raw).
    Wrappers {
        top: top.to_level + 1,
        between: inner.to_level + 1,
        below: inner.to_leaf + 2,
    }
}

#[test]
fn the_node_bound_counts_each_wrapper_run() {
    // node -e 'console.log(3+256+255*5+11)'
    assert_eq!(crate::parser::node_bound(3, 5, 11, 2), 1_545);
}

#[test]
#[should_panic(expected = "BELOW must cover BETWEEN and CUTOFF")]
fn the_last_run_must_cover_a_cutoff() {
    crate::parser::node_bound(0, 8, 8, 1);
}

#[test]
fn the_grammar_fits_the_node_bound() {
    use crate::parser::{BELOW, BETWEEN, CUTOFF, MAX_NODE_DEPTH, TOP};

    let grammar = include_str!("../../../mora.ungram")
        .parse::<Grammar>()
        .unwrap();
    let wrappers = wrapper_runs(&grammar);
    assert_eq!(wrappers.top, TOP);
    assert_eq!(wrappers.between, BETWEEN);
    assert_eq!(wrappers.below, BELOW);
    assert_eq!(CUTOFF, 1);
    // §14.4 derives the bound for the levels counted under D-174.
    assert_eq!(MAX_NODE_DEPTH, 2_314);
}

#[test]
#[should_panic(expected = "non-level cycle: SourceFile -> Name -> SourceFile")]
fn a_cycle_without_a_level_names_its_rules() {
    wrapper_runs(&"SourceFile = Name\nName = SourceFile".parse().unwrap());
}

#[test]
#[should_panic(expected = "no SyntaxKind for Missing")]
fn a_missing_kind_names_the_rule() {
    wrapper_runs(&"SourceFile = Missing\nMissing = 'ident'".parse().unwrap());
}
