//! What one command cost, taken from the report it settles, so the kept numbers and the printed
//! ones cannot disagree. One command is one row: a gate and the targets it ran are not counted
//! apart.

mod asked;
mod failures;
mod rungs;
mod saved;
mod targets;
#[cfg(test)]
mod tests;

pub(crate) use asked::own_args;
pub(crate) use rungs::Rung;
pub(crate) use saved::LastSave;

use super::{rows, started::Started};
use fastgate_analytics::commands::{Command, Measured, Span, split};
use fastgate_base::starter::Starter;
use fastgate_base::trace::TracePacket;
use fastgate_store::{Home, ProjectId};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where a command ran and how it was asked for, known once its project is.
#[derive(Debug, Clone)]
pub(crate) struct Origin {
    pub home: Home,
    /// `None` when the command failed before it could read its project.
    pub project: Option<ProjectId>,
    pub root: PathBuf,
    pub commit: Option<String>,
    pub filter: Option<String>,
    /// Its own arguments without secrets, when they are known.
    pub args: Option<Vec<String>>,
    /// The memory it was granted, once it was.
    pub grant_bytes: Option<u64>,
    /// The threads it was granted, once it was.
    pub grant_threads: Option<u32>,
    /// The targets it was to run.
    pub picked: Vec<String>,
    /// When its newest uncommitted file was saved.
    pub saved: LastSave,
}

impl Origin {
    /// The checkout of the current folder, for a command that failed before it knew its project,
    /// such as one with a broken config. `None` outside a repository and where no home is kept yet,
    /// because a failed command makes neither.
    pub(crate) fn here() -> Option<Self> {
        let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
        let repo = fastgate_workspace::git::Repo::open(&std::env::current_dir().ok()?).ok()?;
        Some(Self {
            home,
            project: None,
            commit: repo.head().ok().flatten(),
            root: repo.top,
            filter: None,
            args: None,
            grant_bytes: None,
            grant_threads: None,
            picked: Vec::new(),
            saved: LastSave::default(),
        })
    }

    /// What the queue granted the command: `memory` bytes and `threads`.
    pub(crate) fn granted(&mut self, memory: u64, threads: u32) {
        (self.grant_bytes, self.grant_threads) = (Some(memory), Some(threads));
    }
}

/// One command's costs and where they belong.
#[derive(Debug)]
pub(crate) struct Costs {
    pub origin: Origin,
    pub command: Command,
    /// The code of its first error.
    pub code: Option<String>,
}

impl Costs {
    /// The command as it ended, under its project's name. `fastgate last` learns how it ended too,
    /// until its report is kept.
    pub(crate) fn settled(
        mut self,
        store: &mut fastgate_analytics::Store,
        exit: u8,
    ) -> fastgate_diag::Result<Command> {
        self.command.exit = exit;
        if self.command.project.is_empty() {
            let known = fastgate_analytics::commands::project_of(store, &self.command.worktree)?;
            self.command.project = match known {
                Some(project) => project,
                None => {
                    let repo = fastgate_workspace::git::Repo::open_kept(&self.origin.root)?;
                    let id = ProjectId::from_git_common_dir(&repo.common_dir()?);
                    id.as_str().to_owned()
                }
            };
        }
        // An interrupted run has kept its report by now.
        if exit != STOPPED {
            let command = &self.command;
            Started::now(&command.command)
                .ended(command.started_ms, exit, self.code)
                .keep(
                    &self.origin.home,
                    &ProjectId::explicit(&command.project)?,
                    Path::new(&command.worktree),
                );
        }
        Ok(self.command)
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

    fn extent(&self, target: &str) -> Option<(Duration, Duration)> {
        fastgate_analytics::commands::extent(&self.spans(Some(target)))
    }
}

/// The exit code of a command that was stopped from outside.
const STOPPED: u8 = 130;

/// What `name` cost, or `None` when it had nothing to do, such as a run no change called for.
pub(crate) fn of(
    name: &str,
    origin: Origin,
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
    Some(Costs {
        code: rows(doc, "diagnostics")
            .find(|row| row["severity"] == "error")
            .and_then(|row| row["code"].as_str())
            .map(str::to_owned),
        command: Command {
            id,
            project: origin
                .project
                .as_ref()
                .map(|project| project.as_str().to_owned())
                .unwrap_or_default(),
            started_ms: now_ms.saturating_sub(whole_ms),
            saved_ms: origin.saved.known(),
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
            failures: failures::all(name, doc, tests, rungs, exit),
            targets,
            reused,
        },
        origin,
    })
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
