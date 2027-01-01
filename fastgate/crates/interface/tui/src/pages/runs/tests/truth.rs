//! What a row and the words under it say of one run, and what the tiles say of all of them.

use super::{FULL, SMALL, WIDE, commands, only, row, says, screen, screens, selected};
use crate::pages::opened::tests::refused::missing_program;
use crate::pages::opened::tests::stopped::{newer, older, with_three_before};
use crate::testing::story;
use fastgate_status::{CommandRun, Part, Spread};

const SIZES: [(u16, u16); 6] = [(80, 20), SMALL, (100, 30), FULL, WIDE, (200, 60)];

fn never(screen: &str, words: &[&str]) {
    for word in words {
        assert!(!screen.contains(word), "{word:?} is wrong here\n{screen}");
    }
}

#[test]
fn the_mark_of_a_row_and_the_words_under_it_agree() {
    // The usual time is 2 minutes or 2 seconds. Each case: the time, the mark, the words.
    let cases = [
        (120_000, 121_000, false, "about the usual 2m 00s"),
        (120_000, 149_000, false, "29s more than the usual 2m 00s"),
        (120_000, 150_000, true, "▲ 30s more than the usual 2m 00s"),
        (120_000, 100_000, false, "▼ 20s less than the usual 2m 00s"),
        (2_000, 2_900, false, "900ms more than the usual 2s"),
        (2_000, 3_000, true, "▲ 1s more than the usual 2s"),
        (2_000, 1_500, false, "500ms less than the usual 2s"),
    ];
    for (usual, now, marked, words) in cases {
        let mut doc = with_three_before(|_| {});
        for run in &mut commands(&mut doc).runs {
            run.whole_ms = usual;
        }
        commands(&mut doc).runs[0].whole_ms = now;
        // The detail says how long it took first, then how it compares, with its sign.
        let words = format!("{}  {words}", crate::fmt::took(now));
        for size in [FULL, WIDE] {
            let list = screen(doc.clone(), size, "");
            says(&list, &[words.as_str()]);
            assert_eq!(selected(&list).contains('▲'), marked, "{now}\n{list}");
            let opened = screen(doc.clone(), size, "enter");
            let value = opened.lines().find(|l| l.contains(" passed  "));
            let value = value.unwrap_or_else(|| panic!("no key numbers\n{opened}"));
            assert_eq!(value.contains('▲'), marked, "{now}\n{opened}");
        }
    }
}

#[test]
fn a_stopped_run_says_so_and_has_no_bar_of_finishing_up() {
    for size in SIZES {
        for make in [older as fn(&mut CommandRun), newer] {
            let doc = only(|r| r.command == "gate", make);
            let screens = screens(doc.clone(), size, "t t");
            let screen = screen(doc.clone(), size, "t t");
            let row = selected(&screen).to_owned();
            assert!(row.contains("long"), "{row}");
            // A row of few columns leaves the bar, what it wrote or both to the detail, which
            // has all its lines at this width when the window is tall enough.
            let tall = super::screen(doc, (size.0, 60), "t t");
            let told = |name: &str| {
                let line = tall.lines().find(|l| l.contains(name));
                line.unwrap_or_default().to_owned()
            };
            let bar = match row.contains('╌') {
                true => row.clone(),
                false => told("Time went"),
            };
            let wrote = match screen.contains("WROTE") {
                true => row.clone(),
                false => told("Wrote"),
            };
            assert!(bar.contains("╌╌╌") && !bar.contains('▒'), "{bar}");
            assert!(wrote.contains("unknown"), "what it wrote: {wrote}");
            says(&screens, &["after 9m 26s"]);
            // The smallest boxes have the command in its place.
            if size.1 > 30 {
                says(&screens, &["Stopped after 9m 26s", "Worked 9m 13s"]);
            }
            never(&screens, &["100%", "finished up 9m", "faster", "no usual"]);
        }
    }
}

#[test]
fn a_stopped_run_is_told_its_usual_time_without_a_mark() {
    let doc = with_three_before(|run| {
        run.result = "interrupted".into();
        run.whole_ms = 900;
    });
    let screen = screens(doc, FULL, "");
    says(&screen, &["Stopped after 900ms", "usual 2m 00s"]);
    never(&screen, &["▼", "less", "more"]);
}

#[test]
fn a_failed_row_says_what_broke_at_every_size() {
    for size in SIZES {
        let screen = screens(story(), size, "down ".repeat(6).as_str());
        // The detail of the widest window stands beside the list.
        let row: String = row(&screen, "Fri 16:48").chars().take(110).collect();
        // A failed row with a bar marks at its end how much failed; the detail says what.
        match row.contains(['▓', '█']) {
            // How much failed stands after the mark where the bar's column has room, and in the
            // details always.
            true => {
                assert!(row.contains(" ✗"), "{row}");
                says(&screen, &["3 tests"]);
            }
            false => says(&screen, &["3 tests", "rename returns 200"]),
        }
    }
    let long = screens(story(), (158, 48), "down ".repeat(6).as_str());
    says(&long, &["rename returns", "projects.rs:161"]);
}

#[test]
fn a_run_whose_program_is_missing_has_no_place_and_no_path_of_a_log() {
    for size in SIZES {
        let doc = only(|r| r.result == "failed", missing_program);
        let screen = screens(doc, size, "t t");
        says(&screen, &["Result ! not run", "Reason `no-such-tool`"]);
        never(&screen, &["no file or line", "; see", "✗ broken"]);
    }
}

#[test]
fn stopped_runs_of_the_range_are_on_the_tile() {
    let mut doc = story();
    for day in &mut commands(&mut doc).days {
        (day.failed, day.not_run, day.interrupted) = (0, 0, 1);
    }
    let screen = screen(doc, FULL, "");
    assert!(
        screen
            .lines()
            .any(|l| l.contains(" stopped  ") && !l.contains('–')),
        "{screen}"
    );
}

#[test]
fn the_usual_time_of_all_runs_has_no_mark() {
    let mut doc = story();
    for day in &mut commands(&mut doc).days {
        day.whole = Spread::of(vec![if day.age < 7 { 200 } else { 1_900 }; 5]);
    }
    let screen = screen(doc, FULL, "");
    says(&screen, &["200ms", "was 1.9s"]);
    never(&screen, &["%  ▼", "▼"]);
}

#[test]
fn here_finds_the_runs_of_the_worktree_and_not_those_of_a_slot_in_it() {
    let mut doc = story();
    let main = "/home/dev/projects/harbor";
    let runs = &mut commands(&mut doc).runs;
    runs.truncate(2);
    (runs[0].worktree, runs[1].worktree) = (main.into(), format!("{main}/.worktrees/slot-3"));
    let names = [runs[0].started_ms, runs[1].started_ms];
    assert_ne!(names[0], names[1]);
    for (folder, others) in [
        (format!("{main}/crates"), "slot-3"),
        (format!("{main}/.worktrees/slot-3/crates"), "main"),
    ] {
        doc.folder = folder.into();
        let screen = screen(doc.clone(), FULL, "/ here enter");
        says(&screen, &["1 of 2 match"]);
        assert!(!selected(&screen).contains(others), "{screen}");
    }
}

#[test]
fn a_commit_as_an_opened_run_shows_it_finds_the_run() {
    let mut doc = story();
    commands(&mut doc).runs[0].commit = Some("a1b2c3d4e5f60718293a4b5c6d7e8f9001122334".into());
    let opened = screen(doc.clone(), FULL, "enter");
    let commit = opened.split("commit ").nth(1).expect("its commit");
    let commit: String = commit.chars().take_while(char::is_ascii_hexdigit).collect();
    let found = screen(doc, FULL, &format!("/ {commit} enter"));
    says(&found, &["1 of 10 match"]);
}

#[test]
fn a_run_stopped_in_line_has_no_part_that_ran() {
    let in_line = |run: &mut CommandRun| {
        older(run);
        run.whole_ms = 27_007;
        if let Part::Read(parts) = &mut run.parts {
            (parts.waited_ms, parts.ready_ms, parts.finished_ms) = (27_000, 3, 4);
        }
    };
    let screen = screens(only(|r| r.command == "gate", in_line), FULL, "t t");
    says(&screen, &["Worked not yet: no check had started"]);
    never(&screen, &["ran until", "It ran", "╌"]);
}

#[test]
fn the_usual_time_is_that_of_runs_that_reused_the_same_targets() {
    let mut doc = with_three_before(|_| {});
    let runs = &mut commands(&mut doc).runs;
    for n in 0..4 {
        let mut other = runs[1].clone();
        (other.id, other.whole_ms) = (format!("other-{n}"), 7_000);
        let last = other.targets.pop().expect("a target");
        other.reused = vec![fastgate_status::ReusedPass {
            target: last.target,
            origin: "a".into(),
            saved_ms: Some(1),
            saved_bytes: None,
        }];
        runs.push(other);
    }
    says(&screen(doc, FULL, ""), &["about the usual 2m 00s"]);
}
