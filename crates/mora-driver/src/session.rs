//! The driver session shared by project commands (§17.1).

use std::fs;
use std::path::{Path, PathBuf};

use mora_codegen::{Backend, BodySource, Cranelift, MirSource, Program};
use mora_diag::{Diagnostic, Label, Sources, codes};
use mora_link::Toolchain;
use mora_pkg::Manifest;
use mora_span::{Project, ProjectKind};
use mora_target::Target;

use crate::cache::{CacheBuild, CacheContext, CacheReport};
use crate::compile::{analyze, link_object};
use crate::{
    Artifact, BuildError, BuiltProject, Database, Layout, ProfileName, ProjectInput,
    ProjectIoError, discover, load, read_manifest,
};

/// The optional extra artifact from `mora build`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Emit {
    Object,
    Mir,
    Clif,
}

/// The inputs, database and loading diagnostics for a project command.
/// Call the commands on the compiler stack.
pub struct Session {
    root: PathBuf,
    db: Database,
    loaded: Option<LoadedProject>,
    diagnostics: Vec<Diagnostic>,
}

struct LoadedProject {
    manifest: Manifest,
    project: Project,
}

pub struct DiskBuild<'a> {
    pub target: &'a Target,
    pub profile: ProfileName,
    pub target_in_path: bool,
    pub emit: Option<Emit>,
    pub toolchain: &'a Toolchain,
    pub keep_for_run: bool,
}

impl Session {
    /// Opens a project and registers its manifest and sources for analysis.
    /// Rejected input is kept as diagnostics for the command to report.
    pub fn open(root: &Path) -> Result<Self, ProjectIoError> {
        Self::open_with_database(root, Database::new())
    }

    fn open_with_database(root: &Path, db: Database) -> Result<Self, ProjectIoError> {
        let mut session = Self {
            root: root.to_owned(),
            db,
            loaded: None,
            diagnostics: Vec::new(),
        };
        let (file, manifest) = read_manifest(&mut session.db, root)?;
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(diagnostics) => {
                session.diagnostics = diagnostics;
                return Ok(session);
            }
        };
        let discovery = discover(&mut session.db, root, file)?;
        let sources_refused = discovery.diagnostics.iter().any(Diagnostic::is_error);
        session.diagnostics = discovery.diagnostics;
        let input = ProjectInput::from_manifest(&manifest, discovery.files);
        match load(&mut session.db, input) {
            Ok(loaded) => {
                session.diagnostics.extend(loaded.diagnostics);
                if !sources_refused {
                    session.loaded = Some(LoadedProject {
                        manifest,
                        project: loaded.project,
                    });
                }
            }
            Err(diagnostics) => session.diagnostics.extend(diagnostics),
        }
        Ok(session)
    }

    /// The same files and spans used by the analysis.
    pub fn sources(&self) -> &dyn Sources {
        &self.db
    }

    /// The number of loaded source files.
    pub fn source_count(&self) -> usize {
        self.loaded
            .as_ref()
            .map_or(0, |loaded| loaded.project.files(&self.db).len())
    }

    /// Checks the project without preparing an output directory.
    pub fn check(&self) -> Vec<Diagnostic> {
        self.analysis().0
    }

    /// Generates and links the checked project and publishes complete outputs,
    /// compiling the standard library from source and touching no cache.
    pub fn build(
        &self,
        target: &Target,
        profile: ProfileName,
        target_in_path: bool,
        emit: Option<Emit>,
        toolchain: &Toolchain,
        keep_for_run: bool,
    ) -> Result<(BuiltProject, Vec<Diagnostic>), BuildError> {
        self.build_with_cache(
            DiskBuild {
                target,
                profile,
                target_in_path,
                emit,
                toolchain,
                keep_for_run,
            },
            None,
        )
        .0
    }

    /// Builds like [`Session::build`], reading and publishing the checked
    /// standard library in the project's cache (§14.15), and returns what the
    /// cache did. The entry is authenticated with a key in the user's cache
    /// folder and is made by this executable only. When the cache cannot be
    /// used, the build goes on from source and the report says why.
    pub fn build_with_std_cache(
        &self,
        request: DiskBuild<'_>,
    ) -> (
        Result<(BuiltProject, Vec<Diagnostic>), BuildError>,
        CacheReport,
    ) {
        if self.loaded.is_none() {
            return self.build_with_cache(request, None);
        }
        match production_context() {
            Ok(context) => self.build_with_cache(request, Some(&context)),
            Err(reason) => {
                let (result, mut report) = self.build_with_cache(request, None);
                report.unavailable = Some(reason);
                (result, report)
            }
        }
    }

    /// Builds using an explicit development fixture and returns its cache counters.
    #[cfg(all(unix, feature = "std-cache-fixture"))]
    #[doc(hidden)]
    pub fn build_with_fixture(
        &self,
        request: DiskBuild<'_>,
        fixture: Option<&crate::cache::CacheFixture>,
    ) -> (
        Result<(BuiltProject, Vec<Diagnostic>), BuildError>,
        CacheReport,
    ) {
        self.build_with_cache(request, fixture.map(|fixture| &fixture.0))
    }

    pub(crate) fn build_with_cache(
        &self,
        request: DiskBuild<'_>,
        context: Option<&CacheContext>,
    ) -> (
        Result<(BuiltProject, Vec<Diagnostic>), BuildError>,
        CacheReport,
    ) {
        let Some(loaded) = &self.loaded else {
            return (
                Err(BuildError::Program(self.diagnostics.clone())),
                CacheReport::default(),
            );
        };
        let cache = CacheBuild::begin(&self.db, &self.root, context);
        let result = self.build_loaded(loaded, request, cache.source());
        let report = cache.finish(&self.db, result.is_ok());
        (result, report)
    }

    fn build_loaded(
        &self,
        loaded: &LoadedProject,
        request: DiskBuild<'_>,
        source: &dyn BodySource,
    ) -> Result<(BuiltProject, Vec<Diagnostic>), BuildError> {
        let DiskBuild {
            target,
            profile,
            target_in_path,
            emit,
            toolchain,
            keep_for_run,
        } = request;
        let (mut diagnostics, program) = self.analyze(loaded, source);
        if diagnostics.iter().any(Diagnostic::is_error) {
            return Err(BuildError::Program(diagnostics));
        }
        let (message, artifact) = match (loaded.manifest.kind, emit) {
            (ProjectKind::Lib, _) => (
                Some("building library projects is not supported until M3.14"),
                None,
            ),
            (_, Some(Emit::Clif)) => (
                Some("emitting Cranelift IR is not supported until M1.17"),
                None,
            ),
            (_, Some(Emit::Object)) => (None, Some(Artifact::Object)),
            (_, Some(Emit::Mir)) => (None, Some(Artifact::Mir)),
            (_, None) => (None, None),
        };
        if let Some(message) = message {
            diagnostics.push(Diagnostic::error(
                codes::MR0508,
                message,
                Label::unlabeled(loaded.manifest.name_span),
            ));
            return Err(BuildError::Program(diagnostics));
        }
        let program = program.ok_or(BuildError::Internal(
            mora_codegen::CodegenError::NoEntryPoint,
        ))?;
        let profile = profile.defaults().with_manifest(&loaded.manifest);
        let bytes = match Cranelift.object(&program, target, &profile.settings) {
            Ok(bytes) => bytes,
            Err(error) => return Err(BuildError::from_codegen(diagnostics, error)),
        };
        let name = &loaded.manifest.name;
        let target_name = target_in_path.then_some(target.name.as_str());
        let layout = Layout::prepare(&self.root, profile.name, target_name)?;
        let work = layout.work_dir()?;
        link_object(
            name,
            target,
            profile.runtime,
            toolchain,
            work.path(),
            &bytes,
        )?;
        if artifact == Some(Artifact::Mir) {
            let mut text = String::new();
            for function in program.functions() {
                if !text.is_empty() {
                    text.push('\n');
                }
                mora_mir::write_body_in(&mut text, program.db(), function.key.file, function.body);
            }
            let path = work.path().join(Artifact::Mir.file_name(name));
            fs::write(&path, text).map_err(|source| BuildError::Write { path, source })?;
        }
        let built = layout.publish(work, name, target.object_format, artifact, keep_for_run)?;
        Ok((built, diagnostics))
    }

    fn analysis(&self) -> (Vec<Diagnostic>, Option<Program<'_>>) {
        self.loaded.as_ref().map_or_else(
            || (self.diagnostics.clone(), None),
            |loaded| self.analyze(loaded, &MirSource),
        )
    }

    fn analyze<'a>(
        &'a self,
        loaded: &LoadedProject,
        source: &'a dyn BodySource,
    ) -> (Vec<Diagnostic>, Option<Program<'a>>) {
        analyze_loaded(
            &self.db,
            loaded.project,
            self.diagnostics.clone(),
            Some(&loaded.manifest),
            source,
        )
    }
}

#[cfg(unix)]
fn production_context() -> Result<CacheContext, String> {
    CacheContext::production().map_err(|error| {
        format!(
            "cache identity unavailable ({})",
            mora_diag::terminal_text(&error.to_string())
        )
    })
}

#[cfg(windows)]
fn production_context() -> Result<CacheContext, String> {
    Err("not available on this platform".to_owned())
}

/// Checks an already loaded project, including the entry point for an
/// explicit manifest. An undirected case may describe a partial source file.
pub fn check_loaded(
    db: &Database,
    loaded: crate::Loaded,
    manifest: Option<&Manifest>,
) -> Vec<Diagnostic> {
    analyze_loaded(db, loaded.project, loaded.diagnostics, manifest, &MirSource).0
}

fn analyze_loaded<'db>(
    db: &'db Database,
    project: Project,
    mut diagnostics: Vec<Diagnostic>,
    manifest: Option<&Manifest>,
    source: &'db dyn BodySource,
) -> (Vec<Diagnostic>, Option<Program<'db>>) {
    let (checked, program) = analyze(db, project, source);
    diagnostics.extend(checked);
    if let Some(manifest) = manifest
        && program.is_none()
        && manifest.kind == ProjectKind::App
        && !diagnostics.iter().any(Diagnostic::is_error)
    {
        diagnostics.push(
            Diagnostic::error(
                codes::MR0511,
                "the application has no entry point",
                Label::unlabeled(manifest.entry_span.unwrap_or(manifest.name_span)),
            )
            .with_note("add a `Main` function or top-level statements in the entry file"),
        );
    }
    (diagnostics, program)
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
