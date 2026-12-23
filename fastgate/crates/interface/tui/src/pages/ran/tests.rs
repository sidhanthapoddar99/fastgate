//! What a detail tells of a run with several targets, read off the screen as a person does.

use crate::testing::{Stage, story};
use fastgate_base::progress::{State, Target};
use fastgate_status::{Part, Status};
use ratatui::crossterm::event::MouseEventKind;

const SECOND: u64 = 1000;

/// The story with only one running run, of five targets in each state that goes on or is over.
fn several() -> Status {
    let mut doc = story();
    let now = doc.at_ms;
    let target = |name: &str, state, from: Option<u64>, to: Option<u64>, usual: Option<u64>| {
        let at = |s: u64| now - s * SECOND;
        Target {
            name: name.into(),
            state,
            started_ms: from.map(at),
            ended_ms: to.map(at),
            filter: None,
            usual_ms: usual.map(|s| s * SECOND),
            tests: Some(120),
            waits: None,
        }
    };
    let Some(Part::Read(queue)) = Some(&mut doc.queue) else {
        panic!("the story has its queue");
    };
    queue.waiting.clear();
    queue.running.truncate(1);
    let run = &mut queue.running[0];
    run.target = "5 targets".into();
    run.usual_ms = None;
    run.targets = Some(vec![
        target("schema", State::Passed, None, Some(110), Some(9)),
        target("core", State::Passed, Some(110), Some(70), Some(38)),
        target("api", State::Running, Some(70), None, Some(140)),
        target("web", State::Building, Some(20), None, None),
        target("docs", State::Queued, None, None, Some(12)),
    ]);
    doc
}

const SIZE: (u16, u16) = (190, 46);

/// A stage whose size is known, so the mouse finds what is drawn.
fn stage(doc: Status, size: (u16, u16)) -> Stage {
    let stage = Stage::new(doc);
    stage.screen(size.0, size.1);
    stage
}

/// The place of the first cell of these words.
fn place(screen: &str, words: &str) -> (u16, u16) {
    let found = screen.lines().enumerate().find_map(|(row, line)| {
        let at = line.find(words)?;
        Some((crate::fmt::cells(&line[..at]), row))
    });
    let (column, row) = found.unwrap_or_else(|| panic!("no {words:?} in\n{screen}"));
    (column as u16, row as u16)
}

/// The screen with the mouse over the first cell of these words.
fn over(stage: &mut Stage, words: &str) -> String {
    let at = place(&stage.screen(SIZE.0, SIZE.1), words);
    stage.mouse(MouseEventKind::Moved, at);
    stage.screen(SIZE.0, SIZE.1)
}

fn has(screen: &str, all: &[&str]) {
    for words in all {
        assert!(screen.contains(words), "no {words:?} in\n{screen}");
    }
}

/// These words, each in a line below the one before.
fn in_order(screen: &str, all: &[&str]) {
    let mut from = 0;
    for words in all {
        let at = screen[from..].find(words);
        from += at.unwrap_or_else(|| panic!("{words:?} is not next in\n{screen}"));
    }
}

#[test]
fn a_running_run_lists_what_each_of_its_targets_does() {
    let screen = stage(several(), SIZE).screen(SIZE.0, SIZE.1);
    has(
        &screen,
        &[
            "1 running, 1 building, 1 queued, 2 passed",
            "▌⠦  ● harbor     5 targets",
        ],
    );
    in_order(
        &screen,
        &[
            "▶ api ",
            "running 1m 10s of ~2m 20s",
            "▷ web ",
            "building 20s",
            "· docs ",
            "queued, ~12s",
            "✓ core ",
            "passed in 40s",
            "✓ schema ",
            "reused",
        ],
    );
}

#[test]
fn a_small_box_still_says_what_the_targets_do() {
    for size in [(120, 40), (80, 24)] {
        let screen = stage(several(), size).screen(size.0, size.1);
        has(&screen, &["5 targets", "▶ api"]);
    }
}

#[test]
fn a_run_that_does_not_tell_its_targets_says_so() {
    let mut doc = several();
    if let Part::Read(queue) = &mut doc.queue {
        queue.running[0].targets = None;
        queue.running[0].target = "several targets".into();
    }
    has(
        &stage(doc, SIZE).screen(SIZE.0, SIZE.1),
        &["Targets      not told by the fastgate of this run"],
    );
}

#[test]
fn the_mouse_over_a_target_says_all_that_is_known_of_it() {
    let mut live = stage(several(), SIZE);
    has(
        &over(&mut live, "▶ api "),
        &[
            "▶ api running",
            "Its tests run.",
            "So far   1m 10s",
            "Usually  2m 20s",
        ],
    );
    let mut ended = stage(story(), SIZE);
    ended.press("2");
    has(
        &over(&mut ended, "✓ api  "),
        &[
            "✓ api passed",
            "Took",
            "Started",
            "busy on average",
            "on average, ",
            "Written",
        ],
    );
}

#[test]
fn a_finished_run_tells_its_time_its_use_and_then_its_targets() {
    let mut runs = stage(story(), SIZE);
    runs.press("2");
    let screen = runs.screen(SIZE.0, SIZE.1);
    in_order(
        &screen,
        &[
            "── Where the time went ───────────────────────────────── 2m 41s in all",
            "· waited in line 12s",
            "── What it used",
            "9.6 of 24 busy on average",
            "60% of the thread time it held",
            "6.9 GiB on average, 11.6 GiB at most",
            "8.4 GB to disk",
            "2 ran, 4 reused",
            "reused, saved 1m 44s",
        ],
    );
}

#[test]
fn the_last_runs_come_after_the_targets_on_now() {
    let mut now = stage(story(), SIZE);
    now.press("down down");
    let mut all = now.screen(SIZE.0, SIZE.1);
    for _ in 0..12 {
        now.press("J");
        all.push_str(&now.screen(SIZE.0, SIZE.1));
    }
    in_order(&all, &["6 targets and checks", "Last runs"]);
}

/// What was kept before the average memory and the threads were, as by an older fastgate.
#[test]
fn what_was_not_recorded_is_said_and_is_no_zero() {
    let mut doc = story();
    if let Some(Part::Read(commands)) = &mut doc.commands {
        for run in &mut commands.runs {
            run.grant_threads = None;
            run.targets.iter_mut().for_each(|t| t.average_bytes = None);
        }
    }
    let mut runs = stage(doc, SIZE);
    runs.press("2");
    let screen = runs.screen(SIZE.0, SIZE.1);
    has(
        &screen,
        &["Idle         not recorded", "11.6 GiB at most", "Most mem"],
    );
    assert!(!screen.contains("GiB on average"), "{screen}");
    has(&over(&mut runs, "Memory  "), &["Average  not recorded"]);
}

#[test]
fn the_details_scroll_by_the_wheel_and_the_keys_and_another_row_starts_at_its_top() {
    let low = (190, 31);
    let mut runs = stage(story(), low);
    runs.press("2");
    let top = runs.screen(low.0, low.1);
    has(&top, &["│ Project      harbor", "below, J or the wheel"]);
    let at = place(&top, "Where the time went");
    runs.mouse(MouseEventKind::ScrollDown, at);
    let on = runs.screen(low.0, low.1);
    assert!(!on.contains("│ Project      harbor"), "{on}");
    runs.mouse(MouseEventKind::ScrollUp, at);
    assert_eq!(runs.screen(low.0, low.1), top);
    runs.press("J J J J J J");
    let end = runs.screen(low.0, low.1);
    has(&end, &["✓ types", "goes back up"]);
    runs.press("K K K K K K");
    assert_eq!(runs.screen(low.0, low.1), top);
    runs.press("J j");
    has(&runs.screen(low.0, low.1), &["│ Project      harbor"]);
}

#[test]
fn the_bars_of_the_list_and_of_the_machine_say_what_they_show() {
    let mut runs = stage(story(), SIZE);
    runs.press("2");
    // The first bar that starts with a wait, whichever row it is: its parts, each with its share.
    has(
        &over(&mut runs, "··░▓"),
        &["│ In all ", "│ Waited ", "│ Built ", "%    │"],
    );
    // A key takes the box away again.
    runs.press("c");
    assert!(!runs.screen(SIZE.0, SIZE.1).contains("│ In all "));
    let mut now = stage(story(), SIZE);
    has(
        &over(&mut now, "▃▃▄▆▆"),
        &["Processor, ", "In use", "fastgate  ", "Others"],
    );
}

/// The line of the four activities under the targets, where one stands.
fn legend(screen: &str) -> Option<&str> {
    let of_the_run = |line: &&str| line.contains("▓ built");
    let any = |line: &&str| line.contains("▓ Build") || line.contains("█ Test");
    screen.lines().find(|line| any(line) && !of_the_run(line))
}

/// Friday's failed gate in the box of details, changed like this.
fn friday(change: impl FnOnce(&mut fastgate_status::CommandRun), size: (u16, u16)) -> Stage {
    let mut doc = story();
    let Some(Part::Read(commands)) = &mut doc.commands else {
        panic!("the story has its commands");
    };
    let failed = |r: &fastgate_status::CommandRun| r.command == "gate" && r.result == "failed";
    commands.runs.retain(failed);
    commands.runs.truncate(1);
    change(&mut commands.runs[0]);
    let mut stage = stage(doc, size);
    stage.press("2");
    stage
}

#[test]
fn the_targets_end_with_the_colours_that_their_bars_have() {
    let tall = (SIZE.0, SIZE.1 + 2);
    let screen = friday(|_| (), tall).screen(tall.0, tall.1);
    in_order(&screen, &["targets", "lint ", "▓ Build   █ Test"]);
    let line = legend(&screen).expect("a legend");
    assert!(
        !line.contains("Wait") && !line.contains("Others"),
        "{screen}"
    );
    // The first own stage of a target that shares a build comes after a wait.
    let waits = |run: &mut fastgate_status::CommandRun| {
        let api = &mut run.targets[0];
        api.start_ms = api.end_ms.map(|end| end - api.wall_ms / 2);
        if let Part::Read(phases) = &mut api.phases {
            (phases.build_ms, phases.lock_wait_ms) = (None, Some(0));
            phases.test_ms = Some(api.wall_ms / 2);
        }
    };
    let screen = friday(waits, tall).screen(tall.0, tall.1);
    let line = legend(&screen).expect("a legend");
    assert!(line.contains("· Wait   ▓ Build   █ Test"), "{screen}");
}

#[test]
fn bars_without_a_known_part_have_no_legend() {
    let unknown = |run: &mut fastgate_status::CommandRun| {
        run.targets.truncate(1);
        run.targets[0].kind = "test".into();
        run.targets[0].phases = Part::Unknown {
            why: "it was stopped".into(),
        };
    };
    let screen = friday(unknown, SIZE).screen(SIZE.0, SIZE.1);
    assert_eq!(legend(&screen), None, "{screen}");
}

#[test]
fn the_mouse_over_a_target_marks_its_row_and_over_a_part_of_a_bar_marks_none() {
    let mut stage = friday(|_| (), SIZE);
    let marked = |screen: &str| screen.lines().filter(|line| line.contains('▎')).count();
    let before = stage.screen(SIZE.0, SIZE.1);
    assert_eq!(marked(&before), 0, "{before}");
    let on = over(&mut stage, "✓ lint ");
    assert_eq!(marked(&on), 1, "{on}");
    has(&on, &["▎✓ lint "]);
    let on = over(&mut stage, "▓▓▓▓▓▓▓▓▓▓▓▓▓▓");
    assert_eq!(marked(&on), 0, "{on}");
}

mod broke;
