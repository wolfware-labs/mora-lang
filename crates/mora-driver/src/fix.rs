//! Selection of diagnostic fixes for one round of `mora fix` (§17.6).

use std::collections::{BTreeMap, BTreeSet};

use mora_diag::{
    Applicability, Code, Diagnostic, EditProblem, Fix, Sources, check_edits, sort_for_output,
};
use mora_span::{FileId, TextSize};

pub(crate) struct FixFilter {
    pub(crate) level: Applicability,
    pub(crate) codes: BTreeSet<Code>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotApplied {
    SeveralFiles,
    Edit(EditProblem),
}

/// A unique eligible fix and the file to edit or the reason for refusing it.
type Selection<'a> = (&'a Diagnostic, &'a Fix, Result<FileId, NotApplied>);

pub(crate) fn select_fixes<'a>(
    diagnostics: &'a [Diagnostic],
    sources: &dyn Sources,
    filter: &FixFilter,
) -> Vec<Selection<'a>> {
    let mut ordered: Vec<_> = diagnostics
        .iter()
        .filter(|d| filter.codes.is_empty() || filter.codes.contains(&d.code))
        .collect();
    sort_for_output(&mut ordered, sources);
    let mut candidates = Vec::new();
    for diagnostic in ordered {
        let mut eligible = diagnostic.fixes.iter().filter(|fix| {
            fix.applicability != Applicability::Placeholder && fix.applicability <= filter.level
        });
        let Some(fix) = eligible.next() else { continue };
        if eligible.next().is_some() {
            continue;
        }
        if let Some(first) = fix.edits.iter().min_by_key(|edit| edit.span.range.start()) {
            candidates.push((first.span, diagnostic, fix));
        }
    }
    candidates.sort_by_key(|(span, _, _)| (sources.path(span.file), span.file, span.range.start()));

    let mut taken = BTreeMap::new();
    candidates
        .into_iter()
        .map(|(first, diagnostic, fix)| {
            let result = reserve(fix, first.file, sources, &mut taken);
            (diagnostic, fix, result)
        })
        .collect()
}

/// Accepted ranges are disjoint. Only the last start at or before an
/// edit's end can meet it. Reserve nothing until every edit passes.
fn reserve(
    fix: &Fix,
    file: FileId,
    sources: &dyn Sources,
    taken: &mut BTreeMap<(FileId, TextSize), TextSize>,
) -> Result<FileId, NotApplied> {
    if fix.edits.iter().any(|edit| edit.span.file != file) {
        return Err(NotApplied::SeveralFiles);
    }
    let mut edits: Vec<_> = fix.edits.iter().collect();
    edits.sort_by_key(|edit| (edit.span.range.start(), !edit.span.range.is_empty()));
    check_edits(sources.text(file), &edits).map_err(NotApplied::Edit)?;
    for edit in &edits {
        let range = edit.span.range;
        if let Some((_, &end)) = taken
            .range((file, TextSize::default())..=(file, range.end()))
            .next_back()
            && end >= range.start()
        {
            return Err(NotApplied::Edit(EditProblem::OverlappingRanges));
        }
    }
    for edit in edits {
        let range = edit.span.range;
        taken.insert((file, range.start()), range.end());
    }
    Ok(file)
}

#[cfg(test)]
mod tests;
