// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

#![allow(
    dead_code,
    unexpected_cfgs,
    unused_imports,
    unused_variables,
    unfulfilled_lint_expectations
)]

//! Core functionality for [cargo nextest](https://crates.io/crates/cargo-nextest). For a
//! higher-level overview, see that documentation.
//!
//! For the basic flow of operations in nextest, see [this blog
//! post](https://sunshowers.io/posts/nextest-and-tokio/).

pub mod build_scope;
pub mod cargo_config;
pub mod config;
pub mod double_spawn;
pub mod errors;
pub mod helpers;
mod indenter;
pub mod input;
pub mod list;
pub mod managed;
mod output_spec;
pub mod partition;
pub mod path_map;
pub mod platform;
pub mod reporter;
pub mod run_mode;
pub mod runner;
mod rustc_cli;
pub mod signal;
pub mod target_runner;
mod test_command;
pub mod test_filter;
mod test_output;
mod time;
mod write_str;

pub use camino::{Utf8Path, Utf8PathBuf};
pub use guppy::graph::PackageGraph;
pub use nextest_filtering as filtering;
pub use nextest_metadata as metadata;
pub use quick_junit::ReportUuid;
pub use rustc_cli::RustcCli;
