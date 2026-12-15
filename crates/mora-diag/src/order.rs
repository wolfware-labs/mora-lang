use crate::{Diagnostic, Sources, to_json_line};

/// Orders diagnostics for both output formats (§17.10). Only ties on path,
/// primary start and code need the bytes of the complete JSON object.
pub fn sort_for_output(diagnostics: &mut [&Diagnostic], sources: &dyn Sources) {
    let key = |diagnostic: &&Diagnostic| {
        let span = diagnostic.primary.span;
        (sources.path(span.file), span.range.start(), diagnostic.code)
    };
    diagnostics.sort_by_cached_key(key);
    for group in diagnostics.chunk_by_mut(|a, b| key(a) == key(b)) {
        if group.len() > 1 {
            group.sort_by_cached_key(|diagnostic| to_json_line(diagnostic, sources));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Code, Diagnostic, Files, Label, sort_for_output};
    use mora_span::{Span, TextRange};

    #[test]
    fn every_pass_order_gives_the_same_output() {
        fn permutations(indices: &mut [usize; 5], at: usize, check: &mut impl FnMut([usize; 5])) {
            if at == indices.len() {
                check(*indices);
                return;
            }
            for next in at..indices.len() {
                indices.swap(at, next);
                permutations(indices, at + 1, check);
                indices.swap(at, next);
            }
        }

        let mut files = Files::new();
        let b = files.add("src/B.mr", "a");
        let a = files.add("src/A.mr", "ab");
        let error = |file, offset: u32, code, message: &str| {
            let span = Span::new(file, TextRange::empty(offset.into()));
            Diagnostic::error(Code::new(code), message, Label::unlabeled(span))
        };
        let expected = [
            error(a, 1, 201, "first"),
            error(a, 1, 201, "second"),
            error(a, 1, 202, "earlier message"),
            error(a, 2, 101, "earlier code"),
            error(b, 0, 101, "earlier offset"),
        ];
        let mut count = 0;
        permutations(&mut [0, 1, 2, 3, 4], 0, &mut |order| {
            let mut actual = order.map(|i| &expected[i]);
            sort_for_output(&mut actual, &files);
            assert_eq!(actual, expected.each_ref(), "{order:?}");
            count += 1;
        });
        assert_eq!(count, 120);
    }

    #[test]
    fn a_tie_in_the_message_is_decided_by_the_rest_of_the_object() {
        let mut files = Files::new();
        let file = files.add("src/A.mr", "x");
        let span = Span::new(file, TextRange::empty(0.into()));
        let error = Diagnostic::error(Code::new(201), "same", Label::unlabeled(span));
        let first = error.clone().with_note("a");
        let last = error.with_note("z");
        let mut actual = [&last, &first];
        sort_for_output(&mut actual, &files);
        assert_eq!(actual, [&first, &last]);
    }
}
