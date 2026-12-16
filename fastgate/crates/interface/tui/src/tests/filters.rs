//! Find, sort, project and range.

use super::{listed, place, said};
use crate::pages::{Item, Page};
use crate::testing::{Stage, story};
use fastgate_status::Part;

#[test]
fn every_word_must_match_and_the_count_says_how_many_do() {
    let mut s = Stage::new(story());
    s.press("2 / FAILED space har");
    let screen = s.screen(120, 40);
    let rows = listed(&mut s).len();
    assert!(rows > 0 && rows < 16);
    assert!(screen.contains(&format!("{rows} of 16 match")), "{screen}");
    assert!(screen.contains("find: FAILED har▏"), "{screen}");
    s.press("enter");
    assert!(
        s.screen(120, 40)
            .contains(&format!("find: FAILED har   {rows} of 16 match"))
    );
    s.press("/ ctrl+w ctrl+w space space");
    assert_eq!(listed(&mut s).len(), 16, "spaces alone look for nothing");
    s.press("ctrl+u zzz");
    assert!(
        s.screen(80, 24)
            .contains("Nothing here matches \"zzz\". Esc clears it.")
    );
    s.press("backspace backspace backspace enter");
    assert_eq!(listed(&mut s).len(), 16);
}

#[test]
fn key_numbers_do_not_change_with_find() {
    let mut s = Stage::new(story());
    s.press("2");
    let tiles = |s: &Stage| {
        let screen = s.screen(120, 40);
        screen
            .lines()
            .skip(4)
            .take(3)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let before = tiles(&s);
    s.press("/ zzz enter");
    assert_eq!(tiles(&s), before);
}

#[test]
fn every_row_of_every_page_has_a_value_for_each_sort() {
    for page in Page::ALL {
        let mut s = Stage::new(story());
        s.press(&format!("{}", page.place() + 1));
        let fixed = &s.app().shown.as_ref().expect("a page").fixed;
        let each = |item: &Item| item.vals.len() == fixed.sorts.len();
        assert!(fixed.items.iter().all(each), "{page:?}");
    }
}

#[test]
fn p_and_enter_give_only_this_folder_and_again_everything() {
    let mut s = Stage::new(story());
    s.press("2 p enter");
    assert_eq!(place(&mut s).1.as_deref(), Some("fastgate-77ab01cd23ef"));
    assert!(s.screen(120, 40).contains("only fastgate"));
    s.press("p enter");
    assert_eq!(place(&mut s).1, None);
    let mut elsewhere = story();
    elsewhere.folder = "/home/dev/notes".into();
    s.document(elsewhere);
    s.press("p");
    let screen = s.screen(120, 40);
    assert!(!screen.contains("this folder"), "{screen}");
    assert!(screen.contains("▌  all projects"), "{screen}");
    s.press("lu enter");
    assert_eq!(place(&mut s).1.as_deref(), Some("lumen-1f2e3d4c5b6a"));
}

#[test]
fn a_name_that_no_project_has_keeps_the_list_open() {
    let mut s = Stage::new(story());
    s.press("p zzz enter");
    assert!(said(s.app()).starts_with("No project has this name"));
    assert!(s.screen(120, 40).contains("Which project?"));
    s.press("esc");
    assert_eq!(place(&mut s).1, None);
}

#[test]
fn two_projects_of_one_name_show_a_piece_of_their_id() {
    let mut doc = story();
    if let Some(Part::Read(c)) = &mut doc.commands {
        for run in c
            .runs
            .iter_mut()
            .filter(|r| r.project.starts_with("docs-site"))
        {
            run.project = "harbor-99ff00112233".into();
        }
    }
    let mut s = Stage::new(doc);
    s.press("2 p harbor space 99");
    assert_eq!(s.app().place(), crate::app::keys::Where::Typing);
    let screen = s.screen(120, 40);
    assert!(screen.contains("99ff"), "{screen}");
    s.press("enter");
    assert_eq!(listed(&mut s).len(), 1, "the filter uses the whole ID");
}

#[test]
fn the_list_of_projects_stands_still_while_it_is_open() {
    let mut s = Stage::new(story());
    s.press("p down down");
    let before = s.screen(120, 40);
    let mut doc = story();
    if let Some(Part::Read(c)) = &mut doc.commands {
        c.runs[0].project = "aaa-000011112222".into();
        c.runs[0].started_ms += 60_000;
    }
    s.document(doc);
    let rows = |screen: &str| {
        screen
            .lines()
            .skip(4)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&s.screen(120, 40)), rows(&before));
}

#[test]
fn t_says_why_where_it_changes_nothing() {
    for (page, why) in [
        ("1", "Now shows"),
        ("7", "Improve always"),
        ("8", "Settings have no"),
    ] {
        let mut s = Stage::new(story());
        s.press(page);
        let before = s.app().scope.clone();
        s.press("t");
        assert_eq!(s.app().scope, before);
        assert!(said(s.app()).starts_with(why), "{page}");
        assert!(!s.screen(120, 40).contains("t range"));
    }
    let mut s = Stage::new(story());
    s.press("2 t");
    assert!(
        s.screen(120, 40).contains("counting since 29 Nov"),
        "counting began inside 30 days"
    );
    s.press("t");
    // Today lies inside what was counted, so the title says nothing about it.
    assert!(!s.screen(120, 40).contains("counting since"));
    assert_eq!(s.app().scope.range, crate::model::totals::Range::Today);
    assert_eq!(listed(&mut s).len(), 10);
}

#[test]
fn a_sort_shows_at_its_head_and_after_the_last_comes_the_pages_own_order() {
    let mut s = Stage::new(story());
    s.press("2");
    let own = listed(&mut s);
    s.press("s");
    assert!(s.screen(120, 40).contains("STARTED▾"));
    s.press("s");
    assert!(s.screen(120, 40).contains("PROJECT▴"));
    s.press("s s s s");
    assert_eq!(listed(&mut s), own);
    s.press("S");
    let wide = s.screen(240, 40);
    assert!(wide.contains("WROTE▾"), "the other way round: {wide}");
    let narrow = s.screen(120, 40);
    assert!(
        narrow.contains("sorted by wrote▾"),
        "a sort the list has no room for: {narrow}"
    );
    s.press("8 s");
    assert_eq!(said(s.app()), "This page has one order.");
}

#[test]
fn a_history_that_began_today_names_its_hour() {
    let mut doc = story();
    let at = i64::try_from(doc.at_ms).expect("a time");
    if let Some(Part::Read(c)) = &mut doc.commands {
        c.oldest_ms = Some(at - 60_000);
    }
    let mut s = Stage::new(doc);
    s.press("2");
    for _ in 0..3 {
        let screen = s.screen(120, 40);
        assert!(screen.contains("counting since 14:31"), "{screen}");
        s.press("t");
    }
}
