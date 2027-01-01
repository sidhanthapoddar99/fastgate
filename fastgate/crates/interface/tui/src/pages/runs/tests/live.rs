//! What runs and waits, in a box of its own over the runs that ended.

use super::windowed::{RUNS, holds, many, selected};
use super::{FULL, SMALL, WIDE, boxes, commands, row, says};
use crate::app::Effect;
use crate::app::mode::Mode;
use crate::app::opened::What;
use crate::fmt;
use crate::pages::runs::window::AROUND;
use crate::pages::{Enter, Page};
use crate::shell::layout::Body;
use crate::testing::{HARBOR, Stage, fits, quiet, story};
use crate::widgets::panel;
use fastgate_status::{Part, QueueView, Status};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

/// The run of harbor that goes on in the story, and the one that waits.
const API: &str = "run:1a2417b4c11-43a02";
const WEB: &str = "run:1a2417b5d8d-43a99";
const LIVE: &str = "Running and waiting";

fn at(doc: Status, (width, height): (u16, u16), keys: &str) -> Stage {
    let mut stage = Stage::new(doc);
    stage.styled(width, height);
    stage.press("3 >harbor");
    stage.press(keys);
    stage
}

/// The title of each box in view, with all its rows.
fn lists(stage: &mut Stage) -> Vec<(String, Vec<String>)> {
    let app = stage.app();
    let body = Body::of(app).expect("a page");
    let shown = app.shown.as_ref().expect("a page");
    let list = |boxed: &crate::shell::layout::Boxed| {
        let title = shown.sections[boxed.group].title.clone();
        let rows = boxed.rows.iter().filter_map(|row| shown.item(*row));
        (
            title.unwrap_or_default(),
            rows.map(|item| item.key.0.clone()).collect(),
        )
    };
    body.boxes.iter().map(list).collect()
}

fn queue(doc: &mut Status) -> &mut QueueView {
    match &mut doc.queue {
        Part::Read(q) => q,
        _ => panic!("the document has its queue"),
    }
}

/// The story after the run that goes on ended.
fn ended() -> Status {
    let mut doc = story();
    queue(&mut doc).running.retain(|r| r.project != HARBOR);
    let runs = &mut commands(&mut doc).runs;
    let mut run = runs[0].clone();
    run.id = API.trim_start_matches("run:").into();
    run.started_ms += 60_000;
    runs.insert(0, run);
    doc
}

/// 500 runs that ended, under those of the story that run and wait.
fn crowded() -> Status {
    let mut doc = many();
    doc.queue = story().queue;
    doc
}

#[test]
fn what_runs_and_waits_in_the_project_stands_on_top_in_a_box_of_its_own() {
    for size in [FULL, WIDE, (200, 60)] {
        let mut stage = at(story(), size, "");
        let found = lists(&mut stage);
        let [(live, rows), (title, ended)] = found.as_slice() else {
            panic!("two boxes: {found:?}");
        };
        // The runs of the other projects are not among them.
        assert_eq!((live.as_str(), title.as_str()), (LIVE, "Runs"));
        assert_eq!(rows, &[API, WEB]);
        assert_eq!(ended.len(), 10);
    }
    let screen = at(story(), FULL, "").screen(FULL.0, FULL.1);
    let cells = |start: &str, words: &[&str]| {
        let row = row(&screen, start);
        for word in words {
            assert!(row.contains(word), "{word:?} in {row}");
        }
    };
    let runs = ["▸ running", "api", "slot-3", "1m 52s", "~28s left, usually"];
    cells("14:30", &runs);
    let waits = ["○ waiting", "web", "slot-2", "48s", "it needs 12.0 GiB"];
    cells("14:31", &waits);
}

#[test]
fn every_project_at_once_has_what_runs_in_each_of_them_on_top() {
    let mut stage = Stage::new(story());
    stage.styled(WIDE.0, WIDE.1);
    stage.press("3 >*");
    let found = lists(&mut stage);
    assert_eq!((found[0].0.as_str(), found[0].1.len()), (LIVE, 5));
    assert_eq!(found[1].0, "Runs");
}

#[test]
fn with_nothing_in_line_the_page_is_the_list_of_the_runs_that_ended() {
    let mut stage = at(quiet(story()), FULL, "");
    let titles: Vec<String> = lists(&mut stage).into_iter().map(|(t, _)| t).collect();
    assert_eq!(titles, ["Runs"]);
    let screen = stage.screen(FULL.0, FULL.1);
    assert!(!screen.contains(LIVE), "{screen}");
}

#[test]
fn a_small_window_keeps_rows_of_both_and_a_smaller_one_names_the_other() {
    let mut stage = at(story(), SMALL, "");
    let body = Body::of(stage.app()).expect("a page");
    let rows: Vec<usize> = body.boxes.iter().map(|b| b.shown()).collect();
    assert_eq!(rows, [1, 2]);
    let screen = stage.screen(SMALL.0, SMALL.1);
    says(&screen, &[" 1 of 2 ", " 2 of 10 "]);
    assert_eq!(screen.matches("STARTED").count(), 1, "{screen}");
    let least = crate::shell::layout::LEAST;
    let mut stage = at(story(), least, "");
    let screen = stage.screen(least.0, least.1);
    says(&screen, &["↑ Running and waiting 2", "14:27"]);
    stage.press("up");
    assert_eq!(selected(&mut stage), WEB);
    let screen = stage.screen(least.0, least.1);
    says(&screen, &["↓ Runs 10", "14:31"]);
    // The box without room counts its whole list, not only the runs read.
    let screen = at(crowded(), least, "up").screen(least.0, least.1);
    says(&screen, &["↓ Runs 500"]);
}

#[test]
fn the_columns_of_the_two_boxes_stand_under_each_other_at_every_width() {
    for width in 80..=220 {
        let screen = at(story(), (width, 40), "").screen(width, 40);
        let heads: Vec<&str> = boxes(&screen).filter(|l| l.contains("STARTED")).collect();
        let [live, ended] = heads.as_slice() else {
            panic!("{width}: two heads\n{screen}");
        };
        let named = |head: &str| head.split_once("TIME").map(|(before, _)| before.to_owned());
        assert!(named(live).is_some(), "{width}: {live}");
        assert_eq!(named(live), named(ended), "{width}");
        // The digits of the times end in one column too.
        let end = |start: &str, time: &str| {
            let row = row(&screen, start);
            row.split_once(time).map(|(before, _)| fmt::cells(before))
        };
        assert!(end("14:30", "1m 52s").is_some(), "{width}\n{screen}");
        assert_eq!(end("14:30", "1m 52s"), end("14:27", "2m 41s"), "{width}");
    }
}

#[test]
fn the_newest_run_that_ended_is_selected_first_and_enter_opens_it() {
    let mut stage = at(story(), FULL, "");
    let first = lists(&mut stage)[1].1[0].clone();
    assert_eq!(selected(&mut stage), first);
    // A run that starts moves nothing.
    let mut stage = at(quiet(story()), FULL, "");
    stage.document(story());
    assert_eq!(selected(&mut stage), first);
    stage.press("enter");
    let Mode::Opened(opened) = &stage.app().mode else {
        panic!("the run opens");
    };
    assert!(matches!(&opened.what, What::Run(run) if format!("run:{}", run.id) == first));
}

#[test]
fn enter_on_a_run_that_goes_on_lists_the_earlier_ones_of_its_target() {
    let mut stage = at(story(), FULL, "up up");
    assert_eq!(selected(&mut stage), API);
    let named = |stage: &Stage| stage.screen(FULL.0, FULL.1).contains("Enter its runs");
    assert!(named(&stage));
    stage.press("enter");
    assert!(matches!(stage.app().mode, Mode::Page));
    assert_eq!(stage.app().page, Page::Runs);
    assert_eq!(stage.app().state().find, "api");
    let found = lists(&mut stage);
    assert_eq!(found[0].1, [API], "the one that waits is another target");
    assert_eq!(selected(&mut stage), found[1].1[0]);
    // That list is on the screen now, so there is nothing more to open.
    stage.press("up");
    assert_eq!(selected(&mut stage), API);
    assert_eq!(stage.app().enter(), Enter::Nothing);
    assert!(!named(&stage));
    stage.press("esc");
    assert_eq!(stage.app().state().find, "");
    assert_eq!(selected(&mut stage), API);
}

#[test]
fn a_run_that_ends_while_it_is_selected_keeps_the_mark() {
    let mut stage = at(story(), FULL, "up up");
    assert_eq!(selected(&mut stage), API);
    stage.document(ended());
    assert_eq!(selected(&mut stage), API);
    assert!(stage.app().notice.is_none(), "{:?}", stage.app().notice);
    let found = lists(&mut stage);
    assert_eq!(found[0].1, [WEB]);
    assert_eq!(found[1].1[0], API);
    stage.press("enter");
    assert!(matches!(stage.app().mode, Mode::Opened(_)));
}

#[test]
fn a_run_that_the_queue_still_has_after_its_end_is_listed_once() {
    let mut doc = ended();
    doc.queue = story().queue;
    let found = lists(&mut at(doc, FULL, ""));
    assert_eq!(found[0].1, [WEB]);
    assert_eq!(found[1].1.iter().filter(|key| *key == API).count(), 1);
}

#[test]
fn a_sort_orders_each_box_and_mixes_none() {
    let mut stage = at(story(), FULL, "up up s");
    let by_start = lists(&mut stage);
    assert_eq!(by_start[0].1, [WEB, API], "the last one came first");
    assert_eq!(selected(&mut stage), by_start[1].1[0]);
    stage.press("s");
    let by_time = lists(&mut stage);
    assert_eq!(by_time[0].1, [API, WEB], "the longest one first");
    assert_eq!(by_time[1].1.len(), 10);
    assert_eq!(selected(&mut stage), by_time[1].1[0]);
}

#[test]
fn copy_and_help_are_about_the_live_row_that_is_selected() {
    let mut stage = at(story(), WIDE, "up c");
    let copied = stage.did.iter().rev().find_map(|effect| match effect {
        Effect::Copy(text) => Some(text.clone()),
        _ => None,
    });
    let copied = copied.expect("a command");
    assert!(copied.contains("fastgate"), "{copied}");
    let screen = stage.screen(WIDE.0, WIDE.1);
    says(&screen, &["8.1 GiB"]);
    stage.press("?");
    let help = stage.screen(200, 120);
    says(&help, &[LIVE, "About Runs"]);
}

#[test]
fn a_window_of_a_long_list_keeps_each_run_in_its_place_under_them() {
    let mut stage = at(crowded(), FULL, "");
    assert_eq!(holds(&mut stage), (2 * AROUND + 1 + 2, 0, RUNS));
    let screen = stage.screen(FULL.0, FULL.1);
    says(&screen, &["of 500"]);
    assert_eq!(selected(&mut stage), "run:w0");
    for n in 1..=300 {
        stage.press("down");
        let now = selected(&mut stage);
        assert_eq!(now, format!("run:w{n}"), "after {n} rows down");
    }
    assert!(holds(&mut stage).1 > 0, "the window moved on");
    for n in (0..300).rev() {
        stage.press("up");
        assert_eq!(selected(&mut stage), format!("run:w{n}"));
    }
    stage.press("up");
    assert_eq!(selected(&mut stage), WEB);
    stage.press("up up");
    assert_eq!(selected(&mut stage), API, "the first row of all");
    stage.press("down down");
    assert_eq!(selected(&mut stage), "run:w0");
}

#[test]
fn end_and_home_go_to_the_ends_of_the_whole_list() {
    let mut stage = at(crowded(), FULL, "end");
    assert_eq!(selected(&mut stage), format!("run:w{}", RUNS - 1));
    let (rows, offset, total) = holds(&mut stage);
    assert_eq!(offset + rows - 2, total, "the window reaches the bottom");
    stage.press("home");
    assert_eq!(selected(&mut stage), "run:w0");
    assert_eq!(holds(&mut stage).1, 0);
    // From a live row, End goes to the oldest run too.
    stage.press("up end");
    assert_eq!(selected(&mut stage), format!("run:w{}", RUNS - 1));
}

#[test]
fn down_from_a_live_row_goes_to_the_newest_run_however_far_the_list_was_read() {
    let mut stage = at(crowded(), FULL, &"down ".repeat(300));
    let live = Body::of(stage.app()).expect("a page").boxes[0].area;
    let inner = panel::inner(live);
    // Under the heads stands the one that runs.
    let first = (inner.x + 2, inner.y + 1);
    stage.mouse(MouseEventKind::Down(MouseButton::Left), first);
    assert_eq!(selected(&mut stage), API);
    assert!(holds(&mut stage).1 > 0, "a click leaves the list as it is");
    stage.press("down");
    assert_eq!(selected(&mut stage), WEB);
    stage.press("down");
    assert_eq!(selected(&mut stage), "run:w0");
    assert_eq!(holds(&mut stage).1, 0);
}

#[test]
fn up_past_the_runs_read_waits_for_the_next_ones_and_never_skips_to_a_live_row() {
    let mut stage = at(crowded(), FULL, &"down ".repeat(300));
    let (_, offset, _) = holds(&mut stage);
    // The reader does not answer any more.
    stage.slow_runs = true;
    stage.press(&"up ".repeat(290));
    assert_eq!(selected(&mut stage), format!("run:w{offset}"));
    stage.press("pgup");
    assert_eq!(selected(&mut stage), format!("run:w{offset}"));
}

#[test]
fn find_looks_in_both_and_counts_both() {
    let mut stage = at(crowded(), FULL, "/ k49 enter");
    assert_eq!(holds(&mut stage), (11, 0, 11));
    let screen = stage.screen(FULL.0, FULL.1);
    says(&screen, &["11 of 502 match"]);
    assert!(!screen.contains(LIVE), "{screen}");
    // Only what waits has this word, and the other box says that it has none.
    for size in [SMALL, FULL, WIDE] {
        let mut stage = at(story(), size, "/ waiting enter");
        assert_eq!(selected(&mut stage), WEB);
        let screen = stage.screen(size.0, size.1);
        says(
            &screen,
            &[LIVE, "1 of 12 match", "No run that ended matches."],
        );
    }
}

#[test]
fn without_a_run_that_ended_the_other_box_says_why() {
    let mut locked = story();
    locked.commands = Part::Unknown {
        why: "the store is locked".into(),
    };
    let mut none = story();
    commands(&mut none).runs.clear();
    commands(&mut none).days.clear();
    for size in [SMALL, FULL, WIDE] {
        for (doc, why) in [
            (&locked, "The kept runs are unknown: the store is locked."),
            (&none, "No run of harbor in the last 7 days."),
        ] {
            let mut stage = at(story(), size, "");
            stage.document(doc.clone());
            let screen = stage.screen(size.0, size.1);
            says(&screen, &[LIVE, "╭ Runs ", why, "╭ Details "]);
            assert_eq!(lists(&mut stage).len(), 1, "{screen}");
        }
    }
}

#[test]
fn a_queue_that_could_not_be_read_is_said_and_not_taken_for_an_empty_one() {
    let mut doc = story();
    doc.queue = Part::Unknown {
        why: "locked".into(),
    };
    for size in [SMALL, FULL, WIDE] {
        let mut stage = at(doc.clone(), size, "");
        let first = lists(&mut stage)[1].1[0].clone();
        assert_eq!(selected(&mut stage), first);
        let screen = stage.screen(size.0, size.1);
        says(&screen, &[LIVE, "unknown", "locked"]);
    }
}

#[test]
fn both_boxes_come_at_once_while_the_runs_are_read() {
    let mut stage = Stage::new(story());
    stage.styled(FULL.0, FULL.1);
    stage.slow_runs = true;
    stage.press("3 >harbor");
    let screen = stage.screen(FULL.0, FULL.1);
    says(&screen, &["Reading the runs of harbor…"]);
    assert!(!screen.contains(LIVE), "{screen}");
}

#[test]
fn every_state_fits_at_every_size() {
    for keys in ["up", "up up", "/ waiting enter", "s s up"] {
        fits(&story(), &format!("3 >harbor {keys}"));
    }
    fits(&crowded(), "3 >harbor end");
}
