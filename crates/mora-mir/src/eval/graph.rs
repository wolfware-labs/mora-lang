//! The read graph of a project: which constants, initializers and default
//! values read which, the cycles among them and the order evaluation runs
//! them in.
//!
//! Both walks of the graph keep their own stack instead of recursing, so a
//! long chain of constants that read each other cannot exhaust the stack.

use std::collections::{HashMap, HashSet};

use mora_hir::{Successors, Tarjan, def_map};
use mora_span::{Db, Project, TextRange};

use super::scan::const_scan;
use super::{ConstKey, constants, defaults, expect_evaluating};

/// A cycle of reads: its first member (smallest `sort_key`) first, in the
/// order each reads the next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cycle {
    /// The keys of the cycle; the last one reads the first.
    pub(crate) members: Vec<ConstKey>,
    /// The first member's read of the second, or of itself in a cycle of
    /// one.
    pub(crate) read: TextRange,
}

/// The keys of a project that evaluation runs, in the order it runs them,
/// and the cycles among them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConstGraph {
    /// Every key, each after the keys it reads.
    order: Vec<ConstKey>,
    /// One cycle for each strongly connected component that has one.
    cycles: Vec<Cycle>,
    /// The index in `cycles` of the cycle of each key in a component that
    /// has one. Only looked up, never iterated.
    member_of: HashMap<ConstKey, usize>,
}

impl ConstGraph {
    /// Every key of the project that evaluation runs, each after the keys
    /// it reads.
    pub(crate) fn order(&self) -> &[ConstKey] {
        &self.order
    }

    /// The cycle whose strongly connected component holds `key`.
    pub(crate) fn cycle_of(&self, key: ConstKey) -> Option<&Cycle> {
        self.member_of.get(&key).map(|&index| &self.cycles[index])
    }
}

/// The read graph of `project`. Its roots are the constants and then the
/// default values of each file, the files by path; initializers come in
/// through the reads. A read of a key of another project is a leaf: that
/// project evaluates it.
///
/// The keys of one strongly connected component follow each other in the
/// order of their `sort_key`, ties broken by the order the walk first
/// reached them in.
#[salsa::tracked(returns(ref))]
pub(crate) fn const_graph(db: &dyn Db, project: Project) -> ConstGraph {
    let mut walk = Tarjan::default();
    let mut reads = Reads {
        db,
        project,
        nodes: Vec::new(),
        ids: HashMap::new(),
        graph: ConstGraph {
            order: Vec::new(),
            cycles: Vec::new(),
            member_of: HashMap::new(),
        },
    };
    for file in def_map(db, project).files() {
        for root in constants(db, file)
            .into_iter()
            .chain(defaults(db, project, file))
        {
            let id = reads.id(root);
            walk.walk(&mut reads, id);
        }
    }
    reads.graph
}

/// A key the walk has reached. Its id, its position in `Reads::nodes`, is
/// the order in which the walk reached it.
struct Node {
    /// The key.
    key: ConstKey,
    /// The keys of its project it reads, in the order of the text, each
    /// with the range of the read.
    reads: Vec<(ConstKey, TextRange)>,
}

/// The keys and reads discovered while walking the project.
struct Reads<'a> {
    /// The database.
    db: &'a dyn Db,
    /// The project of the graph.
    project: Project,
    /// Every node reached, by id.
    nodes: Vec<Node>,
    /// The id of each key reached. Only looked up, never iterated.
    ids: HashMap<ConstKey, usize>,
    /// What the walk has found so far.
    graph: ConstGraph,
}

impl Reads<'_> {
    /// Scans a key and gives it an id only on first reaching it.
    fn id(&mut self, key: ConstKey) -> usize {
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.nodes.len();
        let reads = const_scan(self.db, self.project, key)
            .reads
            .iter()
            .filter(|&&(project, _, _)| project == self.project)
            .map(|&(_, read, range)| (read, range))
            .collect();
        self.ids.insert(key, id);
        self.nodes.push(Node { key, reads });
        id
    }

    /// The cycle of the component `members` from `start`: depth first,
    /// along the first read in the order of the text that stays in the
    /// component, until a read returns to `start`.
    fn cycle(&self, start: usize, members: &[usize]) -> Cycle {
        // The members not yet on the path or left behind; a read of
        // anything else does not lead back to `start`.
        let mut unvisited: HashSet<usize> =
            members.iter().copied().filter(|&id| id != start).collect();
        // Each step is a node, the position of its next read, and the
        // range of the read that led to it.
        let mut path: Vec<(usize, usize, Option<TextRange>)> = vec![(start, 0, None)];
        // The component is strongly connected, so a read of the path leads
        // back to `start` before the path runs out.
        loop {
            let name = || self.nodes[start].key.name(self.db, self.project);
            let last = expect_evaluating(path.last_mut(), name, "no cycle leads back to it");
            let &mut (node, ref mut next, _) = last;
            let Some(&(read, range)) = self.nodes[node].reads.get(*next) else {
                path.pop();
                continue;
            };
            *next += 1;
            let id = self.ids[&read];
            if id == start {
                let read = path.get(1).and_then(|&(_, _, via)| via).unwrap_or(range);
                let members = path.iter().map(|&(id, _, _)| self.nodes[id].key).collect();
                return Cycle { members, read };
            }
            if unvisited.remove(&id) {
                path.push((id, 0, Some(range)));
            }
        }
    }
}

impl Successors for Reads<'_> {
    fn successor(&mut self, node: usize, index: usize) -> Option<usize> {
        let &(key, _) = self.nodes[node].reads.get(index)?;
        Some(self.id(key))
    }

    fn close(&mut self, component: &[usize]) {
        let mut members = component.to_vec();
        // Members come in discovery order, which is id order since
        // `Reads::id` numbers a key when the walk first reaches it.
        // A stable sort keeps that order on ties.
        members.sort_by_cached_key(|&id| self.nodes[id].key.sort_key(self.db));
        self.graph
            .order
            .extend(members.iter().map(|&id| self.nodes[id].key));
        let start = members[0];
        let reads_itself = self.nodes[start]
            .reads
            .iter()
            .any(|&(read, _)| read == self.nodes[start].key);
        if members.len() == 1 && !reads_itself {
            return;
        }
        let cycle = self.cycle(start, &members);
        let index = self.graph.cycles.len();
        for &id in &members {
            self.graph.member_of.insert(self.nodes[id].key, index);
        }
        self.graph.cycles.push(cycle);
    }
}
