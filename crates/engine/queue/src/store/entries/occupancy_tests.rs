//! One test per cell of the occupancy table. A held or releasing lock never reads presence.
use super::{LockState, Presence, occupies};
use crate::store::Liveness;

fn unread() -> Presence {
    panic!("a held lock's lease is never asked for its processes")
}

#[test]
fn held_present() {
    assert_eq!(occupies(LockState::Held, unread), Liveness::Alive);
}

#[test]
fn held_retiring() {
    assert_eq!(occupies(LockState::Held, unread), Liveness::Alive);
}

#[test]
fn held_absent() {
    assert_eq!(occupies(LockState::Held, unread), Liveness::Alive);
}

#[test]
fn held_unknown() {
    assert_eq!(occupies(LockState::Held, unread), Liveness::Alive);
}

#[test]
fn releasing_present() {
    assert_eq!(occupies(LockState::Releasing, unread), Liveness::Alive);
}

#[test]
fn releasing_retiring() {
    assert_eq!(occupies(LockState::Releasing, unread), Liveness::Alive);
}

#[test]
fn releasing_absent() {
    assert_eq!(occupies(LockState::Releasing, unread), Liveness::Alive);
}

#[test]
fn releasing_unknown() {
    assert_eq!(occupies(LockState::Releasing, unread), Liveness::Alive);
}

#[test]
fn free_present() {
    assert_eq!(
        occupies(LockState::Free, || Presence::Present),
        Liveness::Alive
    );
}

#[test]
fn free_retiring() {
    assert_eq!(
        occupies(LockState::Free, || Presence::Retiring),
        Liveness::Retiring
    );
}

#[test]
fn free_unknown() {
    assert_eq!(
        occupies(LockState::Free, || Presence::Unknown("unread".into())),
        Liveness::Unknown("unread".into())
    );
}

#[test]
fn free_absent() {
    assert_eq!(
        occupies(LockState::Free, || Presence::Absent),
        Liveness::Dead
    );
}

#[test]
fn linux_reads_a_lock_only_as_held_or_free() {
    assert_eq!(LockState::of(true), LockState::Held);
    assert_eq!(LockState::of(false), LockState::Free);
}

#[test]
fn a_held_lock_whose_holder_exited_is_releasing_and_still_occupies() {
    let lock = LockState::lagging(true, || true);
    assert_eq!(lock, LockState::Releasing);
    assert_eq!(occupies(lock, unread), Liveness::Alive);
    assert_eq!(LockState::lagging(true, || false), LockState::Held);
}

#[test]
fn a_free_lock_never_reads_its_holder() {
    let lock = LockState::lagging(false, || panic!("a free lock has no holder to read"));
    assert_eq!(lock, LockState::Free);
}
