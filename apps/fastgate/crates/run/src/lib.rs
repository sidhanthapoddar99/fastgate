//! The runner contract and the run itself: every language's runner, the process tree each target
//! runs in, the reconciling of results with what was selected, and the budget each case is judged on.
//!
//! [`session::run`] runs a list of targets. Each target goes through [`driver::drive`], which takes
//! any [`contract::Runner`] and gathers its evidence; [`verdict::decide`], the one place a verdict
//! is decided, turns that evidence into one status per case and per target.

pub mod builds;
pub mod cargo_test;
pub mod case;
pub mod command;
pub mod contract;
pub mod folder;
pub mod go_test;
pub mod judge;
pub mod machine;
pub mod nextest;
pub mod process;
pub mod rust;
pub mod session;

pub use case::junit;
pub use judge::{driver, verdict};
pub use process::guard;

pub use case::{CaseId, CaseResult, Reported};
pub use verdict::{CaseStatus, TargetStatus, Why};

/// The same Cargo build inputs for both Rust runners and the doctest pass.
fn cargo_args(build: &fastgate_config::RustBuild, profile_flag: &str) -> Vec<String> {
    let mut args = cargo_selection_args(build);
    if let Some(dir) = &build.target_dir {
        args.extend(["--target-dir".into(), dir.clone()]);
    }
    if let Some(profile) = &build.profile {
        args.extend([profile_flag.into(), profile.clone()]);
    }
    args
}

fn cargo_selection_args(build: &fastgate_config::RustBuild) -> Vec<String> {
    let mut args = vec![
        "--locked".into(),
        "--manifest-path".into(),
        build.manifest.clone(),
    ];
    for package in &build.packages {
        args.extend(["-p".into(), package.clone()]);
    }
    if !build.features.is_empty() {
        args.extend(["--features".into(), build.features.join(",")]);
    }
    args
}

fn cargo_target_args(targets: &fastgate_config::RustTargets) -> impl Iterator<Item = String> + '_ {
    [
        (targets.lib, "--lib"),
        (targets.bins, "--bins"),
        (targets.tests, "--tests"),
    ]
    .into_iter()
    .filter(|(selected, _)| *selected)
    .map(|(_, flag)| flag.to_owned())
    .chain(
        targets
            .named
            .iter()
            .flat_map(|name| ["--test".into(), name.clone()]),
    )
}

fn test_width(cap: Option<std::num::NonZeroU32>, granted: u32) -> u32 {
    cap.map_or(granted, |threads| granted.min(threads.get()))
        .max(1)
}

// Cargo's subprocesses see the same runner protocol environment. The nextest opt-in has no
// meaning to Cargo itself, but a build script may track it or NO_COLOR as a build input.
fn rust_runner_env() -> [(String, String); 2] {
    [
        (nextest::args::LIBTEST_JSON_ENV.to_owned(), "1".to_owned()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
    ]
}
