//! Verify the input set and its identities before publishing the selected check's verdict.

use super::pick::Pick;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_lint::inputs::{receipt::FileReceipts, snapshot::Snapshot};
use fastgate_lint::run::{CommandBaseline, PublicationInputs};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
#[cfg(target_os = "linux")]
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

pub(super) struct Observation {
    before: CommandBaseline,
    pub(super) receipts: FileReceipts,
    #[cfg(target_os = "linux")]
    pub(super) fresh_work: Cell<bool>,
    #[cfg(target_os = "linux")]
    pub(super) history: RefCell<Option<super::history::Pending>>,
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
            let mut publication = PublicationInputs::new(&loaded.root, &pick.files);
            for job in pick.jobs(loaded) {
                let watch = publication.watch(job.unit)?;
                names.extend(watch.iter().cloned());
                units.insert(job.unit.name.clone(), watch);
            }
        }
        let identities = Snapshot::take(&loaded.root, &names).map_err(drift)?;
        let before = CommandBaseline { identities, units };
        Ok(Self {
            before,
            receipts: Default::default(),
            #[cfg(target_os = "linux")]
            fresh_work: Default::default(),
            #[cfg(target_os = "linux")]
            history: Default::default(),
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn finish(self) -> Result<super::worker::report::Evidence, Failure> {
        let live = self
            .receipts
            .finish()
            .map_err(|_| drift("native input receipts could not be completed"))?;
        Ok(super::worker::report::Evidence {
            live,
            #[cfg(target_os = "linux")]
            fresh_work: self.fresh_work.into_inner(),
        })
    }

    pub(super) fn baseline(&self) -> &CommandBaseline {
        &self.before
    }

    pub(super) fn binding(
        &self,
        loaded: &Loaded,
        pick: &Pick,
        reference: &str,
    ) -> Result<String, Failure> {
        pick.binding(loaded, &self.before, reference)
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
        self.confirm_pick(loaded, pick, &current_config, &repo, &current, has_jobs)
    }

    pub(super) fn confirm_pick(
        &self,
        loaded: &Loaded,
        pick: &Pick,
        current_config: &Loaded,
        repo: &Repo,
        current: &Pick,
        has_jobs: bool,
    ) -> Result<(), Failure> {
        let kind = pick.kind;
        let after = Self::take(current_config, repo, current, has_jobs).map_err(|_| {
            drift(format!(
                "the {} input baseline could not be verified after checking",
                kind.name()
            ))
        })?;
        if current != pick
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
