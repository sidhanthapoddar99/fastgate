use super::super::super::Spec;
use super::{ComposeFault, LinuxHome, confirm_reaped};
use crate::isolation::systemd::scope::{RunSlice, Slice};
use crate::process::Retire;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn slice() -> Slice {
    RunSlice::fixture(
        "20261210-0000-fixture",
        "app-qfixture",
        Path::new("/sys/fs/cgroup/fixture-manager/app.slice"),
    )
    .target(2)
}

fn home(slice: Option<Slice>) -> LinuxHome {
    LinuxHome::new(slice.map(Arc::new), Duration::from_secs(1))
}

/// Variables of each kind: one a shell cannot export, one any shell binds, and, when `odd`, one
/// no shell can bind.
fn env(odd: bool) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = [("CARGO_FEATURE_a-b", "1"), ("PLAIN", "x")]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    if odd {
        env.push(("odd-name".to_owned(), "y".to_owned()));
    }
    env
}

fn spec<'a>(argv: &'a [String], isolated: bool, odd: bool) -> Spec<'a> {
    Spec {
        argv,
        env: env(odd),
        unexported: &["CARGO_FEATURE_"],
        removed: &[],
        isolated,
        low: false,
        cwd: Path::new("/fixture/root"),
        marker: "/fixture/logs/target.guard0".into(),
    }
}

/// The last words of every start, whatever its prefix.
fn tail() -> [String; 4] {
    ["/usr/bin/env", "CARGO_FEATURE_a-b=1", "wrapper", "runner"].map(str::to_owned)
}

#[test]
fn a_start_composes_the_prefix_then_the_unexported_variables_then_the_argv() {
    let argv = ["wrapper".to_owned(), "runner".to_owned()];
    // Without a slice, a name no shell can bind stays in the environment as it is.
    let composed = home(None)
        .compose(&spec(&argv, false, true))
        .expect("composed");
    assert!(composed.words.ends_with(&tail()), "{:?}", composed.words);
    let names: Vec<&str> = composed
        .environment
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(names.contains(&"odd-name"), "{names:?}");
    assert!(
        !names.contains(&"PLAIN"),
        "a carried name passes the guard: {names:?}"
    );
    assert!(!names.contains(&"CARGO_FEATURE_a-b"), "{names:?}");
    // In a slice every name is carried past the guard.
    let composed = home(Some(slice()))
        .compose(&spec(&argv, false, false))
        .expect("composed");
    assert!(composed.words.ends_with(&tail()), "{:?}", composed.words);
    assert!(
        composed
            .environment
            .iter()
            .all(|(name, _)| name != "PLAIN" && name != "CARGO_FEATURE_a-b"),
        "{:?}",
        composed.environment
    );
}

#[test]
fn a_name_no_shell_can_bind_is_refused_where_it_would_pass_the_guard() {
    let argv = ["runner".to_owned()];
    assert_eq!(
        home(None).compose(&spec(&argv, true, true)),
        Err(ComposeFault::InvalidIsolatedName)
    );
    assert!(matches!(
        home(Some(slice())).compose(&spec(&argv, false, true)),
        Err(ComposeFault::Prefix(_))
    ));
    assert!(
        home(Some(slice()))
            .compose(&spec(&argv, true, false))
            .is_ok()
    );
}

#[test]
fn a_tree_whose_leaders_were_not_all_reaped_is_not_shown_retired() {
    for retired in [Retire::Clean, Retire::Killed, Retire::Unknown] {
        assert_eq!(confirm_reaped(retired, true), retired);
        assert_eq!(confirm_reaped(retired, false), Retire::Unknown);
    }
}
