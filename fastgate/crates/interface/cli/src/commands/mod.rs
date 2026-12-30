//! One module per command. Each exports `pub const SPEC: frame::spec::Spec`, and registers with one
//! line in the list below, which sets the order of `fastgate --help` within each group.
//!
//! A command never prints: it returns an `Outcome` or a `Failure`, and the frame prints it, so every
//! command's output has one shape and `--json` keeps stdout to one document. The lints below hold
//! every module here to that.
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

use crate::frame::spec::Spec;

// Rustfmt follows module declarations without expanding the macros that produce them.
mod analyze;
pub(crate) mod cache;
pub(crate) mod check;
pub(crate) mod config;
pub(crate) mod doctor;
pub(crate) mod drift;
pub(crate) mod explain;
pub(crate) mod export;
pub(crate) mod gate;
pub(crate) mod help;
pub(crate) mod home;
pub(crate) mod improve;
pub(crate) mod init;
pub(crate) mod insights;
pub(crate) mod inspect;
pub(crate) mod last;
pub(crate) mod lint;
pub(crate) mod load_args;
pub(crate) mod merge;
mod named_run;
mod native_check;
pub(crate) mod open_ends;
pub(crate) mod plan;
pub(crate) mod projects;
pub(crate) mod queue;
mod recipes;
pub(crate) mod report;
pub(crate) mod resources;
pub(crate) mod run;
pub(crate) mod schema;
pub(crate) mod secrets;
pub(crate) mod setup;
pub(crate) mod status;
pub(crate) mod times;
pub(crate) mod tui;
pub(crate) mod typecheck;
pub(crate) mod uninstall;
pub(crate) mod update;
pub(crate) mod vulnerabilities;
pub(crate) mod why;

/// Every registered command, in registration order.
pub(crate) const ALL: &[&Spec] = &[
    &plan::SPEC,
    &run::SPEC,
    &gate::SPEC,
    &merge::SPEC,
    &times::SPEC,
    &improve::SPEC,
    &status::SPEC,
    &last::SPEC,
    &analyze::SPEC,
    &tui::SPEC,
    &why::SPEC,
    &help::SPEC,
    &explain::SPEC,
    &schema::SPEC,
    &check::SPEC,
    &drift::SPEC,
    &inspect::SPEC,
    &lint::SPEC,
    &typecheck::SPEC,
    &vulnerabilities::SPEC,
    &secrets::SPEC,
    &init::SPEC,
    &config::SPEC,
    &doctor::SPEC,
    &home::SPEC,
    &setup::SPEC,
    &update::SPEC,
    &uninstall::SPEC,
    &cache::SPEC,
    &projects::SPEC,
    &resources::SPEC,
    &queue::SPEC,
    &report::SPEC,
    &export::SPEC,
];
