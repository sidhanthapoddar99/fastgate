use super::{BY_REQUEST, Decision, LANDING, NOT_ELIGIBLE, Off, bypass, notes, notes_each};
use crate::runview::Picked;
use clap::{Arg, ArgAction, Command};
use std::collections::BTreeMap;

fn matches(args: &[&str]) -> clap::ArgMatches {
    let flag = |name: &'static str| Arg::new(name).long(name).action(ArgAction::SetTrue);
    let value = |name: &'static str| Arg::new(name).long(name);
    Command::new("run")
        .args([
            flag("no-cache"),
            flag("why"),
            value("case"),
            value("filter"),
        ])
        .try_get_matches_from(std::iter::once("run").chain(args.iter().copied()))
        .expect("the test's command line")
}

fn picked() -> Picked {
    Picked {
        targets: vec!["t".into()],
        header: String::new(),
        left_out: Vec::new(),
        selection: None,
        base: None,
        reasons: BTreeMap::new(),
    }
}

fn note(args: &[&str], landing: bool, off: Option<Off>) -> (&'static str, String) {
    let picked = picked();
    let args = matches(args);
    let [note] = notes(
        bypass(&args, landing),
        &args,
        &picked,
        &BTreeMap::new(),
        off,
    )
    .try_into()
    .unwrap_or_else(|_| panic!("one note"));
    let decision = match note.decision {
        Decision::Bypassed => "bypassed",
        Decision::Unkeyable => "unkeyable",
        Decision::Hit => "hit",
        Decision::Miss => "miss",
    };
    (decision, note.why.into_owned())
}

#[test]
fn the_first_reason_that_holds_names_why_reuse_is_off() {
    let all = |guard, warm, checkout| {
        Off::first([
            (guard, Off::Guard),
            (warm, Off::WarmVerify),
            (checkout, Off::CheckoutBusy),
        ])
    };
    assert_eq!(all(true, true, true), Some(Off::Guard));
    assert_eq!(all(false, true, true), Some(Off::WarmVerify));
    assert_eq!(all(false, false, true), Some(Off::CheckoutBusy));
    assert_eq!(all(false, false, false), None);
}

#[test]
fn a_bypass_outranks_the_reason_reuse_is_off() {
    assert_eq!(
        note(&["--no-cache"], true, Some(Off::Guard)),
        ("bypassed", BY_REQUEST.into())
    );
    assert_eq!(
        note(&[], true, Some(Off::Guard)),
        ("bypassed", LANDING.into())
    );
}

#[test]
fn a_run_with_reuse_off_names_the_reason_and_never_says_unavailable() {
    for off in [
        Off::Guard,
        Off::WarmVerify,
        Off::WarmCredit,
        Off::NoCheckout,
        Off::CheckoutBusy,
        Off::InsideHolder,
        Off::Serial,
        Off::Enclosed,
    ] {
        let (decision, why) = note(&[], false, Some(off));
        assert_eq!((decision, why.as_str()), ("unkeyable", off.why()));
        assert!(!why.contains("unavailable"), "{why}");
    }
    assert_eq!(note(&[], false, None), ("unkeyable", NOT_ELIGIBLE.into()));
}

#[test]
fn a_run_where_no_target_can_reuse_names_each_targets_own_reason() {
    let picked = picked();
    let own = |target: &str| format!("{target} declares nothing");
    let each = |args: &[&str], landing: bool| {
        let args = matches(args);
        let [note] = notes_each(
            bypass(&args, landing),
            &args,
            &picked,
            &BTreeMap::new(),
            own,
        )
        .try_into()
        .unwrap_or_else(|_| panic!("one note"));
        note
    };
    let note = each(&[], false);
    assert!(matches!(note.decision, Decision::Unkeyable));
    assert_eq!(note.why, "t declares nothing");
    let note = each(&["--no-cache"], false);
    assert!(matches!(note.decision, Decision::Bypassed));
    assert_eq!(note.why, BY_REQUEST);
    let note = each(&[], true);
    assert!(matches!(note.decision, Decision::Bypassed));
    assert_eq!(note.why, LANDING);
}
