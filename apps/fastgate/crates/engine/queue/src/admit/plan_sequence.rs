//! The admission plan sequence: every plan the admitter computes while a fixed script admits
//! and releases runs, with its inputs (budget, machine, live leases, waiters) and its verdicts,
//! pinned in `plan_sequence/expected.txt`. Any change to admission order, grant sizes, reserves
//! or wait reasons shows here. `FASTGATE_WRITE_GOLDEN=1` writes the file again after a
//! deliberate change.

use super::*;
use fastgate_base::amount::Amount;
use fastgate_schedule::model::{Cap, Class, Priority};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

thread_local! {
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Called by the admitter with each plan it computes on this thread.
pub(super) fn record(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: &[Ticket],
    plan: &Plan,
) {
    let mut out = String::new();
    match super::budget(limits, machine, &scan.leases) {
        Ok(b) => {
            let _ = writeln!(
                out,
                "  budget: {} threads, {} bytes; reserve {} threads, {} bytes; floor {}",
                b.threads, b.memory, b.reserve_threads, b.reserve_memory, b.floor
            );
        }
        Err(d) => {
            let _ = writeln!(out, "  budget: unreadable: {}", d.cause);
        }
    }
    let _ = writeln!(
        out,
        "  machine: {} threads, {} bytes, {} available",
        machine.threads, machine.memory_total, machine.memory_available
    );
    for live in &scan.leases {
        let t = &live.lease.ticket;
        let _ = writeln!(
            out,
            "  lease {}: {:?} {:?}, granted {} threads {} bytes",
            t.run, t.who.class, t.who.priority, live.lease.grant.threads, live.lease.grant.memory
        );
    }
    for t in tickets {
        let _ = writeln!(
            out,
            "  waiter {}: {:?} {:?}, ask {}-{} threads {} bytes{}{}",
            t.run,
            t.who.class,
            t.who.priority,
            t.ask.threads_min,
            t.ask.threads_max,
            t.ask.memory,
            if t.ask.alone { ", alone" } else { "" },
            if t.ask.slots.is_empty() {
                String::new()
            } else {
                format!(", slots {:?}", t.ask.slots)
            }
        );
    }
    for (run, verdict) in &plan.entries {
        let _ = writeln!(
            out,
            "  verdict {run}: {}",
            serde_json::to_string(verdict).expect("a verdict encodes")
        );
    }
    LOG.with(|log| log.borrow_mut().push(out));
}

fn queue(dir: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(4 * GIB)),
        memory_floor: Amount::Count(GIB / 4),
        disk_floor: Amount::Count(0),
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    q.cgroups.clear();
    q
}

fn request(words: &[&str]) -> Request {
    let [run, class, min, max, mib, rest @ ..] = words else {
        panic!("an admit step needs a run, a class, threads and memory: {words:?}");
    };
    let class = match *class {
        "edit" => Class::Edit,
        "suite" => Class::Suite,
        other => panic!("unknown class {other}"),
    };
    let mut ask = Ask {
        threads_min: min.parse().expect("threads"),
        threads_max: max.parse().expect("threads"),
        memory: mib.parse::<u64>().expect("MiB") * MIB,
        temp: None,
        slots: Default::default(),
        locks: Default::default(),
        alone: false,
    };
    match rest {
        [] => {}
        ["alone"] => ask.alone = true,
        ["connections", n] => {
            ask = ask
                .connections("pg", n.parse().expect("connections"), 5)
                .expect("a pool");
        }
        other => panic!("unknown admit option {other:?}"),
    }
    Request {
        run: RunId::new(run).expect("run ID"),
        project: "fixture".into(),
        worktree: "/fixture".into(),
        target: (*run).into(),
        class,
        priority: Priority::Normal,
        ask,
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: Cap::default(),
    }
}

fn replay() -> String {
    let dir = tempfile::tempdir().expect("queue folder");
    let q = queue(dir.path());
    let mut held: BTreeMap<String, Lease> = BTreeMap::new();
    let mut out = String::new();
    LOG.with(|log| log.borrow_mut().clear());
    for line in include_str!("plan_sequence/script.txt").lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] => continue,
            [first, ..] if first.starts_with('#') => continue,
            ["admit", rest @ ..] => {
                let _ = writeln!(out, "> {line}");
                match q.admit(request(rest), Wait::No, &mut |_| {}) {
                    Ok(lease) => {
                        let _ = writeln!(
                            out,
                            "  granted {} threads {} bytes",
                            lease.threads(),
                            lease.memory()
                        );
                        held.insert(rest[0].to_owned(), lease);
                    }
                    Err(d) => {
                        let _ = writeln!(out, "  refused {}: {}", d.code.id, d.cause);
                    }
                }
            }
            ["release", run] => {
                let _ = writeln!(out, "> {line}");
                match held.remove(*run) {
                    Some(lease) => lease.release().expect("release"),
                    None => out.push_str("  holds no lease\n"),
                }
            }
            _ => panic!("unknown step `{line}`"),
        }
        for plan in LOG.with(|log| std::mem::take(&mut *log.borrow_mut())) {
            let _ = writeln!(out, "  plan:");
            out.push_str(&plan);
        }
    }
    out
}

#[test]
fn the_admission_script_plans_as_pinned() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/admit/plan_sequence/expected.txt");
    let now = replay();
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::write(&path, &now).expect("write the plan sequence");
        return;
    }
    let committed = std::fs::read_to_string(&path).expect("the committed plan sequence");
    assert!(
        committed == now,
        "the admission plans differ from {}:\n{now}",
        path.display()
    );
}
