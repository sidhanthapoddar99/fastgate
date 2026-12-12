//! What a target report says its peak covers.

use fastgate_exec::isolation::host;

/// A peak is labelled with what this host's peaks count, such as a sampled footprint on macOS,
/// never with another platform's measure; no peak says `none`.
#[test]
fn a_peak_names_what_this_host_measures() {
    assert_eq!(super::peak_scope(Some(1)), host::peak_kind().scope());
    assert_eq!(super::peak_scope(None), "none");
}
