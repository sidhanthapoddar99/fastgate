//! Verify the input set and its identities before publishing the selected check's verdict.

use super::pick::Pick;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_git::Repo;
use fast_gate_lint::inputs::{
    receipt::{FileReceipt, FileReceipts},
    snapshot::Snapshot,
};
use fast_gate_lint::run::CommandBaseline;
use std::collections::BTreeMap;

pub(super) struct Observation {
    before: CommandBaseline,
    pub(super) receipts: FileReceipts,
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
        Ok(Self {
            before,
            receipts: FileReceipts::default(),
        })
    }

    pub(super) fn finish(self) -> Result<FileReceipt, Failure> {
        self.receipts
            .finish()
            .map_err(|_| drift("native input receipts could not be completed"))
    }

    pub(super) fn baseline(&self) -> &CommandBaseline {
        &self.before
    }

    pub(super) fn seal(
        &self,
        loaded: &Loaded,
        pick: &Pick,
        reference: &str,
    ) -> Result<String, Failure> {
        pick.seal(loaded, &self.before, reference)
    }

    pub(super) fn confirm(
        &self,
        m: &ArgMatches,
        reference: &str,
        loaded: &Loaded,
        pick: &Pick,
        has_jobs: bool,
    ) -> Result<(), Failure> {
        let kind = pick.kind;
        let (current_config, repo, current) = super::load_pick(kind, m, reference, &mut None)
            .map_err(|_| {
                drift(format!(
                    "the {} plan could not be verified after checking",
                    kind.name()
                ))
            })?;
        let after = Self::take(&current_config, &repo, &current, has_jobs).map_err(|_| {
            drift(format!(
                "the {} input baseline could not be verified after checking",
                kind.name()
            ))
        })?;
        if current != *pick
            || current_config.root != loaded.root
            || current_config.project != loaded.project
            || after.before != self.before
        {
            return Err(drift(format!(
                "the changed files, configuration or native input baseline changed while {} was running",
                kind.name()
            )));
        }
        Ok(())
    }
}

pub(super) fn drift(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::INPUT_CHANGED, why).into()
}
