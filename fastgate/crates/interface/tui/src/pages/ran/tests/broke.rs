//! Why a run did not pass, in its details on Now and on Runs, and the time line after it.

use super::in_order;
use crate::pages::opened::tests::refused::missing_program;
use crate::testing::{Stage, story};
use crate::theme::{Role, Scheme, Theme};
use fastgate_status::{CommandRun, Part, Status, outcome};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::style::Color;

const PAGES: [&str; 2] = ["1 home", "3 >harbor"];
/// Each page with the sizes at which its details scroll. Now has them beside its list only.
const SCROLLING: [(&str, (u16, u16)); 5] = [
    ("1 home", (120, 40)),
    ("1 home", (190, 60)),
    ("3 >harbor", (80, 40)),
    ("3 >harbor", (120, 40)),
    ("3 >harbor", (190, 60)),
];

/// Only Friday's failed gate, changed like this, and nothing in the queue.
fn only(change: impl FnOnce(&mut CommandRun)) -> Status {
    let mut doc = story();
    if let Part::Read(queue) = &mut doc.queue {
        queue.running.clear();
        queue.waiting.clear();
    }
    let Part::Read(commands) = &mut doc.commands else {
        panic!("the story has its commands");
    };
    let failed = |r: &CommandRun| r.command == "gate" && r.result == outcome::FAILED;
    commands.runs.retain(failed);
    commands.runs.truncate(1);
    change(&mut commands.runs[0]);
    doc
}

fn stage(doc: &Status, page: &str, (width, height): (u16, u16)) -> Stage {
    let mut stage = Stage::new(doc.clone());
    stage.styled(width, height);
    stage.press(page);
    stage
}

/// The screens from the top of the details to their end.
fn told(doc: &Status, page: &str, (width, height): (u16, u16)) -> String {
    stage(doc, page, (width, height)).screens(width, height)
}

/// The lines of the box of details, without its edges.
fn inside(screen: &str) -> Vec<String> {
    let from = screen.lines().position(|l| l.contains("╭ Details"));
    let lines = screen.lines().skip(from.expect("the details"));
    let last = |line: &str| {
        let line = line.trim_end_matches(['│', '▐']);
        let at = line.rfind('│').map_or(0, |at| at + '│'.len_utf8());
        line[at..].trim().to_owned()
    };
    lines
        .skip(1)
        .take_while(|l| !l.ends_with('╯'))
        .map(last)
        .collect()
}

/// The lines of the details of the first run, in a box of this width and so many rows.
fn lines_in(doc: &Status, page: &str, (width, rows): (u16, u16)) -> Vec<String> {
    let mut stage = stage(doc, page, (190, 60));
    let app = stage.app();
    let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
    let at = app.selected().expect("a row");
    let room = crate::pages::Room { width, rows };
    let lines = shown.expect("a page").model.detail(&cx, at, room).lines;
    let lines = lines.iter().map(|line| {
        assert!(line.width() <= width.into(), "{width}: {line}");
        crate::widgets::plain(&line.spans).trim_end().to_owned()
    });
    lines.collect()
}

/// The column of the names, on both pages.
const NAMES: usize = 13;

/// The heading of the part that says why, and its rows, each a name and its value. A value of
/// several lines is one, and its lines stand under each other in the column of the values.
fn why(doc: &Status, page: &str, width: u16) -> (String, Vec<(String, String)>) {
    let lines = lines_in(doc, page, (width, crate::pages::Room::ALL));
    let is_it = |l: &String| l.starts_with("Why it ") || l.starts_with("How far ");
    let from = lines.iter().position(is_it);
    let from = from.unwrap_or_else(|| panic!("no such part in {lines:#?}"));
    let mut rows: Vec<(String, String)> = Vec::new();
    for line in lines[from + 1..].iter().take_while(|l| !l.is_empty()) {
        let name: String = line.chars().take(NAMES).collect();
        let value: String = line.chars().skip(NAMES).collect();
        assert!(!value.starts_with(' ') && !value.is_empty(), "{lines:#?}");
        match (name.trim(), rows.last_mut()) {
            ("", Some((_, all))) => *all = format!("{all} {value}"),
            (name, _) => rows.push((name.to_owned(), value)),
        }
    }
    let title = lines[from].trim_matches(['─', ' ']).to_owned();
    (title, rows)
}

/// The part in both pages, wide and narrow: it says the same everywhere.
fn says(doc: &Status, title: &str, rows: &[(&str, &str)]) {
    for page in PAGES {
        for width in [41, 70, 130] {
            let (head, told) = why(doc, page, width);
            assert_eq!(head, title, "{page} {width}");
            let told: Vec<_> = told.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
            // A path is broken after a folder, and has no space there.
            let whole = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
                let one = |v: &str| v.split_whitespace().collect::<String>();
                rows.iter()
                    .map(|(n, v)| ((*n).to_owned(), one(v)))
                    .collect()
            };
            assert_eq!(whole(&told), whole(rows), "{page} {width}");
        }
    }
}

#[test]
fn a_run_whose_tests_failed_names_the_counts_the_test_the_reason_and_the_place() {
    let rows = [
        ("Result", "✗ failed"),
        ("Failed", "3 tests"),
        ("Passed", "1,388 tests"),
        ("Skipped", "4 tests"),
        ("Reused", "3 checks"),
        ("Check", "api"),
        ("Test", "projects::rename_returns_200  first of 3"),
        ("Reason", "assertion: rename returns 200"),
        ("Place", "crates/api/tests/projects.rs:161"),
    ];
    says(&only(|_| ()), "Why it failed", &rows);
    let title = stage(&only(|_| ()), "3 >harbor", (190, 60)).screen(190, 60);
    let title = title.lines().find(|l| l.contains("╭ Details"));
    assert!(title.expect("it").ends_with("──╮"), "{title:?}");
}

/// What the run counted, and what is not in it, stand under the mouse.
#[test]
fn the_counts_say_what_they_include() {
    let doc = only(|run| {
        let web = run.targets.iter_mut().find(|t| t.target == "web");
        let cases = web.expect("web").cases.as_mut().expect("its counts");
        cases.overlap = Some(12);
        cases.not_run = 2;
    });
    let mut stage = stage(&doc, "3 >harbor", (190, 60));
    let screen = stage.screen(190, 60);
    for name in ["Failed ", "Passed ", "Skipped ", "Not run "] {
        let from = screen.lines().position(|l| l.contains("│ Why it failed "));
        let mut rows = screen.lines().enumerate().skip(from.expect("the part"));
        let row = rows.find(|(_, l)| l.contains(&format!("│ {name}")));
        let (y, line) = row.unwrap_or_else(|| panic!("no {name}\n{screen}"));
        let x = line[..line.find(&format!("│ {name}")).expect("it")]
            .chars()
            .count()
            + 3;
        stage.mouse(MouseEventKind::Moved, (x as u16, y as u16));
        let on = stage.screen(190, 60);
        let words: Vec<&str> = on.split_whitespace().collect();
        let words = words.join(" ");
        assert!(words.contains("1,397"), "3, 1,388, 4 and 2 make it\n{on}");
        for part in ["3 reused checks", "12 tests", "twice"] {
            assert!(words.contains(part), "no {part:?} in\n{on}");
        }
    }
}

/// A build that broke has no test that failed, so it has no such number.
#[test]
fn a_build_that_failed_names_its_step_and_no_test() {
    let doc = only(|run| {
        run.failures.truncate(1);
        let failure = &mut run.failures[0];
        (failure.case_id, failure.same_cause) = (None, 0);
        failure.cause = vec!["error[E0308]: mismatched types".into()];
        failure.location = Some("crates/api/src/lib.rs:42:9".into());
        let api = run.targets.iter_mut().find(|t| t.target == "api");
        api.expect("api").cases = None;
    });
    let rows = [
        ("Result", "✗ failed"),
        ("Passed", "183 tests"),
        ("Not counted", "the tests of api"),
        ("Reused", "3 checks"),
        ("Check", "api"),
        ("Stage", "build"),
        ("Reason", "error[E0308]: mismatched types"),
        ("Place", "crates/api/src/lib.rs:42"),
    ];
    says(&doc, "Why it failed", &rows);
}

#[test]
fn a_check_that_failed_names_its_kind_and_the_others_that_failed() {
    let doc = only(|run| {
        run.reused.clear();
        run.targets.retain(|t| t.kind == "lint");
        let mut types = run.targets[0].clone();
        (types.target, types.kind) = ("types".into(), "typecheck".into());
        run.targets.push(types);
        run.failures.truncate(1);
        let failure = &mut run.failures[0];
        (failure.case_id, failure.same_cause, failure.location) = (None, 0, None);
        failure.target = "lint".into();
        failure.cause = vec!["unused variable: `x` (unused_variables)".into()];
        let mut other = failure.clone();
        other.target = "types".into();
        run.failures.push(other);
        run.targets
            .iter_mut()
            .for_each(|t| t.status = "failed".into());
    });
    let rows = [
        ("Result", "✗ failed"),
        ("Check", "lint"),
        ("Stage", "lint"),
        ("Also failed", "types"),
        ("Reason", "unused variable: `x` (unused_variables)"),
        ("Place", "No file or line was kept."),
    ];
    says(&doc, "Why it failed", &rows);
}

#[test]
fn a_run_that_could_not_run_has_no_counts_and_no_place() {
    let rows = [
        ("Result", "! not run"),
        ("Check", "broken"),
        ("Reason", "`no-such-tool` could not be executed"),
    ];
    says(&only(missing_program), "Why it could not run", &rows);
}

#[test]
fn a_stopped_run_names_how_far_it_got() {
    use crate::pages::opened::tests::stopped::{newer, older};
    let lost = ("Not recorded", "its checks and their times");
    let rows = [
        ("Result", "– stopped"),
        ("Stopped", "after 9m 26s"),
        ("Worked", "9m 13s"),
        lost,
    ];
    says(&only(older), "How far it got", &rows);
    let rows = [
        ("Result", "– stopped"),
        ("Stopped", "after 9m 26s, during long"),
        ("Worked", "9m 13s"),
        ("Done", "0 of 1 check"),
        ("Not recorded", "its tests and what it wrote"),
    ];
    says(&only(newer), "How far it got", &rows);
    // One target ended before the stop, and one had not started.
    let some = |run: &mut CommandRun| {
        let web = run.targets.iter().find(|t| t.target == "web");
        let web = web.expect("web").clone();
        newer(run);
        let mut late = run.targets[0].clone();
        (late.target, late.status, late.wall_ms) = ("late".into(), "not_run".into(), 0);
        run.targets.insert(0, web);
        run.targets.push(late);
    };
    let rows = [
        ("Result", "– stopped"),
        ("Stopped", "after 9m 26s, during long"),
        ("Done", "1 of 3 checks: web"),
        ("Not run", "1 check: late"),
        ("Passed", "183 tests"),
        ("Not counted", "the tests of long"),
    ];
    says(&only(some), "How far it got", &rows);
}

#[test]
fn a_run_that_passed_has_no_such_part() {
    let passed = only(|run| {
        run.result = outcome::PASSED.into();
        run.failures.clear();
    });
    for page in PAGES {
        let told = told(&passed, page, (120, 40));
        assert!(!told.contains("│ Why it "), "{told}");
        assert!(!told.contains("How far it got"), "{told}");
    }
}

#[test]
fn how_it_ended_has_its_colour_in_the_row_of_the_result() {
    let colour = |doc: &Status, sign: char| -> Color {
        let stage = stage(doc, "3 >harbor", (190, 60)).theme(Theme::exact(Scheme::Violet));
        let (screen, cells) = (stage.screen(190, 60), stage.styled(190, 60));
        let found = screen
            .lines()
            .zip(0u16..)
            .find(|(l, _)| l.contains("│ Result "));
        let (line, y) = found.expect("the row");
        let signs: Vec<char> = line.chars().collect();
        let x = signs.iter().rposition(|c| *c == sign);
        cells[(x.expect("its sign") as u16, y)].fg
    };
    let role = |role| Theme::exact(Scheme::Violet).style(role).fg;
    let stopped = only(crate::pages::opened::tests::stopped::older);
    assert_eq!(Some(colour(&only(|_| ()), '✗')), role(Role::Bad));
    assert_eq!(Some(colour(&only(missing_program), '!')), role(Role::Warn));
    assert_eq!(Some(colour(&stopped, '–')), role(Role::Warn));
}

/// The smallest boxes do not scroll. What stays there is how it ended, how many failed, the
/// reason, which is cut, and the place. With too few rows for one each, two of them share one.
#[test]
fn a_box_of_few_rows_keeps_the_result_the_count_the_reason_and_the_place() {
    let names = ["Run ID", "Result", "Failed", "Reason", "Place"];
    for change in [long as fn(&mut CommandRun), |_| ()] {
        let doc = only(change);
        for page in PAGES {
            for size in [(80, 20), (80, 24)] {
                let screen = stage(&doc, page, size).screen(size.0, size.1);
                let all = inside(&screen).join("\n");
                let said = [
                    "Run ID",
                    "Result ",
                    "✗ failed",
                    "3 tests",
                    "Reason ",
                    "projects.rs:161",
                ];
                in_order(&all, &said);
                assert!(!all.contains("word-") || all.contains('…'), "{screen}");
            }
            // With fewer rows still, the last of them gives way first.
            for (rows, left) in [
                (2, &names[..2]),
                (3, &["Run ID", "Result", "Reason"][..]),
                (4, &["Run ID", "Result", "Reason", "Place"][..]),
                (5, &names[..]),
            ] {
                let lines = lines_in(&doc, page, (60, rows));
                let name = |l: &String| l.chars().take(NAMES).collect::<String>().trim().to_owned();
                assert_eq!(
                    lines.iter().map(name).collect::<Vec<_>>(),
                    left,
                    "{lines:#?}"
                );
                assert!(lines[1].contains("✗ failed"), "{lines:#?}");
                assert!(
                    lines[..3.min(lines.len())].join(" ").contains("3 tests"),
                    "{lines:#?}"
                );
            }
        }
    }
}

#[test]
fn a_box_of_few_rows_says_when_a_run_was_stopped_and_keeps_its_command() {
    let doc = only(crate::pages::opened::tests::stopped::older);
    for page in PAGES {
        let lines = lines_in(&doc, page, (60, 3));
        let wanted = [
            "Run it again  fastgate ",
            "Result       – stopped after 9m 26s",
        ];
        in_order(&lines.join("\n"), &wanted);
        assert_eq!(lines.len(), 3, "{lines:#?}");
    }
}

/// The first target of the only run.
fn doc_target(doc: &Status) -> &str {
    let Part::Read(commands) = &doc.commands else {
        panic!("the story has its commands");
    };
    &commands.runs[0].targets[0].target
}

/// The time line is the last part, also after a reason that fills many screens, and the mouse
/// finds its rows there.
#[test]
fn the_time_line_ends_the_details_of_every_run() {
    let passed = |run: &mut CommandRun| {
        run.result = outcome::PASSED.into();
        run.failures.clear();
    };
    let one = |run: &mut CommandRun| run.targets.truncate(1);
    let changes: [fn(&mut CommandRun); 5] = [|_| (), long, missing_program, passed, one];
    for change in changes {
        let doc = only(change);
        for (page, size) in SCROLLING {
            let mut stage = stage(&doc, page, size);
            stage.press(&"J ".repeat(60));
            let screen = stage.screen(size.0, size.1);
            let lines = inside(&screen);
            let head = lines.iter().position(|l| l.starts_with("[Time line] "));
            let head = head.unwrap_or_else(|| panic!("no time line\n{screen}"));
            // Under its title a rule stands only before the table and before the whole run.
            let below = lines[head..].windows(2).filter(|two| is_rule(&two[0]));
            for two in below {
                let of_table = two[1].starts_with("Checks") || two[1].starts_with("whole ");
                assert!(of_table, "{page} {size:?}\n{screen}");
            }
            let last = lines.iter().rfind(|l| !l.is_empty()).expect("a line");
            assert!(last.starts_with("whole "), "{page} {size:?}\n{screen}");
            let rows: Vec<&str> = screen.lines().collect();
            let target = format!("│   {} ", doc_target(&doc));
            let row = rows.iter().rposition(|l| l.contains(&target));
            let row = row.unwrap_or_else(|| panic!("no row of a target\n{screen}"));
            let left = rows[row].find(&target).expect("its place");
            let at = rows[row][..left].chars().count() + 5;
            let at = (at as u16, row as u16);
            stage.mouse(MouseEventKind::Moved, at);
            let on = stage.screen(size.0, size.1);
            assert!(
                on.contains("│ Processor ") || on.contains("│ Threads "),
                "{on}"
            );
        }
    }
}

fn is_rule(line: &str) -> bool {
    !line.is_empty() && line.chars().all(|c| c == '─')
}

#[test]
fn a_rule_without_a_word_stands_over_the_name_of_every_part() {
    let stage = stage(&only(|_| ()), "3 >harbor", (190, 60));
    let lines = inside(&stage.screen(190, 60));
    let names = [
        "Run it again",
        "What it used",
        "Why it failed",
        "[Time line]  Graph  v",
    ];
    for name in names {
        let at = lines.iter().position(|l| l == name);
        let at = at.unwrap_or_else(|| panic!("no {name}: {lines:#?}"));
        assert!(is_rule(&lines[at - 1]), "{name}: {lines:#?}");
        assert!(!lines[at - 2].is_empty(), "{name}: {lines:#?}");
    }
}

/// A reason of many lines, whose every word can be told from the others.
fn long(run: &mut CommandRun) {
    run.failures.truncate(1);
    let words: Vec<String> = (0..400).map(|n| format!("word-{n:03}")).collect();
    run.failures[0].cause = vec![words.join(" ")];
    run.failures[0].why = Some(words.join(" "));
}

#[test]
fn every_line_of_a_very_long_reason_can_be_read() {
    let doc = only(long);
    for (page, size) in SCROLLING {
        let mut stage = stage(&doc, page, size);
        let mut all = stage.screen(size.0, size.1);
        for _ in 0..60 {
            stage.press("J");
            all.push_str(&stage.screen(size.0, size.1));
        }
        for n in 0..400 {
            let word = format!("word-{n:03}");
            assert!(all.contains(&word), "{word} {page} {size:?}\n{all}");
        }
        let ends = ["word-000", "word-399", "projects.rs:161", "│ [Time line] "];
        in_order(&all, &ends);
    }
}

#[test]
fn the_command_is_copied_by_its_key_and_by_a_click_in_the_scrolled_details() {
    let mut stage = stage(&only(|_| ()), "3 >harbor", (120, 40));
    let screen = stage.screen(120, 40);
    let found = screen.lines().zip(0u16..).find_map(|(line, y)| {
        let x = line[..line.find("⧉ c")?].chars().count();
        Some((u16::try_from(x).ok()?, y))
    });
    stage.did.clear();
    stage.press("c");
    let keyed = format!("{:?}", stage.did);
    stage.did.clear();
    stage.mouse(
        MouseEventKind::Down(MouseButton::Left),
        found.expect("the button"),
    );
    assert!(keyed.contains("fastgate gate"), "{keyed}");
    assert_eq!(format!("{:?}", stage.did), keyed);
}
