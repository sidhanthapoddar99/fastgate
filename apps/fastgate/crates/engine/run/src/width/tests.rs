use super::{TooWide, leaf_width, split};
use fastgate_workspace::config::{GoTest, RunKind};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

fn go(threads: Option<u32>) -> RunKind {
    RunKind::Go(GoTest {
        packages: vec!["./...".into()],
        trimpath: None,
        threads: threads.and_then(NonZeroU32::new),
    })
}

fn command(threads: Option<u32>) -> RunKind {
    RunKind::Command {
        argv: vec!["true".into()],
        junit: false,
        threads: threads.and_then(NonZeroU32::new),
    }
}

fn widths(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: &[(&'static str, RunKind)],
) -> Result<BTreeMap<&'static str, u32>, TooWide> {
    split(
        width,
        active,
        parallel,
        ready.iter().map(|(name, kind)| Ok((*name, *name, kind))),
    )
}

#[test]
fn leaf_widths_follow_the_declared_threads() {
    assert_eq!(leaf_width(&command(None)), (1, 1));
    assert_eq!(leaf_width(&command(Some(3))), (3, 3));
    assert_eq!(leaf_width(&go(None)), (1, u32::MAX));
    assert_eq!(leaf_width(&go(Some(4))), (1, 4));
}

#[test]
fn the_first_ready_leaf_takes_the_spare_threads() {
    let ready = [("a", go(None)), ("b", go(None)), ("c", go(None))];
    let split = widths(8, &[], true, &ready).unwrap();
    assert_eq!(split, BTreeMap::from([("a", 6), ("b", 1), ("c", 1)]));
}

#[test]
fn a_capped_leaf_passes_the_rest_on() {
    let ready = [("a", go(Some(2))), ("b", go(None))];
    let split = widths(8, &[2], true, &ready).unwrap();
    assert_eq!(split, BTreeMap::from([("a", 2), ("b", 4)]));
}

#[test]
fn a_leaf_that_does_not_fit_stops_the_walk() {
    let ready = [
        ("a", command(Some(2))),
        ("b", command(Some(5))),
        ("c", go(None)),
    ];
    let split = widths(6, &[], true, &ready).unwrap();
    assert_eq!(split, BTreeMap::from([("a", 2)]));
}

#[test]
fn a_serial_run_starts_one_leaf_only_when_none_is_running() {
    let ready = [("a", go(None)), ("b", go(None))];
    assert!(widths(8, &[1], false, &ready).unwrap().is_empty());
    let split = widths(8, &[], false, &ready).unwrap();
    assert_eq!(split, BTreeMap::from([("a", 8)]));
}

#[test]
fn a_leaf_wider_than_the_lease_is_refused() {
    let ready = [("a", command(Some(9)))];
    let refused = widths(8, &[], true, &ready).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "target `a` needs 9 threads but the enclosing lease holds 8"
    );
}
