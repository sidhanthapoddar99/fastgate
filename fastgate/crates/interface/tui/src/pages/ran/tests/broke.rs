//! Why a run did not pass, the last part of its details on Now and on Runs.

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

/// The lines of the details scrolled to their end, after the heading of the last part.
fn last_part(doc: &Status, page: &str, size: (u16, u16)) -> Vec<String> {
    let mut stage = stage(doc, page, size);
    stage.press(&"J ".repeat(12));
    let lines = inside(&stage.screen(size.0, size.1));
    let head = lines.iter().rposition(|l| l.starts_with("── "));
    lines[head.expect("a heading")..].to_vec()
}

#[test]
fn a_failed_run_ends_with_why_and_the_title_carries_nothing() {
    let doc = only(|_| ());
    for (page, size) in SCROLLING {
        let told = told(&doc, page, size);
        let title = told.lines().find(|l| l.contains("╭ Details")).expect("it");
        assert!(title.ends_with("──╮"), "{title}");
        for row in ["What broke", "Cause ", "Why  "] {
            assert!(!told.contains(row), "{row} is no row\n{told}");
        }
        let part = last_part(&doc, page, size);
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
        let part = last_part(&yellow, page, (120, 40));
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
        let part = last_part(&stopped, page, (120, 40));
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
        in_order(&all, &["word-000", "word-399", "tests/projects.rs:161"]);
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
    let part = last_part(&doc, "1 home", (120, 40));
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
