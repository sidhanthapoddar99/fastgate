//! Projects in temporary folders are hidden until a person shows them, and Global chooses projects
//! and removes them, never at one key.

use crate::app::mode::{Mode, SettingPage};
use crate::app::{Ask, Effect, Notice};
use crate::projects::Errand;
use crate::testing::projects::with_trials;
use crate::testing::{HARBOR, Stage, committed, fits, fits_in, story};
use crate::theme::{Scheme, Theme};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

const CLICK: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const FIRST: &str = "trial-01";

fn stage() -> Stage {
    Stage::new(with_trials(story()))
}

fn chosen(s: &mut Stage) -> Vec<String> {
    s.app().projects.chosen.iter().cloned().collect()
}

fn removals(s: &Stage) -> Vec<Vec<String>> {
    let did = s.did.iter().filter_map(|effect| match effect {
        Effect::Projects(Errand::Remove(shown)) => {
            Some(shown.iter().map(|one| one.project.clone()).collect())
        }
        _ => None,
    });
    did.collect()
}

fn notice(s: &mut Stage) -> String {
    match &s.app().notice {
        Some(Notice::Said(text) | Notice::Failed(text)) => text.clone(),
        other => panic!("no notice: {other:?}"),
    }
}

/// The cell where `text` starts on the screen.
fn find(s: &Stage, (width, height): (u16, u16), text: &str) -> (u16, u16) {
    let screen = s.screen(width, height);
    let found = screen.lines().zip(0..).find_map(|(line, y)| {
        let before = &line[..line.find(text)?];
        let x = u16::try_from(crate::fmt::cells(before)).expect("on screen");
        Some((x, y))
    });
    found.unwrap_or_else(|| panic!("no {text} on:\n{screen}"))
}

#[test]
fn the_screens_say_how_many_projects_are_hidden_and_ask_before_a_removal() {
    let mut screens = Vec::new();
    for size in [(80, 20), (120, 40), (160, 48)] {
        let steps = [
            ("hidden", "2"),
            ("shown", "2 P"),
            ("the list of projects", "2 p"),
            ("Global", "9 / trial enter down"),
            ("chosen", "9 a"),
            ("the box that asks", "9 a X"),
            ("remove is picked", "9 a X down"),
            ("removed", "9 a X down enter"),
        ];
        for (name, keys) in steps {
            let mut s = stage();
            s.screen(size.0, size.1);
            s.press(keys);
            let title = format!("{name}, {} x {}", size.0, size.1);
            screens.push((title, s.screen(size.0, size.1)));
        }
    }
    committed("projects", &screens);
}

#[test]
fn every_screen_of_the_projects_fits_at_every_size() {
    let doc = with_trials(story());
    for keys in ["2", "2 P", "1 P", "2 p", "9 a", "5 ?"] {
        fits(&doc, keys);
    }
    // Behind a box the terminal's own colours are all one, so it is drawn in the view's own.
    for theme in [Theme::exact(Scheme::Violet), Theme::plain(Scheme::Violet)] {
        for keys in ["9 a X", "9 a X down", "9 / trial enter enter"] {
            fits_in(theme, &doc, keys);
        }
    }
}

/// How often each page's rows and sums name a temporary project.
fn named(s: &Stage) -> usize {
    s.screen(200, 60).matches("trial-").count()
}

#[test]
fn no_page_shows_a_temporary_project_until_a_key_or_a_click_shows_them() {
    let mut s = stage();
    s.press("2");
    let (all, hidden) = (s.screen(200, 60), named(&s));
    assert_eq!(hidden, 0, "{all}");
    let mut runs = Stage::new(story());
    runs.press("2");
    let sums = |text: &str| text.lines().nth(5).map(str::to_owned);
    assert_eq!(sums(&all), sums(&runs.screen(200, 60)), "the sums too");
    s.press("P");
    assert!(named(&s) > 0 && s.screen(200, 60).contains("12 temporary shown"));
    assert_ne!(sums(&s.screen(200, 60)), sums(&all));
    let at = find(&s, (200, 60), "12 temporary shown");
    s.mouse(CLICK, at);
    assert_eq!(s.screen(200, 60).lines().nth(5), all.lines().nth(5));
    assert_eq!(named(&s), 0, "a click hides them again");
}

#[test]
fn the_reader_leaves_out_what_is_hidden_and_lists_it_again_once_it_is_shown() {
    let mut s = stage();
    let without = |s: &Stage| {
        let asks = s.did.iter().rev().find_map(|effect| match effect {
            Effect::Ask(Ask::RunsOf(of)) => Some(of.without.len()),
            _ => None,
        });
        asks.expect("the reader was asked")
    };
    assert_eq!(without(&s), 12);
    s.press("2 P");
    assert_eq!(without(&s), 0);
}

#[test]
fn a_project_the_person_picked_or_works_in_is_never_hidden() {
    let trial = with_trials(story()).temporary;
    let Some(fastgate_status::Part::Read(trial)) = trial else {
        panic!("the story has temporary projects");
    };
    let mut s = stage();
    s.press("2");
    s.app().scope.project = Some(trial.projects[0].clone());
    s.press("t");
    assert!(named(&s) > 0, "its runs are listed");
    assert!(s.screen(200, 60).contains("11 temporary hidden"));
    let mut doc = with_trials(story());
    doc.folder = "/tmp/fg-trials/03/shop".into();
    let mut s = Stage::new(doc);
    s.press("2");
    let screen = s.screen(200, 60);
    assert!(
        screen.contains("trial-03") && screen.contains("11 temporary hidden"),
        "{screen}"
    );
}

#[test]
fn a_document_that_does_not_know_them_says_so_and_one_without_any_says_nothing() {
    let mut doc = story();
    let mut s = Stage::new(doc.clone());
    s.press("2");
    assert!(!s.screen(160, 48).contains("temporary"));
    s.press("P");
    assert_eq!(
        notice(&mut s),
        "fastgate knows no project in a temporary folder."
    );
    let why = "the store is locked".to_owned();
    doc.temporary = Some(fastgate_status::Part::Unknown { why });
    s.document(doc);
    assert!(s.screen(160, 48).contains("temporary unknown"));
}

#[test]
fn the_list_of_projects_leaves_them_out_and_its_last_row_shows_them() {
    let mut s = stage();
    s.press("2 p");
    assert!(!s.screen(160, 48).contains("trial-01"));
    s.press("pgdn enter");
    let screen = s.screen(160, 48);
    assert!(matches!(s.app().mode, Mode::Picking(_)), "it is open again");
    assert!(
        screen.contains("trial-01") && screen.contains("Enter hides them"),
        "{screen}"
    );
}

#[test]
fn space_and_a_click_on_the_mark_choose_a_project_and_an_active_one_says_why_not() {
    let size = (120, 40);
    let mut s = stage();
    s.screen(size.0, size.1);
    s.press("9 space");
    assert_eq!(
        notice(&mut s),
        "Select a project first. They are in the box Projects."
    );
    s.press("/ 3c1d2e4f5a6b enter space");
    assert_eq!(chosen(&mut s), [HARBOR]);
    s.press("space");
    assert!(chosen(&mut s).is_empty());
    let (x, y) = find(&s, size, "[ ]  harbor");
    s.mouse(CLICK, (x + 1, y));
    assert_eq!(chosen(&mut s), [HARBOR]);
    assert!(s.screen(size.0, size.1).contains("[x]  harbor"));
    s.press("esc / 77ab01cd23ef enter space");
    assert_eq!(chosen(&mut s), [HARBOR]);
    assert_eq!(notice(&mut s), "It cannot be chosen: a run of it is alive.");
}

#[test]
fn one_key_never_removes_and_the_box_opens_on_cancel() {
    let mut s = stage();
    s.screen(120, 40);
    s.press("9 X");
    assert!(notice(&mut s).starts_with("No project is chosen."));
    s.press("a X enter");
    assert_eq!(notice(&mut s), "Nothing was removed.");
    s.press("X esc");
    assert!(removals(&s).is_empty());
    assert_eq!(chosen(&mut s).len(), 11, "they stay chosen");
    s.press("X down enter");
    assert_eq!(removals(&s).len(), 1);
    assert_eq!(removals(&s)[0].len(), 11);
    assert_eq!(notice(&mut s), "Removed 11 projects: 54 runs, 516 MB.");
    let screen = s.screen(120, 40);
    assert!(!screen.contains(FIRST), "{screen}");
    assert!(chosen(&mut s).is_empty());
}

#[test]
fn each_step_has_a_click_and_remove_takes_two() {
    let size = (160, 48);
    let mut s = stage();
    s.screen(size.0, size.1);
    s.press("9 a");
    let row = find(&s, size, "Remove the chosen ones");
    s.mouse(CLICK, row);
    if !matches!(s.app().mode, Mode::Setting(_)) {
        s.mouse(CLICK, row);
    }
    assert!(matches!(
        s.app().mode,
        Mode::Setting(SettingPage::Removal(_))
    ));
    let remove = find(&s, size, "Remove 11 projects  ");
    s.mouse(CLICK, remove);
    assert!(removals(&s).is_empty(), "the first click picks");
    s.mouse(CLICK, remove);
    assert_eq!(removals(&s).len(), 1);
}

#[test]
fn what_could_not_go_says_why_in_the_notice_and_on_its_row() {
    let mut s = stage();
    s.screen(120, 40);
    let id = s
        .projects
        .all
        .iter()
        .find(|p| p.project.starts_with("trial-04"));
    let id = id.expect("a trial").project.clone();
    let why = "a run of it is alive".to_owned();
    s.projects.refuses.push((id.clone(), why));
    s.press("9 a X down enter");
    let said = notice(&mut s);
    assert!(matches!(s.app().notice, Some(Notice::Failed(_))));
    assert_eq!(
        said,
        "Removed 10 projects: 47 runs, 472 MB. Not removed: trial-04: a run of it is alive"
    );
    s.press("/ trial-04 enter");
    let screen = s.screen(120, 40);
    assert!(
        screen.contains("not removed") && screen.contains("a run of it is alive"),
        "{screen}"
    );
}

#[test]
fn only_what_the_box_showed_goes_and_nothing_goes_while_that_is_not_known() {
    let mut s = stage();
    s.screen(120, 40);
    s.press("9 a");
    s.projects.fails = Some("the store is locked".into());
    s.press("X down enter");
    assert!(removals(&s).is_empty());
    assert_eq!(notice(&mut s), "Nothing was removed.");
    s.press("X");
    assert!(s.screen(120, 40).contains("the store is locked"));
}

/// The box can stay open for long, and what a run left in the meantime was in no preview.
#[test]
fn one_that_ran_again_while_the_box_was_open_stays() {
    let mut s = stage();
    s.screen(120, 40);
    s.press("9 a X down");
    let trials = s.projects.all.iter_mut();
    let one = trials
        .into_iter()
        .find(|p| p.project.starts_with("trial-04"));
    let one = one.expect("a trial");
    let id = one.project.clone();
    one.last_run_ms = one.last_run_ms.map(|ms| ms + 1);
    s.press("enter");
    let said = notice(&mut s);
    let why = "Not removed: trial-04: it ran again after the preview";
    assert!(
        said.starts_with("Removed 10 projects:") && said.ends_with(why),
        "{said}"
    );
    assert!(s.projects.all.iter().any(|p| p.project == id));
}

#[test]
fn a_list_that_could_not_be_read_says_why() {
    let mut s = stage();
    s.projects.fails = Some("the store is locked".into());
    s.press("9 / projects enter");
    let screen = s.screen(160, 48);
    assert!(
        screen.contains("The projects could not be read: the store is locked"),
        "{screen}"
    );
    s.projects.fails = None;
    s.press("esc r a");
    assert_eq!(chosen(&mut s).len(), 11);
}

#[test]
fn ten_projects_are_in_view_and_the_wheel_turns_them_before_the_page() {
    let size = (120, 40);
    let mut s = stage();
    s.screen(size.0, size.1);
    s.press("9 a");
    let shown = |s: &Stage| s.screen(120, 40).matches("trial-").count();
    let first = |s: &Stage| s.screen(120, 40).contains("harbor  ");
    assert!(first(&s));
    let at = find(&s, size, "harbor  ");
    s.mouse(MouseEventKind::ScrollDown, at);
    s.mouse(MouseEventKind::ScrollDown, at);
    assert!(!first(&s), "{}", s.screen(120, 40));
    assert_eq!(shown(&s), 8);
    assert!(s.screen(120, 40).contains("17 projects"), "the sum stays");
    let box_at = find(&s, size, "Projects · Space");
    for _ in 0..5 {
        s.mouse(MouseEventKind::ScrollDown, at);
    }
    assert_eq!(shown(&s), 9);
    assert_eq!(find(&s, size, "Projects · Space"), box_at, "the page stood");
    s.mouse(MouseEventKind::ScrollDown, at);
    assert_ne!(
        find(&s, size, "Projects · Space"),
        box_at,
        "then the page turns"
    );
}

#[test]
fn the_place_that_is_kept_says_that_they_are_shown() {
    let mut s = stage();
    s.press("2 P");
    let kept = s.did.iter().rev().find_map(|effect| match effect {
        Effect::KeepPlace(place) => Some(place.clone()),
        _ => None,
    });
    let kept = kept.expect("the place is kept");
    assert!(kept.contains("temporary=shown"), "{kept}");
    let mut next = Stage::reading();
    next.send(crate::app::Msg::CameBack(kept));
    next.document(with_trials(story()));
    assert!(next.app().scope.temporary);
}

#[test]
fn a_list_from_before_a_removal_does_not_bring_back_what_went() {
    let mut s = stage();
    s.screen(120, 40);
    s.press("9");
    let old = s.projects.list(true);
    // A read that takes long is still under way.
    s.app().projects.reading = true;
    s.press("a X down enter");
    assert_eq!(s.app().projects.all().len(), 6);
    let read = |read| crate::app::Msg::Projects(crate::projects::Answer::List { read, last: true });
    let asked = s.did.len();
    s.send(read(old));
    assert_eq!(s.app().projects.all().len(), 6);
    assert!(
        s.did[asked..].contains(&Effect::Projects(Errand::Read)),
        "it is read anew"
    );
}

#[test]
fn a_find_among_the_projects_counts_what_it_lists() {
    let mut s = stage();
    s.screen(120, 40);
    s.press("9 / /tmp/fg-trials enter");
    let screen = s.screen(120, 40);
    assert!(screen.contains("10 of 12"), "{screen}");
    s.press("end");
    let screen = s.screen(120, 40);
    assert!(
        screen.contains("trial-12") && !screen.contains("trial-01"),
        "{screen}"
    );
}
