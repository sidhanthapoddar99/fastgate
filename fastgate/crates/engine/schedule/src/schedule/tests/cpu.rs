//! A settled run can leave CPU for another run. Its other claims still stand.

use super::*;
use crate::model::Pace;
use fastgate_base::widths::Cores;

fn measured(busy: f64, reserve: u64, leases: &[Live], asks: Vec<Ticket>) -> Plan {
    let (mut machine, budget) = eight(busy, reserve);
    machine.cpu_window_ms = Some(1_000);
    plan(&budget, &machine, leases, &keeping(&budget, asks), 100_000)
}

fn wide(name: &str) -> Ticket {
    ticket(name, name, Class::Suite, (1, 8), 1, 0)
}

#[test]
fn idle_cpu_is_available_even_without_individual_slice_counters() {
    let held = live(wide("old"), 8);
    for (busy, free) in [(0.0, 8), (1.9, 6), (6.5, 1)] {
        let p = measured(busy, 0, std::slice::from_ref(&held), vec![wide("new")]);
        assert_eq!(granted(&p), [("new".into(), free)]);
    }
    let p = measured(8.0, 0, &[held], vec![wide("new")]);
    assert!(granted(&p).is_empty());
}

/// Five runs' worth of cores at one look: this run's own, one that is measured, one that has just
/// begun, and what is left for other programs.
#[test]
fn what_a_look_saw_is_what_the_plan_counts_beside_the_run() {
    let (mut machine, _) = eight(6.5, 0);
    let mut own = live(wide("own"), 3);
    own.cpu_threads = Some(1.25);
    let mut peer = live(wide("peer"), 2);
    peer.cpu_threads = Some(1.5);
    let mut young = live(wide("young"), 1);
    (young.cpu_threads, young.age_ms) = (Some(0.0), 10);
    let registration = own.lease.ticket.registration();
    let mut leases = [own, peer, young];
    let mut look = |change: fn(&mut Machine, &mut [Live; 3])| {
        change(&mut machine, &mut leases);
        let saw = saw(&machine, &leases, Some(&registration));
        let known = [saw.busy, saw.starting, saw.others].map(|c| c.map(Cores::number));
        (saw.granted.number(), known)
    };
    assert_eq!(
        look(|_, _| {}),
        (3.0, [None; 3]),
        "no time was measured, so nobody knows"
    );
    let all = [Some(1.5), Some(1.0), Some(3.75)];
    assert_eq!(look(|m, _| m.cpu_window_ms = Some(1_000)), (3.0, all));
    let peer_unknown = look(|_, leases| leases[1].cpu_threads = None);
    assert_eq!(peer_unknown, (3.0, [None, Some(1.0), Some(3.25)]));
}

/// Two of the eight threads are the reserve, so what others keep busy beyond two is taken.
#[test]
fn a_wait_names_the_programs_that_take_the_threads() {
    let mut held = live(wide("old"), 6);
    held.cpu_threads = Some(1.0);
    let waits = |busy: f64, held: &Live, ask: Ticket| {
        reason(
            &measured(busy, 2, std::slice::from_ref(held), vec![ask]),
            "new",
        )
    };
    let text = crate::reason::reason_text;
    let full = waits(8.0, &held, wide("new"));
    assert_eq!(
        text(&full),
        "it needs 1 thread and 0 are free; other programs use 7 of 8 cores, fastgate's runs 1"
    );
    let two = ticket("new", "new", Class::Suite, (2, 8), 1, 0);
    assert_eq!(
        text(&waits(7.0, &held, two)),
        "it needs 2 threads and 1 is free; other programs use 6 of 8 cores, fastgate's runs 1"
    );
    // The others keep to the reserve here, and a young run may still use all it was granted.
    held.cpu_threads = Some(6.0);
    assert_eq!(
        text(&waits(8.0, &held, wide("new"))),
        "it needs 1 thread and 0 are free"
    );
    (held.cpu_threads, held.age_ms) = (Some(0.0), 10);
    assert_eq!(
        text(&waits(4.0, &held, wide("new"))),
        "it needs 1 thread and 0 are free"
    );
}

/// Before the first window the load is a guess, which is no number to show.
#[test]
fn a_wait_without_a_measured_window_names_nobody() {
    let (m, b) = eight(8.0, 2);
    let p = plan(&b, &m, &[], &keeping(&b, vec![wide("new")]), 100_000);
    let outside = None;
    assert_eq!(
        reason(&p, "new"),
        Reason::Threads {
            need: 1,
            free: 0,
            outside
        }
    );
}

#[test]
fn a_sample_does_not_fund_two_grants_with_the_same_spare_cpu() {
    let mut held = live(wide("old"), 6);
    held.cpu_threads = Some(2.0);
    // Two busy here and three elsewhere. Two of those three fit the reserve.
    let p = measured(5.0, 2, &[held], vec![wide("a"), wide("b")]);
    assert_eq!(granted(&p), [("a".into(), 3)]);
}

#[test]
fn a_new_grant_keeps_its_width_until_seen_for_a_whole_window() {
    let mut held = live(wide("old"), 8);
    held.age_ms = 999;
    held.cpu_threads = Some(0.0);
    let p = measured(0.0, 0, std::slice::from_ref(&held), vec![wide("new")]);
    assert!(granted(&p).is_empty());
    held.age_ms = 1_000;
    let p = measured(0.0, 0, &[held], vec![wide("new")]);
    assert_eq!(granted(&p), [("new".into(), 8)]);
}

#[test]
fn the_probe_default_is_not_a_measurement_of_an_idle_host() {
    let (m, b) = idle_eight(0.0);
    let held = live(wide("old"), 8);
    let p = plan(&b, &m, &[held], &keeping(&b, vec![wide("new")]), 100_000);
    assert!(granted(&p).is_empty());
}

#[test]
fn an_idle_run_ending_soon_will_not_free_another_eight_threads() {
    let mut held = live(wide("old"), 8);
    held.cpu_threads = Some(0.0);
    held.lease.ticket.expected_ms = Some(60_001);
    let mut next = wide("new");
    next.pace = Pace::new(20_000, 160_000_000);
    let p = measured(4.0, 0, &[held], vec![next]);
    assert_eq!(granted(&p), [("new".into(), 4)]);
}

#[test]
fn a_project_ceiling_still_counts_the_narrowed_grant() {
    let mut held = live(wide("old"), 8);
    held.remaining_threads = Some(3);
    let mut next = wide("new");
    next.who.project = "old".into();
    next.cap.threads = Some(5);
    let p = measured(0.0, 0, &[held], vec![next, wide("zulu")]);
    assert_eq!(granted(&p).iter().map(|(_, n)| *n).sum::<u32>(), 8);
    assert!(granted(&p).contains(&("new".into(), 2)));
}

#[test]
fn lending_cpu_keeps_slots_and_memory_charged() {
    let slot = || Slot {
        count: 8,
        capacity: 8,
    };
    let mut held = live(wide("old"), 8);
    held.lease.ticket.ask.slots.insert("pool".into(), slot());
    let mut next = wide("new");
    next.ask.slots.insert("pool".into(), slot());
    let p = measured(0.0, 0, std::slice::from_ref(&held), vec![next]);
    assert!(matches!(reason(&p, "new"), Reason::Slot { free: 0, .. }));

    held.lease.grant.memory = 24 * GIB;
    let next = ticket("new", "p", Class::Suite, (1, 8), 4, 0);
    let p = measured(0.0, 0, &[held], vec![next]);
    assert!(matches!(reason(&p, "new"), Reason::Memory { .. }));
}

#[test]
fn a_new_child_is_funded_inside_the_measured_parent() {
    let mut parent = ticket("outer", "p", Class::Suite, (8, 8), 4, 1);
    parent.ledger_root = Some("ledger".into());
    let child = |name, seq, width| {
        let mut t = ticket(name, "p", Class::Suite, (width, width), 1, seq);
        t.ledger_root = parent.ledger_root.clone();
        t.parent = Some(parent.registration());
        t
    };
    let mut inner = live(child("inner", 2, 3), 3);
    inner.age_ms = 0;
    let sibling = child("sibling", 3, 6);
    let mut outer = live(parent, 8);
    outer.cpu_threads = Some(2.0);
    let p = measured(2.0, 0, &[outer, inner], vec![sibling, wide("new")]);
    assert_eq!(
        reason(&p, "sibling"),
        Reason::Threads {
            need: 6,
            free: 5,
            outside: None
        }
    );
    assert_eq!(granted(&p), [("new".into(), 6)]);
}

/// A lease on 0–59 shares twelve of the caller's 48–63. Charging it for all
/// sixty leaves no room. Charging nothing would promise twelve CPUs twice.
#[test]
fn allowed_cores_bound_grants_and_the_charge_of_a_peer() {
    let mut m = Machine::fixed(64, 128 * GIB, 128 * GIB);
    m.allowed = Some(16);
    m.cpu_window_ms = Some(250);
    let new = ticket("new", "new", Class::Suite, (1, 16), 1, 1);
    let mut widths = vec![];
    for (common, total) in [(0, 48), (12, 60), (16, 16)] {
        let mut peer = live(ticket("old", "old", Class::Suite, (1, total), 8, 0), total);
        peer.lease.ticket.overlap = Some((common, total));
        for age in [10, 60_000] {
            peer.age_ms = age;
            peer.cpu_threads = Some(0.0);
            let p = run(&m, std::slice::from_ref(&peer), vec![new.clone()]);
            widths.push(granted(&p).first().map_or(0, |g| g.1));
        }
    }
    assert_eq!(widths, [16, 16, 4, 4, 0, 0]);
}

#[test]
fn allowed_cores_leave_the_memory_debit_in_place() {
    let mut m = Machine::fixed(64, 128 * GIB, 128 * GIB);
    m.allowed = Some(16);
    let mut peer = live(ticket("old", "old", Class::Suite, (1, 16), 90, 0), 16);
    peer.lease.ticket.overlap = Some((0, 16));
    let new = ticket("new", "new", Class::Suite, (1, 16), 20, 1);
    assert!(granted(&run(&m, &[peer], vec![new])).is_empty());
}

#[test]
fn allowed_cores_on_an_unrestricted_desktop_still_share_with_outside_load() {
    let p = measured(4.0, 0, &[], vec![wide("new")]);
    assert_eq!(granted(&p), [("new".into(), 4)]);
}
