//! Four edited checkouts share either a cgroup or the machine's free memory.
use super::super::{growth::growing, memory::under};
use super::*;
use crate::model::Limits;

fn batch(slice: bool, room: u64, count: usize, busy: bool) -> Plan {
    changed(slice, room, count, busy, |_| {})
}

fn changed(slice: bool, room: u64, count: usize, busy: bool, adjust: impl Fn(&mut Waiter)) -> Plan {
    let available = if slice { 128 } else { room };
    let m = Machine::fixed(16, 128 * GIB, available * GIB);
    let b = Limits::fixture(0).budget(&m).unwrap();
    let mut waiting = Vec::new();
    for i in 0..count {
        let mut t = growing(&format!("run{i}"), (1, 16), i as u64);
        t.who.worktree = format!("/tree{i}").into();
        t.policy.kept = b.kept();
        t.pace = Some(Pace {
            wall_ms: if busy { 87_854 } else { 11_516 },
            millithreads: if busy { 13_413 } else { 7253 },
        });
        let ask = if busy { 27 } else { 17 } * GIB / 2;
        t.ask.memory = ask;
        let g = t.ask.grow.as_mut().unwrap();
        g.known = ask * 4 / 5;
        g.known_ms = 60_000;
        g.wanted = ask;
        let mut w = under(t, room, 0);
        if !slice {
            w.bounds.clear();
            w.ticket.bounds.clear();
        }
        adjust(&mut w);
        waiting.push(w);
    }
    plan(&b, &m, &[], &waiting, 100)
}

#[test]
fn memory_parts_allow_four_when_each_part_covers_the_known_use() {
    for slice in [true, false] {
        let p = batch(slice, 28, 4, false);
        assert_eq!(grants(&p), [(4, 7); 4], "{p:?}");
    }
}

#[test]
fn memory_parts_allow_two_busy_builds_instead_of_one() {
    for slice in [true, false] {
        let p = batch(slice, 28, 4, true);
        assert_eq!(grants(&p), [(8, 14); 2], "{p:?}");
    }
}

#[test]
fn memory_parts_leave_uncontended_grants_and_known_floors_alone() {
    for slice in [true, false] {
        assert_eq!(grants(&batch(slice, 28, 1, false)), [(16, 22)]);
        assert_eq!(grants(&batch(slice, 96, 4, false)), [(4, 8); 4]);
        assert_eq!(grants(&batch(slice, 96, 4, true)), [(16, 32)]);
        assert_eq!(grants(&batch(slice, 20, 4, true)).len(), 1);
    }
}

/// Every starter runs the planner for its own ticket. The last one can have
/// nobody behind it when it sees only the memory that the others left.
#[test]
fn memory_parts_keep_the_solo_offer_for_every_grant() {
    for slice in [true, false] {
        let plan = batch(slice, 28, 4, false);
        for (_, verdict) in &plan.entries {
            let Verdict::Granted { unsplit, .. } = verdict else {
                panic!("{verdict:?}");
            };
            assert_eq!(*unsplit, Some(45 * GIB / 2));
        }
        let solo = batch(slice, 28, 1, false);
        assert!(matches!(
            solo.entries[0].1,
            Verdict::Granted { unsplit: None, .. }
        ));
    }
}

fn receipts(plan: &Plan) -> Vec<(u32, u64)> {
    plan.entries
        .iter()
        .filter_map(|(_, v)| match v {
            Verdict::Granted {
                threads, memory, ..
            } => Some((*threads, *memory)),
            _ => None,
        })
        .collect()
}

#[test]
fn memory_parts_leave_the_exact_unpressured_offer() {
    for slice in [true, false] {
        let alone = batch(slice, 28, 1, false);
        assert_eq!(receipts(&alone), [(16, 45 * GIB / 2)]);
        let together = batch(slice, 96, 4, false);
        assert_eq!(receipts(&together), [(4, 17 * GIB / 2); 4]);
        let busy = batch(slice, 96, 4, true);
        assert_eq!(receipts(&busy), [(16, 32 * GIB)]);
    }
}

#[test]
fn memory_parts_exclude_private_limits_and_outside_claims() {
    let different = changed(true, 28, 2, true, |w| {
        let dir = w.ticket.who.worktree.clone();
        w.ticket.bounds[0] = dir.clone();
        w.bounds[0].dir = dir;
    });
    assert_eq!(receipts(&different), [(16, 55 * GIB / 2)]);
    for adjust in [
        (|t: &mut Ticket| t.ask.grow.as_mut().unwrap().base = GIB) as fn(&mut Ticket),
        |t| t.ask.grow.as_mut().unwrap().min_memory = 15 * GIB,
        |t| t.ask.grow.as_mut().unwrap().known = 0,
        |t| {
            t.ask.slots.insert(
                "one".into(),
                Slot {
                    count: 1,
                    capacity: 1,
                },
            );
        },
        |t| t.pace = None,
    ] {
        let p = changed(true, 28, 2, true, |w| adjust(&mut w.ticket));
        assert_eq!(widths(&p), [16], "{p:?}");
    }
}

#[test]
fn memory_parts_leave_a_full_width_tie_unchanged() {
    let p = changed(false, 28, 2, true, |w| {
        w.ticket.pace.as_mut().unwrap().millithreads = 16_000;
    });
    assert_eq!(receipts(&p), [(16, 55 * GIB / 2)]);
}
