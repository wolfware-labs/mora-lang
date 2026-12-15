//! Depth of a finished syntax tree (§3.1, §14.4).

use crate::SyntaxNode;
use crate::parser::{MAX_DEPTH, build::is_level};

/// Maximum depths along paths from the root to a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Depths {
    /// Nesting levels, counted as the parser's tree builder counts them.
    pub levels: usize,
    /// Nodes, including the root and the deepest node.
    pub nodes: usize,
}

/// Measures a tree without recursing. Reports the greatest nesting depth and
/// its byte offset if the tree exceeds the parser's limit.
pub fn check_depths(root: SyntaxNode<'_>) -> Result<Depths, String> {
    let levels = usize::from(is_level(root.kind(), None));
    let mut depths = Depths { levels, nodes: 1 };
    let mut level_offset = root.text_range().start();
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
        depths.nodes = depths.nodes.max(stack.len());
    }
    if depths.levels > MAX_DEPTH {
        return Err(format!(
            "MAX_DEPTH ({MAX_DEPTH}): {} levels at byte {}",
            depths.levels,
            usize::from(level_offset),
        ));
    }
    Ok(depths)
}
