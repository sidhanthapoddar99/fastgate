//! What runs and waits at each second of the timeline, fastgate's share, and the machine around it.

use super::SECOND;
use super::done::{API_ENDS, NOTEBOOK_ENDS};
use crate::testing::story::{allowed, looked};
use fastgate_base::allowance::HeldBack;
use fastgate_status::{Part, Point, QueueView, Running, Share, ShareRow, Status, Waiting};

const GIB: f64 = (1_u64 << 30) as f64;
pub(super) const NOTEBOOK: &str = "1a2417b5922-43c8e";
pub(super) const API: &str = "1a2417b4c11-43a02";
const WEB: &str = "1a2417b5d8d-43a99";
const FASTGATE: &str = "1a2417b5e31-43d40";
/// What the machine's other programs use, as at the story's clock: threads kept busy, and GiB.
const OTHERS: (f64, f64) = (4.3, 22.7);
/// The machine's chart covers this much.
const CHART_MS: u64 = 600 * SECOND;

pub(super) fn play(doc: &mut Status, s: u64) {
    let Part::Read(first) = &doc.queue else {
        return;
    };
    let first = first.clone();
    let now = queue(&first, s);
    if let Part::Read(share) = &mut doc.share {
        share_of(share, &now);
    }
    let Part::Read(machine) = &mut doc.machine else {
        return;
    };
    let total = machine.memory_total;
    let reading = point(&now, s, total);
    machine.busy_threads = reading.busy_threads;
    machine.load1 = round(reading.busy_threads.unwrap_or(0.0) + 1.5);
    machine.memory_available = reading.memory_available.unwrap_or(0);
    let end = doc.at_ms;
    doc.recent.retain(|p| p.at_ms + CHART_MS > end);
    for k in 1..=s {
        let mut p = point(&queue(&first, k), k, total);
        p.at_ms = end - (s - k) * SECOND;
        doc.recent.push(p);
    }
    doc.queue = Part::Read(now);
}

/// A swing between -1 and 1 that is 0 at the story's clock.
fn wave(s: u64, every: f64) -> f64 {
    (s as f64 / every * std::f64::consts::TAU).sin()
}

fn round(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn queue(first: &QueueView, s: u64) -> QueueView {
    let mut q = first.clone();
    let by = s * SECOND;
    for (n, r) in q.running.iter_mut().enumerate() {
        r.running_ms += by;
        wobble(r, s, n as f64);
    }
    for w in &mut q.waiting {
        w.waited_ms += by;
        w.estimate_ms = w.estimate_ms.map(|e| e.saturating_sub(by));
    }
    if s >= NOTEBOOK_ENDS {
        q.running.retain(|r| r.run != NOTEBOOK);
        let web = take(&mut q.waiting, WEB);
        q.running.push(started(
            &web,
            s - NOTEBOOK_ENDS,
            (7, 58),
            (6.8, 9.5),
            41_388,
        ));
    }
    if s >= API_ENDS {
        q.running.retain(|r| r.run != API);
        let fastgate = take(&mut q.waiting, FASTGATE);
        q.running.push(started(
            &fastgate,
            s - API_ENDS,
            (10, 172),
            (9.4, 4.6),
            41_502,
        ));
    } else if s >= NOTEBOOK_ENDS {
        // First in line now, for the threads that harbor's api holds.
        let held: Vec<String> = q.running.iter().map(|r| r.run.clone()).collect();
        let w = q.waiting.iter_mut().find(|w| w.run == FASTGATE);
        let w = w.expect("fastgate waits until api ends");
        w.place = 1;
        w.ahead.clear();
        w.why = "it needs 8 threads and 0 are free".into();
        w.estimate_ms = Some((28 - s) * SECOND);
        w.holding = held;
    }
    looked(&mut q);
    q
}

fn take(waiting: &mut Vec<Waiting>, run: &str) -> Waiting {
    let at = waiting.iter().position(|w| w.run == run);
    waiting.remove(at.expect("the run waits in the story"))
}

/// A running run's use moves a little each second.
fn wobble(r: &mut Running, s: u64, seed: f64) {
    if let Some(cpu) = &mut r.cpu_threads {
        *cpu = round(*cpu + 0.4 * wave(s, 5.0 + seed));
    }
    if let Some(held) = &mut r.memory_now {
        *held = (*held as f64 + 0.2 * GIB * wave(s, 7.0 + seed)) as u64;
    }
}

/// A waiting run that started `for_s` seconds ago with these threads, its usual seconds, and the
/// threads it keeps busy and the GiB it holds once it is under way.
fn started(
    w: &Waiting,
    for_s: u64,
    (threads, usual_s): (u32, u64),
    (cpu, held): (f64, f64),
    pid: u32,
) -> Running {
    let ramp = ((for_s + 1) as f64 / 4.0).min(1.0);
    let run = Running {
        run: w.run.clone(),
        project: w.project.clone(),
        worktree: w.worktree.clone(),
        target: w.target.clone(),
        class: w.class.clone(),
        priority: w.priority.clone(),
        started_by: w.started_by.clone(),
        fastgate: Some("0.1.230".into()),
        filter: None,
        threads,
        threads_max: Some(w.threads_max),
        start: None,
        start_reason: None,
        thread_sharing: Default::default(),
        thread_use: None,
        memory_use: None,
        past: Vec::new(),
        memory: w.memory,
        memory_now: Some((held * ramp * GIB) as u64),
        cpu_threads: Some(round(cpu * ramp)),
        running_ms: for_s * SECOND,
        usual_ms: Some(usual_s * SECOND),
        pid,
        holder_alive: true,
        charged: true,
        parent_project: None,
        claim: false,
        targets: None,
        steps: Vec::new(),
        note: None,
    };
    allowed(run, 0.9, Some(HeldBack::OtherRuns))
}

fn share_of(share: &mut Share, q: &QueueView) {
    let mut rows: Vec<ShareRow> = Vec::new();
    for r in &q.running {
        let at = rows.iter().position(|row| row.project == r.project);
        let row = match at {
            Some(at) => &mut rows[at],
            None => {
                rows.push(ShareRow {
                    project: r.project.clone(),
                    runs: 0,
                    charged_runs: 0,
                    threads_granted: 0,
                    memory_granted: 0,
                    cpu_threads: Some(0.0),
                    memory: Some(0),
                    counted_in: Vec::new(),
                });
                rows.last_mut().expect("just pushed")
            }
        };
        row.runs += 1;
        row.charged_runs += 1;
        row.threads_granted += r.threads;
        row.memory_granted += r.memory;
        row.cpu_threads = Some(round(
            row.cpu_threads.unwrap_or(0.0) + r.cpu_threads.unwrap_or(0.0),
        ));
        row.memory = Some(row.memory.unwrap_or(0) + r.memory_now.unwrap_or(0));
    }
    let cpu = round(rows.iter().filter_map(|r| r.cpu_threads).sum());
    let memory = rows.iter().filter_map(|r| r.memory).sum();
    share.runs = q.running.len() as u32;
    share.threads_granted = rows.iter().map(|r| r.threads_granted).sum();
    share.memory_granted = rows.iter().map(|r| r.memory_granted).sum();
    (share.cpu_threads, share.cpu_threads_measured) = (Some(cpu), cpu);
    (share.memory, share.memory_measured) = (Some(memory), memory);
    share.projects = rows;
}

/// The machine at second `s`, for the chart and its numbers now.
fn point(q: &QueueView, s: u64, total: u64) -> Point {
    let own = round(q.running.iter().filter_map(|r| r.cpu_threads).sum());
    let held: u64 = q.running.iter().filter_map(|r| r.memory_now).sum();
    let (cpu, memory) = OTHERS;
    let others = ((memory + 0.3 * wave(s, 11.0)) * GIB) as u64;
    Point {
        at_ms: 0,
        busy_threads: Some(round(own + cpu + 0.6 * wave(s, 7.0))),
        memory_available: Some(total.saturating_sub(held + others)),
        fastgate_cpu: Some(own),
        fastgate_memory: Some(held),
    }
}
