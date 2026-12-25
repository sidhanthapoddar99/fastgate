//! What a run keeps for its builds and cases beside its services.
use super::files::{COMMAND, Kind, RUST, WATCHED, project};
use super::*;

const GIB: u64 = 1 << 30;

/// The budget of checks that each use some of the services `x`, `y` and `unused`, which take
/// `mib` MiB each.
fn budget(kind: Kind, mib: u64, checks: &[&[&str]]) -> Budget {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<_> = (0..checks.len()).map(|n| format!("t{n}")).collect();
    let checks: Vec<_> = names
        .iter()
        .map(String::as_str)
        .zip(checks.iter().copied())
        .collect();
    let services = ["x", "y", "unused"].map(|name| (name, WATCHED));
    let loaded = project(dir.path(), &format!("{mib}MiB"), &services, (kind, &checks));
    let names: Vec<_> = names.iter().map(|name| format!("api.{name}")).collect();
    Budget::selected(&loaded, &names, None).unwrap()
}

#[test]
fn services_that_do_not_fit_together_leave_a_rust_target_its_build_job() {
    let run = budget(RUST, 4300, &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), 8 * GIB - (4300 << 20));
    // These two fit side by side, but only beside a runner too small for one case.
    let run = budget(RUST, 3584, &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), 9 * GIB / 2);
    assert_eq!(run.runner(9 * GIB).unwrap(), 2 * GIB, "both fit beside it");
}

#[test]
fn services_that_one_target_needs_together_are_funded_first() {
    let run = budget(RUST, 3584, &[&["x", "y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), GIB);
    assert!(run.fit(7 * GIB).is_err());
}

#[test]
fn services_get_only_what_their_order_needs_when_no_build_job_fits_beside_them() {
    let run = budget(RUST, 2560, &[&["x"], &["y"]]);
    // Both together would fit in 5.5 GiB too, and leave the runner 512 MiB.
    assert_eq!(run.runner(11 * GIB / 2).unwrap(), 3 * GIB);
    assert_eq!(run.runner(4 * GIB).unwrap(), 3 * GIB / 2);
}

/// Nothing says what a command takes, so its services still run side by side.
#[test]
fn a_run_of_commands_keeps_its_services_side_by_side() {
    let run = budget(COMMAND, 3584, &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), GIB);
}
