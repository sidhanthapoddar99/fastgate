//! The exact words of the launcher's warnings, which other platforms must not change on Linux.

use fastgate_diag::codes::queue as code;

#[test]
fn the_fallback_warning_keeps_its_pinned_words() {
    assert_eq!(
        super::FALLBACK_WARNING,
        "process-group containment is in use without systemd. A detached process can outlive a \
         killed launcher"
    );
    assert_eq!(super::write_cap::EXCEEDED, "write cap exceeded");
}

/// A kill at the memory budget is retired under its own words, naming what was sampled and held,
/// and under its own code, apart from the write cap and the memory floor.
#[test]
fn a_budget_kill_retires_under_its_own_words_and_code() {
    let why = super::budget_kill((3 << 30, 256 << 20));
    assert!(
        why.contains("3.0 GiB") && why.contains("256.0 MiB"),
        "{why}"
    );
    let cap = format!("{}: observed 9 bytes, limit 1", super::write_cap::EXCEEDED);
    for (why, code) in [
        (why.as_str(), code::MEMORY_BUDGET_KILLED),
        (&cap, code::COMMAND_NOT_RUN),
        ("the floor stopped holding", code::FLOOR_BROKEN),
    ] {
        assert_eq!(super::retirement_code(why).id, code.id, "{why}");
    }
}
