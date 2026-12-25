//! Strongly connected components of a graph with dense node ids.

/// The edges of a graph and what to do with a finished component.
pub trait Successors {
    /// The target of edge `index` of `node`, or `None` after its last edge.
    /// The walk asks in order, starting at zero. New targets can receive
    /// their ids as they are reached.
    fn successor(&mut self, node: usize, index: usize) -> Option<usize>;

    /// Receives a nonempty component in discovery order, after all other
    /// components its nodes point to have closed.
    fn close(&mut self, component: &[usize]);
}

/// Tarjan's walk with its own stack. Use one walk for all roots of a graph.
#[derive(Default)]
pub struct Tarjan {
    nodes: Vec<Node>,
    open: Vec<usize>,
    calls: Vec<(usize, usize)>,
    next: usize,
}

/// An open node keeps its discovery number and its position on the open
/// stack. Only a suffix closes, so that position stays fixed.
#[derive(Default)]
enum Visit {
    #[default]
    New,
    Open {
        order: usize,
        at: usize,
    },
    Closed,
}

#[derive(Default)]
struct Node {
    visit: Visit,
    low: usize,
}

impl Tarjan {
    /// Opens `id` and schedules its first edge.
    fn reach(&mut self, id: usize) {
        if id >= self.nodes.len() {
            self.nodes.resize_with(id + 1, Node::default);
        }
        self.nodes[id] = Node {
            visit: Visit::Open {
                order: self.next,
                at: self.open.len(),
            },
            low: self.next,
        };
        self.next += 1;
        self.open.push(id);
        self.calls.push((id, 0));
    }

    /// Visits every node reachable from `root` that no earlier root reached.
    /// Each frame records the next edge to visit. Returning from a child
    /// carries its lowest reachable open number back to the parent.
    pub fn walk(&mut self, graph: &mut impl Successors, root: usize) {
        if root < self.nodes.len() && !matches!(self.nodes[root].visit, Visit::New) {
            return;
        }
        self.reach(root);
        while let Some(&mut (node, ref mut next)) = self.calls.last_mut() {
            if let Some(to) = graph.successor(node, *next) {
                *next += 1;
                match self.nodes.get(to).map(|n| &n.visit) {
                    None | Some(Visit::New) => self.reach(to),
                    Some(&Visit::Open { order, .. }) => {
                        self.nodes[node].low = self.nodes[node].low.min(order);
                    }
                    Some(Visit::Closed) => {}
                }
                continue;
            }
            self.calls.pop();
            let low = self.nodes[node].low;
            if let Some(&(parent, _)) = self.calls.last() {
                self.nodes[parent].low = self.nodes[parent].low.min(low);
            }
            if let Visit::Open { order, at } = self.nodes[node].visit
                && low == order
            {
                let members = &self.open[at..];
                for &id in members {
                    self.nodes[id].visit = Visit::Closed;
                }
                graph.close(members);
                self.open.truncate(at);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Successors, Tarjan};
    use crate::test_support::{CHAIN, on_a_small_stack};

    #[derive(Default)]
    struct Graph {
        edges: Vec<Vec<usize>>,
        closed: Vec<Vec<usize>>,
    }

    impl Successors for Graph {
        fn successor(&mut self, node: usize, index: usize) -> Option<usize> {
            self.edges[node].get(index).copied()
        }

        fn close(&mut self, component: &[usize]) {
            self.closed.push(component.to_vec());
        }
    }

    fn components(edges: &[&[usize]]) -> Vec<Vec<usize>> {
        let mut graph = Graph {
            edges: edges.iter().map(|row| row.to_vec()).collect(),
            ..Graph::default()
        };
        let mut walk = Tarjan::default();
        for root in 0..edges.len() {
            walk.walk(&mut graph, root);
        }
        graph.closed
    }

    #[test]
    fn a_chain_closes_in_reverse_order_only_once() {
        assert_eq!(components(&[&[1], &[2], &[]]), [vec![2], vec![1], vec![0]]);
    }

    #[test]
    fn a_ring_closes_in_discovery_order() {
        assert_eq!(components(&[&[2], &[0], &[1]]), [vec![0, 2, 1]]);
    }

    #[test]
    fn a_root_can_reach_an_id_before_its_predecessors() {
        assert_eq!(
            components(&[&[3], &[2], &[], &[2]]),
            [vec![2], vec![3], vec![0], vec![1]]
        );
    }

    #[test]
    fn a_join_does_not_merge_two_rings() {
        assert_eq!(
            components(&[&[1, 3], &[0, 2], &[3], &[2]]),
            [vec![2, 3], vec![0, 1]]
        );
    }

    #[test]
    fn a_self_edge_closes_once() {
        assert_eq!(components(&[&[0]]), [vec![0]]);
    }

    #[test]
    fn a_walk_can_assign_ids_as_it_goes_on_a_small_stack() {
        on_a_small_stack(|| {
            struct Chain {
                next: usize,
                closed: Vec<usize>,
            }

            impl Successors for Chain {
                fn successor(&mut self, node: usize, index: usize) -> Option<usize> {
                    if index != 0 || self.next == CHAIN {
                        return None;
                    }
                    assert_eq!(self.next, node + 1);
                    self.next += 1;
                    Some(node + 1)
                }

                fn close(&mut self, component: &[usize]) {
                    assert_eq!(component.len(), 1);
                    self.closed.push(component[0]);
                }
            }

            let mut chain = Chain {
                next: 1,
                closed: Vec::new(),
            };
            let mut walk = Tarjan::default();
            walk.walk(&mut chain, 0);
            walk.walk(&mut chain, CHAIN - 1);
            assert!(chain.closed.into_iter().eq((0..CHAIN).rev()));
        });
    }
}
