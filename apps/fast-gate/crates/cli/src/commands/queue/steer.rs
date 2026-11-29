//! `fast-gate queue hold | release | cancel`: steer what waits. A hold keeps a waiting run, or
//! every run of a project, from starting until it is released. A cancel makes a waiting run leave
//! the queue, and stops a running one with SIGTERM to the processes that hold its lease: all but
//! the run's starter while others hold it, so the starter sees its command end, cleans up and
//! reports, and the starter alone when it is the only holder.

use super::open;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_home::ProjectId;
use fast_gate_queue::machine::procs;
use fast_gate_queue::{Mark, Queue, RunId, RunState};
use serde::Serialize;

/// What a subcommand names: one run, or a project.
enum Target {
    Run(RunId, RunState),
    Project(String),
}

/// The run or project the arguments name. A run must be in the queue.
fn target(queue: &Queue, m: &ArgMatches) -> Result<Target, Failure> {
    if let Some(p) = m.get_one::<String>("project") {
        return Ok(Target::Project(ProjectId::explicit(p)?.as_str().to_owned()));
    }
    let Some(r) = m.get_one::<String>("run") else {
        return Err(Diagnostic::error(&fast_gate_diag::codes::cli::USAGE, "name a run or --project").into());
    };
    let run = RunId::new(r)?;
    match queue.store.state(&run)? {
        Some(state) => Ok(Target::Run(run, state)),
        None => Err(no_such_run(&run)),
    }
}

fn no_such_run(run: &RunId) -> Failure {
    Diagnostic::error(&code::NO_SUCH_RUN, format!("no run in the queue has the ID `{run}`")).into()
}

#[derive(Debug, Serialize)]
struct Steered {
    run: Option<String>,
    project: Option<String>,
    /// For a release: whether a hold was there.
    was_held: Option<bool>,
}

pub fn hold(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let (mark, text, next) = match target(&queue, m)? {
        Target::Run(run, RunState::Running) => {
            return Err(Diagnostic::error(&code::ALREADY_RUNNING, format!("run {run} already runs")).into());
        }
        Target::Run(run, RunState::Waiting) => {
            let line = format!("run {run} is held; it starts once released\n");
            let next = format!("fast-gate queue release {run}");
            (Mark::Run(run), line, next)
        }
        Target::Project(p) => {
            let line = format!("every run of project {p} is held, now and later, until released\n");
            let next = format!("fast-gate queue release --project {p}");
            (Mark::Project(p), line, next)
        }
    };
    queue.store.hold(&mark)?;
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("hold", steered(&mark, None))
        .next(next))
}

pub fn release(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let mark = match target(&queue, m)? {
        Target::Run(run, _) => Mark::Run(run),
        Target::Project(p) => Mark::Project(p),
    };
    let was = queue.store.release(&mark)?;
    let name = match &mark {
        Mark::Run(r) => format!("run {r}"),
        Mark::Project(p) => format!("project {p}"),
    };
    let text = if was {
        format!("{name} is released\n")
    } else {
        format!("{name} was not held\n")
    };
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("release", steered(&mark, Some(was)))
        .next("fast-gate queue"))
}

fn steered(mark: &Mark, was_held: Option<bool>) -> Steered {
    let (run, project) = match mark {
        Mark::Run(r) => (Some(r.to_string()), None),
        Mark::Project(p) => (None, Some(p.clone())),
    };
    Steered {
        run,
        project,
        was_held,
    }
}

#[derive(Debug, Serialize)]
struct Cancelled {
    run: RunId,
    state: RunState,
    /// The processes sent SIGTERM: every process that held a running run's lease.
    signalled: Vec<u32>,
}

pub fn cancel(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (_home, queue, warnings) = open()?;
    let runs: Vec<(RunId, RunState)> = match target(&queue, m)? {
        Target::Run(run, state) => vec![(run, state)],
        Target::Project(p) => project_runs(&queue, &p)?,
    };
    let snap = queue.snapshot()?;
    let mut done = Vec::new();
    for (run, state) in runs {
        let starter = snap.running.iter().find(|r| r.run == run).map(|r| r.pid);
        done.push(cancel_one(&queue, run, state, starter)?);
    }
    let mut text = String::new();
    for c in &done {
        text.push_str(&match c.state {
            RunState::Waiting => format!("run {} leaves the queue\n", c.run),
            RunState::Running => format!("run {}: SIGTERM sent to {} processes\n", c.run, c.signalled.len()),
        });
    }
    if done.is_empty() {
        text.push_str("nothing of the project waits or runs\n");
    }
    Ok(Outcome::new()
        .text(text)
        .diagnostics(warnings)
        .field("cancel", &done)
        .next("fast-gate queue"))
}

/// The processes to send SIGTERM to: every holder but this one, and but the starter while any
/// other process holds the lease.
fn to_signal(holders: Vec<u32>, starter: Option<u32>) -> Vec<u32> {
    let me = std::process::id();
    let others: Vec<u32> = holders.into_iter().filter(|p| *p != me).collect();
    let workers: Vec<u32> = others.iter().copied().filter(|p| Some(*p) != starter).collect();
    if workers.is_empty() { others } else { workers }
}

/// The holders to end. While the starter alone holds the lease, it is between its grant and its
/// command, so this waits up to two seconds for the command to start, and ends the starter only
/// when none does: a starter that does its work in its own process has no command to wait for.
fn targets(queue: &Queue, run: &RunId, starter: Option<u32>) -> Vec<u32> {
    let path = queue.store.lease_path(run);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let pids = to_signal(procs::holders(&path), starter);
        let starter_only = !pids.is_empty() && pids.iter().all(|p| Some(*p) == starter);
        if !starter_only || std::time::Instant::now() >= end {
            return pids;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn project_runs(queue: &Queue, project: &str) -> Result<Vec<(RunId, RunState)>, Failure> {
    let snap = queue.snapshot()?;
    let waiting = snap.waiting.into_iter().filter(|w| w.project == project);
    let running = snap.running.into_iter().filter(|r| r.project == project);
    Ok(waiting
        .map(|w| (w.run, RunState::Waiting))
        .chain(running.map(|r| (r.run, RunState::Running)))
        .collect())
}

fn cancel_one(
    queue: &Queue,
    run: RunId,
    state: RunState,
    starter: Option<u32>,
) -> Result<Cancelled, Failure> {
    let signalled = match state {
        RunState::Waiting => {
            queue.store.cancel(&run)?;
            Vec::new()
        }
        RunState::Running => {
            // The mark goes first: a starter that forks its command after this sees it and ends
            // the command itself, so a cancel that lands before the fork is not lost.
            queue.store.cancel(&run)?;
            let pids = targets(queue, &run, starter);
            procs::terminate(&pids)?;
            pids
        }
    };
    Ok(Cancelled {
        run,
        state,
        signalled,
    })
}

#[cfg(test)]
mod tests {
    use super::to_signal;

    #[test]
    fn the_starter_is_spared_while_its_command_holds_the_lease() {
        let me = std::process::id();
        assert_eq!(to_signal(vec![10, 11, me], Some(10)), vec![11]);
        assert_eq!(to_signal(vec![10, me], Some(10)), vec![10]);
        assert_eq!(to_signal(vec![10, 11], None), vec![10, 11]);
        assert!(to_signal(vec![me], Some(me)).is_empty());
    }
}
