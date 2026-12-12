use super::*;
use crate::capabilities::Declared;
use crate::isolation::spec::{Level, UnitName};
use crate::isolation::types::CpuClass;
use std::time::{Duration, Instant};

fn spec(memory: Option<u64>) -> UnitSpec {
    UnitSpec {
        name: UnitName {
            registration: "run-1".into(),
            level: Level::Lease,
        },
        memory,
        memory_soft: Some(512),
        swap_off: true,
        cpu: Some(CpuClass::Suite),
        io_accounting: false,
        deadline: Instant::now(),
    }
}

/// A budget is policed at the sampling interval; the soft line, swap and CPU weight a session
/// cannot hold read as the host lacking them.
#[test]
fn a_session_polices_its_budget_and_holds_nothing_else() {
    let held = applied(&spec(Some(4 << 30)), &Declared::darwin(Ok(1 << 20)));
    assert_eq!(
        held.memory,
        Limit::Policed {
            value: 4 << 30,
            every: Duration::from_millis(100)
        }
    );
    assert_eq!(
        held.memory_soft,
        Limit::NotApplied {
            asked: 512,
            why: NotApplied::HostLacks
        }
    );
    assert_eq!(
        held.swap_off,
        Limit::NotApplied {
            asked: (),
            why: NotApplied::HostLacks
        }
    );
    assert_eq!(
        held.cpu_weight,
        Limit::NotApplied {
            asked: 10,
            why: NotApplied::HostLacks
        }
    );
    assert_eq!(held.write_cap, Limit::NotAsked);
    assert_eq!(
        applied(&spec(None), &Declared::darwin(Ok(1))).memory,
        Limit::NotAsked
    );
}

/// A host that could not read a footprint cannot police a budget, and says why.
#[test]
fn a_budget_on_a_host_that_cannot_read_footprints_is_not_applied() {
    let held = applied(
        &spec(Some(1 << 30)),
        &Declared::darwin(Err("denied".into())),
    );
    assert!(matches!(
        held.memory,
        Limit::NotApplied {
            why: NotApplied::Unverified { .. },
            ..
        }
    ));
}
