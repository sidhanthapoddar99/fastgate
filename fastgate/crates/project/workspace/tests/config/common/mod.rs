//! What several of these tests ask of a loaded project.

use fastgate_workspace::config::{Loaded, RunKind, TestProfile};

/// The test profile of the Rust target `target`.
pub(super) fn rust_profile(loaded: &Loaded, target: &str) -> TestProfile {
    let RunKind::Rust(r) = &loaded.config.runs[target].kind else {
        panic!("expected rust target {target}");
    };
    (*r.build.settings.profile).clone()
}
