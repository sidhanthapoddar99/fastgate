use super::*;
use crate::jobs::snapshot::{CaptureYield, DrainNeed, Move};

fn reader(name: &str, memory: u64, seq: u64) -> Ticket {
    let mut ticket = ticket(name, "shared-view", Class::Edit, (1, 1), memory, 0);
    ticket.seq = seq;
    ticket
}

fn db_slot(ticket: &mut Ticket) {
    ticket.ask.slots.insert(
        "db:shared-view".into(),
        Slot {
            count: 1,
            capacity: 1,
            per_thread: false,
        },
    );
}

fn fit(room: u64, held: &[Live], tickets: Vec<Ticket>) -> Plan {
    let machine = machine();
    plan(
        &Budget {
            memory: room,
            ..budget(&machine)
        },
        &machine,
        held,
        &waiting(tickets),
        100,
    )
}

#[test]
fn independent_readers_overlap_only_when_their_single_snapshot_debit_fits() {
    let a = reader("reader-a", 3, 1);
    let mut b = reader("reader-b", 3, 2);
    db_slot(&mut b);
    let mut holder = reader("slot-holder", 0, 3);
    db_slot(&mut holder);
    let held = [live(holder, 1)];

    let first = fit(6 * GIB, &held, vec![a.clone(), b.clone()]);
    assert_eq!(granted(&first), [("reader-a".into(), 1)]);
    assert!(matches!(reason(&first, "reader-b"), Reason::Slot { .. }));

    let alongside = [live(a.clone(), 1)];
    let at_eight = fit(6 * GIB, &alongside, vec![b.clone()]);
    assert_eq!(granted(&at_eight), [("reader-b".into(), 1)]);
    let at_seven = fit(5 * GIB, &alongside, vec![b]);
    assert!(matches!(
        reason(&at_seven, "reader-b"),
        Reason::Memory { need, free } if need == 3 * GIB && free == 2 * GIB
    ));
}

fn start_yield(old: &Ticket, capture: &Ticket) -> CaptureYield {
    CaptureYield::begin(
        capture.registration(),
        2,
        3 * GIB,
        6 * GIB,
        &[DrainNeed {
            job: old.registration(),
            sealed_order: 1,
            memory: 6 * GIB,
        }],
    )
    .expect("the single provisional capture strands the older drain")
}

fn remove_capture(old: &Ticket, capture: &Ticket) -> CaptureYield {
    let old_job = old.registration();
    let capture_job = capture.registration();
    let mut held = start_yield(old, capture);
    assert_eq!(
        held.charged_capture(),
        3 * GIB,
        "cleanup still owns the debit"
    );
    assert_eq!(
        held.memory_for(&old_job, 6 * GIB),
        0,
        "wait for verified removal"
    );
    assert!(
        !held.advance(Move::DrainSettled(&old_job)),
        "a drain cannot consume it early"
    );
    assert!(!held.advance(Move::Removed(&old_job)), "wrong capture");
    assert!(held.advance(Move::Removed(&capture_job)));

    // Reload the reservation at the same cut where another planner sees the freed bytes.
    let data = serde_json::to_vec(&held).expect("persist reservation");
    let held: CaptureYield = serde_json::from_slice(&data).expect("resume reservation");
    assert_eq!(held.charged_capture(), 0);
    assert_eq!(held.protected_job(), Some(&old_job));
    assert_eq!(
        held.memory_for(&capture_job, 6 * GIB),
        0,
        "the retry cannot retake the room"
    );
    assert!(!held.can_retry(101, 200));

    held
}

fn admit_older_drain(held: &mut CaptureYield, old: &Ticket) {
    let old_job = old.registration();
    let mut holder = reader("slot-holder", 0, 3);
    db_slot(&mut holder);
    let occupied_slot = fit(
        held.memory_for(&old_job, 6 * GIB),
        &[live(holder, 1)],
        vec![old.clone()],
    );
    assert!(matches!(
        reason(&occupied_slot, "older-reader"),
        Reason::Slot { .. }
    ));
    assert!(
        !held.can_retry(101, 200),
        "the reservation survives the slot wait"
    );
    let free_slot = fit(held.memory_for(&old_job, 6 * GIB), &[], vec![old.clone()]);
    assert_eq!(granted(&free_slot), [("older-reader".into(), 1)]);
    let successor = reader("older-reader", 6, 3).registration();
    assert!(
        !held.advance(Move::DrainSettled(&successor)),
        "same ID, wrong registration"
    );
    assert!(held.advance(Move::DrainSettled(&old_job)));
    assert!(
        held.can_retry(102, 200),
        "the retry can enter ordinary admission"
    );
    assert!(
        !held.can_retry(200, 200),
        "an expired invocation cannot retry"
    );
}

#[test]
fn a_single_provisional_capture_yields_to_the_older_drain_before_retry() {
    let mut old = reader("older-reader", 6, 1);
    db_slot(&mut old);
    let capture = reader("capture-retry", 3, 2);
    let capture_job = capture.registration();
    let initial = fit(3 * GIB, &[], vec![old.clone()]);
    assert!(matches!(
        reason(&initial, "older-reader"),
        Reason::Memory { .. }
    ));

    let mut held = remove_capture(&old, &capture);
    admit_older_drain(&mut held, &old);
    let occupied = [live(old, 1)];
    let retry = fit(
        held.memory_for(&capture_job, 6 * GIB),
        &occupied,
        vec![capture.clone()],
    );
    assert!(matches!(
        reason(&retry, "capture-retry"),
        Reason::Memory { .. }
    ));
    let after_retirement = fit(held.memory_for(&capture_job, 6 * GIB), &[], vec![capture]);
    assert_eq!(granted(&after_retirement), [("capture-retry".into(), 1)]);
}
