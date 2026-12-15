//! The causes that no listed run met: two that only sometimes fail, and those that pass again.

use super::super::{AGENT_KS, CSWAP, DOCS, FASTGATE, HARBOR, at};
use super::Met;
use fastgate_status::CauseState;

/// A cause that passes again: first and last met this many days ago, the last time at a clock
/// time.
pub(super) fn passed(
    project: &'static str,
    target: &'static str,
    cause: &'static [&'static str],
    [first, last]: [i64; 2],
    clock: &str,
    commands: u32,
) -> Met {
    Met {
        project,
        target,
        location: None,
        cause,
        now: CauseState::Passes,
        first: at(first, "09:40"),
        last: at(last, clock),
        commands,
        tests: &["case"],
        count: 1,
        slots: &["slot-1"],
        // Its run is too old to be listed.
        run: "1a22f0a1b2c-29e01",
    }
}

pub(super) fn older() -> Vec<Met> {
    let lock = Met {
        now: CauseState::Sometimes,
        location: Some("crates/engine/queue/src/lock.rs:204:13"),
        tests: &["queue::admission::a_full_machine_waits"],
        slots: &["slot-4", "main"],
        ..passed(
            FASTGATE,
            "fastgate",
            &["deadline passed while the queue lock was held"],
            [10, 0],
            "11:08",
            5,
        )
    };
    let port = Met {
        now: CauseState::Sometimes,
        tests: &["proxy::binds_once"],
        slots: &["slot-1"],
        ..passed(
            CSWAP,
            "unit",
            &["could not bind 127.0.0.1:4100"],
            [3, 2],
            "10:15",
            2,
        )
    };
    let refused = Met {
        count: 6,
        tests: &["search::reindex_while_reading", "search::filters_by_label"],
        slots: &["slot-2", "slot-3", "slot-1"],
        ..passed(
            HARBOR,
            "api",
            &["connection refused (os error 111)"],
            [5, 1],
            "11:30",
            9,
        )
    };
    let one = |project, target, cause: &'static [&'static str], days, commands| {
        passed(project, target, cause, days, "10:30", commands)
    };
    vec![
        lock,
        port,
        refused,
        one(FASTGATE, "fastgate", &["left 3, right 4"], [1, 1], 2),
        one(HARBOR, "types", &["expected `u64`, found `u32`"], [2, 2], 2),
        one(DOCS, "build", &["no space left on device"], [2, 2], 1),
        one(
            HARBOR,
            "web",
            &["snapshot differs: settings page"],
            [3, 3],
            3,
        ),
        one(
            FASTGATE,
            "lint",
            &["unresolved import `crate::lease`"],
            [4, 4],
            1,
        ),
        one(HARBOR, "vector", &["row count 12, expected 11"], [4, 4], 1),
        one(
            AGENT_KS,
            "rust",
            &["link target `10_setup.md` is missing"],
            [5, 5],
            1,
        ),
        one(
            HARBOR,
            "db-migrations",
            &["relation \"boards\" already exists"],
            [8, 8],
            2,
        ),
        one(
            FASTGATE,
            "fastgate",
            &["too many open files (os error 24)"],
            [9, 9],
            1,
        ),
        one(AGENT_KS, "rust", &["expected 3 rows, got 2"], [11, 11], 1),
    ]
}
