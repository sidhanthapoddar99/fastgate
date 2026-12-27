//! A target's doctest call beside its native cases. The call takes one of the target's own test
//! slots and runs one doctest and one compiler job at a time, so the target uses no more threads
//! or memory than its cases alone would.
//!
//! Only the whole call runs beside the cases. Once measured, it waits for the full width when
//! its one-thread cost would exceed the time the cases take. An incomplete answer, such as one
//! with stale libraries, is retried after the cases.

use super::{Begun, RustTest, stand_in, step, whole};
use crate::builds::notes::Notes;
use crate::runner::pool::slots::Launch;
use crate::runner::pretty;
use crate::runner::shared::turn::Funded;
use crate::runner::{Planned, RustRunner};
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
    stand_in: stand_in::StandIn,
    shared: bool,
    /// Time on one thread, when a previous call covered these packages.
    pub alone: Option<Duration>,
    begun: Mutex<Option<Begun>>,
}

impl<'p, 'c> Doctests<'p, 'c> {
    /// Only an unfiltered call can use the timing of a whole run.
    pub(in crate::runner) fn new(
        runner: &RustRunner<'p>,
        ctx: &'p RunCtx<'c>,
        planned: &'p Planned<'p>,
        filter: Option<&Filter>,
    ) -> Option<Self> {
        let settings = runner.settings;
        // A call that cannot be stopped alone would take the cases with it.
        let apart = ctx.launcher.holds_apart();
        let picks = !settings.names.parts.is_empty();
        if !apart
            || !planned.automatic_docs
            || planned.doc_packages.is_empty()
            || filter.is_some()
            || picks
        {
            return None;
        }
        let cost = Cost::notes(ctx, settings, planned, false)
            .and_then(|notes| notes.read(Cost::KIND, ctx.target))
            .and_then(|note| {
                Cost::read(
                    std::str::from_utf8(&note).ok()?,
                    &names(planned.doc_packages),
                )
            });
        // Half the budget, because the cases beside it slow a suite down.
        if let (Some(cost), Some(most)) = (&cost, ctx.run.budget)
            && cost.longest > most / 2
        {
            return None;
        }
        Some(Self {
            settings,
            ctx,
            planned,
            stand_in: stand_in::environment(ctx, planned)?,
            shared: runner.funding.as_ref().is_some_and(|f| !f.alone),
            alone: cost.map(|cost| cost.alone),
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
        // On a shared run, give the turn back before the next build starts.
        // If the table is unreadable, only a fresh grant can allow a retry.
        let waiting = || {
            self.shared
                && turns
                    .as_ref()
                    .is_some_and(|t| t.build_waiting().unwrap_or(true))
        };
        let watch = || stop() || waiting();
        let begun = Begun::first(self.settings, self.ctx, &call, &step, (turn, Some(&watch)));
        // Processes that may live on, or memory this process left charged, stop the target now.
        let faulted =
            || owned::launches_blocked() || turns.as_ref().is_some_and(|t| t.kept().is_some());
        let begun = match begun {
            // A natural exit can win the race with the stop. Only discard a call
            // the launcher actually stopped, before reading its partial output.
            Ok(begun) if begun.captured.stopped => {
                return self.stopped(begun, stop);
            }
            Ok(begun) => self.whole(begun, stop),
            Err(why) if faulted() => return Some(*why),
            Err(_) => None,
        };
        if begun.is_none() && !stop() {
            self.unusable();
        }
        *lock(&self.begun) = begun;
        None
    }

    fn stopped(&self, begun: Begun, stop: Stop<'_>) -> Option<Diagnostic> {
        if let Err(why) = begun.retired {
            return Some(*why);
        }
        self.ctx.launcher.note(if !stop() {
            "fastgate: the doctests gave way to another Cargo call"
        } else if self.alone.is_none() {
            "fastgate: the untimed doctest call stopped when the cases ended"
        } else {
            "fastgate: the doctests stopped with the cases"
        });
        None
    }

    /// A failed attempt cannot vouch for the old timing.
    fn unusable(&self) {
        if let Some(notes) = Cost::notes(self.ctx, self.settings, self.planned, false) {
            notes.forget(Cost::KIND, self.ctx.target);
        }
        self.ctx.launcher.note(
            "fastgate: the doctests run again after the cases, because what ran beside them \
             could not be used",
        );
    }

    /// The call `begun`, when its answer is whole or its time was up.
    fn whole(&self, mut begun: Begun, stop: Stop<'_>) -> Option<Begun> {
        if begun.captured.end.killed {
            return Some(begun);
        }
        let verified = begun.verify();
        let text = String::from_utf8_lossy(&begun.captured.stdout);
        let whole = text.contains(stand_in::OPENS) || text.contains(stand_in::SKIPS);
        (verified && whole && (self.alone.is_none() || !stop())).then_some(begun)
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
/// next run. This is a scheduling hint only.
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
