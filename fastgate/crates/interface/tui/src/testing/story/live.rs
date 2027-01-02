//! What goes on at the moment: the machine, the queue, the last ten minutes and the disk.

use super::{AGENT_KS, FASTGATE, GB, GIB, HARBOR, MINUTE, NOW, SECOND, days, starter, tree};
use fastgate_base::allowance::{HeldBack, MemoryUse, ThreadUse};
use fastgate_status::{
    Budget, Clock, DiskDay, DiskFolder, DiskView, DiskWear, Disks, Machine, Moment, OnDisks, Part,
    Point, Pressure, QueueView, Running, Share, ShareRow, Waiting,
};

pub(super) const READ: Clock = Clock {
    read_at_ms: NOW as u64 - 700,
    every_ms: 1_000,
};

fn gib(n: f64) -> u64 {
    (n * GIB as f64) as u64
}

pub(super) fn machine() -> Machine {
    Machine {
        threads: 32,
        busy_threads: Some(23.1),
        load1: 24.6,
        ram_build_bytes: None,
        memory_total: 64 * GIB,
        memory_available: gib(22.7),
        swap_total: Some(0),
        swap_free: Some(0),
        pressure: Pressure {
            cpu_some10: Some(4.1),
            memory_some10: Some(0.3),
            memory_full10: Some(0.0),
            io_some10: Some(1.2),
            io_full10: Some(0.4),
        },
        notes: Vec::new(),
    }
}

pub(super) fn queue() -> QueueView {
    let [api, gate, rust] = running_ones();
    let mut q = QueueView {
        clock: READ,
        containment: "systemd".into(),
        budget: Budget {
            threads: 24,
            memory: 48 * GIB,
            reserve_threads: 8,
            reserve_memory: 16 * GIB,
            floor: gib(1.5),
        },
        thread_use: None,
        memory_use: None,
        running: vec![
            allowed(api, 0.93, Some(HeldBack::Memory)),
            allowed(gate, 0.88, Some(HeldBack::OwnTests)),
            allowed(rust, 0.95, None),
        ],
        waiting: vec![web(), fastgate()],
        damaged: Vec::new(),
        memory_start_block: None,
    };
    looked(&mut q);
    q
}

fn running_ones() -> [Running; 3] {
    [
        running(
            "1a2417b4c11-43a02",
            HARBOR,
            "slot-3",
            "api",
            [112, 140],
            (10, 24.0),
            (9.6, 11.2),
        ),
        running(
            "1a2417b5a90-43b17",
            FASTGATE,
            "slot-4",
            "gate",
            [34, 190],
            (7, 12.0),
            (6.3, 6.0),
        ),
        running(
            "1a2417b5922-43c8e",
            AGENT_KS,
            "main",
            "rust",
            [41, 30],
            (3, 3.9),
            (2.9, 1.4),
        ),
    ]
}

/// The run with the part that it used of what it was allowed, and why it is allowed no more.
pub(in crate::testing) fn allowed(r: Running, used: f64, why: Option<HeldBack>) -> Running {
    Running {
        thread_use: Some(ThreadUse {
            maximum: r.threads_max.unwrap_or(u32::MAX).min(24),
            allowed_now: r.threads,
            busy: r.cpu_threads,
            used: Some(used),
            held_back_by: why,
        }),
        memory_use: Some(MemoryUse {
            maximum: 48 * GIB,
            allowed_now: r.memory,
            in_use: r.memory_now,
        }),
        ..r
    }
}

/// The looks at each run until the queue's clock, and all runs together.
pub(in crate::testing) fn looked(q: &mut QueueView) {
    for r in &mut q.running {
        look(r, q.clock.read_at_ms);
    }
    let runs = &q.running;
    let busy: Option<f64> = runs.iter().map(|r| r.cpu_threads).sum();
    q.thread_use = Some(ThreadUse {
        maximum: q.budget.threads,
        allowed_now: runs.iter().map(|r| r.threads).sum(),
        busy: busy.map(|busy| (busy * 10.0).round() / 10.0),
        used: Some(0.92),
        held_back_by: None,
    });
    q.memory_use = Some(MemoryUse {
        maximum: q.budget.memory,
        allowed_now: runs.iter().map(|r| r.memory).sum(),
        in_use: runs.iter().map(|r| r.memory_now).sum(),
    });
}

/// One look a second for as long as the run goes. It began on half of its threads, and has had all
/// that it has now from a third of its time on.
pub(super) fn look(r: &mut Running, now_ms: u64) {
    let ran = r.running_ms / SECOND;
    let (threads, busy, memory, in_use) = (r.threads, r.cpu_threads, r.memory, r.memory_now);
    let moment = |s: u64| {
        let allowed = match s * 3 < ran {
            true => threads.div_ceil(2),
            false => threads,
        };
        Moment {
            at_ms: now_ms.saturating_sub((ran - s) * SECOND),
            allowed,
            busy: busy.map(|busy| busy * f64::from(allowed) / f64::from(threads.max(1))),
            memory_allowed: memory,
            memory_in_use: in_use,
        }
    };
    r.past = (0..=ran).map(moment).collect();
}

fn running(
    run: &str,
    project: &str,
    slot: &str,
    target: &str,
    [for_s, usual_s]: [u64; 2],
    (threads, memory): (u32, f64),
    (busy, held): (f64, f64),
) -> Running {
    Running {
        run: run.into(),
        project: project.into(),
        worktree: tree(project, slot).into(),
        target: target.into(),
        class: "suite".into(),
        priority: "normal".into(),
        started_by: starter(slot),
        fastgate: Some("0.1.230".into()),
        filter: None,
        threads,
        threads_max: Some(24),
        start: None,
        start_reason: Some(format!("Started on {threads} of the 24 requested.")),
        thread_sharing: Default::default(),
        thread_use: None,
        memory_use: None,
        past: Vec::new(),
        memory: gib(memory),
        memory_now: Some(gib(held)),
        cpu_threads: Some(busy),
        running_ms: for_s * SECOND,
        usual_ms: Some(usual_s * SECOND),
        pid: 41_230,
        holder_alive: true,
        charged: true,
        parent_project: None,
        claim: false,
        targets: None,
        steps: Vec::new(),
        note: None,
    }
}

/// The first in line. It waits for memory, which the first running one gives back.
fn web() -> Waiting {
    Waiting {
        memory_detail: None,
        run: "1a2417b5d8d-43a99".into(),
        project: HARBOR.into(),
        worktree: tree(HARBOR, "slot-2").into(),
        target: "web".into(),
        class: "suite".into(),
        priority: "normal".into(),
        started_by: starter("slot-2"),
        fastgate: Some("0.1.230".into()),
        threads_min: 4,
        threads_max: 8,
        memory: 12 * GIB,
        service_bytes: 0,
        waited_ms: 48 * SECOND,
        place: 1,
        kind: Some("memory".into()),
        why: "it needs 12.0 GiB and 8.1 GiB of fastgate's budget is free".into(),
        expected_ms: Some(58 * SECOND),
        ahead: Vec::new(),
        // Every run takes some of what it needs.
        holding: [
            "1a2417b4c11-43a02",
            "1a2417b5a90-43b17",
            "1a2417b5922-43c8e",
        ]
        .map(str::to_owned)
        .into(),
        estimate_ms: Some(28 * SECOND),
    }
}

fn fastgate() -> Waiting {
    Waiting {
        memory_detail: None,
        run: "1a2417b5e31-43d40".into(),
        project: FASTGATE.into(),
        worktree: tree(FASTGATE, "slot-1").into(),
        started_by: starter("slot-1"),
        target: "fastgate".into(),
        threads_min: 8,
        threads_max: 16,
        memory: 6 * GIB,
        service_bytes: 0,
        waited_ms: 12 * SECOND,
        place: 2,
        kind: Some("threads".into()),
        why: "it needs 8 threads and 4 are free".into(),
        expected_ms: Some(172 * SECOND),
        ahead: vec!["1a2417b5d8d-43a99".into()],
        estimate_ms: Some(156 * SECOND),
        ..web()
    }
}

pub(super) fn share() -> Share {
    let queue = queue();
    let rows = queue.running.iter().map(|r| ShareRow {
        project: r.project.clone(),
        runs: 1,
        charged_runs: 1,
        threads_granted: r.threads,
        memory_granted: r.memory,
        cpu_threads: r.cpu_threads,
        memory: r.memory_now,
        counted_in: Vec::new(),
    });
    let rows: Vec<ShareRow> = rows.collect();
    let (cpu, memory) = (18.8, rows.iter().filter_map(|r| r.memory).sum());
    Share {
        clock: READ,
        runs: 3,
        unmeasured: 0,
        unreadable_leases: 0,
        threads_granted: rows.iter().map(|r| r.threads_granted).sum(),
        memory_granted: rows.iter().map(|r| r.memory_granted).sum(),
        cpu_threads: Some(cpu),
        memory: Some(memory),
        cpu_threads_measured: cpu,
        memory_measured: memory,
        projects: rows,
    }
}

/// One point a second for ten minutes. For twenty seconds of them the machine slept.
pub(super) fn recent() -> Vec<Point> {
    let wave = |s: u64, slow: f64| ((s as f64 / slow).sin() + 1.0) / 2.0;
    (0..600_u64)
        .rev()
        .filter(|ago| !(300..320).contains(ago))
        .map(|ago| {
            let own = if ago == 0 {
                18.8
            } else {
                2.0 + 16.0 * wave(ago, 60.0)
            };
            let held = if ago == 0 {
                18.6
            } else {
                3.0 + 15.0 * wave(ago, 80.0)
            };
            let busy = if ago == 0 {
                23.1
            } else {
                own + 3.0 + 2.0 * wave(ago, 7.0)
            };
            Point {
                at_ms: NOW as u64 - ago * SECOND,
                busy_threads: Some(busy),
                memory_available: Some(gib(if ago == 0 { 22.7 } else { 41.3 - held })),
                fastgate_cpu: Some(own),
                fastgate_memory: Some(gib(held)),
            }
        })
        .collect()
}

pub(super) fn disks() -> Disks {
    let days = [611, 637, 655, 690, 764, 811, 702];
    let day = |(age, gb): (u32, u64)| DiskDay {
        age,
        day: String::new(),
        bytes: gb * GB,
        since_ms: days::began(age),
        partial: false,
    };
    let folder = |what: &str| DiskFolder {
        floor_bytes: Some(100 * GB),
        level: Some(fastgate_status::SpaceLevel::Fine),
        what: what.into(),
        on: Part::Read(OnDisks {
            disks: vec!["nvme2n1".into()],
        }),
        free: Some(429 * GB),
        total: Some(2_000 * GB),
    };
    Disks {
        disks: vec![DiskView {
            name: "nvme2n1".into(),
            model: Some("XPG Gammix S70".into()),
            write_rate: Some(212_000_000),
            wear: Part::Read(DiskWear {
                percent_used: 3,
                written: 63_100 * GB,
                asked_at_ms: NOW as u64 - 4 * MINUTE,
            }),
            wear_fix: None,
            days: (0..7).zip(days).map(day).collect(),
        }],
        folders: vec![folder("home"), folder("folder")],
        read_at_ms: NOW as u64 - 900,
    }
}
