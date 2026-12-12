//! What one command cost, taken from the report it settles, so the kept numbers and the printed
//! ones cannot disagree. One command is one row: a gate and the targets it ran are not counted
//! apart.

mod failures;
mod rungs;
mod targets;
#[cfg(test)]
mod tests;

pub(crate) use rungs::Rung;

use fastgate_analytics::commands::{Command, Measured, Span, split};
use fastgate_base::trace::TracePacket;
use fastgate_store::{Home, ProjectId};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// Where a command ran, known once its project is.
#[derive(Debug, Clone)]
pub(crate) struct Origin {
    pub home: Home,
    /// `None` when the command failed before it could read its project.
    pub project: Option<ProjectId>,
    pub root: PathBuf,
    pub commit: Option<String>,
    pub filter: Option<String>,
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
        })
    }
}

/// One command's costs and where they belong.
#[derive(Debug)]
pub(crate) struct Costs {
    pub origin: Origin,
    pub command: Command,
}

impl Costs {
    /// The command as it ended, under its project's name.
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
                    let repo = fastgate_workspace::git::Repo::open(&self.origin.root)?;
                    let id = ProjectId::from_git_common_dir(&repo.common_dir()?);
                    id.as_str().to_owned()
                }
            };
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

/// What `name` cost, or `None` when it had nothing to do, such as a run no change called for.
pub(crate) fn of(
    name: &str,
    origin: Origin,
    doc: &Value,
    rungs: &[Rung<'_>],
    (stages, whole, exit): (&Stages, Duration, u8),
) -> Option<Costs> {
    let tests = rungs::tests(rungs).unwrap_or(doc);
    let mut targets = targets::run(tests, stages);
    targets.extend(rungs::run(rungs, stages));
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
    Some(Costs {
        command: Command {
            id,
            project: origin
                .project
                .as_ref()
                .map(|project| project.as_str().to_owned())
                .unwrap_or_default(),
            started_ms: now_ms.saturating_sub(whole_ms),
            command: name.to_owned(),
            worktree: super::canonical_worktree(&origin.root)
                .unwrap_or_else(|_| origin.root.clone())
                .to_string_lossy()
                .into_owned(),
            commit: origin.commit.clone(),
            filter: origin.filter.clone(),
            fastgate: crate::version::shown().to_owned(),
            exit,
            whole,
            parts: stages.parts(whole),
            wait_reason: wait_reason(doc),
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

/// What held the command in the queue when it last looked, for the ticket that waited longest.
fn wait_reason(doc: &Value) -> Option<String> {
    doc["admission_waits"]
        .as_object()?
        .values()
        .map(|ticket| &ticket["last"])
        .max_by_key(|last| last["elapsed_ms"].as_u64())?["detail"]
        .as_str()
        .map(str::to_owned)
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
