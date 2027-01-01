//! A page about projects lists them first, and shows the rows of one once it is opened.

use super::{chosen, listed, place, said};
use crate::app::{Ask, Effect};
use crate::pages::Page;
use crate::shell::bars::filter::{Chip, chips};
use crate::shell::layout::{Body, Frame};
use crate::testing::projects::with_trials;
use crate::testing::{HARBOR, Stage, committed, long, quiet, story};
use fastgate_status::{Part, RunsWanted, Status};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

const SIZE: (u16, u16) = (120, 40);
const CLICK: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

fn on(doc: Status, keys: &str) -> Stage {
    let mut s = Stage::new(doc);
    s.styled(SIZE.0, SIZE.1);
    s.press(keys);
    s
}

fn project(s: &mut Stage) -> Option<String> {
    place(s).1
}

/// Every page about projects, by the keys that open it.
const PAGES: [(&str, Page); 9] = [
    ("3", Page::Runs),
    ("4", Page::Errors),
    ("5", Page::Speed),
    ("6", Page::Disk),
    ("7", Page::Activity),
    ("8", Page::Improve),
    ("@Analytics", Page::Analytics),
    ("@Code_quality", Page::CodeQuality),
    ("@Vulnerable", Page::Vulnerabilities),
];

#[test]
fn every_page_about_projects_goes_into_one_and_back() {
    let about = Page::ALL.into_iter().filter(|page| page.has_projects());
    assert_eq!(about.count(), PAGES.len());
    for (keys, page) in PAGES {
        let mut s = on(story(), keys);
        assert_eq!(place(&mut s).0, page);
        let list = s.screen(SIZE.0, SIZE.1);
        let row = format!("opens:{HARBOR}");
        assert!(listed(&mut s).contains(&row), "{list}");
        assert!(!list.contains("‹ Projects"), "{list}");
        s.press(">harbor");
        assert_eq!(project(&mut s).as_deref(), Some(HARBOR), "{page:?}");
        let inside = s.screen(SIZE.0, SIZE.1);
        let title = format!("{} › harbor", page.title());
        assert!(inside.contains(&title), "{title}\n{inside}");
        assert!(inside.contains("‹ Projects"), "{inside}");
        assert!(!inside.contains(" PROJECT "), "{inside}");
        s.press("esc");
        assert_eq!(project(&mut s), None, "{page:?}");
        assert_eq!(chosen(&mut s), format!("opens:{HARBOR}"), "{page:?}");
    }
}

/// The story as a computer with fastgate alone would give it.
pub(super) fn alone() -> Status {
    let mut doc = story();
    let own = |id: &str| id.starts_with("fastgate-");
    if let Part::Read(c) = &mut doc.commands {
        c.runs.retain(|r| own(&r.project));
        c.days.retain(|d| own(&d.project));
        c.causes.retain(|c| own(&c.project));
        c.targets.retain(|t| own(&t.project));
    }
    let why = || "not kept".to_owned();
    doc.insights = Part::Unknown { why: why() };
    doc.vulnerabilities = Part::Unknown { why: why() };
    doc.analytics = Part::Unknown { why: why() };
    if let Part::Read(q) = &mut doc.queue {
        q.running.retain(|r| own(&r.project));
        q.waiting.retain(|w| own(&w.project));
    }
    doc
}

#[test]
fn enter_opens_the_selected_project_and_each_way_back_selects_it_again() {
    for back in ["esc", "backspace", "3", "click"] {
        let mut s = on(story(), "3 / harbor enter enter");
        assert_eq!(project(&mut s).as_deref(), Some(HARBOR), "{back}");
        let screen = s.screen(SIZE.0, SIZE.1);
        assert!(screen.contains("Runs › harbor"), "{screen}");
        assert!(listed(&mut s).iter().all(|key| key.starts_with("run:")));
        if back == "click" {
            let filter = Frame::of(SIZE).filter;
            let found = chips(s.app(), filter);
            let up = found.iter().find(|(_, chip)| *chip == Chip::Up);
            let (area, _) = up.expect("the way back is drawn");
            s.mouse(CLICK, (area.x + 1, area.y));
        } else {
            s.press(back);
        }
        assert_eq!(project(&mut s), None, "{back}");
        assert_eq!(chosen(&mut s), format!("opens:{HARBOR}"), "{back}");
    }
}

#[test]
fn a_second_click_on_a_project_opens_it() {
    let mut s = on(story(), "3");
    let body = Body::of(s.app()).expect("a page");
    let first = body.boxes.first().expect("a box of projects").area;
    // Under the edge and the head stands the first row, and this is the second.
    let cell = (first.x + 4, first.y + 3);
    s.mouse(CLICK, cell);
    let wanted = chosen(&mut s);
    if project(&mut s).is_none() {
        s.mouse(CLICK, cell);
    }
    assert!(project(&mut s).is_some(), "{wanted}");
}

#[test]
fn a_page_opens_at_its_projects_with_the_mark_on_the_one_last_opened() {
    let mut s = on(story(), "3 >harbor 1 3");
    assert_eq!(project(&mut s), None);
    assert_eq!(chosen(&mut s), format!("opens:{HARBOR}"));
}

#[test]
fn the_mark_and_the_find_of_the_two_levels_are_remembered_apart() {
    let mut s = on(story(), "3 >harbor down down");
    let run = chosen(&mut s);
    s.press("esc enter");
    assert_eq!(project(&mut s).as_deref(), Some(HARBOR));
    assert_eq!(chosen(&mut s), run, "the run of before");
    s.press("/ gate enter esc");
    // Esc clears the find first, and leaves the project only after.
    assert_eq!(project(&mut s).as_deref(), Some(HARBOR));
    // The first takes the find away, the second leaves the project.
    s.press("/ gate enter backspace backspace");
    assert_eq!(place(&mut s), (Page::Runs, None, String::new()));
    s.press("/ lumen enter");
    assert_eq!(listed(&mut s).len(), 1, "a find among the projects");
    s.press("enter");
    assert_eq!(place(&mut s).2, "", "and none among the runs");
}

#[test]
fn with_one_project_the_page_opens_in_it_and_shows_no_way_up() {
    let s = on(alone(), "3");
    let screen = s.screen(SIZE.0, SIZE.1);
    assert!(screen.contains("Runs › fastgate"), "{screen}");
    assert!(!screen.contains("‹ Projects"), "{screen}");
}

#[test]
fn a_list_of_projects_always_counts_seven_days_and_keeps_the_days_of_a_project() {
    use crate::model::totals::Range;
    let mut s = on(story(), "3 >harbor t");
    assert_eq!(s.app().scope.range, Range::Month);
    s.press("esc");
    let screen = s.screen(SIZE.0, SIZE.1);
    assert!(screen.contains("last 7 days"), "{screen}");
    s.press("t");
    assert!(said(s.app()).contains("always counts 7 days"));
    assert_eq!(s.app().scope.range, Range::Month, "as it was chosen");
}

#[test]
fn a_person_who_goes_to_a_run_from_another_page_is_in_its_project() {
    let mut s = on(story(), "4 >harbor");
    s.press("o");
    assert_eq!(s.app().page, Page::Runs);
    assert!(project(&mut s).is_some());
    // An ended run opens over Recent; a live one leads to the runs of its project.
    s.press("2 enter");
    assert_eq!(s.app().page, Page::Runs);
    assert!(project(&mut s).is_some());
}

#[test]
fn arrowing_through_the_rows_never_moves_the_list_or_the_detail() {
    for doc in [story(), long()] {
        let inside = PAGES.map(|(keys, _)| format!("{keys} >harbor"));
        let lists = PAGES.map(|(keys, _)| keys.to_owned());
        for keys in lists.iter().chain(&inside) {
            for size in [(80, 24), (120, 40), (160, 48)] {
                let mut s = Stage::new(doc.clone());
                s.styled(size.0, size.1);
                s.press(keys);
                // A page that has nothing to list has no box of rows.
                if listed(&mut s).is_empty() {
                    continue;
                }
                // A small window changes which boxes of the list it shows, inside the same rows.
                let areas = |s: &mut Stage| {
                    let body = Body::of(s.app()).expect("a page");
                    let last = body.boxes.last().expect("a box").area;
                    (body.boxes[0].area.y, last.bottom(), body.detail)
                };
                let first = areas(&mut s);
                for _ in 0..listed(&mut s).len().min(12) {
                    s.press("down");
                    assert_eq!(areas(&mut s), first, "{keys} at {size:?}");
                }
            }
        }
    }
}

#[test]
fn a_long_list_has_55_of_a_hundred_rows_and_a_short_one_leaves_its_rest_to_the_detail() {
    let parts = |doc: Status| {
        let mut s = on(doc, "3 >harbor");
        let body = Body::of(s.app()).expect("a page");
        let list = body.boxes.last().expect("a list").area.height;
        (list, body.detail.height)
    };
    let (list, detail) = parts(quiet(long()));
    let all = f32::from(list + detail);
    let share = f32::from(list) / all;
    assert!((0.50..=0.60).contains(&share), "{list} of {all}");
    let (short, rest) = parts(quiet(story()));
    assert!(short < list && rest > detail, "{short} and {rest}");
}

#[test]
fn what_has_no_room_or_is_left_out_is_always_said() {
    let mut s = Stage::new(with_trials(story()));
    s.styled(80, 20);
    s.press("3");
    let screen = s.screen(80, 20);
    assert!(screen.contains("↓ Not running 2"), "{screen}");
    s.press("end");
    let screen = s.screen(80, 20);
    assert!(screen.contains("↑ Running now 3"), "{screen}");
    s.press("2");
    let screen = s.screen(120, 40);
    assert!(
        screen.contains("12 temporary projects are left out"),
        "{screen}"
    );
}

#[test]
fn the_choice_of_full_runs_stands_only_where_a_narrowed_run_is_left_out() {
    let mut doc = story();
    let mut s = on(doc.clone(), "3 >harbor");
    assert!(!s.screen(160, 48).contains("Full runs"));
    if let Part::Read(c) = &mut doc.commands {
        let mut day = c
            .days
            .iter()
            .find(|d| d.project == HARBOR)
            .expect("a day")
            .clone();
        (day.narrowed, day.passed) = (true, 7);
        (day.failed, day.not_run, day.interrupted) = (0, 0, 0);
        c.days.push(day);
    }
    s.document(doc);
    let screen = s.screen(160, 48);
    assert!(
        screen.contains("n [Full runs]  All runs    7 left out"),
        "{screen}"
    );
    s.press("esc");
    assert!(s.screen(160, 48).contains("7 left out"), "the list too");
}

#[test]
fn a_page_asks_only_for_the_runs_it_shows() {
    let wanted = |s: &Stage| -> RunsWanted {
        let mut asks = s.did.iter().rev().filter_map(|effect| match effect {
            Effect::Ask(Ask::Runs(wanted)) => Some(wanted.clone()),
            _ => None,
        });
        asks.next().unwrap_or_default()
    };
    let mut s = on(story(), "1");
    let now = wanted(&s);
    assert_eq!((now.project, now.checkouts), (None, false), "Now");
    s.press("3");
    let list = wanted(&s);
    assert_eq!((list.project, list.checkouts), (None, true), "the projects");
    s.press(">harbor");
    let one = wanted(&s);
    assert_eq!(one.project.as_deref(), Some(HARBOR));
    assert!(!one.checkouts);
    s.press("1");
    let left = wanted(&s);
    assert_eq!((left.project, left.checkouts), (None, false), "Now again");
}

#[test]
fn recent_keeps_rows_for_what_ended_and_enter_opens_such_a_run() {
    let mut s = Stage::new(with_trials(story()));
    s.styled(80, 24);
    s.press("2");
    let screen = s.screen(80, 24);
    let ended = screen.lines().skip_while(|l| !l.contains("╭ Last 16 runs"));
    let ended = ended.skip(2).take_while(|l| !l.contains('╰')).count();
    assert!(ended >= 4, "{screen}");
    // The first that ended stands under the five that run and wait.
    s.press("down down down down down enter");
    assert!(s.app().mode.opened().is_some(), "{}", s.screen(80, 24));
}

#[test]
fn a_high_window_fills_the_details_of_a_project_with_its_newest_runs() {
    let mut s = Stage::new(with_trials(story()));
    s.styled(115, 60);
    s.press("3");
    let screen = s.screen(115, 60);
    let place = |text: &str| {
        screen
            .find(text)
            .unwrap_or_else(|| panic!("{text}\n{screen}"))
    };
    assert!(place("Worktrees") < place("Newest runs"), "{screen}");
    // Nothing is left out for them, and nothing scrolls because of them.
    assert!(!screen.contains("J or the wheel"), "{screen}");
}

#[test]
fn the_head_over_the_bars_says_their_colours_in_words_or_not_at_all() {
    for width in 80..=220 {
        let mut s = Stage::new(quiet(story()));
        s.styled(width, 40);
        s.press("3 >harbor");
        let screen = s.screen(width, 40);
        let head = screen
            .lines()
            .find(|l| l.contains("STARTED"))
            .expect("heads");
        let words = ["· Wait", "▓ Build", "█ Test", "░▒ Other"];
        let said = words.iter().filter(|word| head.contains(*word)).count();
        assert!(said == words.len() || said == 0, "{width}: {head}");
        let signs = head.contains(['▓', '░', '▒']);
        assert_eq!(signs, said > 0, "{width}: {head}");
    }
}

#[test]
fn analytics_projects_list_draws_unknown_saved_and_unsplit_runs_as_unknown() {
    use fastgate_status::CommandParts;
    let mut doc = story();
    if let Part::Read(a) = &mut doc.activity {
        for b in &mut a.days {
            b.saved_ms = 0;
            if b.reused > 0 {
                b.saved_unknown = b.reused;
            }
        }
    }
    if let Part::Read(c) = &mut doc.commands {
        for d in c.days.iter_mut().filter(|d| d.project == HARBOR) {
            d.parts = CommandParts::default();
            d.parts_unknown = d.passed + d.failed + d.not_run;
        }
    }
    let mut s = Stage::new(doc.clone());
    s.press("@Analytics / harbor enter");
    let screen = s.screen(SIZE.0, SIZE.1);
    assert!(!screen.contains("0ms+"), "{screen}");
    assert!(!screen.contains("nothing in 7 days"), "{screen}");
    assert!(screen.contains("unknown"), "{screen}");
    // While activity is still being read, Details says reading… rather than nobody/nothing.
    let mut loading = doc;
    loading.activity = Part::None {
        why: fastgate_status::NOT_READ.into(),
    };
    for page in ["7", "@Analytics"] {
        let mut s = Stage::new(loading.clone());
        s.press(page);
        let screen = s.screen(SIZE.0, SIZE.1);
        assert!(
            !screen.contains("nobody in 7 days") && !screen.contains("nothing in 7 days"),
            "{page}\n{screen}"
        );
    }
}

#[test]
fn runs_projects_list_leaves_stopped_runs_out_of_runs_column() {
    let mut doc = story();
    if let Part::Read(c) = &mut doc.commands {
        let mut day = c.days[0].clone();
        c.days.retain(|d| d.project != HARBOR || d.age >= 7);
        (day.age, day.project, day.narrowed) = (1, HARBOR.into(), false);
        (day.passed, day.failed, day.not_run, day.interrupted) = (0, 0, 0, 3);
        c.days.push(day);
    }
    let mut s = Stage::new(doc);
    s.press("3");
    let screen = s.screen(SIZE.0, SIZE.1);
    let row = screen
        .lines()
        .find(|line| line.contains("● harbor"))
        .expect("harbor row");
    assert!(!row.contains("  3  "), "{row}");
}

#[test]
fn recent_sort_by_time_orders_runs_by_duration() {
    let mut doc = story();
    if let Part::Read(q) = &mut doc.queue {
        q.running.clear();
        q.waiting.clear();
    }
    if let Part::Read(c) = &mut doc.commands {
        c.runs.truncate(2);
        c.runs[0].id = "newer-short".into();
        c.runs[0].whole_ms = 5_000;
        c.runs[1].id = "older-long".into();
        c.runs[1].whole_ms = 600_000;
        c.runs[0].started_ms = c.runs[1].started_ms + 1_000_000;
    }
    let mut s = Stage::new(doc);
    s.press("2 s s s");
    assert_eq!(
        listed(&mut s).first().map(String::as_str),
        Some("run:older-long")
    );
}

#[test]
fn now_enter_finds_a_live_projects_runs_in_project_runs() {
    use fastgate_status::{RunList, RunsFrom, Shared};
    let mut doc = story();
    let moved: Vec<_> = {
        let Part::Read(c) = &mut doc.commands else {
            panic!("commands");
        };
        let mut kept = Vec::new();
        let mut harbor = Vec::new();
        for run in c.runs.drain(..) {
            if run.project == HARBOR {
                harbor.push(run);
            } else {
                kept.push(run);
            }
        }
        c.runs = kept;
        harbor
    };
    doc.project_runs = Some(Part::Read(Shared::from(RunList {
        from: RunsFrom::Project {
            project: HARBOR.into(),
            limit: 1000,
        },
        runs: moved,
    })));
    let mut s = Stage::new(doc);
    s.press("1");
    // The default lead on Now is the first waiting row, which belongs to harbor.
    s.press("enter");
    assert_eq!(place(&mut s).0, Page::Runs);
    assert_eq!(project(&mut s).as_deref(), Some(HARBOR));
}

#[test]
fn the_screens_are_as_committed() {
    let pages = [
        ("Now", "1"),
        ("Recent", "2"),
        ("the projects of Runs", "3"),
        ("the runs of harbor", "3 >harbor"),
    ];
    let mut screens = Vec::new();
    for (name, keys) in pages {
        for size in [(80, 24), (115, 60), (120, 40), (160, 48)] {
            let mut s = Stage::new(with_trials(story()));
            s.styled(size.0, size.1);
            s.press(keys);
            let title = format!("{name}, {} x {}", size.0, size.1);
            screens.push((title, s.screen(size.0, size.1)));
        }
    }
    committed("levels", &screens);
}
