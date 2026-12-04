//! One module per command. Each exports `pub const SPEC: frame::spec::Spec`, and registers with one
//! line in the list below, which sets the order of `fastgate --help` within each group.
//!
//! A command never prints: it returns an `Outcome` or a `Failure`, and the frame prints it, so every
//! command's output has one shape and `--json` keeps stdout to one document. The lints below hold
//! every module here to that.
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

use crate::frame::spec::Spec;

macro_rules! commands {
    ($($name:ident),* $(,)?) => {
        $(pub mod $name;)*
        /// Every registered command, in registration order.
        pub const ALL: &[&Spec] = &[$(&$name::SPEC),*];
    };
}

commands! {
    plan,
    run,
    gate,
    times,
    status,
    last,
    tui,
    why,
    help,
    explain,
    schema,
    check,
    audit,
    lint,
    typecheck,
    lint_tests,
    init,
    config,
    doctor,
    builds,
    home,
    cache,
    db,
    wrap_db,
    queue,
    land,
    pregate,
}

pub(crate) mod insights;
pub(crate) mod load_args;
mod native_check;
pub(crate) mod worktree_cache;
