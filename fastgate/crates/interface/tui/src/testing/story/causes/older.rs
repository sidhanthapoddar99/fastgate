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
    // The shapes real runs keep: a comparison of two lists, a value printed with `{:?}` that holds
    // an escaped JSON document, a message that ends in a JSON document, and an error value.
    let spelled = Met {
        location: Some("crates/workspace/tests/unseen/spelled.rs:144:5"),
        tests: &["unseen::spelled::a_prefix_matches_its_word"],
        ..passed(FASTGATE, "fastgate", SPELLED, [1, 1], "10:30", 2)
    };
    let output = Met {
        location: Some("crates/interface/cli/tests/verdict_cache/interrupted.rs:28:5"),
        tests: &["verdict_cache::interrupted::an_interrupted_audit_leaves_no_result"],
        ..passed(FASTGATE, "cli-tests", OUTPUT, [9, 9], "10:30", 1)
    };
    let contract = Met {
        location: Some("crates/vector/tests/contract.rs:99:9"),
        tests: &["contract::names_no_change"],
        ..passed(HARBOR, "vector", CONTRACT, [4, 4], "10:30", 1)
    };
    let unwrapped = Met {
        location: Some("src/config/own_boundaries.rs:77:41"),
        tests: &["config::own_boundaries::this_repository_loads"],
        ..passed(AGENT_KS, "rust", UNWRAPPED, [11, 11], "10:30", 1)
    };
    let one = |project, target, cause: &'static [&'static str], days, commands| {
        passed(project, target, cause, days, "10:30", commands)
    };
    vec![
        lock,
        port,
        refused,
        spelled,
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
        contract,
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
        output,
        unwrapped,
    ]
}

const SPELLED: &[&str] = &[
    "assertion `left == right` failed",
    "  left: [\"s\"]",
    " right: [\"s\", \"t\"]",
];
/// The first line as fastgate keeps it: cut at 240 characters, inside the printed value.
const OUTPUT: &[&str] = &[
    r#"assertion `left != right` failed: Output { status: ExitStatus(unix_wait_status(0)), stdout: "{\n  \"schema_version\": 1,\n  \"command\": \"check\",\n  \"ok\": true,\n  \"exit_code\": 0,\n  \"summary\": {\n    \"file\": \"/tmp/.fastgate-1000…"#,
    "  left: Some(0)",
    " right: Some(0)",
];
const CONTRACT: &[&str] = &[
    r#"the committed contract names no change: {"schema_version":1,"command":"run","ok":true,"exit_code":0,"run_id":"1797757765804"}"#,
];
const UNWRAPPED: &[&str] = &[
    r#"called `Result::unwrap()` on an `Err` value: [Diagnostic { code: Code { id: "FG2013", exit: Usage }, cause: "the check limit must be positive" }]"#,
];
