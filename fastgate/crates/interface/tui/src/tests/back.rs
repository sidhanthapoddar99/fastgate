//! One level deeper, and back to where a person was.

use super::{chosen, place, said};
use crate::app::mode::Mode;
use crate::app::opened::What;
use crate::pages::Page;
use crate::testing::{Stage, blank, fresh, story};
use fastgate_status::Part;

const HARBOR: &str = "harbor-3c1d2e4f5a6b";

#[test]
fn esc_after_a_jump_puts_everything_back() {
    let mut s = Stage::new(story());
    s.press("3 >harbor / gate enter down");
    let runs = s.app().state().clone();
    s.press("6 >fastgate t down");
    let (disk, row) = (place(&mut s), chosen(&mut s));
    let range = s.app().scope.range;
    s.press("enter");
    let (page, project, find) = place(&mut s);
    assert_eq!((page, find.as_str()), (Page::Runs, "slot-4"));
    assert!(project.is_some(), "the project came along");
    s.press("esc");
    assert_eq!((place(&mut s), chosen(&mut s)), (disk, row));
    assert_eq!(s.app().scope.range, range);
    s.press("3 >harbor");
    assert_eq!(
        s.app().state().find,
        runs.find,
        "Runs has its own text again"
    );
}

#[test]
fn esc_clears_your_own_find_before_it_goes_back() {
    let mut s = Stage::new(story());
    s.press("5 >harbor enter");
    let (_, project, brought) = place(&mut s);
    assert_eq!(
        (project.as_deref(), brought.as_str()),
        (Some(HARBOR), "api")
    );
    s.press("/ ctrl+u web enter");
    s.press("esc");
    assert_eq!(
        place(&mut s),
        (Page::Runs, project, brought),
        "the jump's own text is back"
    );
    s.press("esc");
    assert_eq!(
        place(&mut s),
        (Page::Speed, Some(HARBOR.into()), String::new())
    );
}

#[test]
fn a_digit_leaves_nothing_to_go_back_to() {
    let mut s = Stage::new(story());
    s.press("6 enter 4 esc");
    assert_eq!(place(&mut s).0, Page::Errors);
    assert_eq!(place(&mut s).1, None, "Esc gives all projects again");
}

#[test]
fn esc_never_quits_and_never_leaves_a_bare_page() {
    for doc in [story(), blank(), fresh()] {
        for page in ["1", "3 enter", "4", "5", "6", "8", "9"] {
            let mut s = Stage::new(doc.clone());
            s.press(page);
            s.press("esc esc esc esc");
            assert_eq!(said(s.app()), "Nothing to go back to. q quits.");
            assert!(!s.did.contains(&crate::app::Effect::Quit));
        }
    }
}

#[test]
fn enter_with_nothing_to_open_does_nothing_and_the_keys_do_not_name_it() {
    let mut s = Stage::new(fresh());
    s.press("3 >harbor enter");
    assert!(matches!(s.app().mode, Mode::Page));
    assert!(!s.screen(120, 40).contains("Enter"));
}

#[test]
fn an_opened_run_stays_when_its_record_goes() {
    let mut s = Stage::new(story());
    s.press("3 >harbor enter");
    s.document(fresh());
    assert!(s.app().mode.opened().is_some());
    s.press("esc");
    assert!(matches!(s.app().mode, Mode::Page));
}

#[test]
fn a_cause_opens_its_run_at_its_own_failure_and_without_the_run_its_log() {
    let mut s = Stage::new(story());
    s.press("4 >harbor / create enter enter");
    let run = s.app().mode.opened().expect("opened");
    assert!(matches!(&run.what, What::Run(r) if r.id == "1a2416f2a10-41d07"));
    assert_eq!(run.failure, Some(0));
    let mut doc = story();
    if let Part::Read(c) = &mut doc.commands {
        c.runs.clear();
    }
    let mut s = Stage::new(doc);
    s.press("4 >harbor / create enter enter");
    let run = s.app().mode.opened().expect("opened");
    assert!(matches!(run.what, What::Cause(_)));
    assert!(run.log.read().is_some(), "its log is still there");
    assert_eq!(run.failures().len(), 1);
}

#[test]
fn a_document_never_changes_what_has_the_keys() {
    let named = |mode: &Mode| std::mem::discriminant(mode);
    for keys in [
        "1",
        "/",
        "p",
        "3 >harbor enter",
        "3 >harbor enter /",
        "?",
        "3 >harbor enter ?",
    ] {
        let mut s = Stage::new(story());
        s.press(keys);
        let before = named(&s.app().mode);
        for doc in [story(), blank(), fresh(), story()] {
            s.document(doc);
            assert_eq!(named(&s.app().mode), before, "{keys}");
        }
    }
}
