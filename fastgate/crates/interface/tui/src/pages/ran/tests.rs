//! What a detail tells of a run with several targets, read off the screen as a person does.

use crate::testing::{Stage, story};
use fastgate_base::progress::{Late, State, Target};
use fastgate_status::{Part, Status};
use ratatui::crossterm::event::MouseEventKind;

const SECOND: u64 = 1000;

/// The story with only one running run, of five targets in each state that goes on or is over.
pub(crate) fn several() -> Status {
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
            needs: Vec::new(),
            rung: None,
            late: Vec::new(),
        }
    };
    let Some(Part::Read(queue)) = Some(&mut doc.queue) else {
        panic!("the story has its queue");
    };
    queue.waiting.clear();
    queue.running.truncate(1);
    let run = &mut queue.running[0];
    run.target = "5 checks".into();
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

/// The same with the mouse inside the box whose line starts with these words, its edge included.
fn over_row(stage: &mut Stage, words: &str) -> String {
    let screen = stage.screen(SIZE.0, SIZE.1);
    let (column, row) = place(&screen, words);
    let last = u16::try_from(crate::fmt::cells(words)).expect("a few cells") - 2;
    stage.mouse(MouseEventKind::Moved, (column + last, row));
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
            "│ [What runs now]  Graph  v ",
            "Groups       5: 1 running, 1 building, 1 queued, 2 passed",
            "▌⠦  ● harbor     5 checks",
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

/// A gate has units of its own beside the targets of its tests, and one may have the name of a
/// target.
#[test]
fn a_running_gate_lists_the_units_of_its_rungs_and_counts_them_apart() {
    let mut doc = several();
    if let Part::Read(queue) = &mut doc.queue {
        let targets = queue.running[0].targets.as_mut().expect("its targets");
        for (at, rung) in [(1, "lint"), (3, "typecheck")] {
            targets[at].rung = Some(rung.into());
        }
        targets[3].name = "api".into();
        targets[3].state = State::Running;
    }
    let mut stage = stage(doc, SIZE);
    let screen = stage.screen(SIZE.0, SIZE.1);
    has(
        &screen,
        &[
            "Groups       3: 1 running, 1 queued, 1 passed",
            "Checks       2: 1 running, 1 passed",
        ],
    );
    let rows = ["▶ api ", "▶ typecheck api ", "running 20s", "✓ lint core "];
    in_order(&screen, &rows);
    let tip = over(&mut stage, "▶ typecheck api");
    has(&tip, &["The gate runs it."]);
}

/// Two targets of [`several`] run long: one because of a test that hangs, one as a whole.
fn hanging() -> Status {
    let mut doc = several();
    let now = doc.at_ms;
    if let Part::Read(queue) = &mut doc.queue {
        let late = |test: Option<&str>, ago: u64, not_back| Late {
            test: test.map(str::to_owned),
            started_ms: now - ago * SECOND,
            usual_ms: Some(400),
            cap_ms: Some(900 * SECOND),
            not_back,
        };
        let targets = queue.running[0].targets.as_mut().expect("its targets");
        targets[2].late = vec![late(Some("orders::waits_for_a_reply"), 63, None)];
        targets[3].late = vec![late(None, 20, Some(14))];
    }
    doc
}

#[test]
fn a_test_that_hangs_is_named_under_its_target() {
    let screen = stage(hanging(), SIZE).screen(SIZE.0, SIZE.1);
    in_order(
        &screen,
        &[
            "▶ api ",
            "! orders::waits_for_a_reply: 1m 03s, usually within 400ms",
            "▷ web ",
            "! far over its usual time, and 14 tests are not back",
            "· docs ",
        ],
    );
}

/// A box with few rows has no line for a run's only target, so the test has a named line.
#[test]
fn a_small_box_names_the_test_that_hangs_too() {
    let mut doc = hanging();
    if let Part::Read(queue) = &mut doc.queue {
        let run = &mut queue.running[0];
        run.target = "api".into();
        let targets = run.targets.as_mut().expect("its targets");
        targets.retain(|t| t.name == "api");
    }
    let mut stage = stage(doc, SIZE);
    let app = stage.app();
    let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
    let (width, rows) = (100, 24);
    let room = crate::pages::Room { width, rows };
    let detail = shown.expect("a page").model.detail(&cx, 0, room);
    let lines = detail.lines.iter().map(|l| crate::widgets::plain(&l.spans));
    let said = "Runs long    api: orders::waits_for_a_reply has run 1m 03s, usually within 400ms";
    has(&lines.collect::<Vec<_>>().join("\n"), &[said]);
}

/// Its line says what the lines of many say, where the box has room for more than the key facts.
#[test]
fn a_running_run_of_one_target_has_its_line_too() {
    let mut doc = several();
    if let Part::Read(queue) = &mut doc.queue {
        let run = &mut queue.running[0];
        run.target = "api".into();
        let targets = run.targets.as_mut().expect("its targets");
        targets.retain(|t| t.name == "api");
    }
    let mut live = stage(doc, SIZE);
    let screen = live.screen(SIZE.0, SIZE.1);
    in_order(
        &screen,
        &[
            "│ [What runs now]  Graph  v ",
            "Groups       1: 1 running",
            "▶ api ",
            "running 1m 10s of ~2m 20s",
        ],
    );
    has(
        &over(&mut live, "▶ api "),
        &["Its tests run.", "Usually  2m 20s"],
    );
}

#[test]
fn a_small_box_still_says_what_the_targets_do() {
    for size in [(120, 40), (80, 24)] {
        let screen = stage(several(), size).screen(size.0, size.1);
        has(&screen, &["5 checks", "▶ api"]);
    }
}

#[test]
fn the_targets_stand_above_the_threads_over_time_and_the_facts_of_the_run() {
    let screen = stage(several(), SIZE).screen(SIZE.0, SIZE.1);
    in_order(
        &screen,
        &["Threads ", "Memory ", "▶ api", "Over time", "Started "],
    );
}

#[test]
fn a_run_that_does_not_tell_its_targets_says_so() {
    let mut doc = several();
    if let Part::Read(queue) = &mut doc.queue {
        queue.running[0].targets = None;
        queue.running[0].target = "several checks".into();
    }
    has(
        &stage(doc, SIZE).screen(SIZE.0, SIZE.1),
        &["Checks       not told by the fastgate of this run"],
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
    ended.press("3 >harbor");
    has(
        &over_row(&mut ended, "│   api "),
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
fn a_finished_run_tells_its_use_and_then_its_time_with_its_targets() {
    let mut runs = stage(story(), SIZE);
    runs.press("3 >harbor");
    let screen = runs.screen(SIZE.0, SIZE.1);
    in_order(
        &screen,
        &[
            "│ What it used ",
            "9.6 of 24 busy on average",
            "64% of the thread time it held",
            "6.9 GiB on average, 11.6 GiB at most",
            "8.4 GB: 8.4 GB to the",
            "│ [Time line]  Graph  v ",
            "2 checks",
            "whole run",
            "2m 41s  ✓ passed",
            "reused, saved 1m 44s",
        ],
    );
    runs.press("J J J J J J");
    let end = runs.screen(SIZE.0, SIZE.1);
    in_order(&end, &["Checks ", "· Wait", "whole run", "goes back up"]);
}

#[test]
fn the_last_runs_come_before_the_time_line_on_now() {
    let mut now = stage(story(), SIZE);
    now.press("down down");
    let mut all = now.screen(SIZE.0, SIZE.1);
    for _ in 0..12 {
        now.press("J");
        all.push_str(&now.screen(SIZE.0, SIZE.1));
    }
    in_order(&all, &["│ What it used ", "Last runs", "│ [Time line] "]);
}

/// How many threads a run kept busy is one number, wherever it stands: over the time in which it
/// built and tested, also when a target of it never started.
#[test]
fn a_run_has_one_number_of_busy_threads_on_every_page() {
    let late = |run: &mut fastgate_status::CommandRun| {
        let mut never = run.targets[1].clone();
        (never.target, never.status) = ("late".into(), "not_run".into());
        (never.wall_ms, never.start_ms, never.end_ms) = (0, None, None);
        never.cpu = Part::Unknown {
            why: "it never started".into(),
        };
        run.targets.push(never);
    };
    let changes: [Change; 3] = [|_| (), one, late];
    for (change, busy) in changes.into_iter().zip(["12.2", "9.4", "12.2"]) {
        let mut stage = friday(change, TALL);
        let details = stage.screens(TALL.0, TALL.1);
        has(&details, &[&format!(" {busy} of 24 busy on average")]);
        let row = |screen: &str| {
            let row = screen.lines().rfind(|line| line.contains(" whole run "));
            let row = row.expect("the last row of the table").to_owned();
            assert!(row.contains(&format!(" {busy} ")), "{busy}: {row}");
        };
        row(&details);
        stage.press("enter");
        let page = stage.screen(TALL.0, TALL.1);
        row(&page);
        has(&page, &[&format!(" {busy} of 32 ")]);
        assert!(!page.contains("not measured"), "{page}");
    }
}

/// 4 threads for 8 s and 28 for 180 s are 5,072 thread-seconds, and the targets took 2,150 of them.
/// Against the 4 at its start it would have been busy three times over, with nothing idle.
#[test]
fn a_run_that_grew_is_idle_by_the_threads_it_had_at_each_moment() {
    let grew = |run: &mut fastgate_status::CommandRun| {
        run.grant_threads = Some(4);
        run.allowed_threads = Some(fastgate_status::AllowedThreads {
            least: 4,
            most: 28,
            thread_ms: (4 * 8 + 28 * 180) * SECOND,
        });
    };
    let screen = friday(grew, TALL).screens(TALL.0, TALL.1);
    let said = [
        "12.2 of 4 to 28 busy on average",
        "58% of the thread time it held, 48m 41s in all",
    ];
    has(&screen, &said);
}

/// What was kept before the average memory and the threads were, as by an older fastgate.
#[test]
fn what_was_not_recorded_is_said_and_is_no_zero() {
    let mut doc = story();
    if let Part::Read(commands) = &mut doc.commands {
        for run in &mut commands.runs {
            run.allowed_threads = None;
            run.targets.iter_mut().for_each(|t| t.average_bytes = None);
        }
    }
    let mut runs = stage(doc, SIZE);
    runs.press("3 >harbor");
    let screen = runs.screen(SIZE.0, SIZE.1);
    has(
        &screen,
        &["Idle         not recorded", "11.6 GiB at most", "Most mem"],
    );
    // It says on how many threads it started, and not how many it had later.
    has(&screen, &["9.6 busy on average"]);
    assert!(!screen.contains("GiB on average"), "{screen}");
    has(
        &over(&mut runs, "11.6 GiB at most"),
        &["Average  not recorded"],
    );
}

#[test]
fn the_details_scroll_by_the_wheel_and_the_keys_and_another_row_starts_at_its_top() {
    let low = (190, 31);
    let mut runs = stage(story(), low);
    runs.press("3 >harbor");
    let top = runs.screen(low.0, low.1);
    has(&top, &["│ Time         2m 41s", "below, J or the wheel"]);
    let at = place(&top, "│ Ran on ");
    runs.mouse(MouseEventKind::ScrollDown, at);
    let on = runs.screen(low.0, low.1);
    assert!(!on.contains("│ Time         2m 41s"), "{on}");
    runs.mouse(MouseEventKind::ScrollUp, at);
    assert_eq!(runs.screen(low.0, low.1), top);
    runs.press("J J J J J J");
    let end = runs.screen(low.0, low.1);
    has(&end, &["whole run", "goes back up"]);
    runs.press("K K K K K K");
    assert_eq!(runs.screen(low.0, low.1), top);
    runs.press("J j");
    has(&runs.screen(low.0, low.1), &["│ Time         58s"]);
}

#[test]
fn the_bars_of_the_list_and_of_the_machine_say_what_they_show() {
    let mut runs = stage(story(), SIZE);
    runs.press("3 >harbor");
    // The first bar that starts with a wait, whichever row it is: its parts, each with its share.
    has(
        &over(&mut runs, "·░▓"),
        &["│ In all ", "│ Waited ", "│ Built ", "% "],
    );
    // A key takes the box away again.
    runs.press("c");
    assert!(!runs.screen(SIZE.0, SIZE.1).contains("│ In all "));
    let mut now = stage(story(), SIZE);
    has(
        &over(&mut now, "████"),
        &["Processor, ", "In use", "fastgate  ", "Others"],
    );
}

/// Friday's failed gate in the box of details, changed like this.
fn friday(change: impl FnOnce(&mut fastgate_status::CommandRun), size: (u16, u16)) -> Stage {
    let mut doc = story();
    let Part::Read(commands) = &mut doc.commands else {
        panic!("the story has its commands");
    };
    let failed = |r: &fastgate_status::CommandRun| r.command == "gate" && r.result == "failed";
    commands.runs.retain(failed);
    commands.runs.truncate(1);
    change(&mut commands.runs[0]);
    let mut stage = stage(doc, size);
    stage.press("3 >harbor");
    stage
}

/// The time line in the details of Friday's gate, changed like this, in so many cells.
fn time_line(change: impl FnOnce(&mut fastgate_status::CommandRun), width: u16) -> Vec<String> {
    let mut stage = friday(change, SIZE);
    let cx = stage.app().cx().expect("a document");
    let Ok(commands) = cx.commands() else {
        panic!("the story has its commands");
    };
    let said = crate::pages::opened::scrolled(&cx, &commands.runs[0], width);
    let lines = said.lines.iter().map(|line| {
        assert!(line.width() <= width.into(), "{width}: {line}");
        crate::widgets::plain(&line.spans).trim_end().to_owned()
    });
    lines.collect()
}

/// The names that the lines of the part begin with.
fn names(lines: &[String]) -> Vec<&str> {
    let name = |line: &str| line.find("  ").unwrap_or(line.len());
    let lines = lines.iter().map(|line| line.trim_start());
    lines.map(|line| &line[..name(line)]).collect()
}

const TALL: (u16, u16) = (190, 60);
/// From the narrowest box of details to a wide one.
const WIDTHS: [u16; 5] = [41, 66, 74, 91, 133];
type Change = fn(&mut fastgate_status::CommandRun);

/// Only its first target.
fn one(run: &mut fastgate_status::CommandRun) {
    run.targets.truncate(1);
    run.targets[0].kind = "test".into();
    run.reused.clear();
}

fn one_check(run: &mut fastgate_status::CommandRun) {
    run.targets.retain(|t| t.kind != "test");
    run.targets.truncate(1);
    run.reused.clear();
    run.failures.clear();
}

#[test]
fn a_run_of_one_target_has_the_time_line_and_its_table_as_one_of_many() {
    for (change, name) in [(one as Change, "api"), (one_check, "lint")] {
        for width in WIDTHS {
            let lines = time_line(change, width);
            let mut names = names(&lines);
            names.retain(|name| !name.starts_with('─'));
            let all = ["1 check", "whole run", name, "Checks", name, "whole run"];
            assert_eq!(names[..3], all[..3], "{lines:#?}");
            assert!(names[3].starts_with("Checks"), "{lines:#?}");
            assert!(
                names[4..]
                    .iter()
                    .zip(&all[4..])
                    .all(|(a, b)| a.starts_with(b))
            );
            assert!(lines[1].contains('░') && lines[1].contains("3m 26s"));
            assert!(lines[1].contains('✗'), "{lines:#?}");
            assert!(lines[4].contains("· Wait"), "{lines:#?}");
        }
        let screen = friday(change, TALL).screen(TALL.0, TALL.1);
        in_order(
            &screen,
            &[
                "│ Run it again ",
                "│ What it used ",
                "│ Why it failed ",
                "│ [Time line] ",
                "1 check ",
            ],
        );
    }
    let many = time_line(|_| (), 74);
    let rows = ["3 checks", "whole run", "api", "web", "lint", "vector"];
    assert_eq!(names(&many)[..6], rows, "{many:#?}");
}

/// The bar of the run shows a part of a few milliseconds too, so no row of its own has to.
#[test]
fn the_bar_of_the_whole_run_shows_every_part_however_short() {
    let short = |run: &mut fastgate_status::CommandRun| {
        if let Part::Read(parts) = &mut run.parts {
            (parts.waited_ms, parts.ready_ms, parts.finished_ms) = (3, 2, 1);
        }
    };
    let shows = |line: &str| {
        assert!(line.contains("·░▓") && line.contains("█▒"), "{line}");
        assert!(line.contains("3m 26s"), "{line}");
    };
    for width in WIDTHS {
        shows(&time_line(short, width)[1]);
    }
    for size in [(80, 24), (120, 40), TALL] {
        let mut stage = friday(short, size);
        stage.press("enter");
        let screen = stage.screen(size.0, size.1);
        let whole = screen.lines().find(|line| line.contains("whole run"));
        shows(whole.expect("the run on its own page"));
    }
}

#[test]
fn a_run_without_a_table_says_what_each_part_of_its_bar_is() {
    let reused = |run: &mut fastgate_status::CommandRun| {
        run.result = "passed".into();
        run.targets.clear();
        run.failures.clear();
        if let Part::Read(parts) = &mut run.parts {
            (parts.built_ms, parts.tested_ms) = (0, 0);
        }
    };
    let long = "· waited in line 18s   ░ got ready 8s   ▒ finished up 4s";
    let short = "· waited 18s  ░ ready 8s  ▒ finished 4s";
    for width in WIDTHS {
        let lines = time_line(reused, width);
        let parts = if width == 41 { short } else { long };
        assert_eq!(lines[2].trim_start(), parts, "{width}");
        assert_eq!(lines.len(), 6, "{lines:#?}");
        assert!(lines[3].contains("saved 1m 44s"), "{lines:#?}");
    }
    let screen = friday(reused, TALL).screen(TALL.0, TALL.1);
    has(&screen, &["│ [Time line] ", "reused, saved 49s"]);
}

#[test]
fn a_run_whose_parts_are_not_known_says_so_and_why() {
    let unknown = |run: &mut fastgate_status::CommandRun| {
        run.parts = Part::Unknown {
            why: "its report was not kept".into(),
        };
    };
    let lines = time_line(unknown, 74);
    assert!(lines[1].contains("unknown╌╌"), "{lines:#?}");
    assert_eq!(lines[2].trim(), "unknown: its report was not kept");
}

/// One that was stopped before it could say has its bar as far as it is known, and no table.
#[test]
fn a_stopped_run_shows_how_far_it_got_on_its_bar() {
    use crate::pages::opened::tests::stopped::{newer, older};
    let lines = time_line(older, 74);
    assert!(lines[1].contains("·╌╌╌╌"), "{lines:#?}");
    assert!(lines[1].ends_with("– stopped"), "{lines:#?}");
    let parts = "· waited in line 9s   ░ got ready 4s";
    assert_eq!(lines[2].trim_start(), parts, "{lines:#?}");
    assert_eq!(lines.len(), 3);
    let lines = time_line(newer, 74);
    assert_eq!(names(&lines), ["1 check", "whole run", "long"]);
}

/// Every column that gives way does it in one order, the bars keep their least, and no line is
/// wider than the box.
#[test]
fn a_narrow_box_gives_up_the_total_then_what_was_written() {
    let twelve = |run: &mut fastgate_status::CommandRun| {
        for n in 0..9 {
            let mut more = run.targets[1].clone();
            more.target = format!("a-target-with-a-long-name-{n}");
            run.targets.push(more);
        }
    };
    let order = ["Total", "Written", "Memory", "Other"];
    let mut before = 0;
    for width in (41..=140).rev() {
        let lines = time_line(twelve, width);
        let head = lines.iter().find(|l| l.contains("Checks"));
        let head = head.unwrap_or_else(|| panic!("no table: {lines:#?}"));
        let there = |name: &&str| head.contains(*name);
        let gone = order.iter().take_while(|name| !there(name)).count();
        assert!(order[gone..].iter().all(there), "{width}: {head}");
        assert!(gone >= before, "{width}: {head}");
        before = gone;
        let bar = lines[1].matches(['·', '░', '▓', '█', '▒']).count();
        assert!(bar >= 15, "{width}: {}", lines[1]);
    }
    assert_eq!(before, 4);
}

/// What was not counted says why in plain words, and what turns the counting on.
#[test]
fn what_a_target_wrote_and_nobody_counted_says_why() {
    let doc = |state| {
        let mut doc = story();
        let Part::Read(commands) = &mut doc.commands else {
            panic!("the story has its commands");
        };
        let why = "another launcher overlapped the waited-child counter";
        let targets = commands.runs.iter_mut().flat_map(|run| &mut run.targets);
        targets.for_each(|t| t.writes = Part::Unknown { why: why.into() });
        let counts = doc
            .capabilities
            .iter_mut()
            .find(|c| c.name == "io-accounting");
        counts.expect("the ability").state = state;
        doc
    };
    let told = |state| {
        let mut runs = stage(doc(state), TALL);
        runs.press("3 >harbor");
        let screen = over_row(&mut runs, "│   api ");
        assert!(!screen.contains("launcher"), "{screen}");
        has(&screen, &["other checks ran beside it", "one runs alone."]);
        screen.contains("page Global, f.")
    };
    assert!(told(fastgate_status::Switch::Off));
    assert!(!told(fastgate_status::Switch::On));
}

#[test]
fn the_mouse_over_a_target_marks_its_row_and_over_a_part_of_a_bar_marks_none() {
    let mut stage = friday(|_| (), SIZE);
    stage.press("J J J J J J");
    let marked = |screen: &str| screen.lines().filter(|line| line.contains('▎')).count();
    let before = stage.screen(SIZE.0, SIZE.1);
    assert_eq!(marked(&before), 0, "{before}");
    let on = over_row(&mut stage, "│   lint ");
    assert_eq!(marked(&on), 1, "{on}");
    has(&on, &["▎  lint "]);
    let on = over(&mut stage, "▓▓▓▓▓▓▓▓▓▓▓▓▓▓");
    assert_eq!(marked(&on), 0, "{on}");
}

mod broke;
