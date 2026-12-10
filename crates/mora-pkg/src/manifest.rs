//! Reading a project manifest and retaining its source ranges (§17.2).

use std::ops::Range;

use mora_diag::{Code, Diagnostic, Label, codes};
use mora_span::{FileId, ProjectKind, SourceText, Span, TextRange, to_text_size};
use mora_target::RuntimeBuild;
use semver::Version;
use toml::Spanned;
use toml::de::{DeTable, DeValue};
use toml_parser::parser::{Event, EventKind, RecursionGuard, parse_document};

use crate::name::{entry_path, is_project_name};

/// The project and profile settings written in a `mora.toml` (§17.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub name_span: Span,
    pub version: Option<Version>,
    pub namespace: Option<String>,
    pub namespace_span: Option<Span>,
    pub kind: ProjectKind,
    pub entry: String,
    pub entry_span: Option<Span>,
    pub dev: ProfileKeys,
    pub release: ProfileKeys,
}

/// The settings explicitly written for a profile (§17.4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileKeys {
    pub overflow_checks: Option<bool>,
    pub runtime: Option<RuntimeBuild>,
    pub debug_info: Option<DebugInfo>,
}

/// Which debug information a profile requests (§17.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugInfo {
    None,
    Lines,
    Full,
}

const DEFAULT_ENTRY: &str = "src/Program.mr";
const PROJECT_KEYS: &[&str] = &["name", "version", "namespace", "kind", "entry"];
const PROFILE_NAMES: &[&str] = &["dev", "release"];
const PROFILE_KEYS: &[&str] = &["overflow-checks", "runtime", "debug-info"];

impl Manifest {
    /// Parses the manifest and points diagnostics into the original text.
    ///
    /// # Errors
    ///
    /// Invalid TOML, unrecognized keys, and invalid settings are reported
    /// as manifest diagnostics.
    pub fn parse(text: &SourceText, file: FileId) -> Result<Self, Vec<Diagnostic>> {
        check_nesting(text, file).map_err(|error| vec![*error])?;
        let table = DeTable::parse(text.as_str()).map_err(|error| {
            vec![*invalid(
                file,
                error.span().unwrap_or(0..0),
                error.message(),
            )]
        })?;
        let table = table.get_ref();
        let diagnostics = key_diagnostics(table, file);
        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
        Self::from_table(table, file).map_err(|error| vec![*error])
    }

    fn from_table(table: &DeTable<'_>, file: FileId) -> Result<Self, Box<Diagnostic>> {
        let project = table
            .get("project")
            .ok_or_else(|| invalid(file, 0..0, "expected a `[project]` table"))?;
        let fields = as_table(project, file, "project")?;
        let name = value(fields, file, "name", "a string", string)?
            .ok_or_else(|| invalid(file, project.span(), "expected `name` in `[project]`"))?;
        if !is_project_name(name.get_ref()) {
            return Err(Box::new(diagnostic(
                codes::MR0504,
                file,
                name.span(),
                "the project name must start with a lowercase ASCII letter or digit, use only lowercase ASCII letters, digits and hyphens, and be a portable filename of at most 64 bytes",
            )));
        }
        let version = value(fields, file, "version", "a semantic version", |v| {
            Version::parse(v.as_str()?).ok()
        })?;
        let namespace = value(fields, file, "namespace", "a string", string)?;
        let kind = value(
            fields,
            file,
            "kind",
            "`\"app\"` or `\"lib\"`",
            |v| match v.as_str()? {
                "app" => Some(ProjectKind::App),
                "lib" => Some(ProjectKind::Lib),
                _ => None,
            },
        )?;
        let entry = value(fields, file, "entry", "a string", string)?;
        if let Some(written) = &entry
            && entry_path(written.get_ref()).is_none()
        {
            return Err(Box::new(diagnostic(
                codes::MR0505,
                file,
                written.span(),
                "the entry path must use slash-separated filename components below `src/` and end in `.mr`",
            )));
        }

        let profiles = table
            .get("profile")
            .map(|profile| as_table(profile, file, "profile"))
            .transpose()?;
        let profile = |name| {
            profiles
                .and_then(|profiles| profiles.get(name))
                .map(|fields| ProfileKeys::parse(as_table(fields, file, name)?, file))
                .transpose()
                .map(Option::unwrap_or_default)
        };
        Ok(Self {
            name_span: span(file, name.span()),
            name: name.into_inner(),
            version: version.map(Spanned::into_inner),
            namespace_span: namespace.as_ref().map(|written| span(file, written.span())),
            namespace: namespace.map(Spanned::into_inner),
            kind: kind.map_or(ProjectKind::App, Spanned::into_inner),
            entry_span: entry.as_ref().map(|written| span(file, written.span())),
            entry: entry.map_or_else(|| DEFAULT_ENTRY.to_owned(), Spanned::into_inner),
            dev: profile("dev")?,
            release: profile("release")?,
        })
    }
}

impl ProfileKeys {
    fn parse(fields: &DeTable<'_>, file: FileId) -> Result<Self, Box<Diagnostic>> {
        let overflow_checks = value(
            fields,
            file,
            "overflow-checks",
            "a boolean",
            DeValue::as_bool,
        )?;
        let runtime = value(
            fields,
            file,
            "runtime",
            "`\"debug\"` or `\"release\"`",
            |v| match v.as_str()? {
                "debug" => Some(RuntimeBuild::Debug),
                "release" => Some(RuntimeBuild::Release),
                _ => None,
            },
        )?;
        let debug_info = value(
            fields,
            file,
            "debug-info",
            "`\"none\"`, `\"lines\"` or `\"full\"`",
            |v| match v.as_str()? {
                "none" => Some(DebugInfo::None),
                "lines" => Some(DebugInfo::Lines),
                "full" => Some(DebugInfo::Full),
                _ => None,
            },
        )?;
        Ok(Self {
            overflow_checks: overflow_checks.map(Spanned::into_inner),
            runtime: runtime.map(Spanned::into_inner),
            debug_info: debug_info.map(Spanned::into_inner),
        })
    }
}

fn key_diagnostics(root: &DeTable<'_>, file: FileId) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (key, value) in root {
        let name = key.get_ref().as_ref();
        match name {
            "project" => unknown_in(value, PROJECT_KEYS, file, &mut diagnostics),
            "profile" => {
                unknown_in(value, PROFILE_NAMES, file, &mut diagnostics);
                if let Some(profiles) = value.get_ref().as_table() {
                    for name in PROFILE_NAMES {
                        if let Some(profile) = profiles.get(*name) {
                            unknown_in(profile, PROFILE_KEYS, file, &mut diagnostics);
                        }
                    }
                }
            }
            "dependencies" | "features" | "lints" => {
                let milestone = if name == "dependencies" {
                    "M3.14"
                } else {
                    "M3.15"
                };
                diagnostics.push(diagnostic(
                    codes::MR0508,
                    file,
                    key.span(),
                    format!("`[{name}]` is not supported until {milestone}"),
                ));
            }
            _ => diagnostics.push(unknown(file, key.span(), name)),
        }
    }
    diagnostics.sort_by_key(|error| error.primary.span.range.start());
    diagnostics
}

fn unknown_in(
    value: &Spanned<DeValue<'_>>,
    allowed: &[&str],
    file: FileId,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(table) = value.get_ref().as_table() {
        for (key, _) in table {
            let name = key.get_ref().as_ref();
            if !allowed.contains(&name) {
                diagnostics.push(unknown(file, key.span(), name));
            }
        }
    }
}

fn unknown(file: FileId, range: Range<usize>, name: &str) -> Diagnostic {
    diagnostic(
        codes::MR0500,
        file,
        range,
        format!("unknown manifest key {name:?}"),
    )
}

fn as_table<'a, 'text>(
    value: &'a Spanned<DeValue<'text>>,
    file: FileId,
    key: &str,
) -> Result<&'a DeTable<'text>, Box<Diagnostic>> {
    value
        .get_ref()
        .as_table()
        .ok_or_else(|| invalid(file, value.span(), format!("`{key}` must be a table")))
}

fn value<'text, T>(
    table: &DeTable<'text>,
    file: FileId,
    key: &str,
    expected: &str,
    parse: impl FnOnce(&DeValue<'text>) -> Option<T>,
) -> Result<Option<Spanned<T>>, Box<Diagnostic>> {
    table
        .get(key)
        .map(|value| {
            parse(value.get_ref())
                .map(|parsed| Spanned::new(value.span(), parsed))
                .ok_or_else(|| invalid(file, value.span(), format!("`{key}` must be {expected}")))
        })
        .transpose()
}

fn string(value: &DeValue<'_>) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn invalid(file: FileId, range: Range<usize>, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(diagnostic(codes::MR0506, file, range, message))
}

fn diagnostic(
    code: Code,
    file: FileId,
    range: Range<usize>,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic::error(code, message, Label::unlabeled(span(file, range)))
}

fn span(file: FileId, range: Range<usize>) -> Span {
    Span::new(
        file,
        TextRange::new(to_text_size(range.start), to_text_size(range.end)),
    )
}

// TOML's recursion limit counts only arrays and inline tables. Dotted keys
// also become nested tables, whose values are dropped recursively.
fn check_nesting(text: &str, file: FileId) -> Result<(), Box<Diagnostic>> {
    const MAX_DEPTH: u32 = 64;
    let mut containers = Vec::new();
    let mut table = 0;
    let mut key = 0;
    let mut value = 0;
    let mut excessive = None;
    let mut check = |event: Event| {
        let base = containers.last().copied().unwrap_or(table);
        let depth = match event.kind() {
            EventKind::StdTableOpen | EventKind::ArrayTableOpen => {
                key = 0;
                table = 0;
                0
            }
            EventKind::SimpleKey => {
                key += 1;
                base + key
            }
            EventKind::StdTableClose | EventKind::ArrayTableClose => {
                // Each header segment can be an array of tables.
                table = 2 * key;
                key = 0;
                table
            }
            EventKind::KeyValSep => {
                value = key;
                key = 0;
                base + value
            }
            EventKind::InlineTableOpen | EventKind::ArrayOpen => {
                let depth = base + value + 1;
                containers.push(depth);
                value = 0;
                depth
            }
            EventKind::InlineTableClose | EventKind::ArrayClose => {
                containers.pop();
                0
            }
            EventKind::Scalar => {
                value = 0;
                0
            }
            _ => 0,
        };
        if depth > MAX_DEPTH {
            excessive.get_or_insert(event.span());
        }
    };
    let tokens = toml_parser::Source::new(text).lex().into_vec();
    let mut guarded = RecursionGuard::new(&mut check, MAX_DEPTH);
    parse_document(&tokens, &mut guarded, &mut ());
    match excessive {
        Some(at) => Err(invalid(
            file,
            at.start()..at.end(),
            "manifest key or value is nested too deeply",
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
