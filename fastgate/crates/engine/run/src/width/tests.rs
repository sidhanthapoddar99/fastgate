use super::{TooWide, leaf_width, split};
use fastgate_workspace::config::keys::target::RunIgnored;
use fastgate_workspace::config::{GoTest, RunKind, RustBuild, RustTargets, RustTest};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

fn go(threads: Option<u32>) -> RunKind {
    RunKind::Go(GoTest {
        packages: vec!["./...".into()],
        trimpath: None,
        threads: threads.and_then(NonZeroU32::new),
    })
}

fn rust(threads: Option<u32>) -> RunKind {
    RunKind::Rust(RustTest {
        build: RustBuild {
            manifest: "Cargo.toml".into(),
            manifest_declared: "Cargo.toml".into(),
            packages: vec!["a".into()],
            features: Vec::new(),
            target_dir: None,
            profile: None,
            settings: Default::default(),
            targets: RustTargets::default(),
            group: None,
        },
        doc_only: false,
        case_wrap: Vec::new(),
        database: None,
        filter: None,
        case_prefixes: Vec::new(),
        run_ignored: RunIgnored::Default,
        data_readers: None,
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

/// The split when every leaf funds its builds with every other leaf of the run.
fn widths(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: &[(&'static str, RunKind)],
) -> Result<BTreeMap<&'static str, u32>, TooWide> {
    pooled(width, active, parallel, ready, |_| Some('k'), &[])
}

/// The split when `folder` names each leaf's output folder and `running` the folders of the
/// leaves already running.
fn pooled(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: &[(&'static str, RunKind)],
    folder: impl Fn(&str) -> Option<char>,
    running: &[char],
) -> Result<BTreeMap<&'static str, u32>, TooWide> {
    split(
        width,
        active,
        parallel,
        ready.iter().map(|(name, kind)| Ok((*name, *name, kind))),
        |leaf: &&str, others: &[&&str]| {
            folder(leaf).is_some_and(|key| {
                running.contains(&key) || others.iter().any(|other| folder(other) == Some(key))
            })
        },
        |_, _| false,
    )
}

#[test]
fn leaf_widths_follow_the_declared_threads() {
    assert_eq!(leaf_width(&command(None)), (1, 1));
    assert_eq!(leaf_width(&command(Some(3))), (3, 3));
    assert_eq!(leaf_width(&go(None)), (1, u32::MAX));
    assert_eq!(leaf_width(&go(Some(4))), (1, 4));
    assert_eq!(leaf_width(&rust(None)), (1, u32::MAX));
    assert_eq!(leaf_width(&rust(Some(8))), (1, 8));
}

/// A Rust target's `threads` caps its test processes and is no least width when other targets fund
/// its builds, so three targets that each may use the whole lease start together instead of one
/// after another.
#[test]
fn rust_targets_capped_at_the_whole_lease_start_side_by_side() {
    let ready = [
        ("a", rust(Some(8))),
        ("b", rust(Some(8))),
        ("c", rust(Some(8))),
    ];
    let split = widths(8, &[], true, &ready).unwrap();
    assert_eq!(split, BTreeMap::from([("a", 6), ("b", 1), ("c", 1)]));
    const NAMES: [&str; 10] = ["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"];
    let many: Vec<_> = NAMES.iter().map(|name| (*name, rust(Some(8)))).collect();
    let split = widths(8, &[], true, &many).unwrap();
    assert_eq!(
        split.len(),
        8,
        "one thread each, as many as the lease holds"
    );
    assert!(split.values().all(|width| *width == 1), "{split:?}");
    let alone = widths(4, &[], true, &[("a", rust(Some(8)))]).unwrap();
    assert_eq!(
        alone,
        BTreeMap::from([("a", 4)]),
        "a cap above the lease is no refusal"
    );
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
fn a_leaf_that_does_not_fit_holds_back_unproven_work() {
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

/// A capped Rust target that no other leaf funds builds on its own width, so it waits for all of
/// its cap, as one with nobody to fund it always did, rather than build on one thread.
#[test]
fn a_capped_rust_target_nobody_funds_starts_at_its_cap() {
    let mut ready: Vec<_> = ["a1", "a2", "a3", "a4", "a5", "a6", "a7"]
        .into_iter()
        .map(|name| (name, command(None)))
        .collect();
    ready.push(("zz", rust(Some(8))));
    let folder = |name: &str| (name == "zz").then_some('k');
    let split = pooled(8, &[], true, &ready, folder, &[]).unwrap();
    assert_eq!(split.len(), 7, "zz waits for its cap: {split:?}");
    assert!(!split.contains_key("zz"));
    let split = pooled(8, &[], true, &ready[7..], folder, &[]).unwrap();
    assert_eq!(split, BTreeMap::from([("zz", 8)]));
    let parts = [("p1", rust(Some(8))), ("p2", rust(Some(8)))];
    let split = pooled(8, &[], true, &parts, |_| None, &[]).unwrap();
    assert_eq!(
        split,
        BTreeMap::from([("p1", 8)]),
        "leaves with no output folder of the run's, such as parts, fund nobody"
    );
    let split = pooled(
        8,
        &[],
        true,
        &[("x", rust(Some(8))), ("y", rust(Some(8)))],
        |name| Some(if name == "x" { 'x' } else { 'y' }),
        &[],
    )
    .unwrap();
    assert_eq!(split, BTreeMap::from([("x", 8)]), "two folders fund nobody");
}

/// A capped target whose folder mate the walk could not fit is alone after all, so the walk runs
/// again with it at its cap; one whose folder already has a running leaf starts at one thread.
#[test]
fn a_capped_rust_target_starts_at_one_only_beside_a_leaf_of_its_folder() {
    let ready = [
        ("a", rust(Some(8))),
        ("b", command(Some(7))),
        ("c", rust(Some(8))),
    ];
    let split = pooled(
        8,
        &[],
        true,
        &ready,
        |name| (name != "b").then_some('k'),
        &[],
    )
    .unwrap();
    assert_eq!(split, BTreeMap::from([("a", 8)]), "c did not fit beside a");
    let split = pooled(8, &[1], true, &ready[..1], |_| Some('k'), &['k']).unwrap();
    assert_eq!(
        split,
        BTreeMap::from([("a", 7)]),
        "a running leaf of its folder funds its builds"
    );
    let split = pooled(8, &[7], true, &ready[..1], |_| Some('k'), &['k']).unwrap();
    assert_eq!(split, BTreeMap::from([("a", 1)]));
    let split = pooled(8, &[7], true, &ready[..1], |_| Some('k'), &[]).unwrap();
    assert!(split.is_empty(), "alone, a waits for its cap");
    let uncapped = [("a", rust(None)), ("b", command(Some(7)))];
    let split = pooled(8, &[], true, &uncapped, |_| None, &[]).unwrap();
    assert_eq!(
        split,
        BTreeMap::from([("a", 1), ("b", 7)]),
        "an uncapped target needs no cap"
    );
}

#[test]
fn backfill_only_the_jobs_expected_to_finish_before_the_next_release() {
    let ready = [
        ("big", command(Some(6))),
        ("late", command(Some(2))),
        ("quick", command(Some(2))),
        ("extra", command(Some(2))),
    ];
    let chosen: Result<_, TooWide> = split(
        8,
        &[5],
        true,
        ready.iter().map(|(name, kind)| Ok((*name, *name, kind))),
        |_, _| false,
        |name, lead| {
            assert!(lead.is_none());
            matches!(*name, "quick" | "extra")
        },
    );
    assert_eq!(chosen.unwrap(), BTreeMap::from([("quick", 2)]));
}

#[test]
fn the_first_job_chosen_in_the_walk_can_close_the_backfill_window() {
    let ready = [
        ("unknown", command(Some(5))),
        ("wide", command(Some(6))),
        ("other", command(Some(3))),
    ];
    let chosen: Result<_, TooWide> = split(
        8,
        &[],
        true,
        ready.iter().map(|(name, kind)| Ok((*name, *name, kind))),
        |_, _| false,
        |_, lead| lead.copied() != Some("unknown"),
    );
    assert_eq!(chosen.unwrap(), BTreeMap::from([("unknown", 5)]));
}
