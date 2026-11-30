//! Verify the input set and its identities before publishing the selected check's verdict.

use super::pick::Pick;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_git::Repo;
use fast_gate_lint::inputs::snapshot::Snapshot;
use fast_gate_lint::run::CommandBaseline;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(super) struct Observation {
    before: CommandBaseline,
}

impl Observation {
    pub(super) fn take(
        loaded: &Loaded,
        repo: &Repo,
        pick: &Pick,
        has_jobs: bool,
    ) -> Result<Self, Failure> {
        let mut names = pick.configuration.clone();
        let mut units = BTreeMap::new();
        if has_jobs {
            names.extend(pick.files.iter().chain(&pick.tracked).cloned());
            names.extend(pick.outside_paths(repo));
            let exclude = repo.common_dir()?.join("info/exclude");
            names.insert(exclude.display().to_string());
            for job in pick.jobs(loaded) {
                let watch =
                    fast_gate_lint::run::publication_inputs(job.unit, &loaded.root, &pick.files)?;
                names.extend(watch.iter().cloned());
                units.insert(job.unit.name.clone(), watch);
            }
        }
        let identities = Snapshot::take(&loaded.root, &names).map_err(drift)?;
        let before = CommandBaseline { identities, units };
        Ok(Self { before })
    }

    pub(super) fn baseline(&self) -> &CommandBaseline {
        &self.before
    }

    pub(super) fn seal(&self, loaded: &Loaded, pick: &Pick) -> Result<String, Failure> {
        let plan = pick.seal(loaded)?;
        let bytes = serde_json::to_vec(&self.before)
            .map_err(|_| drift("could not seal lint input identities"))?;
        Ok(format!("{plan}:{:x}", Sha256::digest(bytes)))
    }

    pub(super) fn confirm(
        m: &ArgMatches,
        reference: &str,
        seal: &str,
        has_jobs: bool,
    ) -> Result<(), Failure> {
        let (loaded, repo, current) = super::load_pick(m, reference, &mut None)
            .map_err(|_| drift("the lint plan could not be verified after checking"))?;
        let after = Self::take(&loaded, &repo, &current, has_jobs)
            .map_err(|_| drift("the lint input baseline could not be verified after checking"))?;
        if after.seal(&loaded, &current)? != seal {
            return Err(drift(
                "the changed files, configuration or native input baseline changed while lint was running",
            ));
        }
        Ok(())
    }
}

pub(super) fn drift(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::INPUT_CHANGED, why).into()
}
