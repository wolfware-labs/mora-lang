//! The checked text of a document (§3.1, §17.8).

use mora_diag::Diagnostic;
use mora_span::{FileId, SourceText};
use mora_syntax::text_diagnostic;

/// The text of `file` from the bytes the editor sent or the server read,
/// checked as the driver checks a source file: bytes that are not UTF-8
/// are `MR0001` and 4 GiB or more are `MR0003`, reported before any
/// lexing (§3.1). A document the editor sends is a string already, so only
/// the size can fail for it; its bytes are taken without a copy.
///
/// # Errors
///
/// The diagnostic of [`text_diagnostic`] for bytes that are not a source
/// text, boxed, since a diagnostic is far larger than the text it replaces.
pub fn document_text(file: FileId, bytes: Vec<u8>) -> Result<SourceText, Box<Diagnostic>> {
    SourceText::from_bytes(bytes).map_err(|error| Box::new(text_diagnostic(file, error)))
}

#[cfg(test)]
mod tests {
    use mora_diag::codes;
    use mora_span::FileId;

    use super::*;

    #[test]
    fn a_document_is_its_checked_text() {
        let text = document_text(FileId::new(0), b"let x = 1;\n".to_vec()).unwrap();
        assert_eq!(text.as_str(), "let x = 1;\n");
    }

    #[test]
    fn a_file_that_is_not_utf8_is_mr0001() {
        let diagnostic = document_text(FileId::new(2), b"\xFF".to_vec()).unwrap_err();
        assert_eq!(diagnostic.code, codes::MR0001);
        assert_eq!(diagnostic.primary.span.file, FileId::new(2));
    }

    #[test]
    fn a_document_of_four_gib_or_more_is_mr0003() {
        let diagnostic = mora_span::with_text_limit(3, || {
            document_text(FileId::new(2), b"abcd".to_vec()).unwrap_err()
        });
        assert_eq!(diagnostic.code, codes::MR0003);
    }
}
