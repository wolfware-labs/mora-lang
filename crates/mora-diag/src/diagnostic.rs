use mora_span::{FileId, Span, TextRange, TextSize};
use serde::{Deserialize, Serialize};

use crate::{Applicability, Code};

/// Whether a diagnostic stops the build (§17.6). It serializes as
/// `"error"` or `"warning"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A span and the text shown under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub message: Option<String>,
}

impl Label {
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: Some(message.into()),
        }
    }

    pub fn unlabeled(span: Span) -> Self {
        Self {
            span,
            message: None,
        }
    }
}

/// Replaces the text of a span. An empty span inserts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub span: Span,
    pub replacement: String,
}

impl TextEdit {
    pub fn replace(span: Span, replacement: impl Into<String>) -> Self {
        Self {
            span,
            replacement: replacement.into(),
        }
    }

    pub fn insert(file: FileId, offset: TextSize, text: impl Into<String>) -> Self {
        Self::replace(Span::new(file, TextRange::empty(offset)), text)
    }
}

/// A change the user can apply, which the LSP offers as a code action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub message: String,
    pub applicability: Applicability,
    pub edits: Vec<TextEdit>,
}

impl Fix {
    pub fn safe(message: impl Into<String>, edits: Vec<TextEdit>) -> Self {
        Self {
            message: message.into(),
            applicability: Applicability::Safe,
            edits,
        }
    }

    pub fn review(message: impl Into<String>, edits: Vec<TextEdit>) -> Self {
        Self {
            message: message.into(),
            applicability: Applicability::Review,
            edits,
        }
    }

    pub fn placeholder(message: impl Into<String>, edits: Vec<TextEdit>) -> Self {
        Self {
            message: message.into(),
            applicability: Applicability::Placeholder,
            edits,
        }
    }
}

/// The one diagnostic type every crate reports (§17.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The registered code, from [`crate::codes`].
    pub code: Code,
    /// Whether the diagnostic stops the build.
    pub severity: Severity,
    /// One line, shown after `error[MRnnnn]: `.
    pub message: String,
    /// Where the problem is; the label points at the cause.
    pub primary: Label,
    /// Other places that explain it, such as where a value was moved.
    pub secondary: Vec<Label>,
    /// Extra explanation, shown after the source as `= note:`.
    pub note: Option<String>,
    /// Suggested changes, shown as `help:` with the patched source.
    pub fixes: Vec<Fix>,
}

impl Diagnostic {
    pub fn new(code: Code, severity: Severity, message: impl Into<String>, primary: Label) -> Self {
        Self {
            code,
            severity,
            message: message.into(),
            primary,
            secondary: Vec::new(),
            note: None,
            fixes: Vec::new(),
        }
    }

    pub fn error(code: Code, message: impl Into<String>, primary: Label) -> Self {
        Self::new(code, Severity::Error, message, primary)
    }

    pub fn warning(code: Code, message: impl Into<String>, primary: Label) -> Self {
        Self::new(code, Severity::Warning, message, primary)
    }

    pub fn with_secondary(mut self, label: Label) -> Self {
        self.secondary.push(label);
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn with_fix(mut self, fix: Fix) -> Self {
        self.fixes.push(fix);
        self
    }

    /// Whether the diagnostic is an error, which stops the build.
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fix_levels_are_ordered_and_serialize_by_name() {
        let safe = Fix::safe("apply", vec![]).applicability;
        let review = Fix::review("check", vec![]).applicability;
        let placeholder = Fix::placeholder("complete", vec![]).applicability;
        assert!(safe < review && review < placeholder);
        for (level, name) in [
            (safe, "safe"),
            (review, "review"),
            (placeholder, "placeholder"),
        ] {
            assert_eq!(serde_json::to_value(level).unwrap(), name);
        }
    }

    #[test]
    fn only_an_error_is_an_error() {
        let label = Label::unlabeled(Span::new(FileId::new(0), TextRange::default()));
        let code: Code = "MR0300".parse().unwrap();
        assert!(Diagnostic::error(code, "e", label.clone()).is_error());
        assert!(!Diagnostic::warning(code, "w", label).is_error());
    }
}
