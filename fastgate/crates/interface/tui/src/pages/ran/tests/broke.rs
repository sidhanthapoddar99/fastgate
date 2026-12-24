//! Why a run did not pass, in its details on Now and on Runs, and the time line after it.

use super::in_order;
use crate::pages::opened::tests::refused::missing_program;
use crate::testing::{Stage, story};
use crate::theme::{Role, Scheme, Theme};
use fastgate_status::{CommandRun, Part, Status, outcome};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::style::Color;

const PAGES: [&str; 2] = ["1 home", "2"];
/// Each page with the sizes at which its details scroll. Now has them beside its list only.
const SCROLLING: [(&str, (u16, u16)); 5] = [
    ("1 home", (120, 40)),
    ("1 home", (190, 60)),
    ("2", (80, 40)),
    ("2", (120, 40)),
    ("2", (190, 60)),
];

/// Only Friday's failed gate, changed like this, and nothing in the queue.
fn only(change: impl FnOnce(&mut CommandRun)) -> Status {
    let mut doc = story();
    if let Part::Read(queue) = &mut doc.queue {
        queue.running.clear();
        queue.waiting.clear();
    }
    let Some(Part::Read(commands)) = &mut doc.commands else {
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

/// Every line of the details, from the top to the end: each step of the scrolling shows some of
/// the lines before it once more.
fn every_line(doc: &Status, page: &str, size: (u16, u16)) -> Vec<String> {
    let mut stage = stage(doc, page, size);
    let mut all = inside(&stage.screen(size.0, size.1));
    for _ in 0..60 {
        stage.press("J");
        let now = inside(&stage.screen(size.0, size.1));
        let seen = (0..=now.len()).rev().find(|n| all.ends_with(&now[..*n]));
        all.extend_from_slice(&now[seen.unwrap_or(0)..]);
    }
    all
}

/// The part that says why, up to the empty line before the next part.
fn why_part(doc: &Status, page: &str, size: (u16, u16)) -> Vec<String> {
    let lines = every_line(doc, page, size);
    let is_it = |l: &String| l.starts_with("── Why it ") || l.starts_with("── How far ");
    let from = lines.iter().position(is_it);
    let from = from.unwrap_or_else(|| panic!("no such part in {lines:#?}"));
    let part = lines[from..].iter().take_while(|l| !l.is_empty());
    part.cloned().collect()
}

/// The first target of the only run.
fn doc_target(doc: &Status) -> &str {
    let Some(Part::Read(commands)) = &doc.commands else {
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
            let head = lines.iter().rfind(|l| l.starts_with("── "));
            let head = head.expect("a heading");
            assert!(
                head.starts_with("── Time line ─"),
                "{page} {size:?}\n{screen}"
            );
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

#[test]
fn a_failed_run_says_why_and_the_title_carries_nothing() {
    let doc = only(|_| ());
    for (page, size) in SCROLLING {
        let told = told(&doc, page, size);
        let title = told.lines().find(|l| l.contains("╭ Details")).expect("it");
        assert!(title.ends_with("──╮"), "{title}");
        for row in ["What broke", "Cause ", "Why  "] {
            assert!(!told.contains(row), "{row} is no row\n{told}");
        }
        let part = why_part(&doc, page, size);
        assert!(part[0].starts_with("── Why it failed ─"), "{part:?}");
        // How it ended stands in the heading, or under it where that is too narrow.
        let told = part[1..].join("\n").trim_end().to_owned();
        let why = "assertion: rename returns 200\ncrates/api/tests/projects.rs:161";
        let ended = "✗ 3 of 1,395 tests failed";
        match part[0].ends_with(&format!(" {ended}")) {
            true => assert_eq!(told, why, "{page} {size:?}"),
            false => assert_eq!(told, format!("{ended}\n{why}"), "{page} {size:?}"),
        }
    }
}

#[test]
fn an_empty_line_stands_before_every_part() {
    let stage = stage(&only(|_| ()), "2", (190, 60));
    let lines = inside(&stage.screen(190, 60));
    let heads: Vec<_> = (0..lines.len())
        .filter(|at| lines[*at].starts_with("── "))
        .collect();
    assert_eq!(heads.len(), 4, "{lines:#?}");
    assert!(
        heads.iter().all(|at| lines[at - 1].is_empty()),
        "{lines:#?}"
    );
}

#[test]
fn a_run_that_could_not_run_says_so_in_yellow_and_one_that_failed_in_red() {
    let colour = |doc: &Status, sign: char| -> Color {
        let stage = stage(doc, "2", (190, 60)).theme(Theme::exact(Scheme::Violet));
        let (screen, cells) = (stage.screen(190, 60), stage.styled(190, 60));
        let found = screen
            .lines()
            .zip(0u16..)
            .find(|(l, _)| l.contains("── Why it "));
        let (line, y) = found.expect("the heading");
        let x = line
            .chars()
            .collect::<Vec<_>>()
            .iter()
            .rposition(|c| *c == sign);
        cells[(x.expect("its sign") as u16, y)].fg
    };
    let (red, yellow) = (only(|_| ()), only(missing_program));
    let role = |role| Theme::exact(Scheme::Violet).style(role).fg;
    assert_eq!(Some(colour(&red, '✗')), role(Role::Bad));
    assert_eq!(Some(colour(&yellow, '!')), role(Role::Warn));
    for page in PAGES {
        let part = why_part(&yellow, page, (120, 40));
        assert!(part[0].starts_with("── Why it could not run ─"), "{part:?}");
        assert!(
            part.join(" ").contains("! broken could not run"),
            "{part:?}"
        );
        let all = part.join(" ");
        assert!(all.contains("could not be executed"), "{part:?}");
        assert!(!part.concat().contains("No file or line"), "{part:?}");
    }
}

#[test]
fn a_stopped_run_says_how_far_it_got_and_one_that_passed_has_no_such_part() {
    let stopped = only(crate::pages::opened::tests::stopped::older);
    let passed = only(|run| {
        run.result = outcome::PASSED.into();
        run.failures.clear();
    });
    for page in PAGES {
        let part = why_part(&stopped, page, (120, 40));
        assert!(part[0].starts_with("── How far it got ─"), "{part:?}");
        let all = part.join(" ");
        let said = all.contains("– stopped after 9m 26s It ran 9m 13s, then was stopped, so");
        assert!(said, "{part:?}");
        let told = told(&passed, page, (120, 40));
        assert!(!told.contains("── Why it"), "{told}");
        assert!(!told.contains("How far it got"), "{told}");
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
        let ends = [
            "word-000",
            "word-399",
            "tests/projects.rs:161",
            "── Time line ─",
        ];
        in_order(&all, &ends);
    }
}

/// The smallest boxes do not scroll: the reason is cut there, and the place stays.
#[test]
fn a_box_of_few_rows_keeps_the_id_the_start_of_the_reason_and_the_place() {
    for change in [long as fn(&mut CommandRun), |_| ()] {
        for page in PAGES {
            for size in [(80, 20), (80, 24)] {
                let screen = stage(&only(change), page, size).screen(size.0, size.1);
                let lines = inside(&screen);
                assert!(lines[0].starts_with("Run ID "), "{screen}");
                let all = lines.join("\n");
                let reason = ["word-000", "rename returns"];
                assert!(reason.iter().any(|w| all.contains(w)), "{screen}");
                assert!(all.contains("tests/projects.rs:161"), "{screen}");
                assert!(!all.contains("word-") || all.contains('…'), "{screen}");
            }
        }
    }
}

#[test]
fn words_too_long_for_the_heading_stand_whole_under_it() {
    let doc = only(|run| run.failures[0].target = "a-target-with-quite-a-long-name".into());
    let doc = {
        let mut doc = doc;
        if let Some(Part::Read(commands)) = &mut doc.commands {
            let run = &mut commands.runs[0];
            run.failures.truncate(1);
            run.failures[0].case_id = None;
            run.targets.clear();
        }
        doc
    };
    let part = why_part(&doc, "1 home", (120, 40));
    assert!(part[0].starts_with("── Why it failed ─"), "{part:?}");
    let all = part.join(" ");
    assert!(
        all.contains("✗ a-target-with-quite-a-long-name failed"),
        "{part:?}"
    );
}

#[test]
fn the_command_is_copied_by_its_key_and_by_a_click_in_the_scrolled_details() {
    let mut stage = stage(&only(|_| ()), "2", (120, 40));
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
