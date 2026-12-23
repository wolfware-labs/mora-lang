//! A struct that holds itself by value has no finite size (§6.2).
//! Report `MR0150` once per strongly connected group, at the field that
//! closes a cycle from its first declaration.

use std::fmt::Write;

use mora_diag::{Diagnostic, Label, codes};
use mora_span::{Db, Project};
use rustc_hash::{FxHashMap, FxHashSet};

use super::Declared;
use crate::defs::{ItemId, project_structs};
use crate::inference::ty_name;
use crate::resolve::item_data;
use crate::scc::{Successors, Tarjan};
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
    let mut walk = Tarjan::default();
    for root in 0..graph.nodes.len() {
        walk.walk(&mut graph, root);
    }
    graph.diagnostics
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

/// A struct of the project and the fields it holds by value.
struct Node {
    item: ItemId,
    edges: Vec<Edge>,
}

/// Node numbers follow declaration order, regardless of the order in
/// which the walk reaches the nodes.
struct Graph<'db> {
    db: &'db dyn Db,
    nodes: Vec<Node>,
    diagnostics: Vec<Diagnostic>,
}

impl Successors for Graph<'_> {
    fn successor(&mut self, node: usize, index: usize) -> Option<usize> {
        self.nodes[node].edges.get(index).map(|edge| edge.to)
    }

    fn close(&mut self, members: &[usize]) {
        if let Some(&start) = members.iter().min()
            && let Some(witness) = self.cycle(start, members)
        {
            self.diagnostics
                .push(holds_itself(self.db, self.nodes[start].item, &witness));
        }
    }
}

impl<'db> Graph<'db> {
    /// All structs of `project` and which ones they hold by value.
    /// Only structs of `project` are nodes, so a field that holds
    /// another project's struct adds no edge.
    fn new(db: &'db dyn Db, project: Project) -> Self {
        let mut nodes = Vec::new();
        let mut ids = FxHashMap::default();
        for item in project_structs(db, project) {
            ids.insert(item, nodes.len());
            nodes.push(Node {
                item,
                edges: Vec::new(),
            });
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
            db,
            nodes,
            diagnostics: Vec::new(),
        }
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
