//! Every move between the states of an update, and the moves each state refuses.

use super::{InPlace, Updates, Upgrade, UpgradeMove, found, in_place};

fn updates(newer: Option<&str>, cannot: Option<&str>) -> Updates {
    Updates {
        have: "0.3.1".into(),
        newer: newer.map(str::to_owned),
        cannot: cannot.map(str::to_owned),
    }
}

fn installing() -> Upgrade {
    Upgrade::Installing {
        known: updates(Some("0.3.2"), None),
        version: "0.3.2".into(),
    }
}

/// The `file`th file put in the place, which says this version.
fn put(version: &str, file: u64) -> InPlace {
    InPlace {
        have: "0.3.1".into(),
        version: version.into(),
        file,
    }
}

fn installed(file: u64) -> Upgrade {
    Upgrade::Installed {
        found: put("0.3.2", file),
        tried: false,
    }
}

/// The state after the move, which it must take.
fn after(mut state: Upgrade, step: UpgradeMove) -> Upgrade {
    assert!(state.advance(step.clone()), "{state:?} refused {step:?}");
    state
}

#[test]
fn what_is_known_is_asked_for_once_and_told() {
    let asked = after(Upgrade::NotAsked, UpgradeMove::Ask);
    assert_eq!(asked, Upgrade::Asked);
    let told = updates(None, None);
    let known = after(asked, UpgradeMove::Told(told.clone()));
    assert_eq!(known, Upgrade::Known(told));
}

#[test]
fn a_look_gives_what_it_found() {
    let (before, newer) = (updates(None, None), updates(Some("0.3.2"), None));
    let looking = after(Upgrade::Known(before.clone()), UpgradeMove::Look);
    assert_eq!(looking, Upgrade::Looking(before));
    let known = after(looking, UpgradeMove::Looked(Ok(newer.clone())));
    assert_eq!(known, Upgrade::Known(newer));
}

#[test]
fn a_look_that_failed_keeps_what_was_known() {
    let before = updates(Some("0.3.2"), None);
    let looking = Upgrade::Looking(before.clone());
    let known = after(looking, UpgradeMove::Looked(Err("no network".into())));
    assert_eq!(known, Upgrade::Known(before));
}

#[test]
fn a_newer_version_is_installed() {
    let known = Upgrade::Known(updates(Some("0.3.2"), None));
    let state = after(known, UpgradeMove::Install);
    assert_eq!(state, installing());
    let state = after(state, UpgradeMove::Installed(Ok(put("0.3.2", 1))));
    assert_eq!(state, installed(1));
    assert_eq!(state.newer(), None, "it is in place, so it is not news");
}

#[test]
fn an_install_that_failed_can_be_tried_again() {
    let step = UpgradeMove::Installed(Err("the disk is full".into()));
    let state = after(installing(), step);
    assert_eq!(state.offer(), Some("0.3.2"));
    assert_eq!(after(state, UpgradeMove::Install), installing());
}

#[test]
fn nothing_is_installed_without_a_newer_version_or_where_it_cannot_be() {
    for known in [
        updates(None, None),
        updates(Some("0.3.2"), Some("this is a development build")),
    ] {
        let mut state = Upgrade::Known(known);
        assert!(!state.advance(UpgradeMove::Install), "{state:?}");
        assert!(matches!(state, Upgrade::Known(_)));
    }
}

#[test]
fn nothing_more_starts_while_one_is_under_way() {
    let known = updates(Some("0.3.2"), None);
    for busy in [
        Upgrade::Asked,
        Upgrade::Looking(known),
        installing(),
        installed(1),
    ] {
        for step in [UpgradeMove::Ask, UpgradeMove::Look, UpgradeMove::Install] {
            let mut state = busy.clone();
            assert!(!state.advance(step.clone()), "{busy:?} took {step:?}");
            assert_eq!(state, busy);
        }
    }
}

#[test]
fn an_answer_nobody_waits_for_changes_nothing() {
    let known = Upgrade::Known(updates(None, None));
    for step in [
        UpgradeMove::Told(updates(Some("0.3.2"), None)),
        UpgradeMove::Looked(Ok(updates(Some("0.3.2"), None))),
        UpgradeMove::Installed(Ok(put("0.3.2", 1))),
    ] {
        let mut state = known.clone();
        assert!(!state.advance(step));
        assert_eq!(state, known);
    }
}

#[test]
fn each_refusal_says_why() {
    let says = |state: Upgrade, words: &str| {
        let said = state.refusal();
        assert!(said.contains(words), "{said}");
    };
    says(Upgrade::Asked, "already looking");
    says(installing(), "0.3.2 is already being installed");
    says(installed(1), &in_place(&put("0.3.2", 1)));
    says(Upgrade::Known(updates(None, None)), "You have 0.3.1");
    let cannot = updates(None, Some("this is a development build"));
    says(Upgrade::Known(cannot), "this is a development build.");
}

#[test]
fn a_look_says_what_it_found_and_what_to_do() {
    assert_eq!(
        found(&updates(None, None)),
        "No newer fastgate was found. You have 0.3.1."
    );
    let out = found(&updates(Some("0.3.2"), None));
    assert!(out.starts_with("fastgate 0.3.2 is out."), "{out}");
}

fn replaced(version: &str, file: u64) -> UpgradeMove {
    UpgradeMove::Replaced(Some(put(version, file)))
}

#[test]
fn another_program_in_the_view_s_place_is_installed_from_every_state_but_an_install() {
    let states = [
        Upgrade::NotAsked,
        Upgrade::Asked,
        Upgrade::Known(updates(Some("0.3.2"), None)),
        Upgrade::Looking(updates(None, None)),
    ];
    for state in states {
        assert_eq!(after(state, replaced("0.3.2", 1)), installed(1));
    }
    let mut state = installing();
    assert!(
        !state.advance(replaced("0.3.2", 1)),
        "the install's answer says"
    );
    assert_eq!(state, installing());
}

#[test]
fn a_place_with_no_other_program_ends_only_the_wait_for_a_restart() {
    let known = Upgrade::Known(updates(Some("0.3.2"), None));
    for mut state in [Upgrade::NotAsked, Upgrade::Asked, known, installing()] {
        let before = state.clone();
        assert!(!state.advance(UpgradeMove::Replaced(None)));
        assert_eq!(state, before);
    }
    let state = after(installed(1), UpgradeMove::Replaced(None));
    assert_eq!(state, Upgrade::NotAsked, "it asks anew what is known");
}

#[test]
fn a_program_in_place_is_installed_once_and_each_file_after_it_too() {
    let mut state = installed(1);
    assert!(!state.advance(replaced("0.3.2", 1)), "nothing new");
    let state = after(state, replaced("0.3.3", 2));
    assert!(state.waiting()[0].starts_with("fastgate 0.3.3 is installed"));
}

#[test]
fn a_restart_is_tried_once_for_each_file_by_the_view_and_any_time_by_the_person() {
    let state = installed(1);
    assert!(state.restarts());
    assert_eq!(
        state.waiting(),
        [
            "fastgate 0.3.2 is installed, the view restarts when you pause · R now",
            "fastgate 0.3.2 is installed · R restarts now",
        ]
    );
    let mut tried = after(state, UpgradeMove::Restart);
    assert!(!tried.restarts(), "once");
    assert_eq!(tried.restart(), Ok(()), "R tries again");
    assert_eq!(
        tried.waiting()[0],
        "fastgate 0.3.2 is installed, this view runs 0.3.1 · R restarts it"
    );
    assert!(!tried.advance(replaced("0.3.2", 1)), "the same file");
    assert!(
        after(tried, replaced("0.3.2", 2)).restarts(),
        "another file"
    );
}

#[test]
fn only_a_view_with_another_program_in_place_restarts() {
    for mut state in [
        Upgrade::NotAsked,
        installing(),
        Upgrade::Known(updates(Some("0.3.2"), None)),
    ] {
        let why = state.restart().expect_err("nothing to restart into");
        assert!(why.contains("does not restart"), "{why}");
        assert!(state.waiting().is_empty() && !state.restarts());
        assert!(!state.advance(UpgradeMove::Restart));
    }
}
