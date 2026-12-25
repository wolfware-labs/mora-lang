//! Lexer, parser, lossless syntax tree and typed AST views (§3, §14.4).

pub mod ast;
mod depth;
mod generated;
pub mod lexer;
mod parser;
#[cfg(test)]
mod test_files;
mod tree;

pub use depth::{Depths, check_depths};
pub use generated::SyntaxKind;
pub use lexer::{Lexed, SyntaxError, SyntaxFix, Token, lex, text_diagnostic};
pub use parser::{MAX_DEPTH, MAX_NODE_DEPTH, PREDEFINED_TYPES, Parse, parse};
pub use tree::{
    Checkpoint, GreenNode, SyntaxElement, SyntaxElementChildren, SyntaxNode, SyntaxNodeChildren,
    SyntaxToken, TreeBuilder,
};
