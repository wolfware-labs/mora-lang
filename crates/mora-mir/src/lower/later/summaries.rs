//! One type summary per struct. Fields reached through an unsupported type
//! affect the milestone, but only fields held by value can call `Equals`.

use std::collections::HashMap;

use mora_hir::{
    Construct, ItemId, Successors, Tarjan, Ty, instance_fields, item_tree, project_structs,
};
use mora_span::{Db, Project};

use super::{Kind, declares_equality, in_generic_type, latest, type_construct_later};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StructSummary {
    /// The latest kind in the struct and its fields.
    pub(super) later: Option<Kind>,
    /// Whether a comparison of this struct calls a declared `Equals`.
    pub(super) holds_equality: bool,
}

/// The summary in the project that declares `item`.
///
/// # Panics
///
/// A struct missing from its own project's declarations is an internal error.
pub(super) fn struct_summary(db: &dyn Db, item: ItemId) -> StructSummary {
    struct_summaries(db, item.project)
        .get(&item)
        .copied()
        .unwrap_or_else(|| missing_summary(db, item))
}

fn missing_summary(db: &dyn Db, item: ItemId) -> ! {
    let name = &item_tree(db, item.file).item(item.item).name;
    panic!("internal error: no type summary for struct `{name}`")
}

/// A project cannot refer back to a dependent, so only edges to another
/// project need a nested query.
#[salsa::tracked(returns(ref))]
fn struct_summaries(db: &dyn Db, project: Project) -> HashMap<ItemId, StructSummary> {
    let items: Vec<_> = project_structs(db, project).collect();
    let ids: HashMap<_, _> = items
        .iter()
        .copied()
        .enumerate()
        .map(|(id, item)| (item, id))
        .collect();
    let mut graph = Graph {
        nodes: items.iter().map(|_| Node::default()).collect(),
    };
    for (id, &item) in items.iter().enumerate() {
        graph.fields(db, &ids, id, item);
    }
    let mut walk = Tarjan::default();
    for root in 0..items.len() {
        walk.walk(&mut graph, root);
    }
    items
        .into_iter()
        .zip(graph.nodes.into_iter().map(|node| node.summary))
        .collect()
}

/// A local struct reference. Folding the kinds before each edge keeps
/// the field order on ties, even when a field is a tuple.
struct Edge {
    to: usize,
    before: Option<Kind>,
}

#[derive(Default)]
struct Node {
    /// References in field order, including those inside unsupported types.
    edges: Vec<Edge>,
    /// The kinds since the last edge.
    trailing: Option<Kind>,
    /// Structs that compare this one when they compare their fields.
    holders: Vec<usize>,
    /// Whether the component has closed.
    closed: bool,
    /// The result so far. The milestone is set only at close.
    summary: StructSummary,
}

struct Graph {
    nodes: Vec<Node>,
}

impl Graph {
    /// Reads each field once. Only a tuple passes the enclosing type's
    /// equality comparison on to its parts.
    fn fields(&mut self, db: &dyn Db, ids: &HashMap<ItemId, usize>, id: usize, item: ItemId) {
        let mut later = in_generic_type(db, item).then(|| type_construct_later(Construct::Generic));
        let mut equality = declares_equality(db, item);
        let mut stack = Vec::new();
        #[cfg(test)]
        super::STRUCT_VISITS.set(super::STRUCT_VISITS.get() + 1);
        for (_, field) in instance_fields(db, item) {
            stack.push((&field.ty, true));
            while let Some((ty, compared)) = stack.pop() {
                match ty {
                    Ty::Struct(target) if target.project == item.project => {
                        let to = ids
                            .get(target)
                            .copied()
                            .unwrap_or_else(|| missing_summary(db, *target));
                        self.nodes[id].edges.push(Edge {
                            to,
                            before: later.take(),
                        });
                        if compared {
                            self.nodes[to].holders.push(id);
                        }
                    }
                    Ty::Struct(target) => {
                        let other = struct_summary(db, *target);
                        later = latest([later, other.later]);
                        equality |= compared && other.holds_equality;
                    }
                    Ty::Tuple(parts) => {
                        stack.extend(parts.iter().rev().map(|part| (&part.ty, compared)))
                    }
                    Ty::Unsupported(ty) => {
                        later = latest([later, Some(type_construct_later(ty.construct))]);
                        stack.extend(ty.parts.iter().rev().map(|part| (part, false)));
                    }
                    Ty::Primitive(_) | Ty::String | Ty::Never | Ty::Error => {}
                }
            }
        }
        self.nodes[id].trailing = later;
        self.nodes[id].summary.holds_equality = equality;
    }

    /// An edge within this component has no milestone yet. All the
    /// component's own kinds enter the fold directly instead.
    fn later(&self, id: usize) -> Option<Kind> {
        let node = &self.nodes[id];
        latest(
            node.edges
                .iter()
                .flat_map(|edge| [edge.before, self.nodes[edge.to].summary.later])
                .chain([node.trailing]),
        )
    }
}

impl Successors for Graph {
    fn successor(&mut self, node: usize, index: usize) -> Option<usize> {
        self.nodes[node].edges.get(index).map(|edge| edge.to)
    }

    fn close(&mut self, component: &[usize]) {
        // The first declaration names a tie, whichever root reached it.
        let first = component.iter().copied().min();
        let others = component.iter().copied().filter(|&id| Some(id) != first);
        let later = latest(first.into_iter().chain(others).map(|id| self.later(id)));
        let mut pending = Vec::new();
        for &id in component {
            let node = &mut self.nodes[id];
            node.summary.later = later;
            node.closed = true;
            if node.summary.holds_equality {
                pending.push(id);
            }
        }

        // Spread equality back through by-value edges. A holder outside
        // this component will start its own walk when it closes.
        while let Some(id) = pending.pop() {
            for holder in std::mem::take(&mut self.nodes[id].holders) {
                let node = &mut self.nodes[holder];
                if !node.summary.holds_equality {
                    node.summary.holds_equality = true;
                    if node.closed {
                        pending.push(holder);
                    }
                }
            }
        }
    }
}
