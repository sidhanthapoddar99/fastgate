//! A target's doctest call beside its native cases. The call takes one of the target's own test
//! slots and runs one doctest and one compiler job at a time, so the target uses no more threads
//! or memory than its cases alone would.
//!
//! Only the one call over every package runs so, and only while it ends before the cases do, as
//! [`Cost`] says from an earlier run. An answer that is not whole, such as one whose libraries were
//! stale, counts for nothing: the doctests then run after the cases, as they do in every other
//! target.

use super::{Begun, RustTest, stand_in, step, whole};
use crate::builds::notes::Notes;
use crate::runner::Planned;
use crate::runner::pool::slots::Launch;
use crate::runner::pretty;
use crate::runner::shared::turn::Funded;
use fastgate_base::sync::lock;
use fastgate_diag::Diagnostic;
use fastgate_exec::process::owned;
use fastgate_run::contract::{Filter, RunCtx};
use fastgate_run::process::Stop;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The doctest call of one target that may run beside its cases.
pub(in crate::runner) struct Doctests<'p, 'c> {
    settings: &'p RustTest,
    ctx: &'p RunCtx<'c>,
    planned: &'p Planned<'p>,
    stand_in: [(String, String); 2],
    /// How long the call takes on one thread.
    pub alone: Duration,
    begun: Mutex<Option<Begun>>,
}

impl<'p, 'c> Doctests<'p, 'c> {
    /// `None` when an earlier run did not show that the call can run beside the cases, or when a
    /// filter picks the cases, because the record is of the target's whole call.
    pub(in crate::runner) fn new(
        settings: &'p RustTest,
        ctx: &'p RunCtx<'c>,
        planned: &'p Planned<'p>,
        filter: Option<&Filter>,
    ) -> Option<Self> {
        // A call that cannot be stopped alone would take the cases with it.
        let apart = ctx.launcher.holds_apart();
        let picks = settings.filter.is_some() || !settings.names.parts.is_empty();
        if !apart || !planned.automatic_docs || filter.is_some() || picks {
            return None;
        }
        let packages = planned.doc_packages;
        let note = Cost::notes(ctx, settings, planned, false)?.read(Cost::KIND, ctx.target)?;
        let cost = Cost::read(&String::from_utf8(note).ok()?, &names(packages))?;
        // Half the budget, because the cases beside it slow a suite down.
        let in_budget = ctx.run.budget.is_none_or(|most| cost.longest <= most / 2);
        Some(Self {
            settings,
            ctx,
            planned,
            stand_in: stand_in::environment(ctx, packages).filter(|_| in_budget)?,
            alone: cost.alone,
            begun: Mutex::default(),
        })
    }

    /// Runs the call on the slot and memory of `launch` until `stop` says so, and keeps its answer when that is whole. By
    /// the end its processes are gone, or the fault it gives says that this could not be shown.
    pub(in crate::runner) fn run(&self, launch: Launch, stop: Stop<'_>) -> Option<Diagnostic> {
        let _docs = fastgate_base::trace::target_span("doctest", self.ctx.target);
        let call = whole(self.settings, self.planned, &self.stand_in);
        let one = super::Turns {
            tests: 1,
            take: &|| Ok(Funded::one_job(None)),
        };
        let step = step(self.settings, self.planned, &[], one);
        let (grant, _counted) = launch.into_parts();
        let turns = grant.as_ref().map(|grant| grant.turns.clone());
        let turn = Funded::one_job(grant);
        let begun = Begun::first(self.settings, self.ctx, &call, &step, (turn, Some(stop)));
        // Processes that may live on, or memory this process left charged, stop the target now.
        let faulted =
            || owned::launches_blocked() || turns.as_ref().is_some_and(|t| t.kept().is_some());
        let begun = match begun {
            Ok(begun) => self.whole(begun, stop),
            Err(why) if faulted() => return Some(*why),
            Err(_) => None,
        };
        if begun.is_none() && !stop() {
            // The next run would meet the same trouble, so it waits for a new record.
            if let Some(notes) = Cost::notes(self.ctx, self.settings, self.planned, false) {
                notes.forget(Cost::KIND, self.ctx.target);
            }
            self.ctx.launcher.note(
                "fastgate: the doctests run again after the cases, because what ran beside them \
                 could not be used",
            );
        }
        *lock(&self.begun) = begun;
        None
    }

    /// The call `begun`, when its answer is whole or its time was up.
    fn whole(&self, mut begun: Begun, stop: Stop<'_>) -> Option<Begun> {
        if begun.captured.end.killed {
            return Some(begun);
        }
        let verified = begun.verify();
        let text = String::from_utf8_lossy(&begun.captured.stdout);
        let late = |suite: pretty::Summary| {
            let budget = self.ctx.run.budget;
            budget.is_some_and(|budget| suite.elapsed_upper > budget)
        };
        let whole = text.contains(stand_in::OPENS) && !suites(&text).any(late);
        (verified && whole && !stop()).then_some(begun)
    }

    pub(in crate::runner) fn into_begun(self) -> Option<Begun> {
        let begun = self.begun.into_inner();
        begun.unwrap_or_else(|e| e.into_inner())
    }
}

fn suites(text: &str) -> impl Iterator<Item = pretty::Summary> {
    text.lines()
        .filter_map(|line| pretty::summary(line).ok().flatten())
}

fn names(packages: &[super::DocPackage]) -> Vec<&str> {
    packages
        .iter()
        .map(|package| package.name.as_str())
        .collect()
}

/// What a target's doctest call took, kept in the notes of Cargo's build folder for the target's
/// next run. It is a hint for speed alone: without it the doctests run after the cases.
pub(super) struct Cost {
    /// At most how long the call takes on one thread.
    alone: Duration,
    /// At most how long its longest suite takes on one thread.
    longest: Duration,
}

impl Cost {
    /// The kind of the build folder's notes that holds one note for each target.
    const KIND: &str = "doctests";

    /// The notes of the target's build folder; `make` gives it a token when it has none.
    fn notes(
        ctx: &RunCtx<'_>,
        settings: &RustTest,
        planned: &Planned<'_>,
        make: bool,
    ) -> Option<Arc<Notes>> {
        let (_, build) = crate::stale_guard::output_dirs(ctx, &settings.build, planned.metadata);
        let builds = planned.builds?;
        if make {
            builds.made(&build)
        } else {
            builds.found(&build)
        }
    }

    /// What a call that ran `width` doctests at once and took `took` would take on one thread. A
    /// suite reports no time of a single doctest, so each counts as long as its whole suite.
    fn of(stdout: &str, took: Duration, width: u32) -> Self {
        let (mut alone, mut longest) = (took, Duration::ZERO);
        for suite in suites(stdout) {
            let at_once = width.min((suite.passed + suite.failed) as u32).max(1);
            alone += suite.elapsed * (at_once - 1);
            longest = longest.max(suite.elapsed_upper * at_once);
        }
        Self { alone, longest }
    }

    /// The record `text`, when it is of a call that ran every one of `packages`.
    fn read(text: &str, packages: &[&str]) -> Option<Self> {
        let mut lines = text.lines();
        let mut time = || Some(Duration::from_millis(lines.next()?.parse().ok()?));
        let (alone, longest) = (time()?, time()?);
        let held: Vec<&str> = lines.collect();
        let all = !packages.is_empty() && packages.iter().all(|name| held.contains(name));
        all.then_some(Self { alone, longest })
    }

    /// Records a whole call. A part of the packages leaves the record of more of them, whose times
    /// hold for it too.
    pub(super) fn keep(
        ctx: &RunCtx<'_>,
        settings: &RustTest,
        planned: &Planned<'_>,
        (stdout, took, width): (&str, Duration, u32),
    ) {
        let Some(notes) = Self::notes(ctx, settings, planned, true) else {
            return;
        };
        let names = names(planned.doc_packages);
        let known = notes.read(Self::KIND, ctx.target);
        let known = known.and_then(|text| String::from_utf8(text).ok());
        let more = known
            .as_ref()
            .is_some_and(|text| text.lines().count() > names.len() + 2);
        if more && known.is_some_and(|text| Self::read(&text, &names).is_some()) {
            return;
        }
        let cost = Self::of(stdout, took, width);
        let mut text = format!("{}\n{}", cost.alone.as_millis(), cost.longest.as_millis());
        for name in names {
            text.push('\n');
            text.push_str(name);
        }
        notes.keep(Self::KIND, ctx.target, text.as_bytes());
    }
}
