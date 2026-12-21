//! Depth of a finished syntax tree (§3.1, §14.4).

use crate::SyntaxNode;
use crate::parser::{MAX_DEPTH, MAX_NODE_DEPTH, is_level};

/// Maximum depths along paths from the root to a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Depths {
    /// Nesting levels, counted as the parser's tree builder counts them.
    pub levels: usize,
    /// Nodes, including the root and the deepest node.
    pub nodes: usize,
}

/// Measures a tree without recursing, counting both levels and nodes.
///
/// # Errors
///
/// If a path exceeds [`MAX_DEPTH`] levels or [`MAX_NODE_DEPTH`] nodes,
/// reports the exceeded bound, the greatest depth and the byte offset
/// of the first node in tree order at that depth.
pub fn check_depths(root: SyntaxNode<'_>) -> Result<Depths, String> {
    let levels = usize::from(is_level(root.kind(), None));
    let mut depths = Depths { levels, nodes: 1 };
    let mut level_offset = root.text_range().start();
    let mut node_offset = level_offset;
    let mut stack = vec![(root.kind(), levels, root.children())];
    while let Some((parent, parent_levels, children)) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        let kind = child.kind();
        let levels = *parent_levels + usize::from(is_level(kind, Some(*parent)));
        if levels > depths.levels {
            depths.levels = levels;
            level_offset = child.text_range().start();
        }
        stack.push((kind, levels, child.children()));
        if stack.len() > depths.nodes {
            depths.nodes = stack.len();
            node_offset = child.text_range().start();
        }
    }
    if depths.levels > MAX_DEPTH {
        return Err(format!(
            "MAX_DEPTH ({MAX_DEPTH}): {} levels at byte {}",
            depths.levels,
            usize::from(level_offset),
        ));
    }
    if depths.nodes > MAX_NODE_DEPTH {
        return Err(format!(
            "MAX_NODE_DEPTH ({MAX_NODE_DEPTH}): {} nodes at byte {}",
            depths.nodes,
            usize::from(node_offset),
        ));
    }
    Ok(depths)
}
