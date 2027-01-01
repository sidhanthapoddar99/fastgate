//! Find, sort, project and range.

use super::{listed, said};
use crate::pages::{Item, Page};
use crate::testing::{Stage, quiet, story};
use fastgate_status::Part;

#[test]
fn every_word_must_match_and_the_count_says_how_many_do() {
    let mut s = Stage::new(quiet(story()));
    s.press("3 >harbor / FAILED space har");
    let screen = s.screen(120, 40);
    let rows = listed(&mut s).len();
    assert!(rows > 0 && rows < 10);
    assert!(screen.contains(&format!("{rows} of 10 match")), "{screen}");
    assert!(screen.contains("find: FAILED har▏"), "{screen}");
    s.press("enter");
    assert!(
        s.screen(120, 40)
            .contains(&format!("find: FAILED har   {rows} of 10 match"))
    );
    s.press("/ ctrl+w ctrl+w space space");
    assert_eq!(listed(&mut s).len(), 10, "spaces alone look for nothing");
    s.press("ctrl+u zzz");
    assert!(
        s.screen(80, 24)
            .contains("Nothing here matches \"zzz\". Esc clears it.")
    );
    s.press("backspace backspace backspace enter");
    assert_eq!(listed(&mut s).len(), 10);
}

#[test]
fn key_numbers_do_not_change_with_find() {
    let mut s = Stage::new(story());
    s.press("3 >harbor");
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
fn t_says_why_where_it_changes_nothing() {
    for (page, why) in [
        ("1", "Now shows"),
        ("8 >harbor", "Improve always"),
        ("9", "Settings have no"),
    ] {
        let mut s = Stage::new(story());
        s.press(page);
        let before = s.app().scope.clone();
        s.press("t");
        assert_eq!(s.app().scope, before);
        assert!(said(s.app()).starts_with(why), "{page}");
        assert!(!s.screen(120, 40).contains("t range"));
    }
    let mut s = Stage::new(quiet(story()));
    s.press("3 >harbor t");
    assert!(
        s.screen(120, 40).contains("counting since 29 Nov"),
        "counting began inside 30 days"
    );
    s.press("t");
    // Today lies inside what was counted, so the title says nothing about it.
    assert!(!s.screen(120, 40).contains("counting since"));
    assert_eq!(s.app().scope.range, crate::model::totals::Range::Today);
    assert_eq!(listed(&mut s).len(), 5);
}

#[test]
fn a_sort_shows_at_its_head_and_after_the_last_comes_the_pages_own_order() {
    let mut s = Stage::new(story());
    s.press("3 >harbor");
    let own = listed(&mut s);
    s.press("s");
    assert!(s.screen(120, 40).contains("STARTED▾"));
    s.press("s");
    assert!(s.screen(120, 40).contains("sorted by whole time▾"));
    s.press("s s");
    assert_eq!(listed(&mut s), own);
    s.press("S");
    let wide = s.screen(240, 40);
    assert!(wide.contains("WROTE▾"), "the other way round: {wide}");
    let narrow = s.screen(120, 40);
    assert!(
        narrow.contains("sorted by wrote▾"),
        "a sort the list has no room for: {narrow}"
    );
    s.press("9 s");
    assert_eq!(said(s.app()), "This page has one order.");
}

#[test]
fn a_history_that_began_today_names_its_hour() {
    let mut doc = story();
    let at = i64::try_from(doc.at_ms).expect("a time");
    if let Part::Read(c) = &mut doc.commands {
        c.oldest_ms = Some(at - 60_000);
    }
    let mut s = Stage::new(doc);
    s.press("3 >harbor");
    for _ in 0..3 {
        let screen = s.screen(120, 40);
        assert!(screen.contains("counting since 14:31"), "{screen}");
        s.press("t");
    }
}

#[test]
fn the_open_tab_and_the_chip_in_use_stand_out_and_no_two_chips_touch() {
    use crate::shell::bars::filter::{chips, tab_chips};
    use crate::shell::layout::Frame;
    use crate::theme::{Scheme, Theme};
    for theme in [Theme::plain(Scheme::Violet), Theme::exact(Scheme::Violet)] {
        let mut s = Stage::new(story()).theme(theme);
        s.press("7 >* tab");
        let buffer = s.styled(160, 48);
        let text = s.screen(160, 48);
        let frame = Frame::of((160, 48));
        let app: &crate::app::App = s.app();
        for (row, found) in [
            (frame.title, tab_chips(app, frame.title)),
            (frame.filter, chips(app, frame.filter)),
        ] {
            let line = text.lines().nth(usize::from(row.y)).expect("the line");
            assert!(found.len() >= 2, "{line}");
            // Between two chips stands an empty cell that belongs to neither.
            for pair in found.windows(2) {
                assert!(pair[1].0.x > pair[0].0.right(), "{line}");
            }
            let style = |area: ratatui::layout::Rect| buffer[(area.x + 1, area.y)].style();
            let ([on], others) = split(&found, |c| in_use(app, c));
            for other in others {
                assert_ne!(style(on.0), style(other.0), "{line}");
            }
            if theme.is_plain() {
                let cell = |x| buffer[(x, row.y)].symbol().to_owned();
                assert_eq!(cell(on.0.x), "[", "{line}");
            }
        }
    }
}

/// The open tab, and the days in use or a project filter that is on.
fn in_use(app: &crate::app::App, chip: crate::shell::bars::filter::Chip) -> bool {
    use crate::shell::bars::filter::Chip;
    match chip {
        Chip::Tab(tab) => crate::model::look::Tab::ALL[tab] == app.scope.look.tab,
        Chip::Days(days) => days == app.scope.look.days,
        Chip::EveryRun(every) => every == app.scope.narrowed,
        Chip::Up | Chip::Project | Chip::Source | Chip::Against => false,
    }
}

type Found = (ratatui::layout::Rect, crate::shell::bars::filter::Chip);

/// The chips in use, as one array where exactly one is, and the others.
fn split(
    found: &[Found],
    on: impl Fn(crate::shell::bars::filter::Chip) -> bool,
) -> ([Found; 1], Vec<Found>) {
    let (used, rest): (Vec<Found>, Vec<Found>) = found.iter().partition(|(_, c)| on(*c));
    let used: [Found; 1] = used
        .try_into()
        .unwrap_or_else(|u: Vec<Found>| panic!("{} in use", u.len()));
    (used, rest)
}

/// The text of a screen's line right of the side menu.
fn right_of_menu(screen: &str, y: u16, x: u16) -> String {
    let line = screen.lines().nth(usize::from(y)).unwrap_or_default();
    line.chars().skip(usize::from(x)).collect()
}

#[test]
fn one_empty_row_stands_under_the_title_on_every_page() {
    use crate::shell::layout::Frame;
    let frame = Frame::of((120, 40));
    for page in Page::ALL {
        let Some(key) = page.key() else { continue };
        let mut s = Stage::new(story());
        s.press(&key.to_string());
        let screen = s.screen(120, 40);
        let at = |y: u16| right_of_menu(&screen, y, frame.title.x);
        let y = frame.title.y;
        assert!(!at(y).trim().is_empty(), "{page:?}: a title\n{screen}");
        assert!(
            at(y + 1).trim().is_empty(),
            "{page:?}: one empty row\n{screen}"
        );
        assert!(
            !at(y + 2).trim().is_empty(),
            "{page:?}: then the page\n{screen}"
        );
    }
}

#[test]
fn the_name_of_what_is_open_stands_before_the_tabs() {
    use crate::shell::layout::Frame;
    let frame = Frame::of((120, 40));
    for (keys, name) in [("7 >*", "All projects  ["), ("7 >harbor", "harbor  [")] {
        let mut s = Stage::new(story());
        s.press(keys);
        let screen = s.screen(120, 40);
        let tabs = right_of_menu(&screen, frame.title.y, frame.title.x);
        assert!(
            tabs.contains(&format!("{name}Summary]")),
            "{keys}\n{screen}"
        );
    }
}

#[test]
fn narrowed_runs_are_hidden_at_first_and_n_or_a_click_shows_them_on_every_page() {
    use crate::shell::bars::filter::{Chip, chips};
    use crate::shell::layout::Frame;
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let mut doc = story();
    if let Part::Read(c) = &mut doc.commands {
        for run in c.runs.iter_mut().take(2) {
            run.filter = Some("--filter fmt".into());
        }
        // The day sums carry the two as a row of their own, as the reader gives them.
        let mut day = c.days[0].clone();
        (
            day.narrowed,
            day.passed,
            day.failed,
            day.not_run,
            day.interrupted,
        ) = (true, 2, 0, 0, 0);
        c.days.push(day);
    }
    // What the week's day sums count, as every page's tiles add them up.
    let counted = |s: &mut Stage| {
        let cx = s.app().cx().expect("a document");
        let c = cx.commands().expect("the commands");
        crate::model::totals::outcomes(c, None, crate::model::totals::Range::Week.window()).runs()
    };
    let mut s = Stage::new(doc);
    s.press("3 >harbor");
    let hidden = listed(&mut s).len();
    let sums = counted(&mut s);
    let screen = s.screen(160, 48);
    assert!(
        screen.contains("n [Full runs]  All runs    2 left out"),
        "{screen}"
    );
    s.press("n");
    assert_eq!(
        listed(&mut s).len(),
        hidden + 2,
        "both narrowed runs are rows now"
    );
    assert_eq!(counted(&mut s), sums + 2, "and the day sums count them");
    assert!(s.screen(160, 48).contains("n  Full runs  [All runs]"));
    for page in ["4 >harbor", "5 >harbor", "6 >harbor", "7 >harbor"] {
        s.press(page);
        let screen = s.screen(160, 48);
        assert!(screen.contains("[All runs]"), "page {page}\n{screen}");
    }
    s.press("3 >harbor");
    let _ = s.screen(160, 48);
    let frame = Frame::of((160, 48));
    let found = chips(s.app(), frame.filter);
    let (area, _) = found
        .iter()
        .find(|(_, chip)| *chip == Chip::EveryRun(false))
        .expect("the chip of full runs");
    s.mouse(
        MouseEventKind::Down(MouseButton::Left),
        (area.x + 1, area.y),
    );
    assert!(!s.app().scope.narrowed, "a click hides them again");
    assert_eq!(listed(&mut s).len(), hidden);
    assert_eq!(counted(&mut s), sums);
}

#[test]
fn a_narrowed_run_is_run_again_with_every_filter_it_was_given() {
    let doc = story();
    let Part::Read(c) = &doc.commands else {
        panic!("the story has runs");
    };
    let mut run = c.runs[0].clone();
    run.command = "run".into();
    run.filter = Some("--filter fmt --filter runners::go::".into());
    let args = ["cli-tests", "--filter", "fmt", "--filter", "runners::go::"];
    run.args = Some(args.map(str::to_owned).to_vec());
    assert_eq!(
        crate::model::runs::run_rerun(&run).as_deref(),
        Ok("fastgate run cli-tests --filter fmt --filter runners::go::")
    );
}

#[test]
fn help_says_what_hiding_narrowed_runs_leaves_out_on_each_page() {
    for (page, says) in [
        ("1", "This page shows every run"),
        ("2", "This page shows every run"),
        ("3 >harbor", "their rows"),
        ("4 >harbor", "still a failure"),
        ("5 >harbor", "usual time counts full runs only"),
        ("6 >harbor", "wrote"),
        ("7 >*", "every chart"),
        ("8 >harbor", "This page counts every run"),
    ] {
        let mut s = Stage::new(story());
        s.press(&format!("{page} ?"));
        let screen = s.screen(200, 120);
        let joined = screen.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            joined.contains("--filter or --case"),
            "page {page}\n{screen}"
        );
        assert!(joined.contains(says), "page {page}: {says}\n{screen}");
    }
}

#[test]
fn activity_counts_a_starters_full_runs_while_narrowed_runs_hide_and_every_run_after_n() {
    let mut doc = story();
    if let Part::Read(a) = &mut doc.activity {
        for s in a
            .starters
            .iter_mut()
            .filter(|s| s.starter == "Claude Code" && s.days == 7)
        {
            s.sessions = Some(if s.narrowed { 113 } else { 41 });
        }
    }
    let mut s = Stage::new(doc);
    s.press("7 >*");
    let sessions = |s: &mut Stage| {
        let screen = s.screen(160, 48);
        let line = screen
            .lines()
            .find(|l| l.contains("Sessions"))
            .map(str::to_owned);
        line.unwrap_or_else(|| panic!("no sessions:\n{screen}"))
    };
    assert!(
        sessions(&mut s).contains("Sessions      41,"),
        "{}",
        sessions(&mut s)
    );
    s.press("n");
    assert!(
        sessions(&mut s).contains("Sessions      113,"),
        "{}",
        sessions(&mut s)
    );
}

#[test]
fn analytics_projects_list_counts_narrowed_runs_too() {
    use crate::testing::HARBOR;
    use fastgate_status::{Bucket, CommandParts};
    let mut doc = story();
    if let Part::Read(a) = &mut doc.activity {
        a.days.push(Bucket {
            age: 1,
            hour: None,
            starter: "person".into(),
            project: HARBOR.into(),
            narrowed: true,
            runs: 777,
            passed: 777,
            whole_ms: 777_000,
            ..Bucket::default()
        });
    }
    if let Part::Read(c) = &mut doc.commands {
        let mut day = c.days[0].clone();
        day.age = 1;
        day.project = HARBOR.into();
        day.narrowed = true;
        (day.passed, day.failed, day.not_run, day.interrupted) = (777, 0, 0, 0);
        day.parts = CommandParts {
            tested_ms: 777_000,
            ..CommandParts::default()
        };
        c.days.push(day);
    }
    let harbor = |s: &mut Stage| {
        s.screen(120, 40)
            .lines()
            .find(|line| line.contains("● harbor"))
            .unwrap_or_default()
            .to_owned()
    };
    let mut s = Stage::new(doc);
    s.press("@Analytics");
    let before = harbor(&mut s);
    s.press("3 n @Analytics");
    let after = harbor(&mut s);
    assert_eq!(before, after, "without n: {before}\nwith n:    {after}");
}

#[test]
fn activity_projects_list_counts_left_out_runs_over_seven_days() {
    use crate::testing::HARBOR;
    let mut doc = story();
    if let Part::Read(c) = &mut doc.commands {
        let template = c.days[0].clone();
        c.days.retain(|d| !d.narrowed);
        for (age, passed) in [(2, 5), (15, 40)] {
            let mut day = template.clone();
            (day.age, day.project, day.narrowed) = (age, HARBOR.into(), true);
            (day.passed, day.failed, day.not_run, day.interrupted) = (passed, 0, 0, 0);
            c.days.push(day);
        }
    }
    let mut s = Stage::new(doc);
    s.press("7 >harbor t esc");
    let title = s.screen(120, 40).lines().nth(1).unwrap_or("").to_owned();
    assert!(title.contains(" 5 left out"), "{title}");
}

#[test]
fn analytics_keeps_its_source_and_compare_chips_at_80_wide() {
    use crate::shell::layout::Frame;
    let frame = Frame::of((80, 24));
    let mut s = Stage::new(story());
    s.press("@Analytics enter");
    let summary = right_of_menu(&s.screen(80, 24), frame.filter.y, frame.filter.x);
    assert!(summary.contains("this machine"), "{summary}");
    s.press("tab");
    let compare = right_of_menu(&s.screen(80, 24), frame.filter.y, frame.filter.x);
    assert!(
        compare.contains("before") && compare.contains("this machine"),
        "{compare}"
    );
}
