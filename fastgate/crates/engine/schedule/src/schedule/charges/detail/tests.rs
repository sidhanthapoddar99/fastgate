use super::*;
use crate::model::{Growth, Lease};
use crate::schedule::expected;
const G: u64 = 1 << 30;
const M: u64 = 1 << 20;

fn live(t: Ticket, used: u64) -> Live {
    let mut l = expected(&Machine::fixed(16, 16 * G, 11 * G), &[], &t);
    l.lease = Lease::fixture(t, 1);
    l.held = used;
    l.memory_now = Some(used);
    l
}

#[test]
fn behind_a_build_only_the_unspent_part_counts_at_the_floor() {
    let m = Machine::fixed(16, 16 * G, 11 * G);
    let t = Ticket::fixture("next", 1, 10 * G);
    let mut l = live(Ticket::fixture("other", 1, 6 * G), 2 * G);
    l.lease.ticket.builds = Some(crate::model::Builds {
        folder: "rust".into(),
        ended: "done".into(),
        patience_ms: 50,
    });
    let report = MemoryWait::new(&m, &t, false, [(&l, Some(1000))], []);
    let h = &report.holders[0];
    assert_eq!(
        (h.kind, h.promised, h.used, h.counted, h.left_ms),
        (Kind::Build, 6 * G, Some(2 * G), 4 * G, Some(1000))
    );
    assert_eq!(report.total(), 4 * G);
    let budget = MemoryWait::new(&m, &t, true, [(&l, None)], []);
    assert_eq!(budget.total(), 6 * G);
}

#[test]
fn outside_use_is_not_a_promise_and_an_empty_machine_has_no_holders() {
    let t = Ticket::fixture("next", 1, 10 * G);
    for free in [8 * G, 16 * G] {
        let m = Machine::fixed(16, 16 * G, free);
        let report = MemoryWait::new(&m, &t, false, [], []);
        assert_eq!(report.total(), 0);
        assert_eq!(report.holders.is_empty(), free == 16 * G);
        if free < 16 * G {
            assert_eq!(report.holders[0].used, Some(8 * G));
        }
    }
}

#[test]
fn three_reusable_services_are_counted_once_even_after_a_borrower() {
    let m = Machine::fixed(16, 147 * G / 10, 112 * G / 10);
    let mut t = Ticket::fixture("gate", 1, 104 * G / 10);
    t.policy.kept.floor = 3 * G / 2;
    t.ask.grow = Some(Growth {
        min_memory: 6 * G,
        each: 2 * G,
        ..Default::default()
    });
    let mut services = vec![];
    for (id, res, used) in [("db", 2560, 512), ("mail", 768, 150), ("files", 768, 126)] {
        let mut s = Ticket::fixture(id, 0, 0);
        s.ask.shared_memory.insert(id.into(), res * M);
        t.ask.shared_memory.insert(id.into(), res * M);
        let mut l = live(s, used * M);
        l.memory_now = None;
        l.lease.grant.threads = 0;
        l.lease.grant.memory = res * M;
        services.push(l);
    }
    let report = MemoryWait::new(&m, &t, false, services.iter().map(|l| (l, None)), []);
    assert_eq!(report.total(), 4 * G - 788 * M);
    assert_eq!(report.minimum, t.ask.memory - t.ask.memory / 4);
    assert_eq!(report.reusable, 4 * G);
    assert_eq!(
        report.lines().join("\n"),
        include_str!("issue.txt").trim_end()
    );
    let mut borrower = t.clone();
    borrower.run = fastgate_base::RunId::new("other").unwrap();
    services.insert(0, live(borrower, G));
    let report = MemoryWait::new(&m, &t, false, services.iter().map(|l| (l, None)), []);
    assert_eq!(report.total(), t.ask.memory - G - 788 * M);
    assert_eq!(report.reusable, 4 * G);
}
