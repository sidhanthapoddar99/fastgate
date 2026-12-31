//! `retention` in the home: how long this computer keeps what fastgate stored, and how much of it.

use crate::config::form::{MAIN, Project};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::global::RetentionSection;
use fastgate_workspace::config::load_global;

/// The retention that a home with this text in `retention` has.
fn kept(text: &str) -> Result<RetentionSection, Vec<Diagnostic>> {
    let text = format!("retention: {{ {text} }}\n");
    let project = Project::new(&[]).home(&[("fastgate.yaml", &text)]);
    load_global(project.home.path()).map(|loaded| loaded.global.retention)
}

#[test]
fn the_cleanup_numbers_are_checked_against_their_ranges() {
    let set = kept("old-builds-after-days: 30, old-builds-keep: 1").expect("loads");
    assert_eq!((set.old_builds_after_days, set.old_builds_keep), (30, 1));
    for text in [
        "old-builds-after-days: 31",
        "old-builds-keep: 0",
        "old-builds-keep: 33",
    ] {
        let err = kept(text).expect_err(text);
        assert!(err[0].cause.contains("is out of range"), "{err:?}");
    }
}

#[test]
fn the_listed_runs_default_to_a_thousand_and_are_checked_against_their_range() {
    assert_eq!(kept("").expect("loads").listed_runs, 1_000);
    assert_eq!(kept("listed-runs: 5000").expect("loads").listed_runs, 5_000);
    for text in ["listed-runs: 99", "listed-runs: 10001"] {
        let err = kept(text).expect_err(text);
        assert!(err[0].cause.contains("is out of range"), "{err:?}");
    }
}

#[test]
fn the_days_of_the_history_and_of_the_passes_stay_in_their_ranges_and_only_this_machine_sets_them()
{
    let days = |text: &str| {
        let set = kept(text).expect(text);
        (set.history_days, set.cache_days)
    };
    assert_eq!(days(""), (90, 30));
    assert_eq!(days("history-days: 365, cache-days: 1"), (365, 1));
    let refused = |text: &str| kept(text).expect_err(text).remove(0);
    for text in ["history-days: 6", "history-days: 366", "cache-days: 0"] {
        let fault = refused(text);
        assert!(fault.cause.contains("is out of range"), "{fault:?}");
    }
    let fault = refused("cache-days: 31");
    assert!(fault.cause.contains("use 1 to 30"), "{fault:?}");
    let why = "answers for 30 days at most";
    assert!(
        fault.notes.iter().any(|note| note.contains(why)),
        "{fault:?}"
    );

    for key in ["history-days", "cache-days"] {
        let text = format!("retention: {{ {key}: 20 }}\n");
        let faults = Project::new(&[(MAIN, &text)]).faults();
        assert!(
            faults.len() == 1 && faults[0].contains("`retention` belongs to the computer"),
            "a project file may not set `{key}`: {faults:?}"
        );
    }
}

#[test]
fn checkout_builds_take_bytes_or_a_size_and_can_be_turned_off() {
    assert_eq!(kept("").unwrap().checkout_builds, 40 << 30);
    for (value, bytes) in [("0", 0), ("never", 0), ("1024", 1024), ("1.5GiB", 3 << 29)] {
        let set = kept(&format!("checkout-builds: {value}")).unwrap();
        assert_eq!(set.checkout_builds, bytes);
    }
    for value in ["-1", "10%", "4GB", "false"] {
        assert!(kept(&format!("checkout-builds: {value}")).is_err());
    }
}
