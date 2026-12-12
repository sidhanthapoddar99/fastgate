//! The language crates this build registers: the run and lint reach each language only through
//! the hooks it registers here.

use fastgate_lang_go::Go;
use fastgate_lang_rust::language::Rust;
use fastgate_run::language::Languages;

/// The language lint registers, which builds no tests.
static LINT: Rust = Rust::new();

/// The languages a run dispatches to, and the crate that places their build outputs. `go` holds
/// the run's project's shared Go build cache, and `rust` how widely a Rust group build may run.
pub(crate) fn run<'a>(go: &'a Go<'a>, rust: &'a Rust) -> Languages<'a> {
    Languages::new().with(rust).with(go).with_builds(rust)
}

/// Registers the lint tools each language owns, once, before any check runs.
pub(crate) fn register_lint() {
    fastgate_lint::language::register(vec![&LINT]);
}
