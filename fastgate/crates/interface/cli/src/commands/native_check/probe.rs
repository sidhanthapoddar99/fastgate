//! Verify the input set and its identities before publishing the selected check's verdict.

use super::pick::Pick;
use crate::frame::spec::Failure;
use crate::selection::unseen::{Seen, Sight};
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_lint::inputs::{receipt::FileReceipts, snapshot::Snapshot};
use fastgate_lint::run::{CommandBaseline, PublicationInputs};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

/// The most threads one look at the units' inputs takes.
const LOOK_THREADS: usize = 8;

pub(super) struct Observation {
    before: CommandBaseline,
    pub(super) receipts: FileReceipts,
    pub(super) fresh_work: Cell<bool>,
    pub(super) history: RefCell<Option<super::history::Pending>>,
    /// Whether the worker looked at everything again after its checks, for this same plan.
    pub(super) confirmed: Cell<bool>,
    /// What a lone check's selection found out about the files that Git does not list.
    pub(super) seen: Option<Seen>,
}

impl Observation {
    pub(super) fn take(
        loaded: &Loaded,
        repo: &Repo,
        pick: &Pick,
        has_jobs: bool,
    ) -> Result<Self, Failure> {
        let mut names = pick.configuration.clone();
        let (mut units, mut configs) = (BTreeMap::new(), BTreeMap::new());
        if has_jobs {
            names.extend(pick.files.iter().chain(&pick.tracked).cloned());
            names.extend(pick.outside_paths(repo));
            let exclude = repo.common_dir()?.join("info/exclude");
            names.insert(exclude.display().to_string());
            // The units' looks are independent, so they share the threads of the machine.
            let publication = PublicationInputs::new(&loaded.root, &pick.files);
            let jobs = pick.jobs(loaded);
            let width = std::thread::available_parallelism().map_or(1, usize::from);
            let watched = fastgate_base::parallel::ordered(&jobs, width.min(LOOK_THREADS), |job| {
                publication.watch(job.unit)
            });
            for (job, watched) in jobs.iter().zip(watched) {
                let (watch, read) = watched.ok_or_else(|| -> Failure {
                    let why = format!("the look at the inputs of {} panicked", job.unit.name);
                    Diagnostic::error(&fastgate_diag::codes::cli::INTERNAL, why).into()
                })??;
                names.extend(watch.iter().cloned());
                units.insert(job.unit.name.clone(), watch);
                configs.insert(job.unit.name.clone(), read);
            }
        }
        let identities = Snapshot::take(&loaded.root, &names).map_err(drift)?;
        let before = CommandBaseline {
            identities,
            units,
            configs,
        };
        Ok(Self {
            before,
            receipts: Default::default(),
            fresh_work: Default::default(),
            history: Default::default(),
            confirmed: Default::default(),
            seen: None,
        })
    }

    /// What the units rest on, as it was before they ran, and what they proved.
    pub(super) fn finish(
        self,
    ) -> Result<(CommandBaseline, super::worker::report::Evidence), Failure> {
        let live = self
            .receipts
            .finish()
            .map_err(|_| drift("native input receipts could not be completed"))?;
        let evidence = super::worker::report::Evidence {
            live,
            fresh_work: self.fresh_work.into_inner(),
        };
        Ok((self.before, evidence))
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

    /// Fails when a lone check would select or rest on something else now than when it began.
    pub(super) fn confirm(
        &self,
        m: &ArgMatches,
        reference: &str,
        loaded: &Loaded,
        pick: &Pick,
        has_jobs: bool,
    ) -> Result<(), Failure> {
        let kind = pick.kind;
        let sight = Sight::Save(self.seen.as_ref());
        let (current_config, repo, current, _) =
            super::load_pick(kind, m, (reference, sight), &mut None, None).map_err(|_| {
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

pub(in crate::commands) fn drift(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::INPUT_CHANGED, why).into()
}
