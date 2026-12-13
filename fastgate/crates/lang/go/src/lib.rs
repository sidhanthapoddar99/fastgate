//! Everything fastgate knows about Go: the `go test` runner, which lists top-level cases and
//! reconciles Go's JSON stream against that list, the build cache it uses and its trimpath
//! choice. The CLI registers [`Go`] with the run.

pub mod cache;
mod inventory;
mod runner;

use cache::Source;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::Language;
use fastgate_run::machine::Share;
use fastgate_workspace::config::{Run, RunKind};
use runner::GoRunner;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The project's shared Go build cache in fastgate's home, made when first asked for.
pub type SharedCache<'a> = &'a (dyn Fn() -> fastgate_diag::Result<PathBuf> + Sync);

/// The Go language, registered by the CLI with the shared build cache of the run's project.
pub struct Go<'a> {
    shared_cache: SharedCache<'a>,
    fresh: bool,
}

impl<'a> Go<'a> {
    /// `fresh` is for a run that reuses nothing, so not a build that Go cannot tell is stale.
    pub fn new(shared_cache: SharedCache<'a>, fresh: bool) -> Self {
        Self {
            shared_cache,
            fresh,
        }
    }
}

impl Language for Go<'_> {
    fn runs(&self, run: &Run) -> bool {
        matches!(run.kind, RunKind::Go(_))
    }

    fn runner<'a>(&'a self, run: &'a Run, _schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        GoRunner::of(&run.kind, self.fresh).map(|runner| Box::new(runner) as Box<dyn Runner + 'a>)
    }

    fn prepare_env(
        &self,
        run: &Run,
        _share: &dyn Share,
        _queue_job: bool,
        env: &mut BTreeMap<String, String>,
    ) -> fastgate_diag::Result<()> {
        Source::of(&run.env).apply(env, self.shared_cache)
    }

    fn inherited_env(&self) -> &'static [&'static str] {
        // The Go toolchain is found through it.
        &["GOROOT"]
    }
}
