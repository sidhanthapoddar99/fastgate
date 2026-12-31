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
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// The most threads one look at the units' inputs takes.
const LOOK_THREADS: usize = 8;

struct AfterRecipes {
    baseline: CommandBaseline,
    made: BTreeMap<String, BTreeSet<String>>,
    loose: HashSet<String>,
}

pub(super) struct Observation {
    pub(super) can_repeat: bool,
    pub(super) repeated: bool,
    before: CommandBaseline,
    before_loose: HashSet<String>,
    /// The same after the recipes behind the units ran, and the files that these made for each.
    again: OnceCell<AfterRecipes>,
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
        let (before, before_loose) = look((loaded, repo, pick), has_jobs, &BTreeSet::new(), None)?;
        Ok(Self {
            can_repeat: false,
            repeated: false,
            before,
            before_loose,
            again: OnceCell::new(),
            receipts: Default::default(),
            fresh_work: Default::default(),
            history: Default::default(),
            confirmed: Default::default(),
            seen: None,
        })
    }

    /// Looks again once the recipes behind the units `ran` or made the files `made`. Git may not list such
    /// a file, and a unit may read none that nobody looked at before it.
    pub(super) fn with_made(
        &self,
        checked: (&Loaded, &Repo, &Pick),
        (ran, made): (bool, BTreeMap<String, BTreeSet<String>>),
    ) -> Result<(), Failure> {
        let all: BTreeSet<_> = made.values().flatten().cloned().collect();
        if ran || !all.is_empty() {
            let (baseline, loose) = look(checked, true, &all, Some(&self.before_loose))?;
            let first = self
                .again
                .set(AfterRecipes {
                    baseline,
                    made,
                    loose,
                })
                .is_ok();
            assert!(first, "the recipes of one check run once");
        }
        Ok(())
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
        let after = self.again.into_inner().map(|after| after.baseline);
        Ok((after.unwrap_or(self.before), evidence))
    }

    /// The files that the recipes behind `unit` made.
    pub(super) fn made_for(&self, unit: &str) -> impl Iterator<Item = &String> {
        let made = self.again.get().and_then(|after| after.made.get(unit));
        made.into_iter().flatten()
    }

    pub(super) fn baseline(&self) -> &CommandBaseline {
        self.again
            .get()
            .map_or(&self.before, |after| &after.baseline)
    }

    pub(super) fn loose(&self) -> &HashSet<String> {
        self.again
            .get()
            .map_or(&self.before_loose, |after| &after.loose)
    }

    pub(super) fn binding(
        &self,
        loaded: &Loaded,
        pick: &Pick,
        reference: &str,
    ) -> Result<String, Failure> {
        pick.binding(loaded, &self.before, Some(&self.before_loose), reference)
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
        let made = self
            .again
            .get()
            .into_iter()
            .flat_map(|after| after.made.values());
        let made: BTreeSet<_> = made.flatten().cloned().collect();
        if current_config.root != loaded.root || current_config.project != loaded.project {
            return Err(drift(format!(
                "configuration changed while {} was running",
                kind.name()
            )));
        }
        if !current.same(pick, &made) {
            return Err(drift(format!(
                "the changed files changed while {} was running",
                kind.name()
            )));
        }
        let (after, _) = look(
            (&current_config, &repo, &current),
            has_jobs,
            &made,
            Some(self.loose()),
        )
        .map_err(|_| {
            drift(format!(
                "the {} input baseline could not be verified after checking",
                kind.name()
            ))
        })?;
        let loose =
            fastgate_lint::run::Loose::of(loaded, &pick.files, &pick.tracked, &pick.configuration)
                .with_cached(self.loose());
        if let Some(diff) = self.baseline().first_non_loose_diff(&after, &loose) {
            return Err(drift(format!(
                "{diff} changed while {} was running",
                kind.name()
            )));
        }
        Ok(())
    }
}

/// Every file that the units of `pick` rest on, with those that recipes `made` for them.
fn look(
    (loaded, repo, pick): (&Loaded, &Repo, &Pick),
    has_jobs: bool,
    made: &BTreeSet<String>,
    prior_loose: Option<&HashSet<String>>,
) -> Result<(CommandBaseline, HashSet<String>), Failure> {
    let mut names = pick.configuration.clone();
    let (mut units, mut configs) = (BTreeMap::new(), BTreeMap::new());
    let mut loose = HashSet::new();
    if has_jobs {
        names.extend(pick.files.iter().chain(&pick.tracked).cloned());
        names.extend(pick.outside_paths(repo));
        let exclude = repo.common_dir()?.join("info/exclude");
        names.insert(exclude.display().to_string());
        // The units' looks are independent, so they share the threads of the machine.
        let mut loose_ctx =
            fastgate_lint::run::Loose::of(loaded, &pick.files, &pick.tracked, &pick.configuration);
        if let Some(prior) = prior_loose {
            loose_ctx = loose_ctx.with_cached(prior);
        }
        let publication = PublicationInputs::new(&loaded.root, &pick.files).with_loose(loose_ctx);
        let jobs = pick.jobs(loaded);
        let width = fastgate_base::threads::own_or_one();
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
        loose = publication.into_loose();
    }
    names.extend(made.iter().cloned());
    let identities = Snapshot::take(&loaded.root, &names).map_err(drift)?;
    Ok((
        CommandBaseline {
            identities,
            units,
            configs,
        },
        loose,
    ))
}

pub(in crate::commands) fn drift(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::INPUT_CHANGED, why).into()
}
