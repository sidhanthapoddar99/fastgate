//! Everything fastgate knows about Go: the `go test` runner, which reads the cases and their results
//! from Go's JSON stream, when Go's saved results may answer, the build cache it uses and its
//! trimpath choice. The CLI registers [`Go`] with the run.

pub mod cache;
mod goflags;
mod pass;
mod runner;
mod trust;
mod wide;

use cache::Source;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{Ask, Language, PassInputs};
use fastgate_run::machine::Share;
use fastgate_workspace::config::{Run, RunKind};
use runner::GoRunner;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A folder of the project in fastgate's home, made when first asked for.
pub type Folder<'a> = &'a (dyn Fn() -> fastgate_diag::Result<PathBuf> + Sync);

/// The Go language, registered by the CLI with the folders of the run's project.
pub struct Go<'a> {
    shared_cache: Folder<'a>,
    /// Where Go links test programs.
    temp: Folder<'a>,
    fresh: bool,
}

impl<'a> Go<'a> {
    /// `fresh` is for a run that reuses nothing, so not a build that Go cannot tell is stale.
    pub fn new(shared_cache: Folder<'a>, temp: Folder<'a>, fresh: bool) -> Self {
        Self {
            shared_cache,
            temp,
            fresh,
        }
    }
}

impl Language for Go<'_> {
    fn runs(&self, run: &Run) -> bool {
        matches!(run.kind, RunKind::Go(_))
    }

    fn runner<'a>(&'a self, run: &'a Run, _schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        GoRunner::of(&run.kind, self.shared_cache, self.fresh)
            .map(|runner| Box::new(runner) as Box<dyn Runner + 'a>)
    }

    fn prepare_env(
        &self,
        run: &Run,
        _share: &dyn Share,
        _queue_job: bool,
        env: &mut BTreeMap<String, String>,
    ) -> fastgate_diag::Result<()> {
        Source::of(&run.env).apply(env, self.shared_cache)?;
        cache::temp::apply(&run.env, env, self.temp)
    }

    fn inherited_env(&self) -> &'static [&'static str] {
        // The Go toolchain is found through it.
        &["GOROOT"]
    }

    /// The variables that `prepare_env` sets name folders of the project in fastgate's home, where
    /// its passes are too, so no pass sees another value.
    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        _env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        self.runs(run).then(|| pass::inputs(root, run, ask))
    }
}
