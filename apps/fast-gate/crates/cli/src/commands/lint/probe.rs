//! Verify the input set and its identities before publishing the selected check's verdict.

use super::pick::Pick;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_git::Repo;
use fast_gate_lint::inputs::snapshot::Snapshot;
use std::collections::BTreeSet;

pub(super) struct Observation {
    names: BTreeSet<String>,
    before: Snapshot,
}

impl Observation {
    pub(super) fn take(
        loaded: &Loaded,
        repo: &Repo,
        pick: &Pick,
        has_jobs: bool,
    ) -> Result<Self, Failure> {
        let mut names = pick.configuration.clone();
        if has_jobs {
            names.extend(pick.files.iter().chain(&pick.tracked).cloned());
            names.extend(pick.outside_paths(repo));
            let exclude = repo.common_dir()?.join("info/exclude");
            names.insert(exclude.display().to_string());
        }
        let before = Snapshot::take(&loaded.root, &names).map_err(drift)?;
        Ok(Self { names, before })
    }

    pub(super) fn confirm(
        self,
        m: &ArgMatches,
        reference: &str,
        seal: &str,
    ) -> Result<(), Failure> {
        let (loaded, _, current) = super::load_pick(m, reference, &mut None)
            .map_err(|_| drift("the lint plan could not be verified after checking"))?;
        if current.seal(&loaded)? != seal {
            return Err(drift(
                "the changed files or config changed while lint was running",
            ));
        }
        let after = Snapshot::take(&loaded.root, &self.names).map_err(drift)?;
        let changed = after.changed_since(&self.before);
        if !changed.is_empty() {
            return Err(drift(format!(
                "{} observed lint input(s) changed while lint was running",
                changed.len()
            )));
        }
        Ok(())
    }
}

pub(super) fn drift(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::INPUT_CHANGED, why).into()
}
