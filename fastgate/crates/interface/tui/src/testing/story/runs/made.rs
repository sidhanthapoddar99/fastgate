//! Commands and their targets from a few numbers each.

use super::super::{GIB, SECOND, starter, tree};
use super::log_of;
use fastgate_status::{
    AllowedThreads, CaseCounts, CommandFailure, CommandParts, CommandRun, Cpu, Held, Part,
    ReusedPass, ShownBy, TargetCost, TargetPhases, Writes,
};

/// One target that ran: kind, name, start, seconds built and tested, tenths of a GB, threads
/// kept busy, most memory in GiB, and tests passed, failed and skipped.
pub(super) struct Ran(
    pub(super) &'static str,
    pub(super) &'static str,
    pub(super) u64,
    pub(super) [u64; 2],
    pub(super) u64,
    pub(super) f64,
    pub(super) f64,
    pub(super) [u32; 3],
);

pub(super) fn cost(project: &str, run: &str, ran: &Ran) -> TargetCost {
    let Ran(kind, target, start, [built, tested], tenths, threads, peak, cases) = ran;
    let wall = built + tested;
    let [passed, failed, skipped] = *cases;
    let bad = failed > 0 || (*kind == "lint" && tenths == &0);
    TargetCost {
        kind: (*kind).into(),
        target: (*target).into(),
        status: if bad { "failed" } else { "passed" }.into(),
        start_ms: Some(start * SECOND),
        end_ms: Some((start + wall) * SECOND),
        wall_ms: wall * SECOND,
        cases: (*kind == "test").then_some(CaseCounts {
            passed,
            failed,
            skipped,
            not_run: 0,
            overlap: None,
        }),
        writes: Part::Read(Writes {
            bytes: tenths * 100_000_000,
            source: "cgroup-io".into(),
        }),
        cpu: Part::Read(Cpu {
            cpu_ms: (threads * (wall * SECOND) as f64) as u64,
            waiting_ms: Some(0),
        }),
        phases: Part::Read(TargetPhases {
            build_ms: (*built > 0).then_some(built * SECOND),
            test_ms: (*tested > 0).then_some(tested * SECOND),
            lock_wait_ms: Some(0),
        }),
        placement: (*built > 0).then(|| "disk".into()),
        placement_reason: (*built > 0).then(|| "no RAM cache limit is set".into()),
        peak_bytes: Some((peak * GIB as f64) as u64),
        average_bytes: Some((peak * 0.6 * GIB as f64) as u64),
        log: Some(log_of(project, run, target)),
        why_ran: None,
        ram_bytes: Some(0),
        ram_skipped: (*built > 0).then(|| "no RAM cache limit is set".into()),
        held: Held::default(),
    }
}

/// A short ID as the store gives one: 12 hexadecimal digits that the same run always has.
fn short_id(id: &str) -> String {
    let of = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{:012x}", of >> 16)
}

/// How the run with this ID shows what it found.
pub(in crate::testing::story) fn shown_by(id: &str) -> ShownBy {
    ShownBy {
        fastgate: "0.1.230".into(),
        short_id: Some(short_id(id)),
    }
}

/// What most runs share. `parts` are seconds.
pub(super) fn run(
    id: &str,
    project: &str,
    slot: &str,
    started: i64,
    parts: [u64; 5],
    ran: &[Ran],
) -> CommandRun {
    let [waited, ready, built, tested, finished] = parts.map(|s| s * SECOND);
    let targets: Vec<TargetCost> = ran.iter().map(|r| cost(project, id, r)).collect();
    let failed = targets.iter().any(|t| t.status == "failed");
    CommandRun {
        id: id.into(),
        short_id: Some(short_id(id)),
        project: project.into(),
        worktree: tree(project, slot),
        worktree_gone: false,
        command: "run".into(),
        result: if failed { "failed" } else { "passed" }.into(),
        started_ms: started,
        commit: Some("4be19c2".into()),
        filter: None,
        fastgate: "0.1.230".into(),
        whole_ms: parts.iter().sum::<u64>() * SECOND,
        parts: Part::Read(CommandParts {
            waited_ms: waited,
            ready_ms: ready,
            built_ms: built,
            tested_ms: tested,
            finished_ms: finished,
        }),
        wait_reason: (waited > 0).then(|| "needs 24.0 GiB, 8.1 GiB is free".into()),
        wait_kind: (waited > 0).then(|| "memory".into()),
        args: None,
        started_by: starter(slot),
        edited: None,
        grant_bytes: Some(24 * GIB),
        grant_threads: Some(24),
        allowed_threads: Some(AllowedThreads {
            least: 24,
            most: 24,
            thread_ms: 24 * (ready + built + tested + finished),
        }),
        targets,
        reused: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

pub(super) fn lint(
    id: &str,
    project: &str,
    slot: &str,
    started: i64,
    parts: [u64; 5],
    ran: &[Ran],
) -> CommandRun {
    CommandRun {
        command: "lint".into(),
        ..run(id, project, slot, started, parts, ran)
    }
}

/// The same as a gate, with the targets whose earlier pass it used.
pub(super) fn gate(run: CommandRun, reused: &[(&str, Option<u64>)]) -> CommandRun {
    let pass = |(target, saved): &(&str, Option<u64>)| ReusedPass {
        target: (*target).into(),
        origin: "1a23b1c7d55-39f20".into(),
        saved_ms: saved.map(|s| s * SECOND),
        saved_bytes: saved.map(|s| s * 40_000_000),
    };
    CommandRun {
        command: "gate".into(),
        reused: reused.iter().map(pass).collect(),
        ..run
    }
}

pub(super) fn failing(mut run: CommandRun, failure: CommandFailure) -> CommandRun {
    run.result = failure.status.clone();
    run.failures.push(failure);
    run
}
