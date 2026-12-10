//! The driver session shared by project commands (§17.1).

use std::fs;
use std::path::{Path, PathBuf};

use mora_codegen::{Backend, Cranelift, MirSource, Program};
use mora_diag::{Diagnostic, Label, Sources, codes};
use mora_link::Toolchain;
use mora_pkg::Manifest;
use mora_span::{Project, ProjectKind};
use mora_target::Target;

use crate::compile::{analyze, check_project_name, link_object};
use crate::layout::{Launch, kept_under};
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

/// The target a build is for and where its outputs go (§17.3).
#[derive(Clone, Copy, Debug)]
pub enum TargetChoice<'a> {
    /// The machine's own target, with outputs in `target/<profile>/`.
    Host(&'a Target),
    /// A target the user named, with outputs in `target/<target-name>/<profile>/`.
    Explicit(&'a Target),
}

/// What a build did: its result, and the work folders its clean-up kept
/// because they hold the artifact an earlier build replaced (§17.3). A build
/// that stops on a program error names them too, from a scan that changes
/// nothing; one refused for its project name names none.
#[derive(Debug)]
pub struct BuildReport {
    pub result: Result<(BuiltProject, Vec<Diagnostic>), BuildError>,
    pub kept_backups: Vec<PathBuf>,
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

impl Session {
    /// Opens a project and registers its manifest and sources for analysis.
    /// Rejected input is kept as diagnostics for the command to report.
    pub fn open(root: &Path) -> Result<Self, ProjectIoError> {
        let mut session = Self {
            root: root.to_owned(),
            db: Database::new(),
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

    /// Generates and links the checked project and publishes complete outputs.
    pub fn build(
        &self,
        target: TargetChoice<'_>,
        profile: ProfileName,
        emit: Option<Emit>,
        toolchain: &Toolchain,
    ) -> BuildReport {
        self.build_as(target, profile, emit, toolchain, Launch::Published)
    }

    /// Builds like [`Session::build`] and keeps a copy of the executable for
    /// the run that follows (§17.3).
    pub fn build_for_run(
        &self,
        target: TargetChoice<'_>,
        profile: ProfileName,
        emit: Option<Emit>,
        toolchain: &Toolchain,
    ) -> BuildReport {
        self.build_as(target, profile, emit, toolchain, Launch::Copy)
    }

    fn build_as(
        &self,
        target: TargetChoice<'_>,
        profile: ProfileName,
        emit: Option<Emit>,
        toolchain: &Toolchain,
        launch: Launch,
    ) -> BuildReport {
        let mut kept_backups = Vec::new();
        let result = self.build_into(target, profile, emit, toolchain, launch, &mut kept_backups);
        BuildReport {
            result,
            kept_backups,
        }
    }

    /// The body of [`Session::build_as`], which fills `kept_backups` as soon
    /// as the clean-up has run, or when a program error stops the build
    /// before it, so a later failure still reports them.
    fn build_into(
        &self,
        target: TargetChoice<'_>,
        profile: ProfileName,
        emit: Option<Emit>,
        toolchain: &Toolchain,
        launch: Launch,
        kept_backups: &mut Vec<PathBuf>,
    ) -> Result<(BuiltProject, Vec<Diagnostic>), BuildError> {
        let (target, target_name) = match target {
            TargetChoice::Host(target) => (target, None),
            TargetChoice::Explicit(target) => (target, Some(target.name.as_str())),
        };
        let Some(loaded) = &self.loaded else {
            return Err(self.program_error(self.diagnostics.clone(), kept_backups));
        };
        // The name becomes file names under the output folders, so it is
        // checked before any of them is prepared.
        check_project_name(&loaded.manifest.name)?;
        let (mut diagnostics, program) = self.analyze(loaded);
        if diagnostics.iter().any(Diagnostic::is_error) {
            return Err(self.program_error(diagnostics, kept_backups));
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
            return Err(self.program_error(diagnostics, kept_backups));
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
        let layout = Layout::prepare(&self.root, profile.name, target_name)?;
        kept_backups.extend_from_slice(layout.kept_backups());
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
        let built = layout.publish_as(work, name, target.object_format, artifact, launch)?;
        Ok((built, diagnostics))
    }

    /// A program error, which stops the build before its layout is prepared:
    /// the work folders kept for a backup are still named, from a scan that
    /// changes nothing (§17.3).
    fn program_error(
        &self,
        diagnostics: Vec<Diagnostic>,
        kept_backups: &mut Vec<PathBuf>,
    ) -> BuildError {
        *kept_backups = kept_under(&self.root);
        BuildError::Program(diagnostics)
    }

    fn analysis(&self) -> (Vec<Diagnostic>, Option<Program<'_>>) {
        self.loaded.as_ref().map_or_else(
            || (self.diagnostics.clone(), None),
            |loaded| self.analyze(loaded),
        )
    }

    fn analyze(&self, loaded: &LoadedProject) -> (Vec<Diagnostic>, Option<Program<'_>>) {
        analyze_loaded(
            &self.db,
            loaded.project,
            self.diagnostics.clone(),
            Some(&loaded.manifest),
        )
    }
}

/// Checks an already loaded project, including the entry point for an
/// explicit manifest. An undirected case may describe a partial source file.
pub fn check_loaded(
    db: &Database,
    loaded: crate::Loaded,
    manifest: Option<&Manifest>,
) -> Vec<Diagnostic> {
    analyze_loaded(db, loaded.project, loaded.diagnostics, manifest).0
}

fn analyze_loaded<'db>(
    db: &'db Database,
    project: Project,
    mut diagnostics: Vec<Diagnostic>,
    manifest: Option<&Manifest>,
) -> (Vec<Diagnostic>, Option<Program<'db>>) {
    let (checked, program) = analyze(db, project, &MirSource);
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
mod tests;
