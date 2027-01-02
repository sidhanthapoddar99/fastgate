use super::*;

#[test]
fn a_member_that_needs_its_own_slots_gets_neither_guests_nor_extra_cases() {
    for suite_slots in [0, 8] {
        let mut table = table(64 * CASE, 8);
        if suite_slots > 0 {
            assert!(starts(&mut table, "s", suite(0, suite_slots, CASE)));
        }
        for _ in suite_slots..8 {
            assert!(starts(&mut table, "a", case(1)));
        }
        assert!(starts(&mut table, "b", Ask::OwnSlots));
        assert!(!starts(&mut table, "b", case(2)));
        assert!(starts(&mut table, "run", IDLE));
        assert!(!starts(&mut table, "b", case(2)));
        if suite_slots > 0 {
            let other = granted(&mut table, "c", case(3)).expect("another group can borrow");
            assert!(other.guest);
            granted(&mut table, "s", Ask::LongEnded);
        } else {
            granted(&mut table, "a", CASE_ENDED);
        }
        let own = granted(&mut table, "b", case(2)).expect("a real slot is now free");
        assert!(!own.guest);
        assert_eq!(own.again, 0, "it is a first attempt");
    }
}

fn plain() -> Table {
    let mut table = table(8 * CASE, 2);
    table.allowance.most = Some(CASE);
    table
}

fn missed(table: &mut Table, who: &str, room: Room) -> bool {
    granted(table, who, Ask::CaseFailed { room })
        .unwrap()
        .overlapped
}

#[test]
fn an_ordinary_case_remembers_an_extra_even_after_another_worker_returned_it() {
    let mut table = plain();
    let a = granted(&mut table, "a", case(1)).unwrap();
    let b = granted(&mut table, "b", case(2)).unwrap();
    assert!(!starts(&mut table, "c", case(3)));
    assert!(starts(&mut table, "run", IDLE));
    let extra = granted(&mut table, "c", case(3)).unwrap();
    assert!(extra.extra && !extra.guest);
    assert!(!a.extra && !b.extra);
    let mut other: Table = serde_json::from_slice(&serde_json::to_vec(&table).unwrap()).unwrap();
    granted(&mut other, "c", Ask::CaseEnded { room: extra });
    assert!(missed(&mut other, "a", a));
    assert!(missed(&mut other, "b", b));
    let next = granted(&mut other, "c", case(3)).unwrap();
    assert!(!missed(&mut other, "c", next), "no overlap on this try");
}

#[test]
fn an_extra_failure_stops_further_extras_even_on_a_fresh_idle_reading() {
    let mut table = plain();
    for _ in 0..2 {
        assert!(starts(&mut table, "a", case(1)));
    }
    assert!(!starts(&mut table, "b", case(2)));
    assert!(starts(&mut table, "run", IDLE));
    let extra = granted(&mut table, "b", case(2)).unwrap();
    assert!(missed(&mut table, "b", extra));
    assert!(!starts(&mut table, "a", case(1)));
    assert!(starts(&mut table, "run", IDLE));
    assert!(!starts(&mut table, "a", case(1)));
    granted(&mut table, "a", CASE_ENDED);
    let retry = Ask::Case {
        ready: 1,
        next: Next::Case {
            failed: true,
            takes: Takes::Unknown,
        },
        place: 2,
        each: CASE,
        job: None,
    };
    let again = granted(&mut table, "b", retry).unwrap();
    assert!(!starts(&mut table, "a", case(1)));
    assert!(!missed(&mut table, "b", again));
    granted(&mut table, "b", Ask::Retried);
    assert!(starts(&mut table, "a", case(1)));
    assert!(!starts(&mut table, "a", case(1)));
    assert!(starts(&mut table, "run", IDLE));
    assert!(starts(&mut table, "a", case(1)));
}

#[test]
fn an_ordinary_case_can_fail_beside_a_guest() {
    let mut table = table(64 * CASE, 8);
    assert!(starts(&mut table, "suite", suite(0, 7, CASE)));
    let ordinary = granted(&mut table, "a", case(1)).unwrap();
    assert!(!starts(&mut table, "b", case(2)));
    assert!(starts(&mut table, "run", IDLE));
    let guest = granted(&mut table, "b", case(2)).unwrap();
    assert!(guest.guest);
    assert!(guest.extra);
    assert!(missed(&mut table, "a", ordinary));
    assert!(missed(&mut table, "b", guest));
}

#[test]
fn a_gate_retries_only_a_failure_beside_extra_cases() {
    let mut normal = plain();
    let a = granted(&mut normal, "a", case(1)).unwrap();
    assert!(!missed(&mut normal, "a", a));
    let mut gate = table(8 * CASE, 1);
    let a = granted(&mut gate, "a", case(1)).unwrap();
    assert!(!starts(&mut gate, "b", case(2)));
    assert!(starts(&mut gate, "run", IDLE));
    let b = granted(&mut gate, "b", case(2)).unwrap();
    assert!(missed(&mut gate, "a", a));
    assert!(missed(&mut gate, "b", b));
}
