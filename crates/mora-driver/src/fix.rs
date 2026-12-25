//! Selection and application of diagnostic fixes for `mora fix` (§17.6).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::{
    ProjectIoError, Session,
    fs::{Directory, Expected, ReplaceProblem},
    session::ProjectSource,
};

use mora_diag::{
    Applicability, Code, Diagnostic, EditProblem, Fix, Sources, TextEdit, apply_edits, check_edits,
    sort_for_output,
};
use mora_span::{FileId, TextSize};

pub(crate) struct FixFilter {
    pub(crate) level: Applicability,
    pub(crate) codes: BTreeSet<Code>,
}

/// Why the writer left a selected fix unapplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotApplied {
    NotProjectSource,
    NonRegular,
    ReadOnly,
    Linked,
    Busy,
    Changed,
    Io(String),
    SeveralFiles,
    Waits,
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
/// A fix touching a range reserved earlier in the round returns `Waits`,
/// and the next check offers it again if the diagnostic remains.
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
    edits.sort_by_key(|edit| edit_order(edit));
    check_edits(sources.text(file), &edits).map_err(NotApplied::Edit)?;
    for edit in &edits {
        let range = edit.span.range;
        if let Some((_, &end)) = taken
            .range((file, TextSize::default())..=(file, range.end()))
            .next_back()
            && end >= range.start()
        {
            return Err(NotApplied::Waits);
        }
    }
    for edit in edits {
        let range = edit.span.range;
        taken.insert((file, range.start()), range.end());
    }
    Ok(file)
}

const APPLYING_ROUNDS: usize = 4;

/// The maximum applicability and optional diagnostic codes for one run.
#[derive(Clone, Debug)]
pub struct FixRequest {
    pub level: Applicability,
    pub codes: Vec<Code>,
}

impl Default for FixRequest {
    fn default() -> Self {
        Self {
            level: Applicability::Safe,
            codes: Vec::new(),
        }
    }
}

/// Outcomes in selection order and the result of the last check.
pub struct FixReport {
    pub outcomes: Vec<FixOutcome>,
    pub last_check: Result<LastCheck, ProjectIoError>,
}

/// The check that ended the run, with its own source texts.
pub struct LastCheck {
    pub session: Session,
    pub diagnostics: Vec<Diagnostic>,
}

/// One selected fix, including any reason the file was left alone.
#[derive(Debug)]
pub struct FixOutcome {
    pub file: String,
    pub code: Code,
    pub message: String,
    pub result: Result<(), NotApplied>,
}

/// Applies eligible fixes to the root project's sources (§17.6).
/// Call this on the compiler stack.
///
/// A check that cannot read the project in any round ends the run with
/// the error in [`FixReport::last_check`]. A write failure is reported
/// on each affected fix and leaves other files eligible.
pub fn fix(root: &Path, request: FixRequest) -> FixReport {
    fix_with(root, request, Session::check)
}

fn fix_with(
    root: &Path,
    request: FixRequest,
    mut check: impl FnMut(&Session) -> Vec<Diagnostic>,
) -> FixReport {
    let filter = FixFilter {
        level: request.level,
        codes: request.codes.into_iter().collect(),
    };
    let mut outcomes = Vec::new();
    let mut applied = 0;
    loop {
        let session = match Session::open(root) {
            Ok(session) => session,
            Err(error) => {
                return FixReport {
                    outcomes,
                    last_check: Err(error),
                };
            }
        };
        let diagnostics = check(&session);
        if applied == APPLYING_ROUNDS
            || !apply_round(root, &session, &diagnostics, &filter, &mut outcomes)
        {
            return FixReport {
                outcomes,
                last_check: Ok(LastCheck {
                    session,
                    diagnostics,
                }),
            };
        }
        applied += 1;
    }
}

fn apply_round(
    root: &Path,
    session: &Session,
    diagnostics: &[Diagnostic],
    filter: &FixFilter,
    outcomes: &mut Vec<FixOutcome>,
) -> bool {
    let sources = session.sources();
    let mut files = BTreeMap::<FileId, Vec<(usize, &Fix)>>::new();
    for (diagnostic, fix, selection) in select_fixes(diagnostics, sources, filter) {
        let file = match selection {
            Ok(file) => {
                files.entry(file).or_default().push((outcomes.len(), fix));
                file
            }
            Err(_) => fix.edits[0].span.file,
        };
        outcomes.push(FixOutcome {
            file: sources.path(file).to_owned(),
            code: diagnostic.code,
            message: fix.message.clone(),
            result: selection.map(|_| ()),
        });
    }

    let mut applied = false;
    for (file, fixes) in files {
        match write_fixes(root, session, file, &fixes) {
            Ok(()) => applied = true,
            Err(reason) => {
                for (index, _) in fixes {
                    outcomes[index].result = Err(reason.clone());
                }
            }
        }
    }
    applied
}

fn source_path(path: &str) -> bool {
    path.starts_with("src/")
        && path.ends_with(".mr")
        && path
            .split('/')
            .all(|part| Path::new(part).file_name() == Some(part.as_ref()))
}

fn write_fixes(
    root: &Path,
    session: &Session,
    file: FileId,
    fixes: &[(usize, &Fix)],
) -> Result<(), NotApplied> {
    let ProjectSource {
        path,
        text,
        identity,
    } = session
        .project_file(file)
        .filter(|source| source_path(source.path))
        .ok_or(NotApplied::NotProjectSource)?;
    let expected = Expected {
        identity,
        bytes: text.as_bytes(),
    };
    let mut edits: Vec<_> = fixes
        .iter()
        .flat_map(|(_, fix)| fix.edits.iter().cloned())
        .collect();
    edits.sort_by_key(edit_order);
    let new = apply_edits(text, &edits).map_err(NotApplied::Edit)?;
    let mut folder = Directory::root(root).map_err(ReplaceProblem::from)?;
    let (parent, name) = path.rsplit_once('/').ok_or(NotApplied::NotProjectSource)?;
    for part in parent.split('/') {
        folder = folder
            .open_dir(part.as_ref())
            .map_err(ReplaceProblem::from)?;
    }
    folder.replace_unchanged(name.as_ref(), &expected, new.as_bytes())?;
    Ok(())
}

fn edit_order(edit: &TextEdit) -> (TextSize, bool) {
    (edit.span.range.start(), !edit.span.range.is_empty())
}

impl From<ReplaceProblem> for NotApplied {
    fn from(problem: ReplaceProblem) -> Self {
        match problem {
            ReplaceProblem::Io(error) => Self::Io(error.to_string()),
            ReplaceProblem::NonRegular => Self::NonRegular,
            ReplaceProblem::Changed => Self::Changed,
            ReplaceProblem::ReadOnly => Self::ReadOnly,
            ReplaceProblem::Linked => Self::Linked,
            #[cfg(windows)]
            ReplaceProblem::Busy => Self::Busy,
        }
    }
}

#[cfg(test)]
mod tests;
