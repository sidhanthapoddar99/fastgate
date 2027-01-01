mod live;
mod truth;
mod waited;
mod windowed;

use crate::testing::{HARBOR, Stage, blank, committed, fits, fresh, quiet, story};
use fastgate_status::{CommandParts, CommandRun, Commands, Part, Status};

const SMALL: (u16, u16) = (80, 24);
const FULL: (u16, u16) = (120, 40);
const WIDE: (u16, u16) = (160, 48);

fn commands(doc: &mut Status) -> &mut Commands {
    match &mut doc.commands {
        Part::Read(c) => c,
        _ => panic!("the document has its commands"),
    }
}

/// The story with one run only, changed like this.
fn only(pick: impl Fn(&CommandRun) -> bool, change: impl FnOnce(&mut CommandRun)) -> Status {
    let mut doc = story();
    let c = commands(&mut doc);
    let mut run = c.runs.iter().find(|r| pick(r)).expect("the run").clone();
    change(&mut run);
    c.runs = vec![run];
    doc
}

/// Runs, in the project of the newest run.
fn open(stage: &mut Stage) {
    stage.press("3");
    let cx = stage.app().cx().expect("a document");
    if cx.facts.names.projects().is_empty() {
        return;
    }
    let newest = cx.commands().ok().and_then(|c| c.runs.first());
    let id = newest.map_or(HARBOR.into(), |run| run.project.clone());
    stage.press(&format!(">{id}"));
}

/// The page with the runs that ended alone. What runs and waits over them has its own tests.
fn screen(doc: Status, size: (u16, u16), keys: &str) -> String {
    whole_screen(quiet(doc), size, keys)
}

/// The page with its two boxes.
fn whole_screen(doc: Status, size: (u16, u16), keys: &str) -> String {
    let mut stage = Stage::new(doc);
    stage.styled(size.0, size.1);
    open(&mut stage);
    stage.press(keys);
    stage.screen(size.0, size.1)
}

/// The same, and under it the screen with the details scrolled to their end.
fn screens(doc: Status, size: (u16, u16), keys: &str) -> String {
    let mut stage = Stage::new(quiet(doc));
    stage.styled(size.0, size.1);
    open(&mut stage);
    stage.press(keys);
    stage.screens(size.0, size.1)
}

/// What each line has inside the boxes right of the menu, box by box.
fn boxes(screen: &str) -> impl Iterator<Item = &str> {
    screen.lines().flat_map(|l| l.split('│').skip(2))
}

/// The row of the table that starts with this, without the sign of the selected one.
fn row<'a>(screen: &'a str, start: &str) -> &'a str {
    let mut rows = boxes(screen).map(|l| l.trim_start_matches([' ', '▌']));
    rows.find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no row {start}\n{screen}"))
}

/// The selected row of the list, right of the menu's own mark.
fn selected(screen: &str) -> &str {
    let found = boxes(screen).find(|l| l.starts_with('▌'));
    found.unwrap_or_else(|| panic!("no row\n{screen}"))
}

/// Each box's lines joined, one space between words, so words that wrap read as one line.
fn flowing(screen: &str) -> Vec<String> {
    let mut columns: Vec<Vec<&str>> = Vec::new();
    for line in screen.lines() {
        for (at, part) in line.split('│').enumerate().skip(2) {
            if columns.len() <= at {
                columns.resize(at + 1, Vec::new());
            }
            columns[at].push(part.trim_start_matches('▌').trim_end_matches('▐'));
        }
    }
    let joined = columns.iter().map(|c| c.join(" "));
    joined
        .map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

fn says(screen: &str, words: &[&str]) {
    let flowing = flowing(screen);
    for word in words {
        let one = word.split_whitespace().collect::<Vec<_>>().join(" ");
        let said = screen.contains(word) || flowing.iter().any(|c| c.contains(&one));
        assert!(said, "{word:?} is missing\n{screen}");
    }
}

#[test]
fn the_screens_are_the_committed_ones() {
    let failed = "down ".repeat(6);
    let named = |name: &str, size: (u16, u16)| format!("{name} at {} by {}", size.0, size.1);
    let of = |name: &str, doc: Status, size: (u16, u16), keys: &str| {
        (named(name, size), screen(doc, size, keys))
    };
    let live = |name: &str, size: (u16, u16), keys: &str| {
        (named(name, size), whole_screen(story(), size, keys))
    };
    // Its date takes the room of two columns at this width, so the detail says them.
    let old = only(
        |r| r.result == "passed",
        |r| {
            crate::pages::opened::tests::stopped::older(r);
            r.started_ms -= 9 * 24 * 60 * 60 * 1000;
        },
    );
    let screens = [
        of("a run that passed", story(), SMALL, ""),
        of("a failed gate", story(), FULL, &failed),
        of("a failed gate", story(), WIDE, &failed),
        of("a failed gate", story(), (200, 46), &failed),
        of("nothing read", blank(), SMALL, ""),
        of("nothing yet", fresh(), SMALL, ""),
        of("a stopped run of last week", old, (136, 40), "t"),
        live("what runs and waits over them", SMALL, ""),
        live("what runs and waits over them", FULL, ""),
        live("the run that goes on", FULL, "up up"),
        live("the run that waits", WIDE, "up"),
    ];
    committed("runs", &screens);
}

#[test]
fn a_run_that_broke_says_why_and_where_at_every_size() {
    for size in [SMALL, (100, 30), FULL, WIDE, (200, 60)] {
        let screen = screens(story(), size, "down ".repeat(6).as_str());
        says(
            &screen,
            &["Result ✗ failed", "3 tests", "rename returns 200"],
        );
        says(&screen, &["tests/projects.rs:161"]);
    }
}

#[test]
fn a_run_older_than_a_week_shows_its_date_and_its_time() {
    let doc = only(
        |r| r.result == "passed",
        |r| r.started_ms -= 9 * 24 * 60 * 60 * 1000,
    );
    let screen = screen(doc, FULL, "t");
    let row = selected(&screen);
    let started: Vec<&str> = row
        .trim_start_matches('▌')
        .split_whitespace()
        .take(3)
        .collect();
    assert!(started[2].contains(':'), "{row}");
}

#[test]
fn a_run_that_reused_everything_wrote_nothing_that_could_be_measured() {
    // With its detail read a little further down.
    let keys = "down ".repeat(3);
    let screen = screen(story(), FULL, &keys);
    let row = row(&screen, "13:31");
    // The row says it where it has the columns, else the detail does.
    match screen.contains("REUSED") {
        true => assert!(row.contains("—    6 of 6"), "{row}"),
        false => says(&screen, &["Reused 6 of 6"]),
    }
}

/// The story with one passed run that reused nothing, started with these arguments.
fn started(args: Option<&str>, filter: Option<&str>) -> Status {
    only(
        |r| r.result == "passed" && r.reused.is_empty(),
        |r| {
            r.args = args.map(|args| args.split_whitespace().map(str::to_owned).collect());
            r.filter = filter.map(str::to_owned);
            for cases in r.targets.iter_mut().filter_map(|t| t.cases.as_mut()) {
                cases.skipped = 0;
            }
        },
    )
}

#[test]
fn only_the_flag_for_fresh_runs_keeps_a_run_from_a_pass() {
    let by = |args, filter| {
        let mut doc = started(args, filter);
        crate::model::runs::asked_fresh(&commands(&mut doc).runs[0])
    };
    assert!(by(Some("--no-cache"), None));
    assert!(by(Some("web --filter save --no-cache"), None));
    for args in ["web --filter save", "web --case a::b", "web -- --no-cache"] {
        assert!(!by(Some(args), None), "{args}");
    }
    assert!(!by(None, Some("--case a::b")));
    assert!(!by(None, None));
}

#[test]
fn the_reason_stands_on_the_reused_line_and_on_the_opened_run() {
    let why = "a run with --no-cache reuses no pass";
    let fresh = || started(Some("web --no-cache"), None);
    let said = flowing(&screen(fresh(), (200, 60), "")).join(" ");
    assert!(said.contains("Reused 0 of "), "{said}");
    assert!(said.contains(why), "{said}");
    let opened = screen(fresh(), WIDE, "enter");
    assert!(opened.contains("│ --no-cache, no reuse "), "{opened}");
    let plain = || started(Some("web"), None);
    let filtered = || started(Some("web --filter save"), Some("--filter save"));
    // Runs with a filter are hidden at first.
    for (doc, keys) in [
        (plain(), ""),
        (plain(), "enter"),
        (filtered(), "n"),
        (filtered(), "n enter"),
    ] {
        let said = screen(doc, WIDE, keys);
        assert!(
            !said.contains("reuses no pass") && !said.contains("no reuse"),
            "{said}"
        );
    }
}

#[test]
fn a_saving_that_nobody_knows_is_not_0() {
    let doc = only(
        |r| r.reused.len() == 3,
        |r| r.reused.iter_mut().for_each(|pass| pass.saved_ms = None),
    );
    let screen = screen(doc, FULL, "enter");
    says(&screen, &["saving unknown"]);
    assert!(!screen.contains("0ms"), "{screen}");
}

#[test]
fn the_time_of_reused_tests_is_not_called_time_saved() {
    let screen = screen(story(), FULL, "");
    says(&screen, &["Tests not repeated", "from 124 passes"]);
    assert!(
        !screen.to_lowercase().contains("saved by reuse"),
        "{screen}"
    );
    let why = super::explain::WORDS
        .iter()
        .find(|w| w.0 == "Tests not repeated");
    assert!(why.is_some_and(|w| w.1.contains("several checks gets shorter by less")));
}

#[test]
fn an_interrupted_run_says_so_and_counts_as_neither() {
    let mut doc = only(
        |r| r.result == "passed",
        |r| r.result = "interrupted".into(),
    );
    for day in &mut commands(&mut doc).days {
        (day.passed, day.failed, day.not_run) = (0, 0, 0);
        day.interrupted = 1;
    }
    let screen = screen(doc, FULL, "");
    says(&screen, &["– stopped", "none"]);
    assert!(!screen.contains("100%"), "{screen}");
}

#[test]
fn a_run_of_no_time_draws() {
    let doc = only(
        |r| r.result == "passed",
        |r| {
            r.whole_ms = 0;
            r.parts = Part::Read(CommandParts {
                waited_ms: 0,
                ready_ms: 0,
                built_ms: 0,
                tested_ms: 0,
                finished_ms: 0,
            });
            for target in &mut r.targets {
                (target.wall_ms, target.start_ms, target.end_ms) = (0, Some(0), Some(0));
            }
        },
    );
    fits(&doc, "3 >harbor");
    fits(&doc, "3 >harbor enter");
    let screen = screen(doc, FULL, "");
    says(&screen, &["0ms"]);
    // The head of the bars' column shows their signs; no row has one.
    let rows = screen.lines().filter(|l| !l.contains("STARTED"));
    assert!(
        rows.into_iter().all(|l| !l.contains('█')),
        "no bar and no sign of one\n{screen}"
    );
}

#[test]
fn copying_a_gate_without_its_kept_words_says_so() {
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    stage.press("3 >harbor");
    stage.press(&"down ".repeat(6));
    stage.press("c");
    let screen = stage.screen(120, 40);
    says(&screen, &["fastgate gate", "not kept"]);
}

#[test]
fn an_empty_list_says_why_and_what_to_do() {
    let mut doc = story();
    let c = commands(&mut doc);
    c.runs.clear();
    c.days.clear();
    c.ahead = 2;
    let empty = screen(doc, FULL, "");
    says(
        &empty,
        &[
            "in the last 7 days",
            "fastgate run",
            "2 runs are dated after today",
        ],
    );
    says(&screen(fresh(), FULL, ""), &["fastgate run"]);
}

#[test]
fn a_run_is_found_by_the_target_that_broke_in_it() {
    let found = screen(story(), FULL, "/ vector enter");
    says(&found, &["Fri 18:20"]);
    assert!(!found.contains("13:48"), "{found}");
}

#[test]
fn the_details_name_the_run_where_it_ran_and_how_long_a_failure_took() {
    let doc = only(
        |r| r.command == "gate",
        |r| {
            r.project = "harbor-web-and-api-server-0123456789ab".into();
            r.result = "failed".into();
        },
    );
    let screen = screen(doc, FULL, "");
    says(
        &screen,
        &[
            "Details",
            "harbor-web-and-api-server",
            "~/projects/harbor/",
            "by Claude Code",
            "this machine, dev-desktop",
            "Ubuntu 24.04.1 LTS",
        ],
    );
    // A failed run still says how long it took, before it is held against the usual time.
    let time = screen.lines().find(|l| l.contains("│ Time    "));
    let time = time.unwrap_or_else(|| panic!("no time\n{screen}"));
    assert!(time.contains("2m 41s  "), "{time}");
}

/// 41 runs of a quiet project, all older than 1,000 runs of another one.
fn behind_newer_runs() -> Status {
    let mut doc = story();
    let c = commands(&mut doc);
    let model = c
        .runs
        .iter()
        .find(|r| r.result == "passed")
        .expect("a run")
        .clone();
    let run = |n: usize, project: &str, ago_ms: i64| {
        let mut run = model.clone();
        (run.id, run.project) = (format!("{project}-{n}"), project.to_owned());
        run.started_ms = model.started_ms - ago_ms;
        run
    };
    let newer = (0..1_000).map(|n| run(n, &model.project, i64::try_from(n).unwrap() * 1_000));
    let older = (0..41).map(|n| run(n, "quietly", 3_600_000 + i64::try_from(n).unwrap() * 60_000));
    c.runs = newer.chain(older).collect();
    // The days count every kept command, so the list of projects knows the project.
    let mut day = c.days[0].clone();
    day.project = "quietly".into();
    c.days.push(day);
    doc
}

#[test]
fn a_project_behind_newer_runs_of_others_lists_its_own_and_its_last_run() {
    let mut stage = Stage::new(behind_newer_runs());
    stage.press("3 >harbor");
    let all = stage.screen(FULL.0, FULL.1);
    assert!(!all.contains("quietly"), "{all}");
    stage.press("esc >quietly");
    let screen = stage.screen(FULL.0, FULL.1);
    says(&screen, &["of 41"]);
    assert!(
        screen.contains("│ 1 hour ago "),
        "Last run is the quiet project's newest\n{screen}"
    );
}

#[test]
fn a_project_just_picked_is_read_and_never_said_to_have_no_run() {
    let mut stage = Stage::new(behind_newer_runs());
    stage.slow_runs = true;
    stage.press("3 >quietly");
    let screen = stage.screen(FULL.0, FULL.1);
    says(&screen, &["Reading the runs of quietly…", "still reading"]);
    assert!(!screen.contains("no run is kept"), "{screen}");
    assert!(!screen.contains("none is among"), "{screen}");
}

#[test]
fn the_bar_goes_before_any_core_column() {
    let core = ["STARTED", "RESULT", "WHAT RAN", "WORKTREE", "TIME"];
    for width in 80..=220 {
        let screen = screen(story(), (width, 40), "");
        let head = boxes(&screen).find(|l| l.contains("STARTED"));
        let head = head.unwrap_or_else(|| panic!("no head at {width}\n{screen}"));
        let bar = ["Wait", "WHERE THE TIME WENT", "SPLIT"]
            .iter()
            .any(|said| head.contains(said));
        if bar {
            for name in core {
                assert!(
                    head.contains(name),
                    "{width}: the bar outlived {name}\n{head}"
                );
            }
        }
    }
}
