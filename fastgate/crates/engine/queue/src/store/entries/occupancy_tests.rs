//! One test per row of the occupancy table. A held lock never reads presence.
use super::{Presence, occupies};
use crate::store::Liveness;

fn unread() -> Presence {
    panic!("a held lock's lease is never asked for its processes")
}

#[test]
fn held() {
    assert_eq!(occupies(true, unread), Liveness::Alive);
}

#[test]
fn free_present() {
    assert_eq!(occupies(false, || Presence::Present), Liveness::Alive);
}

#[test]
fn free_retiring() {
    assert_eq!(occupies(false, || Presence::Retiring), Liveness::Retiring);
}

#[test]
fn free_unknown() {
    assert_eq!(
        occupies(false, || Presence::Unknown("unread".into())),
        Liveness::Unknown("unread".into())
    );
}

#[test]
fn free_absent() {
    assert_eq!(occupies(false, || Presence::Absent), Liveness::Dead);
}
