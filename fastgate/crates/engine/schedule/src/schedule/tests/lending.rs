//! What a run that is alone borrows of the reserve, and the part it goes down to for others. The
//! machine has 32 threads, of which the reserve keeps 8.

use super::growth::growing;
use super::*;
use crate::schedule::{beside, even_part, lent_width, outside_threads};

/// A run of 24 threads with the memory for any width.
fn lone() -> Live {
    let mut own = live(growing("own", (1, u32::MAX), 1), 24);
    own.lease.grant.memory = 32 * GIB;
    own
}

/// A machine on which other programs keep `outside` threads busy and `own` its own `used`.
fn busy(own: &mut Live, used: f64, outside: f64) -> Machine {
    own.cpu_threads = Some(used);
    let mut machine = machine();
    machine.cpu_window_ms = Some(1_000);
    machine.busy_threads = used + outside;
    machine
}

fn peer(run: &str, threads: (u32, u32), at: u64) -> Ticket {
    ticket(run, "q", Class::Suite, threads, 4, at)
}

#[test]
fn a_lone_run_takes_every_thread_other_programs_leave() {
    let mut own = lone();
    let lent = |machine: &Machine, own: &Live, most| {
        lent_width(machine, std::slice::from_ref(own), own, most)
    };
    assert_eq!(lent(&machine(), &own, u32::MAX), 32);
    assert_eq!(lent(&machine(), &own, 28), 28, "it can use no more");
    for (used, outside, width) in [
        (24.0, 0.0, 32),
        (24.0, 1.0, 31),
        (4.0, 1.0, 31),
        (24.0, 8.0, 24),
    ] {
        let machine = busy(&mut own, used, outside);
        assert_eq!(lent(&machine, &own, u32::MAX), width, "{used} {outside}");
        assert_eq!(
            f64::from(outside_threads(&machine, &own, &[own.clone()])),
            outside
        );
    }
}

/// A run that borrowed already hears of the threads another program took since.
#[test]
fn a_borrowed_width_shrinks_when_other_programs_need_the_cores() {
    let mut own = lone();
    own.lease.grant.threads = 32;
    let machine = busy(&mut own, 27.0, 5.0);
    assert_eq!(lent_width(&machine, &[own.clone()], &own, u32::MAX), 27);
}

#[test]
fn a_share_or_the_pressure_on_memory_binds_the_borrowed_threads_too() {
    let mut own = lone();
    own.lease.ticket.cap.threads = Some(26);
    assert_eq!(lent_width(&machine(), &[own.clone()], &own, u32::MAX), 26);
    let on = |m: Machine| lent_width(&m, &[own.clone()], &own, u32::MAX);
    let of = |total| Machine::fixed(32, total * GIB, 127 * GIB);
    assert_eq!((on(of(128)), on(pressed(of(128)))), (26, 26));
    assert_eq!((on(of(1_024)), on(pressed(of(1_024)))), (26, 24));
}

#[test]
fn the_part_of_a_run_is_even_and_what_one_cannot_use_goes_to_the_others() {
    let own = lone();
    let part = |wanted, waiting: &[Ticket]| {
        even_part(
            &machine(),
            std::slice::from_ref(&own),
            &own,
            wanted,
            waiting,
        )
    };
    assert_eq!(part(u32::MAX, &[]), 24, "the reserve goes back in any case");
    assert_eq!(part(u32::MAX, &[peer("a", (1, 64), 2)]), 12);
    assert_eq!(part(u32::MAX, &[peer("a", (1, 1), 2)]), 23);
    assert_eq!(part(4, &[peer("a", (1, 64), 2)]), 4);
    let two = [peer("a", (1, 64), 2), peer("b", (1, 2), 3)];
    assert_eq!(part(u32::MAX, &two), 11);
}

#[test]
fn a_run_that_holds_threads_counts_for_what_it_can_still_use() {
    let own = lone();
    let part = |other: Live| {
        let leases = [own.clone(), other];
        even_part(&machine(), &leases, &own, u32::MAX, &[])
    };
    let mut other = live(peer("a", (1, 64), 2), 2);
    assert_eq!(part(other.clone()), 12, "it may grow to its own part");
    other.remaining_threads = Some(1);
    assert_eq!(part(other), 23, "it gave the rest back for good");
    let fixed = live(peer("a", (4, 4), 2), 4);
    assert_eq!(part(fixed), 20);
}

#[test]
fn only_a_run_of_its_own_stands_beside_another() {
    let own = lone();
    let mut child = peer("child", (1, 4), 2);
    child.parent = Some(own.lease.ticket.registration());
    let mut claim = peer("claim", (0, 0), 3);
    claim.ask.memory = 0;
    let leases = [own.clone(), live(child, 4), live(claim, 0)];
    assert_eq!(beside(&leases, &own).count(), 0);
    let leases = [own.clone(), live(peer("a", (1, 4), 4), 1)];
    assert_eq!(beside(&leases, &own).count(), 1);
}
