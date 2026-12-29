mod link;
mod truth;

use crate::testing::{Stage, blank, busy, committed, fits, fresh, story};
use fastgate_status::{CauseState, Commands, FailureCause, Part, Status};

const DAY: i64 = 86_400_000;
const SMALL: (u16, u16) = (80, 24);
const FULL: (u16, u16) = (120, 40);
const WIDE: (u16, u16) = (160, 48);
/// Wide enough that the list beside the detail has its Where, File and Runs ever columns.
const ROOMY: (u16, u16) = (220, 48);
/// Wide enough for the list's widest set.
const WIDEST: (u16, u16) = (270, 48);

/// The story with its kept commands changed.
fn changed(change: impl FnOnce(&mut Commands)) -> Status {
    let mut doc = story();
    match &mut doc.commands {
        Part::Read(c) => change(c),
        _ => panic!("the story has its commands"),
    }
    doc
}

/// One compile error in a file that four targets use, kept once for each of them and met after
/// every other cause.
fn broken() -> Status {
    changed(|c| {
        let base = c.causes[1].clone();
        for (n, target) in ["api", "web", "worker", "cli"].iter().enumerate() {
            let last_ms = base.last_ms + 1_500_000 - n as i64 * 1_000;
            let mut places = base.places.clone();
            places[0].last_ms = last_ms;
            c.causes.push(FailureCause {
                key: format!("broken-{target}"),
                target: (*target).into(),
                location: Some("crates/core/src/lib.rs:12:5".into()),
                cause: vec![
                    "error[E0425]: cannot find value `limit` in this scope".into(),
                    "   |".into(),
                    "12 |     total.min(limit)".into(),
                    "   |               ^^^^^ not found in this scope".into(),
                ],
                now: CauseState::Failing,
                last_ms,
                places,
                commands: 2 + n as u32,
                case_count: 0,
                cases: Vec::new(),
                rerun: Some(format!("fastgate run {target}")),
                ..base.clone()
            });
        }
    })
}

/// The story where somebody ran one test of the second cause again in its worktree.
fn run_again(change: fn(&mut Commands)) -> Status {
    changed(|c| {
        let cause = c.causes[1].clone();
        let mut run = c.runs.iter().find(|r| r.project == cause.project).cloned();
        let mut run = run.take().expect("a run of that project");
        run.worktree.clone_from(&cause.places[0].worktree);
        run.filter = Some("create_returns_201".into());
        run.started_ms = cause.last_ms + 300_000;
        run.targets.truncate(1);
        run.targets[0].target.clone_from(&cause.target);
        run.targets[0].status = "passed".into();
        c.runs.insert(0, run);
        change(c);
    })
}

/// The page of a document in harbor, or in the project that the keys open, after these keys.
fn page(doc: Status, (width, height): (u16, u16), keys: &str) -> String {
    let mut stage = Stage::new(doc);
    stage.screen(width, height);
    stage.within("4", "harbor", keys);
    stage.screen(width, height)
}

fn line<'a>(screen: &'a str, with: &str) -> &'a str {
    let found = screen.lines().find(|l| l.contains(with));
    found.unwrap_or_else(|| panic!("no line has {with:?}:\n{screen}"))
}

/// Text that a narrow detail may wrap: each part on its own line, one after the other.
fn told(screen: &str, parts: &[&str]) {
    let mut lines = screen.lines();
    for part in parts {
        let found = lines.by_ref().any(|l| l.contains(part));
        assert!(found, "no line after the last has {part:?}:\n{screen}");
    }
}

/// The text of each column of boxes, its lines joined, so words that wrap read as one line.
fn said(screen: &str) -> String {
    let mut columns: Vec<Vec<&str>> = Vec::new();
    for line in screen.lines() {
        for (at, part) in line.split('│').enumerate() {
            if columns.len() <= at {
                columns.push(Vec::new());
            }
            columns[at].push(part);
        }
    }
    let joined = columns.iter().map(|parts| {
        // The scroll bar stands where a box's edge would.
        let words = parts.iter().flat_map(|part| part.split_whitespace());
        let words = words.filter(|word| *word != "▐");
        words.collect::<Vec<_>>().join(" ")
    });
    joined.collect::<Vec<_>>().join("\n")
}

/// The selected row's sign, and the word beside it in the list or in the detail.
fn selected(screen: &str, sign: &str, word: &str) {
    line(screen, &format!("▌{sign}"));
    line(screen, &format!("{sign} {word}"));
}

#[test]
fn the_page_at_each_size() {
    let size = |size: (u16, u16)| format!("{} by {}", size.0, size.1);
    let of = |at| (size(at), page(story(), at, ""));
    let mut screens: Vec<(String, String)> = [SMALL, FULL, WIDE].map(of).into();
    for (name, doc, at, keys) in [
        ("a broken file", broken(), FULL, ""),
        ("some tests passed since", run_again(|_| ()), FULL, "down"),
        ("nothing could be read", blank(), SMALL, ""),
        ("a new machine", fresh(), SMALL, ""),
        ("a printed value", story(), SMALL, ">fastgate t / unix_wait"),
        ("a printed value", story(), FULL, ">fastgate t / unix_wait"),
        ("a printed value", story(), WIDE, ">fastgate t / unix_wait"),
        ("a printed value", story(), ROOMY, ">fastgate t / unix_wait"),
        ("two lists compared", story(), ROOMY, ">fastgate / spelled"),
        ("a JSON document", story(), FULL, "/ contract"),
        ("an error value", story(), FULL, ">fastgate t / FG2013"),
    ] {
        screens.push((format!("{name}, {}", size(at)), page(doc, at, keys)));
    }
    committed("errors", &screens);
    fits(&broken(), "4");
    fits(&broken(), "4 >harbor");
}

#[test]
fn the_cause_keeps_its_gist_and_where_keeps_its_target_at_every_size() {
    for size in [SMALL, FULL, WIDE, ROOMY] {
        let screen = page(story(), size, ">fastgate t / unix_wait");
        let row = line(&screen, "▌✓");
        assert!(row.contains("assertion  "), "{size:?}: {row}");
        assert!(row.contains("an_interrupted"), "{size:?}: {row}");
        assert!(row.contains("cli-tests"), "{size:?}: {row}");
    }
    // The detail keeps the file, its line and the target, not the folders.
    let screen = page(story(), WIDE, ">fastgate t / unix_wait");
    line(&screen, "interrupted.rs:28:5");
    told(&screen, &["cli-tests"]);
}

#[test]
fn on_the_first_day_of_counting_nothing_is_called_new() {
    let began = |ms: i64| {
        let doc = changed(|c| c.oldest_ms = Some(c.causes[0].last_ms - ms));
        page(doc, FULL, "")
    };
    let first = began(6 * 3_600_000);
    assert!(!first.contains("new 1"), "{first}");
    assert!(line(&first, "of 138").contains("│ —  "), "{first}");
    let second = began(DAY + 2 * 3_600_000);
    line(&second, "new 14:24");
    line(&second, "2 causes ");
}

#[test]
fn today_still_lists_what_broke_yesterday_and_nothing_passed_since() {
    let doc = changed(|c| {
        let friday = c.causes.iter_mut().find(|c| c.target == "lint");
        let friday = friday.expect("a cause of Friday");
        friday.now = CauseState::Failing;
        friday.places[0].passed_ms = None;
    });
    let screen = page(doc, FULL, ">fastgate t t");
    // `t` went from 7 days to 30 and round to today, on the filter line under the title.
    line(&screen, " t [Today]  7 days   30 days");
    line(&screen, "unused variable: `grant`");
    assert!(
        !screen.contains("connection refused"),
        "that one passes again:\n{screen}"
    );
    assert!(line(&screen, "▌Errors").contains("✗3 4"), "{screen}");
    line(&screen, "✗ 1 cause ");
}

#[test]
fn one_broken_file_is_one_row_that_names_the_targets_it_stops() {
    // The test keeps its cells first, so the place gives up the other names.
    let screen = page(broken(), ROOMY, "");
    line(&screen, "api and 3 more ");
    line(
        &screen,
        "crates/core/src/lib.rs:12:5 · api, web, worker and cli",
    );
    assert!(line(&screen, "▌✗").contains(" 5+ "), "a floor");
    line(&screen, "in at least 5 runs");
    line(&page(broken(), WIDEST, ""), "api and 3 more ");
    line(&page(broken(), ROOMY, "/ worker"), "api and 3 more ");
    // Beside the detail the list names the target, and the detail the file and
    // line on one line and every target on the next, and the floor.
    let screen = page(broken(), WIDE, "");
    selected(&screen, "✗", "failing");
    assert!(line(&screen, "▌✗").contains("api and 3 more"), "{screen}");
    told(
        &screen,
        &["crates/core/src/lib.rs:12:5", "api, web, worker and cli"],
    );
    line(&screen, "in at least 5 runs");
    // The command of the target that met it last.
    line(
        &page(broken(), FULL, "c"),
        "cd /home/dev/projects/harbor/.worktrees/slot-2 && fastgate run api",
    );
}

#[test]
fn a_command_whose_worktree_is_gone_gets_no_folder_and_says_so() {
    let doc = changed(|c| c.causes[0].places[0].gone = true);
    let screen = page(doc, FULL, "c");
    line(&screen, "Its worktree is gone, so run it in another one.");
    assert!(!screen.contains("cd /home"), "{screen}");
}

#[test]
fn a_cause_without_words_says_so_and_why() {
    let doc = changed(|c| c.causes[0].cause.clear());
    let screen = page(doc.clone(), FULL, "");
    // The list still names the test; the detail says that no reason was kept.
    line(&page(doc.clone(), ROOMY, ""), "sidebar: keeps its width");
    line(&screen, "No reason was kept.");
    line(&page(doc, FULL, "?"), "The run kept no words for it.");
}

#[test]
fn a_long_cause_is_cut_in_the_list_and_whole_under_it() {
    let words: Vec<String> = (0..40).map(|n| format!("word{n}")).collect();
    let doc = changed(|c| c.causes[0].cause = vec![words.join(" ")]);
    // Beside the list, the detail has room for every word.
    let screen = page(doc, WIDE, "");
    // The list names its kind and test, and leaves the words to the detail.
    let row = line(&screen, "▌✗");
    assert!(!row.contains("word"), "{row}");
    let says = &screen[screen.find("│ Why ").expect("what it says")..];
    for word in &words {
        assert!(says.contains(word.as_str()), "{word} is lost:\n{screen}");
    }
}

#[test]
fn it_says_in_which_worktree_it_still_fails() {
    let doc = changed(|c| {
        let cause = &mut c.causes[1];
        let mut other = cause.places[0].clone();
        other.worktree = other.worktree.replace("slot-2", "slot-5");
        other.last_ms -= 600_000;
        other.passed_ms = Some(cause.last_ms + 60_000);
        cause.places.insert(0, other);
    });
    // A short box keeps what failed, why and the command; the worktrees wait for room.
    let small = page(doc.clone(), SMALL, "down");
    assert!(!small.contains("slot-5"), "{small}");
    let screen = page(doc, WIDE, "down");
    for says in [
        "slot-2    passed 12:40 at commit 4be19c2, failed 14:02",
        "slot-5    failed 13:52, passed again 14:03",
    ] {
        line(&screen, says);
    }
}

#[test]
fn the_end_of_a_long_list_claims_only_what_is_true() {
    // The list's note, on the top of its box.
    let more = |doc| {
        // One row taller than the smallest window, so six causes stand above the detail.
        let top = line(&page(doc, (SMALL.0, SMALL.1 + 1), ""), "╭ Causes").to_owned();
        let note = top.rsplit("── ").next().unwrap_or_default();
        note.trim_end_matches(['─', '╮', ' ']).to_owned()
    };
    assert_eq!(more(story()), "6 of 7, all passing now");
    let one_gone = changed(|c| {
        let last = c.causes.iter_mut().rev().find(|c| c.target == "vector");
        last.expect("an old cause").now = CauseState::Gone;
    });
    assert_eq!(more(one_gone), "6 of 7");
    // A project with room for all of its causes can still lack older ones.
    let help = page(busy(), ROOMY, "?");
    let says = "Only the 100 causes that were met last are listed";
    assert!(said(&help).contains(says), "{help}");
}

#[test]
fn the_list_names_each_cause_by_its_kind_and_its_test() {
    for size in [SMALL, FULL, WIDE, (220, 48)] {
        let screen = page(story(), size, "");
        let head = line(&screen, "SINCE");
        assert!(
            head.contains("KIND") && head.contains("TEST") && !head.contains("CAUSE"),
            "{size:?}: {head}"
        );
        // The kind is the shared reader's word; the test keeps its short name, so rows differ.
        let row = line(&screen, "create_returns_201");
        assert!(row.contains("assertion"), "{size:?}: {row}");
    }
}

#[test]
fn enter_on_a_cause_opens_its_run_from_project_runs() {
    use crate::app::opened::What;
    use crate::testing::HARBOR;
    use fastgate_status::{RunList, RunsFrom, Shared};
    let mut doc = story();
    let cause_run = doc
        .commands
        .read()
        .expect("commands")
        .causes
        .iter()
        .find(|cause| cause.project == HARBOR)
        .expect("harbor cause")
        .last_command
        .clone();
    let moved = {
        let Part::Read(c) = &mut doc.commands else {
            panic!("commands");
        };
        let at = c
            .runs
            .iter()
            .position(|r| r.id == cause_run)
            .expect("cause run in global runs");
        c.runs.remove(at)
    };
    let mut s = Stage::new(doc.clone());
    s.slow_runs = true;
    s.press("4 >harbor");
    doc.project_runs = Some(Part::Read(Shared::from(RunList {
        from: RunsFrom::Project {
            project: HARBOR.into(),
            limit: 1000,
        },
        runs: vec![moved],
    })));
    s.send(crate::app::Msg::Document {
        doc: Box::new(doc),
        first: false,
    });
    s.press("enter");
    assert!(
        matches!(s.app().mode.opened().map(|o| &o.what), Some(What::Run(_))),
        "expected What::Run from project_runs"
    );
}
