//! Whether a run reuses verified passes: it does unless `--no-cache` or `[cache] reuse = false` says
//! not to. `--cache` asks for nothing more, and stays so the scripts that pass it keep working.
//! `--cache-shadow` reuses nothing and records what reuse would have done. The hidden
//! `--reads-audit` makes the run a read audit for `fastgate check --reads`: it reuses nothing,
//! keeps nothing, and leaves what it found in the folder it names.

use super::{Folder, Home, Started};
use crate::selection::reuses_nothing;
use clap::{Arg, ArgAction, ArgMatches};
use fastgate_diag::Diagnostic;
use fastgate_lang_rust::cargo::scoped_runs;
use fastgate_queue::launch::OWN_TMPDIR;
use fastgate_run::{
    language::Languages,
    verdict_cache::{self, Always, Filters, Known, Mark},
};
use fastgate_workspace::config::{Config, Loaded, Run};
use std::{borrow::Cow, cell::RefCell, collections::BTreeMap};

/// The run's reuse flags.
pub(super) fn args() -> [Arg; 5] {
    [
        Arg::new("cache")
            .long("cache")
            .action(ArgAction::SetTrue)
            .help("Reuse the last pass of each unchanged target, unless `[cache] reuse = false` [default]"),
        Arg::new("no-cache")
            .long("no-cache")
            .action(ArgAction::SetTrue)
            .conflicts_with("cache")
            .help("Run every target and chosen case fresh, such as to look for a flaky test. An unchanged one otherwise answers from its last pass and starts nothing. In a gate that is also a target with `cache-inputs = \"never\". It saves no pass, so the next run answers only from passes saved before"),
        Arg::new("cache-shadow")
            .long("cache-shadow")
            .action(ArgAction::SetTrue)
            .conflicts_with("no-cache")
            .help("Run every target fresh, and record which ones a verified pass would have skipped and whether the fresh run agreed"),
        Arg::new(AUDIT)
            .long(AUDIT)
            .value_name("FOLDER")
            .value_parser(clap::value_parser!(std::path::PathBuf))
            .conflicts_with_all(["no-cache", "cache-shadow"])
            .hide(true),
        Arg::new(KEEPS)
            .long(KEEPS)
            .action(ArgAction::SetTrue)
            .conflicts_with_all(["no-cache", "cache-shadow", AUDIT])
            .hide(true),
    ]
}

/// The flag a gate starts its runs with, so that a target that always runs keeps a pass that a
/// later gate may answer from.
pub(super) const KEEPS: &str = "keeps-always";

/// What a run with the arguments `m` does with the passes of the targets that always run.
fn always(m: &ArgMatches) -> Always {
    // `gate` has no such flag.
    match m.try_get_one::<bool>(KEEPS) {
        Ok(Some(true)) => Always::Keeps,
        _ => Always::Runs,
    }
}

/// The flag `fastgate check --reads` starts its run with.
pub(in crate::commands) const AUDIT: &str = "reads-audit";

/// The folder a read audit leaves what it found in, when the run is one.
pub(in crate::commands) fn audit(m: &ArgMatches) -> Option<&std::path::Path> {
    let folder = m.try_get_one::<std::path::PathBuf>(AUDIT).ok().flatten();
    folder.map(std::path::PathBuf::as_path)
}

/// Whether the run looks at stored passes without answering from them: a shadow run or a read
/// audit.
pub(super) fn looks_only(m: &ArgMatches) -> bool {
    shadow(m) || audit(m).is_some()
}

/// Whether the run reuses nothing and records, for each target, what reuse would have done.
pub(super) fn shadow(m: &ArgMatches) -> bool {
    // `gate` has no such flag.
    matches!(m.try_get_one::<bool>("cache-shadow"), Ok(Some(true)))
}

/// Whether the run may reuse a pass, so one that reuses nothing opens no results store. A shadow run
/// always opens it, so every target gets its shadow record, even one that could never reuse, and
/// even where `[cache] reuse = false` turns reuse off. A read audit opens it to learn what each
/// target's key counts.
pub(super) fn asked(m: &ArgMatches, config: &Config) -> bool {
    looks_only(m) || !reuses_nothing(m, config)
}

/// Where a process that keys a pass stands. A lease gives its run a temporary folder of its own,
/// which no key holds, so a process outside the lease leaves its caller's folder out too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stands {
    Inside,
    Outside,
}

impl Stands {
    /// Whether a key that is made here leaves out the variable `name`, which the process has.
    pub(crate) fn hides(self, name: &str) -> bool {
        OWN_TMPDIR && self == Self::Outside && name == "TMPDIR"
    }
}

/// A stored pass is keyed by the Cargo plan of the whole selection. The starter, coordinator
/// and each worker must agree on that plan and on the narrower runs chosen for a change.
pub(super) struct Keyed<'a> {
    pub(super) planned: Cow<'a, Loaded>,
    pub(super) scoped: BTreeMap<String, Run>,
    selection: Vec<String>,
    languages: &'a Languages<'a>,
    work: &'a super::machine::Work<'a>,
    home: &'a Home,
    dir: &'a Folder,
    said: RefCell<Vec<Diagnostic>>,
    /// What the first red case of a target asked, for the target's end.
    known: RefCell<BTreeMap<String, Known>>,
}

impl super::machine::Work<'_> {
    /// Where the run finds its passes, by the Cargo plan of `selection`, and records its results,
    /// in `dir`.
    pub(super) fn keyed<'a>(
        &'a self,
        (home, dir): (&'a Home, &'a Folder),
        selection: &[String],
        languages: &'a Languages<'a>,
    ) -> Keyed<'a> {
        let planned = fastgate_lang_rust::builds::group::loaded_for_run(self.loaded, selection);
        let scoped = scoped_runs(&planned.config.runs, &self.picked.rust_scopes);
        Keyed {
            planned,
            scoped,
            selection: selection.to_vec(),
            languages,
            work: self,
            home,
            dir,
            said: RefCell::default(),
            known: RefCell::default(),
        }
    }
}

impl<'a> Keyed<'a> {
    pub(super) fn verdicts<'v>(&'v self, args: &'v ArgMatches) -> Option<verdict_cache::Run<'v>> {
        let scope = verdict_cache::Scope {
            loaded: &self.planned,
            scoped: &self.scoped,
            filters: Filters::of(&self.planned, &self.selection, self.work.filter),
            home: self.home,
            project: self.work.project,
            run_id: self.work.run_id,
            dir: self.dir,
            languages: self.languages,
            shadow: shadow(args),
            repo: self.work.checkout.repo().ok()?.clone(),
        };
        let reload = Box::new(move || {
            crate::commands::load_args::load_options(args)
                .ok()
                .map(|(options, _)| options)
        });
        Some(verdict_cache::Run::new(scope, reload)?.with_always(always(args)))
    }

    /// Remembers `mark` of `targets`, which the run did not look up. The start of one says
    /// nothing against its pass, unless it always runs, so such a run opens the passes only for its
    /// first red case and for a red end. A note says how far each came, for a run that is gone before
    /// that, and it stays when the passes could not be ended. A read audit leaves the store as it is.
    pub(super) fn mark(&self, run: &Started<'_>, targets: &[&str], mark: Mark) {
        if audit(run.args).is_some() {
            return;
        }
        let always = |target: &str| verdict_cache::always_runs(&self.planned, target);
        let ends = run.open_ends();
        // Two targets can run one part at once.
        let what = |leaf: &str| format!("{}-{leaf}", run.work.run_id);
        let note = |leaf, failed| ends.note(&what(leaf), &BTreeMap::from([(leaf, failed)]));
        let (always, others): (Vec<&str>, Vec<&str>) =
            targets.iter().copied().partition(|leaf| always(leaf));
        match mark {
            Mark::Start => {
                others.into_iter().for_each(|leaf| note(leaf, false));
                self.mark_passes(run, &always, (mark, false));
            }
            Mark::Failing { since } => {
                others.into_iter().for_each(|leaf| note(leaf, true));
                if since.is_some() {
                    self.mark_passes(run, targets, (Mark::Red { since }, true));
                }
            }
            Mark::Kept => targets.iter().for_each(|leaf| ends.close(&what(leaf))),
            Mark::Red { .. } => match self.mark_passes(run, targets, (mark, false)) {
                true => targets.iter().for_each(|leaf| ends.close(&what(leaf))),
                false => targets.iter().for_each(|leaf| note(leaf, true)),
            },
        }
    }

    /// Remembers `mark` in the store, and says whether no older pass of `targets` can answer after a
    /// red one. With `goes_on` the targets still run, so their end asks the same once more.
    fn mark_passes(
        &self,
        run: &Started<'_>,
        targets: &[&str],
        (mark, goes_on): (Mark, bool),
    ) -> bool {
        if targets.is_empty() {
            return true;
        }
        let Some(mut verdicts) = self.verdicts(run.args) else {
            return false;
        };
        let known = |name: &&str| self.known.borrow_mut().remove(*name);
        if let Some(known) = targets.iter().find_map(known) {
            verdicts = verdicts.knowing(known);
        }
        let unknown = targets.iter().copied();
        let unknown: Vec<&str> = unknown.filter(|name| !verdicts.mark(name, mark)).collect();
        let mut ended = true;
        if let Mark::Red { since } = mark
            && !unknown.is_empty()
        {
            let root = self.planned.root.as_path();
            ended = super::machine::again::failed(
                &unknown,
                (&run.machine.lease().env(), Stands::Inside),
                (root, &self.planned.config, self.languages),
                (&mut verdicts, since.unwrap_or(run.work.started)),
            );
        }
        let mut said = self.said.borrow_mut();
        for new in verdicts.said() {
            // The first red case and the red end find the same store.
            if said.iter().all(|said| said.cause != new.cause) {
                said.push(new);
            }
        }
        if let Some(target) = targets.first().filter(|_| goes_on) {
            let known = verdicts.known();
            self.known.borrow_mut().insert((*target).to_owned(), known);
        }
        ended
    }

    /// What there is to tell a person of the passes that a red end should have ended.
    pub(super) fn said(&self) -> Vec<Diagnostic> {
        self.said.take()
    }
}
