//! A struct that holds itself by value has no finite size (§6.2).
//! Report `MR0150` once per strongly connected group, at the field that
//! closes a cycle from its first declaration.

use std::fmt::Write;

use mora_diag::{Diagnostic, Label, codes};
use mora_span::{Db, Project};
use rustc_hash::{FxHashMap, FxHashSet};

use super::Declared;
use crate::defs::{ItemId, def_map};
use crate::inference::ty_name;
use crate::items::{ItemKind, item_tree};
use crate::resolve::{Scope, item_data};
use crate::signature::instance_fields;
use crate::ty::{Construct, Ty};

/// One `MR0150` for each group of structs of `project` that hold each
/// other by value (§6.2, D-187).
///
/// Cycles of instance fields can cross files, but a dependency cannot
/// refer back to a struct of this project.
#[salsa::tracked(returns(ref))]
pub(super) fn containment_diagnostics(db: &dyn Db, project: Project) -> Vec<Diagnostic> {
    let mut graph = Graph::new(db, project);
    let mut out = Vec::new();
    for root in 0..graph.nodes.len() {
        if matches!(graph.nodes[root].visit, Visit::New) {
            graph.walk(db, root, &mut out);
        }
    }
    out
}

/// The structs stored inline, in source order. Tuples store their
/// elements and an option stores its payload. Class and array values
/// are pointers, functions and weak references refer to other storage,
/// and interface and `any` values hold pointers to the data and its table.
/// Enums have no payload. Generic substitution, union cases, macro
/// splices and undeclared standard library types await their milestones.
fn held_structs(ty: &Ty) -> impl Iterator<Item = ItemId> + '_ {
    let mut first = Some(ty);
    let mut stack = Vec::new();
    std::iter::from_fn(move || {
        while let Some(ty) = first.take().or_else(|| stack.pop()) {
            match ty {
                Ty::Struct(item) => return Some(*item),
                Ty::Tuple(elements) => stack.extend(elements.iter().rev().map(|e| &e.ty)),
                Ty::Primitive(_) | Ty::String | Ty::Never | Ty::Error => {}
                Ty::Unsupported(it) => match it.construct {
                    Construct::Optional => stack.extend(it.parts.iter().rev()),
                    Construct::Class
                    | Construct::Array
                    | Construct::Function
                    | Construct::Weak
                    | Construct::Interface
                    | Construct::Any
                    | Construct::Enum
                    | Construct::Generic
                    | Construct::TypeParam
                    | Construct::Union
                    | Construct::Splice
                    | Construct::External(_) => {}
                },
            }
        }
        None
    })
}

/// A stored field that leads to a struct of the project.
/// A field can lead to several structs through a tuple.
struct Edge {
    to: usize,
    field: u32,
}

/// A cycle in field order, with the field that returns to the first struct.
struct Witness {
    /// The fields before the closing one, in order.
    through: Vec<(ItemId, u32)>,
    /// The struct and field that lead back to the first struct.
    closing: (ItemId, u32),
}

/// Where a node stands in the walk. An open node keeps its discovery
/// order and its stack position. Only a suffix is ever removed, so the
/// position stays fixed until the node closes.
enum Visit {
    New,
    Open { order: usize, at: usize },
    Closed,
}

/// A struct of the project, its edges and the numbers the walk gives it.
struct Node {
    item: ItemId,
    edges: Vec<Edge>,
    visit: Visit,
    low: usize,
}

/// The structs of the project and the fields through which they hold
/// each other. Node numbers follow declaration order, regardless of
/// the order in which Tarjan's walk reaches the nodes.
struct Graph {
    nodes: Vec<Node>,
    open: Vec<usize>,
    next: usize,
}

impl Graph {
    /// All structs of `project` and which ones they hold by value.
    /// Only structs of `project` are nodes, so a field that holds
    /// another project's struct adds no edge.
    fn new(db: &dyn Db, project: Project) -> Self {
        let mut nodes = Vec::new();
        let mut ids = FxHashMap::default();
        for file in def_map(db, project).files() {
            let scope = Scope::file(project, file);
            for (index, item) in item_tree(db, file).items() {
                if item.kind == ItemKind::Struct {
                    let item = scope.item(index);
                    ids.insert(item, nodes.len());
                    nodes.push(Node {
                        item,
                        edges: Vec::new(),
                        visit: Visit::New,
                        low: 0,
                    });
                }
            }
        }
        for node in &mut nodes {
            for (field, value) in instance_fields(db, node.item) {
                for target in held_structs(&value.ty) {
                    if let Some(&to) = ids.get(&target) {
                        node.edges.push(Edge { to, field });
                    }
                }
            }
        }
        Self {
            nodes,
            open: Vec::new(),
            next: 0,
        }
    }

    /// Opens a node and gives it the next number in the walk.
    fn reach(&mut self, id: usize) {
        self.nodes[id].visit = Visit::Open {
            order: self.next,
            at: self.open.len(),
        };
        self.nodes[id].low = self.next;
        self.open.push(id);
        self.next += 1;
    }

    /// Runs Tarjan's walk from `root`, closing each group it finishes and
    /// reporting the cyclic ones.
    ///
    /// Each frame records the next edge to visit. Returning from a
    /// child carries its lowest reachable open number back to the parent.
    fn walk(&mut self, db: &dyn Db, root: usize, out: &mut Vec<Diagnostic>) {
        self.reach(root);
        let mut calls = vec![(root, 0)];
        while let Some(&mut (node, ref mut next)) = calls.last_mut() {
            if let Some(&Edge { to, .. }) = self.nodes[node].edges.get(*next) {
                *next += 1;
                match self.nodes[to].visit {
                    Visit::New => {
                        self.reach(to);
                        calls.push((to, 0));
                    }
                    Visit::Open { order, .. } => {
                        self.nodes[node].low = self.nodes[node].low.min(order);
                    }
                    Visit::Closed => {}
                }
                continue;
            }
            calls.pop();
            let low = self.nodes[node].low;
            if let Some(&(parent, _)) = calls.last() {
                self.nodes[parent].low = self.nodes[parent].low.min(low);
            }
            if let Visit::Open { order, at } = self.nodes[node].visit
                && low == order
            {
                self.close(db, at, out);
            }
        }
    }

    /// Closes the group starting at stack position `at` and reports
    /// a cycle from its first declaration, if there is one.
    fn close(&mut self, db: &dyn Db, at: usize, out: &mut Vec<Diagnostic>) {
        let members = &self.open[at..];
        let mut start = members[0];
        for &id in members {
            self.nodes[id].visit = Visit::Closed;
            start = start.min(id);
        }
        if let Some(witness) = self.cycle(start, members) {
            out.push(holds_itself(db, self.nodes[start].item, &witness));
        }
        self.open.truncate(at);
    }

    /// The first path back to `start` along fields inside the group,
    /// or `None` if no such path exists. Each frame before the last
    /// reached the next frame through the edge it just visited.
    fn cycle(&self, start: usize, members: &[usize]) -> Option<Witness> {
        let mut unseen: FxHashSet<_> = members.iter().copied().collect();
        let mut path = vec![(start, 0)];
        while let Some(&mut (node, ref mut next)) = path.last_mut() {
            let Some(edge) = self.nodes[node].edges.get(*next) else {
                path.pop();
                continue;
            };
            *next += 1;
            if edge.to == start {
                let through = path[..path.len() - 1]
                    .iter()
                    .map(|&(id, next)| {
                        let node = &self.nodes[id];
                        (node.item, node.edges[next - 1].field)
                    })
                    .collect();
                return Some(Witness {
                    through,
                    closing: (self.nodes[node].item, edge.field),
                });
            }
            if unseen.remove(&edge.to) {
                path.push((edge.to, 0));
            }
        }
        None
    }
}

/// `MR0150` at the field that holds `start`. Only a cycle needs a source range.
fn holds_itself(db: &dyn Db, start: ItemId, witness: &Witness) -> Diagnostic {
    let (last, field) = witness.closing;
    let name = ty_name(db, &Ty::Struct(start));
    let mut note = String::from("the cycle is ");
    for &(item, index) in witness.through.iter().chain([&witness.closing]) {
        let owner = ty_name(db, &Ty::Struct(item));
        let member = &item_data(db, item).values[index as usize].name;
        let _ = write!(note, "`{owner}.{member}` -> ");
    }
    let _ = write!(
        note,
        "`{name}`; a struct stores each field inline, so hold one of these values \
         through a class or an array, which a struct stores as a pointer"
    );
    Diagnostic::error(
        codes::MR0150,
        format!("the struct `{name}` contains itself"),
        Label::new(
            Declared::Value(last, field).name_span(db),
            format!("this field holds `{name}`"),
        ),
    )
    .with_note(note)
}
