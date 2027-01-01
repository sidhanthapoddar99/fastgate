//! The commands that end during the timeline, and what they add to today's counts.

use super::SECOND;
use super::live::{API, NOTEBOOK};
use crate::testing::{HOME, NOW};
use fastgate_base::starter::Starter;
use fastgate_status::{
    CommandDay, CommandParts, CommandRun, Commands, Part, ReusedPass, Spread, Status, TargetDay,
};

/// When notebook's `rust` passes, and when harbor's `api` fails.
pub(super) const NOTEBOOK_ENDS: u64 = 3;
pub(super) const API_ENDS: u64 = 14;

/// The story's earlier `rust` gate of notebook, and harbor's `api` that failed today.
const NOTEBOOK_BEFORE: &str = "1a2416a88b3-40f12";
const API_BEFORE: &str = "1a2416f2a10-41d07";

/// A gate where nothing changed since the last pass: it answers from that pass.
struct Reused {
    at: u64,
    project: &'static str,
    slot: &'static str,
    by: &'static str,
    target: &'static str,
    /// What fastgate took, and what the project's own test command took, in milliseconds.
    took: u64,
    saved: u64,
}

/// The times of fastgate's public benchmarks with nothing changed: ruff's `cargo test`,
/// pydantic's `pytest` and prometheus's `go test`.
const REUSED: [Reused; 3] = [
    Reused {
        at: 5,
        project: "ruff-2b7e4a91c0d3",
        slot: "slot-2",
        by: "Codex",
        target: "ruff",
        took: 250,
        saved: 46_100,
    },
    Reused {
        at: 16,
        project: "pydantic-6c0f3e8a1b52",
        slot: "slot-1",
        by: "Claude Code",
        target: "tests",
        took: 180,
        saved: 74_100,
    },
    Reused {
        at: 22,
        project: "prometheus-9d4a7b2e6f10",
        slot: "slot-1",
        by: "Antigravity",
        target: "go",
        took: 560,
        saved: 3_600,
    },
];

pub(super) fn play(doc: &mut Status, s: u64) {
    let Part::Read(c) = &mut doc.commands else {
        return;
    };
    let mut ended: Vec<(u64, CommandRun)> = Vec::new();
    if s >= NOTEBOOK_ENDS {
        ended.push((NOTEBOOK_ENDS, notebook(c)));
    }
    if s >= API_ENDS {
        ended.push((API_ENDS, api(c)));
    }
    for r in REUSED.iter().filter(|r| s >= r.at) {
        ended.push((r.at, reused(c, r)));
    }
    ended.sort_by_key(|(at, _)| *at);
    for (_, run) in ended {
        count(c, &run);
        c.runs.insert(0, run);
    }
}

fn find(c: &Commands, id: &str) -> CommandRun {
    let run = c.runs.iter().find(|r| r.id == id);
    run.cloned().expect("the story keeps the run")
}

/// The same run under the ID of the one that ends now, its log moved with it.
fn renamed(mut run: CommandRun, id: &str) -> CommandRun {
    let old = std::mem::replace(&mut run.id, id.into());
    for t in &mut run.targets {
        t.log = t.log.as_ref().map(|l| l.replace(&old, id));
    }
    for f in &mut run.failures {
        f.log = f.log.as_ref().map(|l| l.replace(&old, id));
    }
    run
}

/// Over its usual 30 seconds, after 44: 3 to get ready, 40 of tests and 1 to finish.
fn notebook(c: &Commands) -> CommandRun {
    let mut run = renamed(find(c, NOTEBOOK_BEFORE), NOTEBOOK);
    run.command = "run".into();
    run.reused.clear();
    run.started_ms = NOW - 41_000;
    timed(&mut run, [0, 3, 0, 40, 1]);
    ran(&mut run, 3, [0, 40]);
    run
}

/// The same failure as harbor's api met earlier today, in slot-3 this time.
fn api(c: &mut Commands) -> CommandRun {
    let mut run = renamed(find(c, API_BEFORE), API);
    let before = find(c, API_BEFORE);
    run.worktree = before.worktree.replace("slot-2", "slot-3");
    run.started_by = Starter::Agent {
        name: "Antigravity".into(),
        session: None,
    };
    run.started_ms = NOW - 112_000;
    timed(&mut run, [0, 5, 80, 40, 1]);
    ran(&mut run, 5, [80, 40]);
    let ended = NOW + (API_ENDS * SECOND) as i64;
    let cause = c.causes.iter().position(|k| k.last_command == API_BEFORE);
    let mut cause = c
        .causes
        .remove(cause.expect("the cause of the earlier failure"));
    cause.commands += 1;
    (cause.last_ms, cause.last_command) = (ended, API.into());
    c.causes.insert(0, cause);
    run
}

/// Its one target started this many seconds in, and built and tested for these seconds.
fn ran(run: &mut CommandRun, start: u64, [built, tested]: [u64; 2]) {
    let t = &mut run.targets[0];
    let wall = (built + tested) * SECOND;
    let busy = t
        .cpu
        .read()
        .map_or(0.0, |c| c.cpu_ms as f64 / t.wall_ms as f64);
    (t.start_ms, t.end_ms, t.wall_ms) = (Some(start * SECOND), Some(start * SECOND + wall), wall);
    if let Part::Read(cpu) = &mut t.cpu {
        cpu.cpu_ms = (busy * wall as f64) as u64;
    }
    if let Part::Read(p) = &mut t.phases {
        p.build_ms = (built > 0).then_some(built * SECOND);
        p.test_ms = (tested > 0).then_some(tested * SECOND);
    }
}

fn timed(run: &mut CommandRun, seconds: [u64; 5]) {
    let [waited, ready, built, tested, finished] = seconds.map(|s| s * SECOND);
    run.whole_ms = waited + ready + built + tested + finished;
    run.parts = Part::Read(CommandParts {
        waited_ms: waited,
        ready_ms: ready,
        built_ms: built,
        tested_ms: tested,
        finished_ms: finished,
    });
    if let Some(threads) = &mut run.allowed_threads {
        threads.thread_ms = u64::from(threads.most) * (run.whole_ms - waited);
    }
}

fn reused(c: &Commands, r: &Reused) -> CommandRun {
    let started = NOW + (r.at * SECOND - r.took) as i64;
    let mut run = find(c, NOTEBOOK_BEFORE);
    let name = r.project.rsplit_once('-').map_or(r.project, |(n, _)| n);
    run.id = format!("{started:x}-{:x}", 0x44000 + r.at);
    run.project = r.project.into();
    run.worktree = format!("{HOME}/projects/{name}/.worktrees/{}", r.slot);
    run.started_by = Starter::Agent {
        name: r.by.into(),
        session: None,
    };
    run.started_ms = started;
    run.whole_ms = r.took;
    run.parts = Part::Read(CommandParts {
        waited_ms: 0,
        ready_ms: r.took * 4 / 5,
        built_ms: 0,
        tested_ms: 0,
        finished_ms: r.took - r.took * 4 / 5,
    });
    (run.grant_bytes, run.grant_threads) = (None, None);
    run.allowed_threads = None;
    run.targets.clear();
    run.reused = vec![ReusedPass {
        target: r.target.into(),
        origin: format!("{:x}-{:x}", started - 3_600_000, 0x3f000 + r.at),
        saved_ms: Some(r.saved),
        saved_bytes: None,
    }];
    run
}

/// Today's counts of the run's project and targets take the run.
fn count(c: &mut Commands, run: &CommandRun) {
    c.kept += 1;
    let day = day(&mut c.days, &run.project);
    if run.result == "passed" {
        day.passed += 1;
    } else {
        day.failed += 1;
    }
    day.whole.count_as(run.whole_ms, 1);
    if let Part::Read(p) = &run.parts {
        day.parts.waited_ms += p.waited_ms;
        day.parts.ready_ms += p.ready_ms;
        day.parts.built_ms += p.built_ms;
        day.parts.tested_ms += p.tested_ms;
        day.parts.finished_ms += p.finished_ms;
    }
    for t in &run.targets {
        let row = c.targets.iter_mut().find(|d| {
            d.age == 0
                && d.project == run.project
                && d.target == t.target
                && d.worktree == run.worktree
        });
        let row = row.expect("the target has a row today");
        row.runs += 1;
        row.failed += u64::from(t.status == "failed");
        row.wall_ms += t.wall_ms;
        row.cpu_wall_ms = row.cpu_wall_ms.map(|w| w + t.wall_ms);
        if let Part::Read(cpu) = &t.cpu {
            row.cpu_ms += cpu.cpu_ms;
        }
        if let Part::Read(w) = &t.writes {
            row.write_bytes += w.bytes;
        }
        if let Part::Read(p) = &t.phases {
            row.build_ms += p.build_ms.unwrap_or(0);
            row.test_ms += p.test_ms.unwrap_or(0);
        }
        if t.status == "passed" {
            row.full.count_as(t.wall_ms, 1);
        }
    }
    for pass in &run.reused {
        let template = c.targets.iter().find(|d| d.age == 0);
        let template = template.cloned().expect("a target ran today");
        c.targets.insert(0, saved(template, run, pass));
    }
}

fn day<'a>(days: &'a mut Vec<CommandDay>, project: &str) -> &'a mut CommandDay {
    let at = days.iter().position(|d| d.age == 0 && d.project == project);
    let at = at.unwrap_or_else(|| {
        days.insert(
            0,
            CommandDay {
                age: 0,
                project: project.into(),
                narrowed: false,
                passed: 0,
                failed: 0,
                not_run: 0,
                interrupted: 0,
                whole: Spread::default(),
                parts: CommandParts {
                    waited_ms: 0,
                    ready_ms: 0,
                    built_ms: 0,
                    tested_ms: 0,
                    finished_ms: 0,
                },
                parts_unknown: 0,
            },
        );
        0
    });
    &mut days[at]
}

/// A target that answered from its last pass: no run of its own, and the time it saved.
fn saved(template: TargetDay, run: &CommandRun, pass: &ReusedPass) -> TargetDay {
    TargetDay {
        project: run.project.clone(),
        kind: "test".into(),
        target: pass.target.clone(),
        worktree: run.worktree.clone(),
        narrowed: run.filter.is_some(),
        runs: 0,
        failed: 0,
        wall_ms: 0,
        reused: 1,
        saved_ms: pass.saved_ms.unwrap_or(0),
        saved_unknown: 0,
        write_bytes: 0,
        write_unknown: 0,
        ram_bytes: 0,
        ram_unknown: 0,
        saved_bytes: pass.saved_bytes.unwrap_or(0),
        saved_bytes_unknown: u64::from(pass.saved_bytes.is_none()),
        cpu_ms: 0,
        cpu_unknown: 0,
        cpu_wall_ms: Some(0),
        build_ms: 0,
        test_ms: 0,
        phases_unknown: 0,
        phases_wall_ms: None,
        first_commit: None,
        full: Spread::default(),
        ..template
    }
}
