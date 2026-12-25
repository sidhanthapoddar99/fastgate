//! Makes what the recipes behind some targets must make again, inside the grant that the targets
//! run under.

use super::run::{fault, run_dir, worker_unit};
use crate::frame::spec::Failure;
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_exec::process::capture::Session;
use fastgate_queue::Lease;
use fastgate_run::process::redact::Redactor;
use fastgate_run::recipes::{Blocked, Blocks, Making, Moment, Tells};
use fastgate_run::session::StepReport;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::collections::{BTreeMap, BTreeSet};

/// Where the blocks run, and for which run.
pub(in crate::commands) struct Kitchen<'a> {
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
        let recipes = &self.loaded.config.recipes;
        let mut targets: Vec<&str> = targets.into_iter().collect();
        targets.retain(|target| !recipes.of(target).is_empty());
        if targets.is_empty() {
            return Ok(Made::default());
        }
        let _span = fastgate_base::trace::span("recipes");
        let running = crate::languages::Running {
            shared: None,
            fresh: self.fresh,
            only_go_source: false,
            funding: None,
            lease: self.lease,
            databases: None,
            teller: None,
        };
        let project = (self.loaded, self.home, self.project);
        crate::languages::of_project(project, Some(running), |languages| {
            let store = (self.home, self.project);
            let blocks = Blocks::open(self.loaded, store, languages)
                .ok_or_else(|| fault("fastgate's home cannot keep what the recipes made"))?;
            let mut moment = Moment::default();
            let due = blocks.due(targets.iter().copied(), (self.fresh, &moment));
            let steps = match due.is_empty() {
                true => Vec::new(),
                false => self.run(&blocks, &targets, (tells, &mut moment))?,
            };
            let blocked = targets.iter().filter_map(|target| {
                let blocked = blocks.blocked(target, &moment)?;
                Some(((*target).to_owned(), blocked))
            });
            Ok(Made {
                blocked: blocked.collect(),
                files: targets
                    .iter()
                    .map(|target| ((*target).to_owned(), blocks.made_for(target, &moment)))
                    .collect(),
                steps,
            })
        })
    }

    fn run(
        &self,
        blocks: &Blocks<'_>,
        targets: &[&str],
        look: (Tells<'_>, &mut Moment),
    ) -> Result<Vec<StepReport>, Failure> {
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
        let env = self.lease.env();
        let making = Making {
            session: &session,
            check: &check,
            dir,
            redactor: self.redactor,
            env: &env,
            width: self.lease.threads() as usize,
            fresh: self.fresh,
            stopped: self.stopped,
        };
        Ok(blocks.make(targets, &making, look))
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
