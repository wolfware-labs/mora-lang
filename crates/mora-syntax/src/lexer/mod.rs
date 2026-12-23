//! The lexer (§3, §14.4).
//!
//! [`lex`] turns source text into tokens that cover every byte, trivia
//! included, so the parser can build a lossless tree. Ordinary tokens come
//! from a `logos` automaton. Identifiers, comments, directives, character
//! literals and every string form are lexed by hand, because interpolated
//! strings need a mode stack: a hole holds code, and that code can hold
//! another interpolated string.
//!
//! An interpolated string becomes several tokens: [`SyntaxKind::InterpStart`],
//! then [`SyntaxKind::InterpText`] pieces and holes, then
//! [`SyntaxKind::InterpEnd`]. A hole is [`SyntaxKind::HoleOpen`], the ordinary
//! tokens of its expression (and of an alignment after a comma), an optional
//! [`SyntaxKind::HoleFormat`], and [`SyntaxKind::HoleClose`].
//!
//! `>` is always its own token, so `List<List<int>>` closes two type
//! argument lists; the parser joins adjacent `>`, `>=` and `>>` pieces in
//! expressions with [`Lexed::is_joined`].

mod escape;
pub mod literal;
mod meter;
pub mod number;

use std::borrow::Cow;

use logos::Logos;
use mora_diag::{Applicability, Code, Diagnostic, Fix, Label, TextEdit, codes};
use mora_span::{
    BYTE_ORDER_MARK, FileId, Span, TextError, TextRange, is_allowed_in_identifier,
    is_allowed_in_source, to_text_size, without_bom,
};
use unicode_normalization::{UnicodeNormalization, is_nfc};

use self::meter::{Meter, Unmetered};
use crate::SyntaxKind;

static UNMETERED: Unmetered = Unmetered;

/// One token: its kind and where it is in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: SyntaxKind,
    pub range: TextRange,
}

/// A lexical or syntax error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    /// The diagnostic code (§17.6).
    pub code: Code,
    /// The text the error is about; empty where something is missing.
    pub range: TextRange,
    /// What is wrong.
    pub message: String,
    /// Extra explanation, such as what to write instead.
    pub note: Option<String>,
    /// A change that removes the error.
    pub fix: Option<SyntaxFix>,
}

impl SyntaxError {
    pub fn new(code: Code, range: TextRange, message: impl Into<String>) -> Self {
        Self {
            code,
            range,
            message: message.into(),
            note: None,
            fix: None,
        }
    }

    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    #[must_use]
    pub fn with_fix(mut self, fix: SyntaxFix) -> Self {
        self.fix = Some(fix);
        self
    }

    /// The error as a diagnostic in `file`.
    pub fn to_diagnostic(&self, file: FileId) -> Diagnostic {
        let span = |range: TextRange| Span::new(file, range);
        let mut diagnostic =
            Diagnostic::error(self.code, &self.message, Label::unlabeled(span(self.range)));
        if let Some(note) = &self.note {
            diagnostic = diagnostic.with_note(note);
        }
        if let Some(fix) = &self.fix {
            let edits = fix
                .edits
                .iter()
                .map(|(range, text)| TextEdit::replace(span(*range), text))
                .collect();
            diagnostic = diagnostic.with_fix(Fix {
                message: fix.message.clone(),
                applicability: fix.applicability,
                edits,
            });
        }
        diagnostic
    }
}

/// Edits to the text that fix a [`SyntaxError`]: each replaces a range,
/// and an empty range inserts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxFix {
    pub message: String,
    pub applicability: Applicability,
    pub edits: Vec<(TextRange, String)>,
}

impl SyntaxFix {
    /// `text` with the edits applied. The ranges must not overlap.
    pub fn apply(&self, text: &str) -> String {
        let mut edits: Vec<_> = self.edits.iter().collect();
        edits.sort_by_key(|(range, _)| range.start());
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (range, replacement) in edits {
            out.push_str(&text[at..usize::from(range.start())]);
            out.push_str(replacement);
            at = usize::from(range.end());
        }
        out.push_str(&text[at..]);
        out
    }
}

/// The tokens of a text and the errors found while lexing it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub errors: Vec<SyntaxError>,
}

impl Lexed {
    /// Whether token `i` is directly followed by a token that is not trivia,
    /// so that the parser may join them, as in `>>` or `?[`.
    pub fn is_joined(&self, i: usize) -> bool {
        self.tokens
            .get(i + 1)
            .is_some_and(|next| !next.kind.is_trivia())
    }
}

/// The name an identifier token declares or refers to, in Unicode
/// normalization form C, so that two spellings that differ only in
/// normalization name the same thing (§3.1, §3.3).
pub fn ident_name(text: &str) -> Cow<'_, str> {
    if is_nfc(text) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// The diagnostic for a file whose bytes are not a source text (§3.1):
/// `MR0001` when they are not UTF-8, `MR0003` when there are 4 GiB or more
/// of them. It points at the start of the file, since the text it would
/// show is the text that could not be read; the message gives the offset
/// of the first byte that is not UTF-8.
pub fn text_diagnostic(file: FileId, error: TextError) -> Diagnostic {
    let start = Label::unlabeled(Span::file_start(file));
    match error {
        TextError::NotUtf8 { valid_up_to } => Diagnostic::error(
            codes::MR0001,
            format!(
                "this file is not UTF-8: the byte at offset {valid_up_to} does not start a valid character"
            ),
            start,
        )
        .with_note("save the file as UTF-8"),
        TextError::TooLarge { len } => Diagnostic::error(
            codes::MR0003,
            format!("this file is {len} bytes long; a source file must be smaller than 4 GiB"),
            start,
        )
        .with_note("split it into several files"),
    }
}

/// Lexes `text`. Every byte belongs to exactly one token, in order. The
/// text must be smaller than 4 GiB: a [`mora_span::SourceText`] is, and
/// [`text_diagnostic`] reports a file that is not (`MR0003`, §3.1).
pub fn lex(text: &str) -> Lexed {
    lex_all(text, &UNMETERED, None).out
}

#[cfg(test)]
fn lex_counted(text: &str, allowance: Option<usize>) -> (Lexed, usize) {
    let counter = meter::Counter::new(allowance);
    let lexer = lex_all(text, &counter, None);
    (lexer.out, counter.units())
}

#[cfg(test)]
fn lex_within(text: &str, budget: usize) -> Lexed {
    lex_all(text, &UNMETERED, Some(budget)).out
}

/// Each step consumes at least one byte or pops an interpolation frame.
/// Pushing a frame consumed its prefix, so at most twice the byte count
/// plus one step to see the end is enough.
const STEPS_PER_BYTE: usize = 2;

/// The number of steps [`lex_all`] may take for `len` bytes of input.
fn step_budget(len: usize) -> usize {
    STEPS_PER_BYTE * (len + 1)
}

fn lex_all<'a, M: Meter>(text: &'a str, meter: &'a M, budget: Option<usize>) -> Lexer<'a, M> {
    let mut lexer = Lexer {
        text,
        pos: 0,
        stack: Vec::new(),
        line_starts: Vec::new(),
        newlines: None,
        meter,
        character_errors: 0,
        first_unreported: None,
        out: Lexed::default(),
    };
    let budget = budget.unwrap_or_else(|| step_budget(text.len()));
    for _ in 0..budget {
        if lexer.pos >= text.len() {
            break;
        }
        match lexer.stack.last().copied() {
            Some(Frame::Text(s)) => lexer.interp_text(s),
            Some(Frame::Hole(s, depth)) => lexer.hole_token(s, depth),
            None => lexer.code_token(),
        }
    }
    if lexer.pos < text.len() {
        lexer.finish_stopped();
        return lexer;
    }
    if let Some(Frame::Text(s) | Frame::Hole(s, _)) = lexer.stack.first().copied() {
        lexer.error(
            codes::MR0012,
            s.start..s.start + s.prefix,
            "this interpolated string is not closed",
        );
    }
    if let Some(range) = lexer.first_unreported {
        let count = lexer.character_errors - MAX_CHARACTER_ERRORS;
        let (noun, verb) = if count == 1 {
            ("character", "is")
        } else {
            ("characters", "are")
        };
        let message =
            format!("{count} more {noun} that {verb} not allowed here {verb} not reported");
        lexer.out.errors.push(
            SyntaxError::new(codes::MR0017, range, message).with_note(format!(
                "this file holds more than {MAX_CHARACTER_ERRORS} of them; remove the ones \
                 reported above, or check that this is a source file and not binary data"
            )),
        );
    }
    lexer
}

/// An interpolated string being lexed.
#[derive(Debug, Clone, Copy)]
struct Interp {
    /// Where its prefix starts.
    start: usize,
    /// The length of `$"`, `` $` ``, `` $$` `` and so on.
    prefix: usize,
    /// The number of backticks around a raw string, zero otherwise.
    delim_len: usize,
    /// How many braces open or close a hole: the number of `$` of a raw
    /// string, one otherwise.
    dollars: usize,
    /// Index of this string's first entry in `Lexer::line_starts`.
    first_line: usize,
}

#[derive(Debug, Clone, Copy)]
enum Frame {
    /// Inside the text of an interpolated string.
    Text(Interp),
    /// Inside a hole, with the depth of open brackets in it.
    Hole(Interp, u32),
}

/// Report the first 100 character errors (§3.6, D-178). These show
/// which stray characters to fix. More than 100 may mean binary data
/// or an attack, so count the rest without allocating a diagnostic each.
pub(crate) const MAX_CHARACTER_ERRORS: usize = 100;

struct Lexer<'a, M: Meter> {
    /// The whole text.
    text: &'a str,
    /// Where the next token starts.
    pos: usize,
    /// The interpolated strings and holes `pos` is inside, innermost last.
    stack: Vec<Frame>,
    /// Starts of lines in the text of open raw strings, outside holes.
    line_starts: Vec<usize>,
    /// Every LF offset, including those in holes, indexed on first use.
    newlines: Option<Vec<usize>>,
    /// Records the work of scanning string literals.
    meter: &'a M,
    /// Character errors in this file, including those past the limit.
    character_errors: usize,
    /// Where to report the number of omitted character errors.
    first_unreported: Option<TextRange>,
    /// The tokens and errors so far.
    out: Lexed,
}

/// Ordinary tokens. Everything that needs more than a regular expression,
/// or that starts with a non-ASCII character, is lexed by hand.
#[derive(Logos, Debug, Clone, Copy, PartialEq, Eq)]
enum Raw {
    #[regex(r"[ \t\x0C]+")]
    #[token("\r")]
    Whitespace,
    #[token("\n")]
    #[token("\r\n")]
    Newline,
    #[regex(r"[0-9][0-9A-Za-z_]*")]
    #[regex(r"[0-9][0-9_]*\.[0-9][0-9A-Za-z_]*")]
    #[regex(r"[0-9][0-9_]*(\.[0-9][0-9_]*)?[eE][+-][0-9A-Za-z_]*")]
    Number,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token(".")]
    Dot,
    #[token("..")]
    DotDot,
    #[token(",")]
    Comma,
    #[token(":")]
    Colon,
    #[token(";")]
    Semicolon,
    #[token("?")]
    Question,
    #[token("??")]
    QuestionQuestion,
    #[token("??=")]
    QuestionQuestionEq,
    #[token("?.")]
    QuestionDot,
    #[token("=>")]
    FatArrow,
    #[token("->")]
    ThinArrow,
    #[token("@")]
    At,
    #[token("$")]
    Dollar,
    #[token("#")]
    Hash,
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("&")]
    Amp,
    #[token("|")]
    Pipe,
    #[token("^")]
    Caret,
    #[token("!")]
    Bang,
    #[token("~")]
    Tilde,
    #[token("<<")]
    Shl,
    #[token("==")]
    EqEq,
    #[token("!=")]
    BangEq,
    #[token("<")]
    Lt,
    #[token(">")]
    Gt,
    #[token("<=")]
    LtEq,
    #[token("&&")]
    AmpAmp,
    #[token("||")]
    PipePipe,
    #[token("=")]
    Eq,
    #[token("+=")]
    PlusEq,
    #[token("-=")]
    MinusEq,
    #[token("*=")]
    StarEq,
    #[token("/=")]
    SlashEq,
    #[token("%=")]
    PercentEq,
    #[token("&=")]
    AmpEq,
    #[token("|=")]
    PipeEq,
    #[token("^=")]
    CaretEq,
    #[token("<<=")]
    ShlEq,
    #[token("++")]
    PlusPlus,
    #[token("--")]
    MinusMinus,
    #[token("+%")]
    PlusPercent,
    #[token("-%")]
    MinusPercent,
    #[token("*%")]
    StarPercent,
    #[token("+%=")]
    PlusPercentEq,
    #[token("-%=")]
    MinusPercentEq,
    #[token("*%=")]
    StarPercentEq,
}

impl Raw {
    fn kind(self) -> SyntaxKind {
        match self {
            Raw::Whitespace => SyntaxKind::Whitespace,
            Raw::Newline => SyntaxKind::Newline,
            // Classified by `number::check`.
            Raw::Number => SyntaxKind::IntNumber,
            Raw::LBrace => SyntaxKind::LBrace,
            Raw::RBrace => SyntaxKind::RBrace,
            Raw::LBracket => SyntaxKind::LBracket,
            Raw::RBracket => SyntaxKind::RBracket,
            Raw::LParen => SyntaxKind::LParen,
            Raw::RParen => SyntaxKind::RParen,
            Raw::Dot => SyntaxKind::Dot,
            Raw::DotDot => SyntaxKind::DotDot,
            Raw::Comma => SyntaxKind::Comma,
            Raw::Colon => SyntaxKind::Colon,
            Raw::Semicolon => SyntaxKind::Semicolon,
            Raw::Question => SyntaxKind::Question,
            Raw::QuestionQuestion => SyntaxKind::QuestionQuestion,
            Raw::QuestionQuestionEq => SyntaxKind::QuestionQuestionEq,
            Raw::QuestionDot => SyntaxKind::QuestionDot,
            Raw::FatArrow => SyntaxKind::FatArrow,
            Raw::ThinArrow => SyntaxKind::ThinArrow,
            Raw::At => SyntaxKind::At,
            Raw::Dollar => SyntaxKind::Dollar,
            Raw::Hash => SyntaxKind::Hash,
            Raw::Plus => SyntaxKind::Plus,
            Raw::Minus => SyntaxKind::Minus,
            Raw::Star => SyntaxKind::Star,
            Raw::Slash => SyntaxKind::Slash,
            Raw::Percent => SyntaxKind::Percent,
            Raw::Amp => SyntaxKind::Amp,
            Raw::Pipe => SyntaxKind::Pipe,
            Raw::Caret => SyntaxKind::Caret,
            Raw::Bang => SyntaxKind::Bang,
            Raw::Tilde => SyntaxKind::Tilde,
            Raw::Shl => SyntaxKind::Shl,
            Raw::EqEq => SyntaxKind::EqEq,
            Raw::BangEq => SyntaxKind::BangEq,
            Raw::Lt => SyntaxKind::Lt,
            Raw::Gt => SyntaxKind::Gt,
            Raw::LtEq => SyntaxKind::LtEq,
            Raw::AmpAmp => SyntaxKind::AmpAmp,
            Raw::PipePipe => SyntaxKind::PipePipe,
            Raw::Eq => SyntaxKind::Eq,
            Raw::PlusEq => SyntaxKind::PlusEq,
            Raw::MinusEq => SyntaxKind::MinusEq,
            Raw::StarEq => SyntaxKind::StarEq,
            Raw::SlashEq => SyntaxKind::SlashEq,
            Raw::PercentEq => SyntaxKind::PercentEq,
            Raw::AmpEq => SyntaxKind::AmpEq,
            Raw::PipeEq => SyntaxKind::PipeEq,
            Raw::CaretEq => SyntaxKind::CaretEq,
            Raw::ShlEq => SyntaxKind::ShlEq,
            Raw::PlusPlus => SyntaxKind::PlusPlus,
            Raw::MinusMinus => SyntaxKind::MinusMinus,
            Raw::PlusPercent => SyntaxKind::PlusPercent,
            Raw::MinusPercent => SyntaxKind::MinusPercent,
            Raw::StarPercent => SyntaxKind::StarPercent,
            Raw::PlusPercentEq => SyntaxKind::PlusPercentEq,
            Raw::MinusPercentEq => SyntaxKind::MinusPercentEq,
            Raw::StarPercentEq => SyntaxKind::StarPercentEq,
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || unicode_ident::is_xid_start(c)
}

fn is_ident_continue(c: char) -> bool {
    unicode_ident::is_xid_continue(c)
}

/// The length of the newline at the start of `text`, if one is there.
fn newline_len(text: &str) -> Option<usize> {
    mora_span::newline_len(text.chars())
}

/// The number of times `c` repeats at the start of `text`.
fn run(text: &str, c: u8) -> usize {
    text.bytes().take_while(|&b| b == c).count()
}

impl<'a, M: Meter> Lexer<'a, M> {
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    /// Keeps the unchecked suffix in one token without reporting character
    /// errors for its contents. Only a lexer bug can exhaust the budget.
    fn finish_stopped(&mut self) {
        let range = TextRange::new(to_text_size(self.pos), to_text_size(self.text.len()));
        self.out.errors.push(SyntaxError::new(
            codes::MR0110,
            range,
            "internal error: the lexer stopped making progress here, \
             and the rest of the file is not checked",
        ));
        self.out.tokens.push(Token {
            kind: SyntaxKind::Unknown,
            range,
        });
        self.pos = self.text.len();
    }

    fn push(&mut self, kind: SyntaxKind, len: usize) {
        debug_assert!(len > 0, "empty {kind:?} token");
        let end = self.pos + len;
        self.check_characters(kind, end);
        self.out.tokens.push(Token {
            kind,
            range: TextRange::new(to_text_size(self.pos), to_text_size(end)),
        });
        self.pos = end;
    }

    /// Reports at most one error per character. Check §3.1 first, then
    /// default-ignorable characters other than the joiners in an `Ident`
    /// (§3.3), then any character in an `Unknown` token.
    fn check_characters(&mut self, kind: SyntaxKind, end: usize) {
        let mut text = &self.text[self.pos..end];
        if self.pos == 0 {
            text = without_bom(text);
        }
        let token_start = end - text.len();
        for (offset, c) in text.char_indices() {
            let start = token_start + offset;
            if !is_allowed_in_source(c) || (c == '\r' && newline_len(&self.text[start..]).is_none())
            {
                self.character_error(start, c, || {
                    let message = format!("U+{:04X} is not allowed in source text", u32::from(c));
                    let note = if c == '\r' {
                        "a carriage return may only end a line, right before a line feed; \
                         delete it, or in a string or character literal write it as the escape \\r"
                            .to_owned()
                    } else {
                        format!(
                            "control and format characters, and the line and paragraph \
                             separators, can make code read differently from how it compiles; \
                             delete the character, or in a string or character literal write it as \
                             the escape {}",
                            c.escape_unicode()
                        )
                    };
                    (message, Some(note))
                });
            } else if kind == SyntaxKind::Ident && !is_allowed_in_identifier(c) {
                self.character_error(start, c, || {
                    let message = format!("U+{:04X} is not allowed in an identifier", u32::from(c));
                    let note = "an identifier may hold U+200C and U+200D but no other \
                                default-ignorable character; delete this character from the name";
                    (message, Some(note.to_owned()))
                });
            } else if kind == SyntaxKind::Unknown {
                self.character_error(start, c, || {
                    let message = if c.is_ascii() {
                        format!("`{}` cannot start a token", c.escape_default())
                    } else {
                        format!("U+{:04X} cannot start a token", u32::from(c))
                    };
                    (message, None)
                });
            }
        }
    }

    /// Counts every character error (§3.6). Only the first
    /// `MAX_CHARACTER_ERRORS` get individual reports. `lex` adds one
    /// closing count for the rest.
    fn character_error(
        &mut self,
        start: usize,
        c: char,
        details: impl FnOnce() -> (String, Option<String>),
    ) {
        self.character_errors += 1;
        let range = TextRange::new(to_text_size(start), to_text_size(start + c.len_utf8()));
        if self.character_errors > MAX_CHARACTER_ERRORS {
            self.first_unreported.get_or_insert(range);
            return;
        }
        let (message, note) = details();
        let mut error = SyntaxError::new(codes::MR0017, range, message);
        if let Some(note) = note {
            error = error.with_note(note);
        }
        self.out.errors.push(error);
    }

    fn error(&mut self, code: Code, range: std::ops::Range<usize>, message: impl Into<String>) {
        self.out.errors.push(SyntaxError::new(
            code,
            TextRange::new(to_text_size(range.start), to_text_size(range.end)),
            message,
        ));
    }

    /// Lexes one token of code.
    fn code_token(&mut self) {
        let rest = self.rest();
        let Some(c) = rest.chars().next() else {
            return;
        };
        if self.string_or_char() {
            return;
        }
        if rest.starts_with("//") {
            self.line_comment();
            return;
        }
        if rest.starts_with("/*") {
            self.block_comment();
            return;
        }
        if is_ident_start(c) {
            let len = rest
                .char_indices()
                .find(|&(i, c)| i > 0 && !is_ident_continue(c))
                .map_or(rest.len(), |(i, _)| i);
            let kind = SyntaxKind::keyword(&rest[..len]).unwrap_or(SyntaxKind::Ident);
            self.push(kind, len);
            return;
        }
        if !c.is_ascii() {
            let len = c.len_utf8();
            // A byte order mark is accepted only at the start of the file (§3.1).
            if c == BYTE_ORDER_MARK && self.pos == 0 {
                self.push(SyntaxKind::Whitespace, len);
            } else {
                self.push(SyntaxKind::Unknown, len);
            }
            return;
        }
        let mut raw = Raw::lexer(rest);
        match raw.next() {
            Some(Ok(token)) => {
                let len = raw.span().len();
                let kind = if token == Raw::Number {
                    let (kind, errors) = number::check(&rest[..len]);
                    for (code, message) in errors {
                        self.error(code, self.pos..self.pos + len, message);
                    }
                    kind
                } else {
                    token.kind()
                };
                self.push(kind, len);
            }
            _ => self.push(SyntaxKind::Unknown, c.len_utf8()),
        }
    }

    /// Lexes closing braces, a format or one code token inside a hole.
    fn hole_token(&mut self, s: Interp, depth: u32) {
        let meter = self.meter;
        let rest = self.rest();
        if depth == 0 {
            let n = meter.run(rest, b'}');
            if n >= s.dollars {
                self.push(SyntaxKind::HoleClose, s.dollars);
                self.replace_top(Frame::Text(s));
                return;
            }
            if n > 0 {
                for _ in 0..n {
                    self.push(SyntaxKind::RBrace, 1);
                }
                return;
            }
            if rest.starts_with(':') {
                let plain = s.delim_len == 0;
                let len = meter
                    .char_indices(rest)
                    .find(|&(i, c)| {
                        c == '}' || (plain && (c == '"' || newline_len(&rest[i..]).is_some()))
                    })
                    .map_or(rest.len(), |(i, _)| i);
                self.push(SyntaxKind::HoleFormat, len);
                return;
            }
        }
        let frames = self.stack.len();
        let before = self.out.tokens.len();
        self.code_token();
        if self.stack.len() != frames || self.out.tokens.len() == before {
            return;
        }
        let depth = match self.out.tokens[before].kind {
            SyntaxKind::LBrace | SyntaxKind::LParen | SyntaxKind::LBracket => depth + 1,
            SyntaxKind::RBrace | SyntaxKind::RParen | SyntaxKind::RBracket => {
                depth.saturating_sub(1)
            }
            _ => depth,
        };
        self.replace_top(Frame::Hole(s, depth));
    }

    fn replace_top(&mut self, frame: Frame) {
        if let Some(top) = self.stack.last_mut() {
            *top = frame;
        }
    }

    /// Lexes a character literal or any string form starting at `pos`, if
    /// one starts there.
    fn string_or_char(&mut self) -> bool {
        let rest = self.rest();
        // `$"`, `` $` ``, `` $$` ``.
        let meter = self.meter;
        let dollars = meter.run(rest, b'$');
        let ticks = meter.run(&rest[dollars..], b'`');
        if dollars > 0 && (ticks > 0 || rest[dollars..].starts_with('"')) {
            let raw = ticks > 0;
            let prefix = dollars + if raw { ticks } else { 1 };
            if dollars > 1 && !raw {
                self.error(
                    codes::MR0016,
                    self.pos..self.pos + prefix,
                    "more than one `$` needs a raw string, written with backticks",
                );
            }
            let s = Interp {
                start: self.pos,
                prefix,
                delim_len: ticks,
                dollars: if raw { dollars } else { 1 },
                first_line: self.line_starts.len(),
            };
            self.push(SyntaxKind::InterpStart, prefix);
            self.stack.push(Frame::Text(s));
            return true;
        }
        if rest.starts_with('`') {
            self.raw_string();
            return true;
        }
        if rest.starts_with('"') {
            self.regular_string();
            return true;
        }
        if rest.starts_with('\'') {
            self.char_literal();
            return true;
        }
        false
    }

    /// The length of a `u8` suffix at `pos + len`, if there is one.
    fn u8_suffix(&self, len: usize) -> usize {
        let after = &self.rest()[len..];
        match after.strip_prefix("u8") {
            Some(next) if !next.chars().next().is_some_and(is_ident_continue) => 2,
            _ => 0,
        }
    }

    /// Checks the escape at `pos + at` and returns its length.
    fn check_escape(&mut self, at: usize) -> usize {
        let start = self.pos + at;
        match escape::escape(&self.text[start..]) {
            Ok((_, len)) => len,
            Err(err) => {
                let len = err.len;
                self.error(err.code, start..start + len, err.message);
                len
            }
        }
    }

    fn regular_string(&mut self) {
        let meter = self.meter;
        let mut i = 1;
        let remaining = self.rest().len();
        'scan: {
            // Each iteration that continues consumes at least one byte.
            for _ in 0..=remaining {
                let rest = &self.text[self.pos + i..];
                match meter.bytes(rest).next() {
                    Some(b'"') => {
                        i += 1;
                        break 'scan;
                    }
                    Some(b'\\') => i += self.check_escape(i),
                    Some(b'\n') | None => {
                        break;
                    }
                    Some(b'\r') if newline_len(rest).is_some() => {
                        break;
                    }
                    Some(_) => i += meter.chars(rest).next().map_or(1, char::len_utf8),
                }
            }
            self.unterminated(i, "this string is not closed before the end of the line");
        }
        let len = i + self.u8_suffix(i);
        self.push(SyntaxKind::String, len);
    }

    /// Lexes a raw string: between runs of the same number of backticks.
    fn raw_string(&mut self) {
        let first_line = self.line_starts.len();
        let meter = self.meter;
        let delim_len = meter.run(self.rest(), b'`');
        let mut i = delim_len;
        let remaining = self.rest().len();
        'scan: {
            // Each iteration that continues consumes at least one byte.
            for _ in 0..=remaining {
                let rest = &self.text[self.pos + i..];
                let n = meter.run(rest, b'`');
                if n == delim_len {
                    self.check_raw(self.pos, delim_len, self.pos + i, first_line);
                    i += n;
                    break 'scan;
                } else if n > 0 {
                    i += n;
                } else if let Some(c) = meter.chars(rest).next() {
                    i += c.len_utf8();
                    if c == '\n' {
                        self.line_starts.push(self.pos + i);
                    }
                } else {
                    break;
                }
            }
            self.unterminated(i, "this raw string is not closed");
        }
        self.line_starts.truncate(first_line);
        let len = i + self.u8_suffix(i);
        self.push(SyntaxKind::RawString, len);
    }

    fn char_literal(&mut self) {
        let rest = self.rest();
        let ends_line = |t: &str| t.is_empty() || newline_len(t).is_some();
        let mut i = 1;
        match rest[1..].chars().next() {
            Some('\\') => i += self.check_escape(1),
            Some('\'') => {
                self.error(
                    codes::MR0015,
                    self.pos..self.pos + 2,
                    "a character literal holds one character; `''` is empty",
                );
                self.push(SyntaxKind::Char, 2);
                return;
            }
            Some(c) if !ends_line(&rest[1..]) => i += c.len_utf8(),
            _ => {
                self.unterminated(1, "this character literal is not closed");
                self.push(SyntaxKind::Char, 1);
                return;
            }
        }
        let rest = self.rest();
        if rest[i..].starts_with('\'') {
            self.push(SyntaxKind::Char, i + 1);
            return;
        }
        // More than one character: take the rest up to a quote on this line.
        // `lines` ends a line at `\n` or `\r\n`, never at a lone `\r` (§3.1).
        let line = rest[i..].lines().next().unwrap_or_default();
        match line.find('\'') {
            Some(close) => {
                let len = i + close + 1;
                self.error(
                    codes::MR0015,
                    self.pos..self.pos + len,
                    "a character literal holds one character; use a string for more",
                );
                self.push(SyntaxKind::Char, len);
            }
            None => {
                self.unterminated(i, "this character literal is not closed");
                self.push(SyntaxKind::Char, i);
            }
        }
    }

    fn line_comment(&mut self) {
        let rest = self.rest();
        // `rest` starts with `//`, so `lines()` yields a first line.
        let line = rest.lines().next().unwrap_or(rest);
        let kind = if line.starts_with("///") && !line.starts_with("////") {
            SyntaxKind::DocComment
        } else {
            SyntaxKind::LineComment
        };
        self.push(kind, line.len());
    }

    fn block_comment(&mut self) {
        let rest = self.rest();
        let len = match rest[2..].find("*/") {
            Some(end) => end + 4,
            None => {
                self.error(
                    codes::MR0012,
                    self.pos..self.pos + 2,
                    "this block comment is not closed",
                );
                rest.len()
            }
        };
        self.push(SyntaxKind::BlockComment, len);
    }

    /// Reports a literal that starts at `pos` and is not closed by `pos + len`.
    fn unterminated(&mut self, len: usize, message: &str) {
        let start = self.pos;
        self.error(codes::MR0012, start..start + len, message);
    }

    /// Lexes text inside an interpolated string up to a hole or the end.
    fn interp_text(&mut self, s: Interp) {
        let meter = self.meter;
        let start = self.pos;
        let mut i = 0;
        let raw = s.delim_len > 0;
        // What ends the text: a hole, the closing delimiter, or a problem.
        enum Stop {
            Hole(usize),
            End(usize),
            Unterminated,
        }
        let remaining = self.rest().len();
        let stop = 'scan: {
            // Each iteration that continues consumes at least one byte.
            for _ in 0..=remaining {
                let rest = &self.text[start + i..];
                let Some(c) = meter.chars(rest).next() else {
                    break;
                };
                match c {
                    // A plain string has no delimiter run: its backticks are text.
                    '`' => {
                        let n = meter.run(rest, b'`');
                        if n == s.delim_len {
                            break 'scan Stop::End(n);
                        }
                        i += n;
                    }
                    '"' if !raw => break 'scan Stop::End(1),
                    '\\' if !raw => i += self.check_escape(i),
                    '\n' | '\r' if !raw && newline_len(rest).is_some() => {
                        break;
                    }
                    '\n' => {
                        i += 1;
                        self.line_starts.push(start + i);
                    }
                    '{' => {
                        let n = meter.run(rest, b'{');
                        if raw {
                            if n < s.dollars {
                                i += n;
                            } else {
                                if n - s.dollars >= s.dollars {
                                    self.error(
                                    codes::MR0016,
                                    start + i..start + i + n,
                                    format!(
                                        "with {} `$`, a run of {n} `{{` is ambiguous; use more `$`",
                                        s.dollars
                                    ),
                                );
                                }
                                i += n - s.dollars;
                                break 'scan Stop::Hole(s.dollars);
                            }
                        } else if n >= 2 {
                            i += n - n % 2;
                        } else {
                            break 'scan Stop::Hole(1);
                        }
                    }
                    '}' => {
                        let n = meter.run(rest, b'}');
                        if raw {
                            if n >= s.dollars {
                                self.error(
                                    codes::MR0016,
                                    start + i..start + i + n,
                                    "a `}` that closes no hole; use more `$` to make it text",
                                );
                            }
                            i += n;
                        } else if n >= 2 {
                            i += n - n % 2;
                        } else {
                            self.error(
                                codes::MR0016,
                                start + i..start + i + 1,
                                "a `}` in an interpolated string is written `}}`",
                            );
                            i += 1;
                        }
                    }
                    c => i += c.len_utf8(),
                }
            }
            Stop::Unterminated
        };
        if i > 0 {
            self.push(SyntaxKind::InterpText, i);
        }
        match stop {
            Stop::Hole(n) => {
                self.push(SyntaxKind::HoleOpen, n);
                self.replace_top(Frame::Hole(s, 0));
            }
            Stop::End(n) => {
                if raw {
                    self.check_raw(
                        s.start + s.prefix - s.delim_len,
                        s.delim_len,
                        self.pos,
                        s.first_line,
                    );
                }
                self.push(SyntaxKind::InterpEnd, n);
                self.leave_interp(s);
            }
            Stop::Unterminated => {
                self.error(
                    codes::MR0012,
                    s.start..s.start + s.prefix,
                    "this interpolated string is not closed",
                );
                self.leave_interp(s);
            }
        }
    }

    /// Leaves the innermost interpolated string and drops its line starts,
    /// whether the string was closed or unterminated.
    fn leave_interp(&mut self, s: Interp) {
        self.stack.pop();
        self.line_starts.truncate(s.first_line);
    }

    /// The first and last LF in the content, even inside a hole.
    fn raw_lines(&mut self, start: usize, close: usize) -> Option<(usize, usize)> {
        let meter = self.meter;
        let newlines = self.newlines.get_or_insert_with(|| {
            meter.read(self.text.len());
            self.text.match_indices('\n').map(|(i, _)| i).collect()
        });
        let [lo, hi] = [start, close].map(|offset| {
            meter.read(1);
            newlines.partition_point(|&at| at < offset)
        });
        let lines = &newlines[lo..hi];
        Some((*lines.first()?, *lines.last()?))
    }

    /// Checks the line rules of a raw string (§3.5): `open` is where its
    /// opening delimiter starts and `close` where its closing one starts.
    /// Lines that start inside a hole are not checked.
    fn check_raw(&mut self, open: usize, delim_len: usize, close: usize, first_line: usize) {
        let content_start = open + delim_len;
        let Some((first, last)) = self.raw_lines(content_start, close) else {
            return;
        };
        let meter = self.meter;
        if !meter
            .chars(&self.text[content_start..first])
            .all(char::is_whitespace)
        {
            self.error(
                codes::MR0016,
                open..content_start,
                "a multi-line raw string starts its content on the line after the opening delimiter",
            );
            return;
        }
        let indent = &self.text[last + 1..close];
        if !meter.chars(indent).rev().all(char::is_whitespace) {
            self.error(
                codes::MR0016,
                close..close + delim_len,
                "the closing delimiter of a multi-line raw string goes on its own line",
            );
            return;
        }
        for i in first_line..self.line_starts.len() {
            let start = self.line_starts[i];
            // Stop at the next LF or the first nonblank character. The rest
            // may contain a nested string whose lines were already checked.
            let tail = &self.text[start..close];
            let leading: usize = meter
                .chars(tail)
                .take_while(|&c| c != '\n' && c.is_whitespace())
                .map(char::len_utf8)
                .sum();
            let rest = &tail[leading..];
            if !rest.is_empty() && !rest.starts_with('\n') && !tail[..leading].starts_with(indent) {
                self.error(
                    codes::MR0016,
                    start..start + leading.max(1),
                    "this line does not start with the indentation of the closing delimiter",
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
