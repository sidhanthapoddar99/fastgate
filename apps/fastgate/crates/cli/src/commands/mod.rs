//! One module per command. Each exports `pub const SPEC: frame::spec::Spec`, and registers with one
//! line in the list below, which sets the order of `fastgate --help` within each group.
//!
//! A command never prints: it returns an `Outcome` or a `Failure`, and the frame prints it, so every
//! command's output has one shape and `--json` keeps stdout to one document. The lints below hold
//! every module here to that.
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

use crate::frame::spec::Spec;

// Rustfmt follows module declarations without expanding the macros that produce them.
pub mod audit;
pub mod builds;
pub mod cache;
pub mod check;
pub mod config;
pub mod db;
pub mod doctor;
pub mod explain;
pub mod gate;
pub mod help;
pub mod home;
pub mod init;
pub(crate) mod insights;
pub mod land;
pub mod last;
pub mod lint;
pub mod lint_tests;
pub(crate) mod load_args;
mod native_check;
pub mod plan;
pub mod pregate;
pub mod queue;
pub mod run;
pub mod schema;
pub mod status;
pub mod times;
pub mod tui;
pub mod typecheck;
pub mod why;
pub(crate) mod worktree_cache;
pub mod wrap_db;

/// Every registered command, in registration order.
pub const ALL: &[&Spec] = &[
    &plan::SPEC,
    &run::SPEC,
    &gate::SPEC,
    &times::SPEC,
    &status::SPEC,
    &last::SPEC,
    &tui::SPEC,
    &why::SPEC,
    &help::SPEC,
    &explain::SPEC,
    &schema::SPEC,
    &check::SPEC,
    &audit::SPEC,
    &lint::SPEC,
    &typecheck::SPEC,
    &lint_tests::SPEC,
    &init::SPEC,
    &config::SPEC,
    &doctor::SPEC,
    &builds::SPEC,
    &home::SPEC,
    &cache::SPEC,
    &db::SPEC,
    &wrap_db::SPEC,
    &queue::SPEC,
    &land::SPEC,
    &pregate::SPEC,
];
