//! The exact words of the launcher's warnings, which other platforms must not change on Linux.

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
/// so a client tells it from every other retirement by its start.
#[test]
fn a_budget_kill_retires_under_its_own_words() {
    let why = super::budget_kill((3 << 30, 256 << 20));
    assert!(why.starts_with(super::MEMORY_BUDGET_KILLED), "{why}");
    assert!(
        why.contains("3.0 GiB") && why.contains("256.0 MiB"),
        "{why}"
    );
    assert!(!why.starts_with(super::WRITE_CAP_EXCEEDED));
}
