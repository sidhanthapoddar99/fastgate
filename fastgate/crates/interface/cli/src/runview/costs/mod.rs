//! What one command cost, taken from the report it settles, so the kept numbers and the printed
//! ones cannot disagree. One command is one row: a gate and the targets it ran are not counted
//! apart.

mod asked;
mod builds;
mod failures;
mod proofs;
mod run_end;
#[cfg(test)]
pub(crate) use run_end::tests::sample_unopened_command as sample_command;
mod rungs;
mod saved;
mod targets;
#[cfg(test)]
mod tests;
mod units;
mod why_ran;

pub(crate) use asked::own_args;
pub(crate) use proofs::{Leaf, leaves};
pub(crate) use run_end::{
    chain_line, line as run_end_line, notice_lines as run_notice_lines, queue_wait_line,
    threads_text,
};
pub(crate) use rungs::Rung;
pub(crate) use saved::LastSave;

use super::listed::{Cases, Ended};
use super::rows;
use crate::fault::{self, Found};
use fastgate_analytics::commands::{
    self, Command, LANE_WAIT, Listed, Measured, Records, Span, spent_in, split,
};
use fastgate_analyze::Threads;
use fastgate_base::starter::Starter;
use fastgate_base::trace::TracePacket;
use fastgate_base::widths::Widths;
use fastgate_store::{Home, ProjectId, logs::started::Started};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where a command ran and how it was asked for, known once its project is.
#[derive(Debug, Clone)]
pub(crate) struct Origin {
    pub home: Home,
    pub project: ProjectId,
    pub root: PathBuf,
    pub commit: Option<String>,
    pub filter: Option<String>,
    /// Its own arguments without secrets, when they are known.
    pub args: Option<Vec<String>>,
    /// The memory it was granted, once it was.
    pub grant_bytes: Option<u64>,
    /// The threads it started on, once it was granted some.
    pub grant_threads: Option<u32>,
    /// The most threads it could ever get.
    pub threads_maximum: Option<u32>,
    /// What each grant of its own held until it ended, on the boot clock.
    pub widths: Option<Widths>,
    /// The targets it was to run.
    pub picked: Vec<String>,
    pub wide: Option<crate::selection::inputs::Wide>,
    /// The same targets, each part of one by itself.
    pub leaves: Vec<Leaf>,
    /// The cases that were seen to end.
    pub ended: Ended,
    /// Its uncommitted files and when the newest was saved.
    pub saved: LastSave,
}

impl Origin {
    /// The checkout of the current folder, for a command that failed before it knew its project,
    /// such as one with a broken config. `None` outside a repository and where no home is kept yet,
    /// because a failed command makes neither.
    fn here() -> Option<Self> {
        let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
        let repo = fastgate_workspace::git::Repo::open(&std::env::current_dir().ok()?).ok()?;
        Some(Self {
            project: project_of(&home, &repo)?,
            home,
            commit: repo.head().ok().flatten(),
            root: repo.top,
            filter: None,
            args: None,
            grant_bytes: None,
            grant_threads: None,
            threads_maximum: None,
            widths: None,
            picked: Vec::new(),
            wide: None,
            leaves: Vec::new(),
            ended: Ended::default(),
            saved: LastSave::default(),
        })
    }

    /// Where a command that ended with `exit` ran: the `known` place, or the current folder for one
    /// that failed before it knew its project, because nobody would learn of it otherwise.
    pub(crate) fn of_ended(known: Option<Self>, exit: u8) -> Option<Self> {
        let failed = !matches!(exit, 0 | STOPPED);
        known.or_else(|| failed.then(Self::here).flatten())
    }

    /// What the queue granted the command: `memory` bytes and `threads`, and at most `maximum` of
    /// them, when that is known.
    pub(crate) fn granted(&mut self, memory: u64, threads: u32, maximum: Option<u32>) {
        (self.grant_bytes, self.grant_threads) = (Some(memory), Some(threads));
        self.threads_maximum = maximum;
    }

    /// What one more grant of the command held until it ended.
    pub(crate) fn held(&mut self, widths: Option<Widths>) {
        if let Some(later) = widths {
            self.widths.get_or_insert_default().join(later);
        }
    }
}

/// The project of a checkout whose config cannot be read: the one its last command belonged to,
/// or else the one its shared git folder names.
fn project_of(home: &Home, repo: &fastgate_workspace::git::Repo) -> Option<ProjectId> {
    let worktree = super::canonical_worktree(&repo.top).ok()?;
    let reader = fastgate_analytics::timings::open_reader(home)
        .ok()
        .flatten();
    let known = reader.and_then(|reader| {
        let known = commands::project_of(&reader, &worktree.to_string_lossy());
        ProjectId::explicit(&known.ok()??).ok()
    });
    known.or_else(|| Some(ProjectId::from_git_common_dir(&repo.common_dir().ok()?)))
}

/// One command's costs and where they belong.
#[derive(Debug)]
pub(crate) struct Costs {
    pub origin: Origin,
    pub command: Command,
    /// What it leaves beside its costs, but for the files that changed.
    records: Records,
    /// The tracked files that differ from the commit, when git said so in time.
    tracked: Option<saved::Saved>,
    /// The code of its first error.
    pub code: Option<String>,
    /// The faults of fastgate itself that its times show.
    pub faults: Vec<Found>,
}

impl Costs {
    /// Adds to the report of the command what names it for later ones, what it held and used, and
    /// what set its end.
    pub(crate) fn describe(&self, doc: &mut Value) {
        doc["short_id"] = json!(self.command.short_id);
        doc["fastgate"] = json!(self.command.fastgate);
        doc["widths"] = json!(self.command.widths);
        let threads = Threads::of(&self.command);
        let round = |n: f64| (n * 100.0).round() / 100.0;
        doc["threads_used"] = json!(threads.used.map(round));
        doc["threads_allowed"] = json!(threads.allowed.map(round));
        let widths = self.command.widths.as_ref();
        let most = widths.and_then(Widths::least_and_most);
        // A run that borrowed the threads that the reserve keeps free had more than its maximum.
        let maximum = self.origin.threads_maximum.zip(most);
        doc["threads_maximum"] = json!(maximum.map(|(maximum, (_, most))| maximum.max(most)));
        if let Some(wait) = self.queue_wait() {
            doc["queue_wait"] = wait;
        }
        if let Some(end) = self.end_set_by() {
            doc["end_set_by"] = end;
        }
        if let Some(line) = self.previously_passed() {
            doc["previous_pass"] = json!(line);
        }
        if let Some(hint) = self.wide_selection() {
            doc["wide_selection"] = json!(hint);
        }
        if let Some(unopened) = self.unopened_recipes() {
            doc["unopened_recipes"] = unopened;
        }
    }

    /// What the command leaves beside its costs. `last` says when the last kept command of a
    /// project's checkout started before a moment, or nothing when the store cannot tell.
    pub(crate) fn records(
        &mut self,
        last: impl FnOnce(&str, &str, i64) -> Option<Option<i64>>,
    ) -> Records {
        let of = &self.command;
        let tracked = self.tracked.take();
        let changed = tracked.and_then(|files| {
            let last = last(&of.project, &of.worktree, of.started_ms)?;
            Some(files.after(last))
        });
        Records {
            changed,
            ..std::mem::take(&mut self.records)
        }
    }

    /// The cases that were seen to end in the targets that `listed` lacks.
    pub(crate) fn seen_to_end(&mut self, listed: &[Listed]) -> Vec<Listed> {
        let command = &self.command;
        let ended_ms = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
        let known = |cases: &Cases| listed.iter().any(|of| cases.is_of(of));
        std::mem::take(&mut self.origin.ended)
            .cases()
            .filter(|cases| !known(cases))
            .map(|cases| cases.kept((&command.project, &command.id), ended_ms))
            .collect()
    }

    /// Tells `fastgate last` how the command ended, for as long as no report of it is kept. So this
    /// comes before the report, which takes it back.
    pub(crate) fn tell_end(&self, exit: u8) {
        // An interrupted run has kept its report by now.
        if exit == STOPPED {
            return;
        }
        let command = &self.command;
        Started::now(&command.command)
            .ended(command.started_ms, exit, self.code.clone())
            .keep(
                &self.origin.home,
                &self.origin.project,
                Path::new(&command.worktree),
            );
    }

    /// The command as it ended.
    pub(crate) fn settled(mut self, exit: u8) -> Command {
        self.command.exit = exit;
        self.command
    }
}

/// The run's stages on the report's own clock.
pub(crate) struct Stages {
    trace: TracePacket,
    /// How long the program had been running when the report's clock started.
    lead_ms: f64,
    lost: Option<&'static str>,
}

impl Stages {
    /// `trace`, taken `now_ms` after the program started, for a report that says `whole`.
    pub(crate) fn new(trace: TracePacket, now_ms: f64, whole: Duration) -> Self {
        Self {
            lost: trace
                .omitted
                .then_some("a worker's stages did not fit its report"),
            trace,
            lead_ms: (now_ms - whole.as_secs_f64() * 1000.0).max(0.0),
        }
    }

    /// As these, but missing a worker's stages for `why`.
    pub(crate) fn without(mut self, why: Option<&'static str>) -> Self {
        self.lost = self.lost.or(why);
        self
    }

    fn spans<'a>(&'a self, target: Option<&'a str>) -> Vec<Span<'a>> {
        self.trace
            .stages
            .iter()
            .filter(|stage| target.is_none_or(|name| stage.target.as_deref() == Some(name)))
            .map(|stage| Span {
                name: &stage.name,
                start_ms: stage.start_ms - self.lead_ms,
                end_ms: stage.end_ms - self.lead_ms,
            })
            .collect()
    }

    fn parts(&self, whole: Duration) -> Measured<fastgate_analytics::commands::Parts> {
        match self.lost {
            Some(why) => Err(why.into()),
            None => Ok(split(&self.spans(None), whole)),
        }
    }

    /// How long the stages `name` took together. `None` where there is none, or where one could be
    /// lost.
    fn spent(&self, name: &str) -> Option<Duration> {
        let known = self.lost.is_none();
        known.then(|| spent_in(&self.spans(None), name)).flatten()
    }

    /// Every stage, and when the report's clock started on theirs. `None` where one could be lost.
    fn all(&self) -> Option<(&[fastgate_base::trace::StageSpan], f64)> {
        let known = self.lost.is_none();
        known.then_some((self.trace.stages.as_slice(), self.lead_ms))
    }

    fn extent(&self, target: &str) -> Option<(Duration, Duration)> {
        fastgate_analytics::commands::extent(&self.spans(Some(target)))
    }
}

/// The exit code of a command that was stopped from outside.
const STOPPED: u8 = 130;

/// What `name` cost, or `None` when it had nothing to do, such as a run no change called for.
pub(crate) fn of(
    name: &str,
    mut origin: Origin,
    doc: &Value,
    rungs: &[Rung<'_>],
    (stages, whole, exit): (&Stages, Duration, u8),
) -> Option<Costs> {
    let parts = stages.parts(whole);
    let tests = rungs::tests(rungs).unwrap_or(doc);
    let mut targets = targets::run(tests, stages);
    targets.extend(rungs::run(rungs, stages));
    // A worker that is stopped sends no report, so what comes after the wait is not "finishing".
    let silent = exit == STOPPED && targets.is_empty() && origin.grant_bytes.is_some();
    let cut = exit == STOPPED && rows(tests, "targets").any(targets::cut_short);
    if silent {
        targets.extend(targets::stopped(&origin.picked, parts.as_ref().ok()));
    }
    let reused = targets::reused(tests);
    if exit == 0 && targets.is_empty() && reused.is_empty() {
        return None;
    }
    let whole_ms = i64::try_from(whole.as_millis()).unwrap_or(i64::MAX);
    let now_ms = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
    let id = tests["run_id"]
        .as_str()
        .or_else(|| doc["lease"].as_str())
        .map_or_else(
            || fastgate_base::RunId::generate().to_string(),
            str::to_owned,
        );
    let (wait_reason, wait_kind) = asked::wait(doc);
    let uncommitted = origin.saved.known();
    let started_ms = now_ms.saturating_sub(whole_ms);
    let records = Records {
        shared_folder_wait: stages.spent(LANE_WAIT),
        // Worked out from the store as the command is written.
        changed: None,
        steps: proofs::steps((tests, rungs), started_ms),
        proofs: proofs::all((tests, rungs), &origin, started_ms),
        builds: builds::used(tests, started_ms),
    };
    let whole_boot_ms = u64::try_from(whole.as_millis()).unwrap_or(u64::MAX);
    let began_ms = fastgate_base::time::boot_ms().saturating_sub(whole_boot_ms);
    if let Some(widths) = &mut origin.widths {
        widths.container_service = stages
            .trace
            .stages
            .iter()
            .any(|s| s.name == fastgate_base::trace::CONTAINER_SERVICE);
    }
    let mut costs = Costs {
        code: rows(doc, "diagnostics")
            .find(|row| row["severity"] == "error")
            .and_then(|row| row["code"].as_str())
            .map(str::to_owned),
        records,
        faults: Vec::new(),
        tracked: uncommitted.tracked,
        command: Command {
            id,
            short_id: None,
            project: origin.project.as_str().to_owned(),
            started_ms,
            saved_ms: uncommitted.saved_ms,
            uncommitted: uncommitted.files,
            command: name.to_owned(),
            args: origin.args.clone(),
            started_by: Starter::of_this_process().clone(),
            worktree: super::canonical_worktree(&origin.root)
                .unwrap_or_else(|_| origin.root.clone())
                .to_string_lossy()
                .into_owned(),
            commit: origin.commit.clone(),
            filter: origin.filter.clone(),
            fastgate: crate::version::shown().to_owned(),
            report: doc["log"]["report"].as_str().map(str::to_owned),
            exit,
            whole,
            parts: if silent || cut {
                Err(targets::STOPPED.into())
            } else {
                parts
            },
            wait_reason,
            wait_kind,
            edited: asked::edited(doc, tests),
            grant_bytes: origin.grant_bytes,
            grant_threads: origin.grant_threads,
            widths: origin.widths.take().map(|widths| widths.since(began_ms)),
            failures: failures::all(name, doc, tests, rungs, exit),
            targets,
            reused,
            units: units::all(rungs),
            graph: None,
        },
        origin,
    };
    costs.command.short_id = Some(costs.command.made_short_id());
    costs.faults = fault::measured(&fault::Measured {
        command: name,
        waits: &doc["admission_waits"],
        widths: costs.command.widths.as_ref(),
        most_threads: costs.origin.threads_maximum,
        stages: stages.all(),
        whole,
    });
    let (command, proofs) = (&costs.command, &costs.records.proofs);
    let slower = fault::slower_with_update(command, proofs, &costs.origin.home);
    costs.faults.extend(slower);
    Some(costs)
}

/// What a run's settled report says it cost.
pub(crate) fn of_run(
    origin: Origin,
    doc: &Value,
    trace: TracePacket,
    (elapsed_ms, exit): (u64, u8),
) -> Option<Costs> {
    let whole = Duration::from_millis(elapsed_ms);
    let stages = Stages::new(trace, fastgate_base::trace::elapsed_ms(), whole);
    of("run", origin, doc, &[], (&stages, whole, exit))
}
