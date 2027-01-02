//! Makes what the recipes behind some targets must make again, inside the grant that the targets
//! run under.

mod folders;

use super::run::{fault, run_dir, worker_unit};
use crate::frame::spec::Failure;
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::RECIPE_UNKEPT;
use fastgate_exec::process::capture::Session;
use fastgate_queue::Lease;
use fastgate_run::process::redact::Redactor;
use fastgate_run::recipes::{Blocked, Blocks, Making, Moment, Share, Tells, Told, awaited, ready};
use fastgate_run::session::StepReport;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::collections::{BTreeMap, BTreeSet};

/// Where the blocks run, and for which run.
pub(in crate::commands) struct Kitchen<'a> {
    pub(in crate::commands) retryable: bool,
    pub(in crate::commands) loaded: &'a Loaded,
    pub(in crate::commands) home: &'a Home,
    pub(in crate::commands) project: &'a ProjectId,
    pub(in crate::commands) lease: &'a Lease,
    /// Where each block's log goes, or `None` for a folder of its own.
    pub(in crate::commands) dir: Option<&'a Folder>,
    pub(in crate::commands) redactor: &'a Redactor,
    /// Whether the run reuses nothing, so each block runs once more.
    pub(in crate::commands) fresh: bool,
    pub(in crate::commands) stopped: &'a (dyn Fn() -> bool + Sync),
    /// Threads available to the recipes.
    pub(in crate::commands) threads: u32,
}

/// The blocks that must run, each with the reason, and the look that found them.
#[derive(Default)]
pub(in crate::commands) struct Due {
    blocks: BTreeMap<String, String>,
    moment: Moment,
}

impl Due {
    pub(in crate::commands) fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub(in crate::commands) fn count(&self) -> usize {
        self.blocks.len()
    }

    /// The share requested by the blocks that can start before any block finishes.
    pub(in crate::commands) fn initial(&self, loaded: &Loaded, limit: u32) -> u32 {
        let open = |name: &String| self.blocks.contains_key(name);
        let names = self
            .blocks
            .keys()
            .filter(|name| ready(&loaded.config.recipes, name, open));
        self.moment.demand(names, limit as usize) as u32
    }

    /// The blocks that must end before each of `targets` of the project starts, for those that wait
    /// for any.
    pub(in crate::commands) fn awaited<'t>(
        &self,
        loaded: &Loaded,
        targets: impl IntoIterator<Item = &'t str>,
    ) -> BTreeMap<String, BTreeSet<String>> {
        awaited(loaded, (&self.blocks, &self.moment), targets)
    }
}

/// What became of the blocks behind some targets.
#[derive(Default)]
pub(in crate::commands) struct Made {
    pub(in crate::commands) steps: Vec<StepReport>,
    /// What keeps a target from running, by its name.
    pub(in crate::commands) blocked: BTreeMap<String, Blocked>,
    /// The files that the blocks behind each target made.
    pub(in crate::commands) files: BTreeMap<String, BTreeSet<String>>,
}

impl Kitchen<'_> {
    /// Runs the blocks behind `targets` that must run, and says how each ended. Nothing starts
    /// when what they made still stands.
    pub(in crate::commands) fn make<'t>(
        &self,
        targets: impl IntoIterator<Item = &'t str>,
        tells: Tells<'_>,
    ) -> Result<Made, Failure> {
        self.make_watching(targets, tells, None)
    }

    /// As [`Self::make`], passing `watch` around each block's commands when auditing reads.
    pub(in crate::commands) fn make_watching<'t>(
        &self,
        targets: impl IntoIterator<Item = &'t str>,
        tells: Tells<'_>,
        watch: Option<&mut dyn FnMut(bool)>,
    ) -> Result<Made, Failure> {
        let targets = self.behind(targets);
        if targets.is_empty() {
            return Ok(Made::default());
        }
        self.with_blocks(|blocks| {
            let mut due = self.due(blocks, &targets);
            let steps = self.run_watching(blocks, &mut due, tells, watch, None)?;
            let blocked = targets.iter().filter_map(|target| {
                let blocked = blocks.blocked(target, &due.moment)?;
                Some(((*target).to_owned(), blocked))
            });
            Ok(Made {
                blocked: blocked.collect(),
                files: targets
                    .iter()
                    .map(|target| {
                        let files = blocks.made_for(target, &due.moment);
                        ((*target).to_owned(), files)
                    })
                    .collect(),
                steps,
            })
        })
    }

    /// The blocks behind `targets` that must run. Nothing starts.
    pub(in crate::commands) fn look<'t>(
        &self,
        targets: impl IntoIterator<Item = &'t str>,
    ) -> Result<Due, Failure> {
        let targets = self.behind(targets);
        if targets.is_empty() {
            return Ok(Due::default());
        }
        self.with_blocks(|blocks| Ok(self.due(blocks, &targets)))
    }

    /// Runs the blocks that a look found, and says how each ended.
    pub(in crate::commands) fn cook(
        &self,
        mut due: Due,
        tells: Tells<'_>,
        share: Option<Share<'_>>,
    ) -> Result<Vec<StepReport>, Failure> {
        self.with_blocks(|blocks| self.run_watching(blocks, &mut due, tells, None, share))
    }

    /// Those of `targets` that name a block.
    fn behind<'t>(&self, targets: impl IntoIterator<Item = &'t str>) -> Vec<&'t str> {
        let recipes = &self.loaded.config.recipes;
        let targets = targets.into_iter();
        targets
            .filter(|target| !recipes.of(target).is_empty())
            .collect()
    }

    fn due(&self, blocks: &Blocks<'_>, targets: &[&str]) -> Due {
        let moment = Moment::default();
        Due {
            blocks: blocks.due(targets.iter().copied(), (self.fresh, &moment)),
            moment,
        }
    }

    fn with_blocks<T>(
        &self,
        work: impl FnOnce(&Blocks<'_>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let _span = fastgate_base::trace::span("recipes");
        let running = crate::languages::Running {
            shared: None,
            fresh: self.fresh,
            only_go_source: false,
            funding: None,
            lease: self.lease,
            teller: None,
        };
        let project = (self.loaded, self.home, self.project);
        crate::languages::of_project(project, Some(running), |languages| {
            let store = (self.home, self.project);
            let blocks = Blocks::open(self.loaded, store, languages)
                .ok_or_else(|| fault("fastgate's home cannot keep what the recipes made"))?;
            work(&blocks)
        })
    }

    fn run_watching(
        &self,
        blocks: &Blocks<'_>,
        due: &mut Due,
        tells: Tells<'_>,
        watch: Option<&mut dyn FnMut(bool)>,
        share: Option<Share<'_>>,
    ) -> Result<Vec<StepReport>, Failure> {
        if due.is_empty() {
            return Ok(Vec::new());
        }
        let parent = worker_unit(self.lease)?;
        let register = |path: &std::path::Path| {
            let registered = self.lease.register_scratch(path);
            registered.map_err(|fault| fault.cause)
        };
        let session = Session::under(parent.as_ref(), register)
            .map_err(|why| fault(format!("no recipe could start: {why:?}")))?;
        let own = match self.dir {
            Some(_) => None,
            None => Some(run_dir(
                self.home,
                self.project,
                RunId::generate().as_str(),
            )?),
        };
        let dir = self.dir.or(own.as_ref()).expect("one of the two");
        let check = self.lease.work_check_telling(|| (self.stopped)(), |_| {});
        let making = Making {
            folders: self
                .retryable
                .then_some(self as &dyn fastgate_run::recipes::folder::Folders),
            session: &session,
            check: &check,
            cleanup_check: &self.lease.work_check(),
            dir,
            redactor: self.redactor,
            env: &|threads| self.lease.env_on(threads),
            width: self.threads as usize,
            fresh: self.fresh,
            stopped: self.stopped,
        };
        blocks
            .make(&due.blocks, &making, (tells, &mut due.moment), watch, share)
            .map_err(fault)
    }
}

/// Each recipe behind `targets` that runs every time, and why nothing of it can be kept.
pub(super) fn always<'t>(
    loaded: &Loaded,
    targets: impl IntoIterator<Item = &'t str>,
) -> Vec<String> {
    let recipes = &loaded.config.recipes;
    let needed = recipes.needed(targets).into_iter();
    // FG6048 tells of each one without `writes`, wherever the config is read.
    let needed = needed.filter(|name| !recipes.blocks[*name].makes_unknown());
    let told = needed.filter_map(|name| Some((name, recipes.blocks[name].always()?)));
    told.map(|(name, why)| format!("the recipe `{name}` runs each time a check needs it: {why}"))
        .collect()
}

/// A warning for each recipe of `steps` that ended well and of which nothing could be written down.
pub(in crate::commands) fn unkept(steps: &[StepReport]) -> impl Iterator<Item = Diagnostic> {
    steps.iter().filter_map(|step| {
        let (name, why) = (&step.name, step.unkept.as_ref()?);
        let text = format!(
            "the record of the recipe `{name}` could not be kept: {why}. So the recipe may run \
             again though nothing that it reads has changed"
        );
        let warning = Diagnostic::warning(&RECIPE_UNKEPT, text);
        Some(warning.about(format!("recipe {name}")))
    })
}

/// What a person sees of a block: `None` for its start, else whether it ended well. One that did not
/// run shows nothing.
pub(super) fn shown(told: Told) -> Option<Option<bool>> {
    match told {
        Told::Starts => Some(None),
        Told::Ends { good } => Some(Some(good)),
        Told::Stays => None,
    }
}
