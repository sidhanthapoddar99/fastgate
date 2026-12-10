//! Which backends a shipped build can pick, and what their reports may name.

use super::Backend;

/// Every backend a shipped build can pick on this platform. The match names each variant with no
/// catch-all, so a backend added for another platform fails to build here, in this platform's
/// cross check, until it is listed.
fn shipped() -> Vec<Backend> {
    let listed = |backend: &Backend| match *backend {
        #[cfg(target_os = "linux")]
        Backend::Systemd(_) | Backend::Group(_) => true,
        #[cfg(target_os = "linux")]
        Backend::Fake(_) => false,
        // No command runs its targets through the Job backend yet; the runs a shipped Windows
        // build makes still go through its case supervisor, whose reports name no limits.
        #[cfg(windows)]
        Backend::Job(_) => false,
        // No command runs its targets through the darwin backend yet; a shipped macOS build still
        // runs them through its case supervisor, whose reports name no limits.
        #[cfg(target_os = "macos")]
        Backend::Darwin(_) => false,
    };
    let all: Vec<Backend> = vec![
        #[cfg(target_os = "linux")]
        Backend::Systemd(super::systemd::Driver),
        #[cfg(target_os = "linux")]
        Backend::Group(super::group::Driver),
    ];
    all.into_iter().filter(listed).collect()
}

/// No backend a shipped build picks names its limits in a report, so no target's report can carry a
/// memory note, and every target report sets it to none. A backend that names its limits must
/// first have its target reports read the note from the target's own unit, and the run schema
/// must stop saying no report has one; this test then changes with them.
#[test]
fn no_shipped_backend_names_its_limits_so_no_target_has_a_memory_note() {
    for backend in shipped() {
        assert!(
            !backend.kind().reports_limits(),
            "{:?} names its limits: read each target's memory note from its unit",
            backend.kind()
        );
    }
}
