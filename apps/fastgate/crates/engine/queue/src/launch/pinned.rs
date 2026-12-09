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
