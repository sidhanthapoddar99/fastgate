//! Verify the input set and its identities before publishing the selected check's verdict.

use super::pick::Pick;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_git::Repo;
use fastgate_lint::inputs::{receipt::FileReceipts, snapshot::Snapshot};
use fastgate_lint::run::{CommandBaseline, PublicationInputs};
use std::collections::BTreeMap;

pub(super) struct Observation {
    before: CommandBaseline,
    pub(super) cache_paths: BTreeMap<String, fastgate_lint::run::CacheWatch>,
    pub(super) ignores: Option<String>,
    pub(super) receipts: FileReceipts,
    pub(super) cache_records: std::cell::RefCell<Vec<super::cache::Pending>>,
    pub(super) fifo: std::cell::Cell<super::fifo::FifoProof>,
    pub(super) defer_warm: std::cell::Cell<bool>,
    pub(super) fresh_work: std::cell::Cell<bool>,
    pub(super) history: std::cell::RefCell<Option<super::history::Pending>>,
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
        let mut cache_paths = BTreeMap::new();
        if has_jobs {
            names.extend(pick.files.iter().chain(&pick.tracked).cloned());
            names.extend(pick.outside_paths(repo));
            let exclude = repo.common_dir()?.join("info/exclude");
            names.insert(exclude.display().to_string());
            let mut publication = PublicationInputs::new(&loaded.root, &pick.files);
            for job in pick.jobs(loaded) {
                let declared = super::cache::declared(loaded, &job.unit.name);
                let (watch, cache) = publication.watch(job.unit, declared)?;
                if let Some(cache) = cache {
                    cache_paths.insert(job.unit.name.clone(), cache);
                }
                names.extend(watch.iter().cloned());
                units.insert(job.unit.name.clone(), watch);
            }
        }
        let ignores = (!cache_paths.is_empty())
            .then(|| super::cache::ignore_key(repo))
            .flatten()
            .map(|(key, paths)| {
                names.extend(paths.iter().map(|path| path.to_string_lossy().into_owned()));
                key
            });
        let identities = Snapshot::take(&loaded.root, &names).map_err(drift)?;
        let before = CommandBaseline { identities, units };
        Ok(Self {
            before,
            cache_paths,
            ignores,
            receipts: FileReceipts::default(),
            cache_records: Default::default(),
            fifo: Default::default(),
            defer_warm: Default::default(),
            fresh_work: Default::default(),
            history: Default::default(),
        })
    }

    pub(super) fn finish(self) -> Result<super::worker::report::Evidence, Failure> {
        let live = self
            .receipts
            .finish()
            .map_err(|_| drift("native input receipts could not be completed"))?;
        Ok(super::worker::report::Evidence {
            live,
            cache: self.cache_records.into_inner(),
            fifo: self.fifo.into_inner(),
            defer_warm: self.defer_warm.into_inner(),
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
        let mut binding = pick.binding(loaded, &self.before, reference)?;
        if let Some(key) = &self.ignores {
            binding.push_str(key);
        }
        Ok(binding)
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
            || after.cache_paths != self.cache_paths
            || after.ignores != self.ignores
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
