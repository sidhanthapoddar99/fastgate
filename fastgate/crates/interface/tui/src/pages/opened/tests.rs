mod log;
mod picture;
pub(crate) mod refused;
pub(crate) mod stopped;
mod table;
pub(crate) mod waited;

use crate::LogText;
use crate::app::log::Log;
use crate::app::{Effect, Msg};
use crate::testing::{Stage, committed, fits, story};
use fastgate_status::{CommandFailure, CommandRun, Commands, Part, Status, TargetCost};
use ratatui::crossterm::event::MouseEventKind;

const SMALL: (u16, u16) = (80, 24);
const FULL: (u16, u16) = (120, 40);
const WIDE: (u16, u16) = (160, 48);
const SIZES: [(u16, u16); 6] = [(80, 20), SMALL, (100, 30), FULL, WIDE, (200, 60)];

fn commands(doc: &mut Status) -> &mut Commands {
    match &mut doc.commands {
        Part::Read(c) => c,
        _ => panic!("the document has its commands"),
    }
}

/// The story with its failed gate of Friday only, changed like this.
fn friday(change: impl FnOnce(&mut CommandRun)) -> Status {
    let mut doc = story();
    let c = commands(&mut doc);
    let failed = |r: &&CommandRun| r.command == "gate" && r.result == "failed";
    let mut run = c.runs.iter().find(failed).expect("a failed gate").clone();
    change(&mut run);
    c.runs = vec![run];
    doc
}

/// Opens the first run of the document. With `log`, its target has this log.
fn opened(doc: Status, size: (u16, u16), log: Option<LogText>) -> Stage {
    let mut stage = Stage::new(doc);
    stage.slow = log.is_some();
    stage.styled(size.0, size.1);
    stage.press("3 >harbor enter");
    if let Some(log) = log {
        let asked = stage.did.iter().rev().find_map(|did| match did {
            Effect::ReadLog { ticket, .. } => Some(*ticket),
            _ => None,
        });
        let ticket = asked.expect("the log was asked for");
        let read = Ok(Log::new(log));
        stage.send(Msg::Log { ticket, read });
    }
    stage
}

fn text(text: String) -> LogText {
    LogText {
        whole: text.len() as u64,
        text,
    }
}

/// Lines `row 00000 …`, and at `at` the place of the story's first failure.
fn rows(count: usize, at: Option<usize>) -> String {
    let place = "panicked at crates/api/tests/projects.rs:161:9:";
    (0..count)
        .map(|n| match at {
            Some(at) if at == n => format!("row {n:05} {place}\n"),
            _ => format!("row {n:05} goes on {}\n", "and on ".repeat(n % 40)),
        })
        .collect()
}

/// The numbers of the log's lines on the screen.
fn seen(screen: &str) -> Vec<usize> {
    screen
        .lines()
        .filter_map(|line| line.split_once("row ")?.1.get(..5)?.parse().ok())
        .collect()
}

/// What stands inside the right-most box of a line: after its left edge and before its right one.
fn inside(line: &str) -> Option<&str> {
    let end = line.rfind('│')?;
    let start = line[..end].rfind('│')?;
    Some(&line[start + '│'.len_utf8()..end])
}

/// Each of the words is on the screen, on one line or wrapped over the lines of one box.
fn says(screen: &str, words: &[&str]) {
    let flowing = flowing(screen);
    for word in words {
        let found = screen.contains(word) || flowing.contains(word);
        assert!(found, "{word:?} is missing\n{screen}");
    }
}

/// The words inside the page's boxes, each line's joined to the next one's by a space.
fn flowing(screen: &str) -> String {
    let inside = |l: &str| {
        let parts: Vec<&str> = l.split('│').collect();
        // The last part is after the page's right edge; the one before it is inside the box.
        let at = parts.len().saturating_sub(2);
        parts.get(at).map_or("", |p| p.trim()).to_owned()
    };
    let lines: Vec<String> = screen
        .lines()
        .map(inside)
        .filter(|l| !l.is_empty())
        .collect();
    lines.join(" ")
}

#[test]
fn the_screens_are_the_committed_ones() {
    let mut screens = Vec::new();
    let mut add = |name: &str, (w, h): (u16, u16), (of, downs): (&str, usize), keys: &str| {
        let mut stage = Stage::new(story());
        stage.styled(w, h);
        stage.press(&format!("3 >{of} {} enter {keys}", "down ".repeat(downs)));
        screens.push((format!("{name} at {w} by {h}"), stage.screen(w, h)));
    };
    for size in [SMALL, FULL, WIDE] {
        add("a gate that failed", size, ("harbor", 6), "");
    }
    add("a gate that passed", SMALL, ("fastgate", 0), "");
    add("a check that could not run", SMALL, ("lumen", 0), "");
    add("a gate that reused everything", SMALL, ("harbor", 3), "");
    add("its log alone", FULL, ("harbor", 6), "enter");
    let mut stage = Stage::new(story());
    stage.styled(160, 48);
    stage.press(&format!("3 >harbor {} enter", "down ".repeat(6)));
    let at = row_of(&stage.screen(160, 48), "web ");
    stage.mouse(MouseEventKind::Moved, at);
    screens.push((
        "the mouse over the row of web at 160 by 48".into(),
        stage.screen(160, 48),
    ));
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    stage.press("4 >notebook end enter");
    screens.push((
        "a cause whose run is gone at 120 by 40".into(),
        stage.screen(120, 40),
    ));
    committed("opened", &screens);
}

/// The place of the first cell of a row of the time line that starts with this name.
fn row_of(screen: &str, name: &str) -> (u16, u16) {
    let found = screen.lines().enumerate().find_map(|(row, line)| {
        let inner = inside(line)?;
        let start = inner.trim_start_matches([' ', '▌']);
        let at = line.find(start).filter(|_| start.starts_with(name))?;
        Some((crate::fmt::cells(&line[..at]) as u16, row as u16))
    });
    found.unwrap_or_else(|| panic!("no row of {name:?} in\n{screen}"))
}

#[test]
fn the_mouse_over_a_row_of_the_time_line_marks_its_target_as_tab_does() {
    let mut stage = opened(friday(|_| ()), WIDE, None);
    let before = stage.screen(160, 48);
    says(&before, &["▌ api"]);
    stage.did.clear();
    let web = row_of(&before, "web ");
    stage.mouse(MouseEventKind::Moved, web);
    let over = stage.screen(160, 48);
    says(&over, &["▌ web"]);
    assert!(!over.contains("▌ api"), "{over}");
    assert!(
        stage.did.is_empty(),
        "a hover reads no log: {:?}",
        stage.did
    );
    // Its bar is part of its row too.
    stage.mouse(MouseEventKind::Moved, (web.0 + 30, web.1));
    says(&stage.screen(160, 48), &["▌ web"]);
    stage.mouse(MouseEventKind::Moved, (0, 0));
    says(&stage.screen(160, 48), &["▌ api"]);
    // Tab moves on from the chosen target, as before, and the mark follows the keys.
    stage.mouse(MouseEventKind::Moved, web);
    stage.press("tab tab");
    let after = stage.screen(160, 48);
    says(&after, &["▌ lint"]);
    assert!(!after.contains("▌ web"), "{after}");
}

#[test]
fn a_failed_run_fits_every_size() {
    fits(&story(), &format!("3 >harbor {} enter", "down ".repeat(6)));
}

#[test]
fn a_target_without_a_start_has_a_time_and_no_bar() {
    let doc = friday(|run| {
        let api = run.targets.iter_mut().find(|t| t.target == "api");
        let api = api.expect("the api target");
        (api.start_ms, api.end_ms) = (None, None);
    });
    let screen = opened(doc, WIDE, None).screen(160, 48);
    let row = |name: &str| {
        let rows = screen.lines().filter_map(inside);
        let start = |l: &&str| l.trim_start_matches([' ', '▌']).starts_with(name);
        rows.into_iter().find(start).unwrap_or_default().to_owned()
    };
    let api = row("api  ");
    assert!(api.contains("2m 56s") && !api.contains(['▓', '█']), "{api}");
    assert!(row("web  ").contains('█'), "{screen}");
}

/// Fourteen targets, the failed one the shortest.
fn fourteen(run: &mut CommandRun) {
    let one = run.targets.iter().find(|t| t.target == "web");
    let one = one.expect("the web target").clone();
    let made = (0..13).map(|n| TargetCost {
        target: format!("part-{n:02}"),
        ..one.clone()
    });
    run.targets.retain(|t| t.target == "api");
    run.targets.extend(made);
}

#[test]
fn fourteen_targets_leave_the_failed_one_and_the_log_in_sight() {
    let log = text(rows(100, Some(50)));
    let mut stage = opened(friday(fourteen), SMALL, Some(log));
    let screen = stage.screen(80, 24);
    says(&screen, &["▌ api", "14 checks", "whole run", "row 00050"]);
    stage.press("tab tab tab");
    let screen = stage.screen(80, 24);
    assert!(screen.contains("▌ part-"), "{screen}");
}

#[test]
fn the_title_names_the_page_that_the_way_back_leads_to() {
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    stage.press("4 >harbor enter");
    says(&stage.screen(120, 40), &["Errors › harbor"]);
    stage.press("esc 3 >harbor enter");
    says(&stage.screen(120, 40), &["Runs › harbor"]);
}

#[test]
fn a_failure_without_a_place_or_a_cause_does_not_guess() {
    let doc = friday(|run| {
        for failure in &mut run.failures {
            let one: &mut CommandFailure = failure;
            (one.location, one.cause) = (None, Vec::new());
        }
    });
    let screen = opened(doc, FULL, None).screen(120, 40);
    says(
        &screen,
        &[
            "3 of 1,395 tests failed, its place may be in the log below",
            "its cause was not kept",
        ],
    );
}

#[test]
fn a_run_whose_worktree_is_gone_says_so_beside_its_command() {
    for size in [FULL, WIDE] {
        let screen = opened(friday(|run| run.worktree_gone = true), size, None);
        let screen = screen.screen(size.0, size.1);
        says(&screen, &["Its worktree is gone."]);
    }
}

#[test]
fn where_it_built_is_said_only_for_a_target_that_built() {
    let built = |build_ms| {
        let doc = friday(|run| {
            for t in &mut run.targets {
                t.placement = Some("disk".into());
                t.placement_reason = Some("no RAM cache limit is set".into());
                if let Part::Read(phases) = &mut t.phases {
                    (phases.build_ms, phases.test_ms) = (build_ms, Some(9_000));
                }
            }
        });
        let mut stage = opened(doc, SMALL, None);
        let api = row_of(&stage.screen(80, 24), "api ");
        stage.mouse(MouseEventKind::Moved, api);
        stage.screen(80, 24)
    };
    let plain = built(None);
    assert!(!plain.contains("on disk"), "{plain}");
    says(&built(Some(1_000)), &["1s on disk: no RAM cache limit"]);
}

#[test]
fn cases_that_two_targets_judged_are_said_to_overlap() {
    let overlap = |count| {
        let doc = friday(|run| {
            let cases = run.targets.iter_mut().find_map(|t| t.cases.as_mut());
            cases.expect("a target with cases").overlap = count;
        });
        opened(doc, FULL, None).screen(120, 40)
    };
    says(&overlap(Some(6)), &[", 6 overlap"]);
    for none in [None, Some(0)] {
        let screen = overlap(none);
        assert!(!screen.contains("overlap"), "{screen}");
    }
}

/// The boxes of the page by their titles, from the top, each with its lines.
fn boxed(screen: &str) -> Vec<(String, String)> {
    let mut boxes: Vec<(String, String)> = Vec::new();
    for line in screen.lines() {
        if let Some((_, title)) = line.rsplit_once("╭ ") {
            boxes.push((title.to_owned(), String::new()));
        } else if let (Some((_, lines)), Some(text)) = (boxes.last_mut(), inside(line)) {
            lines.push_str(text.trim());
            lines.push('\n');
        }
    }
    boxes
}

#[test]
fn a_failed_run_has_its_command_in_a_box_of_its_own_as_one_that_passed() {
    let passed = friday(|run| {
        run.result = "passed".into();
        run.edited = None;
        run.failures.clear();
    });
    for size in [FULL, WIDE, (200, 60)] {
        let screen = opened(friday(|_| ()), size, None).screen(size.0, size.1);
        let boxes = boxed(&screen);
        let at = boxes
            .iter()
            .position(|(title, _)| title.starts_with("Failures ─"));
        let at = at.unwrap_or_else(|| panic!("no failures\n{screen}"));
        assert!(boxes[at].0.contains("Run ID "), "{screen}");
        assert!(!boxes[at].1.contains("Run it again"), "{screen}");
        assert!(!boxes[at].1.contains('⧉'), "{screen}");
        let (title, lines) = &boxes[at + 1];
        assert!(title.starts_with("Run it again ─"), "{screen}");
        assert!(title.ends_with("⧉ c ─╮"), "{screen}");
        assert!(lines.starts_with("fastgate run "), "{screen}");
        assert!(
            boxes[at + 2].0.starts_with("[Time line]  Graph  v ─"),
            "{screen}"
        );
        let screen = opened(passed.clone(), size, None).screen(size.0, size.1);
        assert!(!screen.contains("Failures"), "{screen}");
        assert!(screen.contains("╭ Run it again ─"), "{screen}");
    }
}

#[test]
fn the_box_of_the_command_is_copied_by_its_icon_its_text_and_its_key() {
    let mut stage = opened(friday(|_| ()), FULL, None);
    let screen = stage.screen(120, 40);
    let place = |text: &str| {
        let found = screen.lines().zip(0u16..).find_map(|(line, y)| {
            let x = line[..line.find(text)?].chars().count();
            Some((u16::try_from(x).ok()?, y))
        });
        found.unwrap_or_else(|| panic!("no {text:?}\n{screen}"))
    };
    stage.did.clear();
    stage.press("c");
    let keyed = format!("{:?}", stage.did);
    assert!(keyed.contains("--case"), "{keyed}");
    for at in ["⧉ c", "fastgate run --no-fail-fast"] {
        stage.did.clear();
        let click = MouseEventKind::Down(ratatui::crossterm::event::MouseButton::Left);
        stage.mouse(click, place(at));
        assert_eq!(format!("{:?}", stage.did), keyed, "{at}");
    }
}

#[test]
fn what_failed_nothing_is_not_headed_failures() {
    let edited = friday(|run| {
        run.result = "passed".into();
        run.failures.clear();
    });
    let screen = opened(edited, FULL, None).screen(120, 40);
    says(&screen, &["╭ For older code ─", "2 files changed"]);
    assert!(!screen.contains("Failures"), "{screen}");
    let screen = opened(friday(stopped::older), FULL, None).screen(120, 40);
    says(&screen, &["╭ How far it got ─", "╭ Run it again ─"]);
    assert!(!screen.contains("Failures"), "{screen}");
}
