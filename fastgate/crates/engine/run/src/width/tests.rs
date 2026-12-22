use super::{leaf_width, split};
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

fn widths(
    width: u32,
    active: &[u32],
    parallel: bool,
    ready: &[(&'static str, RunKind)],
) -> BTreeMap<&'static str, u32> {
    split(
        width,
        active,
        parallel,
        ready.iter().map(|(name, kind)| (*name, kind, None, 1)),
        |_, _| false,
    )
}

#[test]
fn leaf_widths_follow_the_declared_threads() {
    assert_eq!(leaf_width(&command(None)), 1);
    assert_eq!(leaf_width(&command(Some(3))), 3);
    assert_eq!(leaf_width(&go(None)), u32::MAX);
    assert_eq!(leaf_width(&go(Some(4))), 4);
    assert_eq!(leaf_width(&rust(None)), u32::MAX);
    assert_eq!(leaf_width(&rust(Some(8))), 8);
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
    let split = widths(8, &[], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 6), ("b", 1), ("c", 1)]));
    const NAMES: [&str; 10] = ["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"];
    let many: Vec<_> = NAMES.iter().map(|name| (*name, rust(Some(8)))).collect();
    let split = widths(8, &[], true, &many);
    assert_eq!(
        split.len(),
        8,
        "one thread each, as many as the lease holds"
    );
    assert!(split.values().all(|width| *width == 1), "{split:?}");
    let alone = widths(4, &[], true, &[("a", rust(Some(8)))]);
    assert_eq!(
        alone,
        BTreeMap::from([("a", 4)]),
        "a cap above the lease is no refusal"
    );
}

#[test]
fn the_first_ready_leaf_takes_the_spare_threads() {
    let ready = [("a", go(None)), ("b", go(None)), ("c", go(None))];
    let split = widths(8, &[], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 6), ("b", 1), ("c", 1)]));
}

#[test]
fn a_capped_leaf_passes_the_rest_on() {
    let ready = [("a", go(Some(2))), ("b", go(None))];
    let split = widths(8, &[2], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 2), ("b", 4)]));
}

#[test]
fn a_leaf_that_does_not_fit_holds_back_unproven_work() {
    let ready = [("a", rust(Some(2))), ("b", go(Some(8))), ("c", go(None))];
    let split = widths(6, &[3], true, &ready);
    assert_eq!(split, BTreeMap::from([("a", 2)]));
}

/// A leaf whose width is fixed for its whole run never starts below half its cap, because it
/// could not take more threads later, and never waits for more than half, because the wait for the
/// rest is unknown. Half bounds the loss at twice the time either way.
#[test]
fn a_capped_leaf_that_cannot_grow_starts_on_half_its_cap() {
    for capped in [go(Some(8)), command(Some(8))] {
        let ready = [("a", capped)];
        assert!(
            widths(8, &[7], true, &ready).is_empty(),
            "one spare thread would fix it at one"
        );
        assert_eq!(widths(8, &[4], true, &ready), BTreeMap::from([("a", 4)]));
        assert_eq!(widths(8, &[1], true, &ready), BTreeMap::from([("a", 7)]));
    }
    assert_eq!(
        widths(8, &[7], true, &[("a", go(None))]),
        BTreeMap::from([("a", 1)]),
        "a leaf with no cap still starts on one thread"
    );
    assert_eq!(
        widths(8, &[6], true, &[("a", go(Some(3)))]),
        BTreeMap::from([("a", 2)]),
        "half of three is two"
    );
}

#[test]
fn a_serial_run_starts_one_leaf_only_when_none_is_running() {
    let ready = [("a", go(None)), ("b", go(None))];
    assert!(widths(8, &[1], false, &ready).is_empty());
    let split = widths(8, &[], false, &ready);
    assert_eq!(split, BTreeMap::from([("a", 8)]));
}

#[test]
fn command_ceilings_fit_a_smaller_lease_and_share_remaining_cpu() {
    let ready = [
        ("a", command(Some(9))),
        ("b", command(Some(8))),
        ("c", command(Some(2))),
    ];
    assert_eq!(
        widths(8, &[], true, &ready[..1]),
        BTreeMap::from([("a", 8)])
    );
    assert_eq!(
        widths(8, &[], true, &ready),
        BTreeMap::from([("a", 4), ("b", 4)]),
        "c waits rather than push a and b below half their caps"
    );
    assert_eq!(
        widths(8, &[4], true, &ready[..2]),
        BTreeMap::from([("a", 4)])
    );
}

/// A Rust target's build gets the run's whole width and its cases borrow slots, so its cap never
/// keeps it waiting for more than one thread.
#[test]
fn a_capped_rust_target_starts_on_any_free_thread() {
    let ready = [("a", rust(Some(8)))];
    assert_eq!(widths(8, &[7], true, &ready), BTreeMap::from([("a", 1)]));
    assert_eq!(widths(8, &[1], true, &ready), BTreeMap::from([("a", 7)]));
}

#[test]
fn backfill_only_the_jobs_expected_to_finish_before_the_next_release() {
    let ready = [
        ("big", go(Some(6))),
        ("late", rust(Some(2))),
        ("quick", rust(Some(2))),
        ("extra", rust(Some(2))),
    ];
    let chosen = split(
        8,
        &[6],
        true,
        ready.iter().map(|(name, kind)| (*name, kind, None, 1)),
        |name, lead| {
            assert!(lead.is_none() || lead.copied() == Some("quick"));
            matches!(*name, "quick" | "extra")
        },
    );
    assert_eq!(chosen, BTreeMap::from([("quick", 1), ("extra", 1)]));
}

#[test]
fn the_first_job_chosen_in_the_walk_can_close_the_backfill_window() {
    let ready = [
        ("unknown", go(Some(8))),
        ("wide", go(Some(6))),
        ("other", go(Some(3))),
    ];
    let chosen = split(
        8,
        &[2],
        true,
        ready.iter().map(|(name, kind)| (*name, kind, None, 1)),
        |_, lead| lead.copied() != Some("unknown"),
    );
    assert_eq!(chosen, BTreeMap::from([("unknown", 6)]));
}

#[test]
fn a_service_uses_measured_cores_beside_a_compiler_and_can_use_the_lease_alone() {
    let service = rust(Some(8));
    let compiler = rust(Some(6));
    let jobs = [
        ("db", &service, NonZeroU32::new(2), 1),
        ("build", &compiler, None, 1),
    ];
    let assign = |count| split(8, &[], true, jobs.into_iter().take(count), |_, _| false);
    assert_eq!(assign(2), BTreeMap::from([("db", 2), ("build", 6)]));
    assert_eq!(assign(1), BTreeMap::from([("db", 8)]));
}

#[test]
fn spare_cores_return_to_service_clients_within_their_caps_and_the_live_grant() {
    let db = command(Some(3));
    let ready = [("db", &db, NonZeroU32::new(1), 1), ("tool", &db, None, 1)];
    let assign = |used| split(8, &[used], true, ready, |_, _| false);
    assert_eq!(
        assign(4),
        BTreeMap::from([("db", 2), ("tool", 2)]),
        "a fixed client never starts below half its cap"
    );
    assert_eq!(assign(0), BTreeMap::from([("db", 3), ("tool", 3)]));
}

/// A suite that cannot grow once it starts, such as pytest with xdist, ran on one thread, so its
/// recorded share is one core. That record must not hold its next grant at one, or every later run
/// would start it there again.
#[test]
fn a_share_recorded_on_one_thread_does_not_hold_a_fixed_suite_there() {
    let api = go(Some(8));
    let build = rust(None);
    let ready = [
        ("build", &build, None, 1),
        ("api", &api, NonZeroU32::new(1), 1),
    ];
    let assign = |used| split(8, &[used], true, ready, |_, _| false);
    assert_eq!(assign(0), BTreeMap::from([("build", 4), ("api", 4)]));
    assert_eq!(
        assign(7),
        BTreeMap::from([("build", 1)]),
        "the suite waits for half its cap"
    );
}

#[test]
fn copy_batches_wait_for_the_full_width_even_with_a_small_measured_share() {
    let command = command(Some(3));
    let jobs = [
        ("a", &command, NonZeroU32::new(1), 3),
        ("b", &command, None, 3),
    ];
    let assign = |used| split(4, &[used], true, jobs, |_, _| false);
    assert_eq!(assign(0), BTreeMap::from([("a", 3)]));
    assert!(assign(2).is_empty());
}

/// A target's kept servers run before its first case and take no thread, so a Rust leaf capped
/// above what is free starts on the one free thread, whatever holds the rest.
#[test]
fn a_capped_rust_leaf_without_a_share_starts_on_the_one_free_thread() {
    let ready = [("gateway", rust(Some(8)), None, 1)];
    let ready = ready
        .iter()
        .map(|(name, kind, share, copies)| (*name, kind, *share, *copies));
    let widths = split(7, &[4, 2], true, ready, |_, _| false);
    assert_eq!(widths, BTreeMap::from([("gateway", 1)]));
}
