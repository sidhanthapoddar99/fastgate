//! The language crates this build registers: the run and lint reach each language only through
//! the hooks it registers here.

use fastgate_lang_go::Go;
use fastgate_lang_rust::language::Rust;
use fastgate_run::language::Languages;

/// The languages a run dispatches to, and the crate that places their build outputs. `go` holds
/// the run's project's shared Go build cache.
pub(crate) fn run<'a>(go: &'a Go<'a>) -> Languages<'a> {
    Languages::new().with(&Rust).with(go).with_builds(&Rust)
}

/// Registers the lint tools each language owns, once, before any check runs.
pub(crate) fn register_lint() {
    fastgate_lint::language::register(vec![&Rust]);
}
