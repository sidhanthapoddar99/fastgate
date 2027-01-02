//! What stands in the list, in what order, and where a row leads.

use super::{FASTGATE, HARBOR, ROOMY, commands, marked, on, rows, said};
use crate::analysis::{Answer, Ask, Improved};
use crate::fmt;
use crate::pages::Page;
use crate::testing::{Stage, analyses, story};
use fastgate_status::{Part, Status};

/// What `fastgate improve` and `fastgate analyze` say of the same runs of a project.
fn told(project: &str) -> Box<Improved> {
    let project = Some(project.to_owned());
    let ask = Ask::Improve { project };
    match analyses::Runs::default().answer(&ask) {
        Ok(Answer::Improved(improved)) => improved,
        _ => panic!("the example answers"),
    }
}

#[test]
fn every_time_is_that_of_the_answer_and_the_most_time_is_first() {
    for (keys, project) in [(">fastgate", FASTGATE), (">harbor", HARBOR)] {
        let screen = on(&story(), keys).screen(ROOMY.0, ROOMY.1);
        let rows = rows(&screen);
        let told = told(project);
        assert!(told.worth.first.len() > 2, "a list worth sorting");
        // Each suggestion that wins something answers one of the findings, so it has no row of its
        // own.
        for (row, (finding, _)) in rows.iter().zip(&told.worth.first) {
            assert!(row.starts_with(&finding.title), "{finding:?}\n{screen}");
            assert!(row.ends_with(&fmt::took(finding.time_ms)), "{screen}");
        }
    }
}

#[test]
fn one_target_and_one_cause_are_one_row_with_every_way_in_its_details() {
    let screen = on(&story(), "").screen(ROOMY.0, 90);
    let about = |row: &&String| row.starts_with("fastgate: ") && row.contains("set the end");
    assert_eq!(rows(&screen).iter().filter(about).count(), 1, "{screen}");
    let told = told(FASTGATE);
    let first = &told.worth.first[0].0;
    let of = |code: &str| {
        let own = told.wins.iter().find(|((_, key), _)| key.starts_with(code));
        fmt::took(own.expect("a time").1.expect("known"))
    };
    let text = said(&screen);
    let says = [
        first.message.clone(),
        // The one that a person works on is the first.
        "Way 1 of 2 ".into(),
        format!("Time {} How sure at most", of("FG6910")),
        "Status in progress. x sets it Its ID 5a1c09e2".into(),
        "Way 2 of 2 ".into(),
        format!("Time {} How sure at most", of("FG6911")),
        "Status not started Its ID 7e20b6a4".into(),
    ];
    let mut from = 0;
    for say in says {
        let at = text[from..].find(&say);
        from += at.unwrap_or_else(|| panic!("{say} after {from}: {text}\n{screen}"));
    }
    assert_eq!(text.matches("Command fastgate times").count(), 2, "{text}");
    // The tile counts rows.
    let open = rows(&screen).len() - 1;
    assert!(text.contains(&format!("{open} open")), "{screen}");
}

#[test]
fn tab_chooses_the_next_way_and_x_keeps_the_same_one() {
    let mut stage = on(&story(), "");
    let status = |stage: &mut Stage| {
        let text = said(&stage.screen(ROOMY.0, 90));
        let at = text.find("x sets it Its ID ").expect("a status to set");
        text[at..].chars().skip(17).take(8).collect::<String>()
    };
    assert_eq!(status(&mut stage), "5a1c09e2");
    stage.press("tab");
    assert_eq!(status(&mut stage), "7e20b6a4");
    // It goes behind the open one once it is closed, and x still moves it.
    for keys in ["x", "x", "x known enter", "x"] {
        stage.press(keys);
        assert_eq!(status(&mut stage), "7e20b6a4");
    }
    stage.press("V");
    assert_eq!(status(&mut stage), "5a1c09e2");
    let mut one = marked(&story(), "notebook", "rust: set the end");
    one.press("tab");
    let screen = one.screen(ROOMY.0, ROOMY.1);
    assert!(screen.contains("no other way to choose"), "{screen}");
}

#[test]
fn what_nobody_can_act_on_is_counted_in_the_last_line_and_l_shows_it() {
    for (project, left_out) in [
        ("fastgate", "fastgate: find why its time varies"),
        // No run of the week ran into the limit.
        ("harbor", "api: lower its time limit"),
    ] {
        let end = format!(">{project} end");
        let screen = on(&story(), &end).screen(ROOMY.0, ROOMY.1);
        let listed = rows(&screen);
        let last = listed.last().expect("rows");
        assert!(last.starts_with("1 more left out. l shows it"), "{screen}");
        // A person marked the hint about api, so it stays even without a measured gain.
        let unknown = listed.iter().filter(|row| row.ends_with("unknown"));
        assert_eq!(
            unknown.count(),
            usize::from(project == "harbor"),
            "{screen}"
        );
        let why = "Left out 1 with no measured gain";
        assert!(said(&screen).contains(why), "{screen}");
        for key in ["l", "enter"] {
            let mut stage = on(&story(), &end);
            stage.press(key);
            let screen = stage.screen(ROOMY.0, ROOMY.1);
            let all = rows(&screen);
            assert_eq!(all.len(), listed.len() + 1, "{screen}");
            let last = all.last().expect("rows");
            assert!(last.starts_with(left_out), "{screen}");
            stage.press("l");
            assert_eq!(rows(&stage.screen(ROOMY.0, ROOMY.1)), listed);
        }
    }
    let mut elsewhere = Stage::new(story());
    elsewhere.press("3 >harbor l");
    let screen = elsewhere.screen(ROOMY.0, ROOMY.1);
    assert!(
        screen.contains("Only Improve leaves something out"),
        "{screen}"
    );
}

#[test]
fn no_row_is_cut_where_the_page_is_wide_or_the_list_stands_over_the_details() {
    for size in (120..=190).step_by(5).map(|wide| (wide, 50)) {
        let mut stage = Stage::new(story());
        stage.styled(size.0, size.1);
        stage.press("8 >fastgate");
        let screen = stage.screen(size.0, size.1);
        for (finding, _) in &told(FASTGATE).worth.first {
            assert!(screen.contains(&finding.title), "{finding:?} {screen}");
        }
    }
    // With one project its column says nothing.
    let screen = super::at(&story(), ">harbor");
    assert!(!screen.contains(" PROJECT"), "{screen}");
}

#[test]
fn the_same_project_filter_goes_to_the_program_and_to_the_stored_ones() {
    let screen = on(&story(), ">harbor l").screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    assert!(rows.iter().any(|row| row.starts_with("api: set the end")));
    assert!(rows.iter().any(|row| row.starts_with("api: slower since")));
    let other = ["fastgate:", "rust:", "queue"];
    let other = |row: &String| other.iter().any(|name| row.contains(name));
    assert!(!rows.iter().any(other), "{screen}");
}

#[test]
fn enter_opens_the_target_on_speed_and_copies_the_path_of_a_folder() {
    let mut stage = marked(&story(), "harbor", "api: set the end");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Speed);
    let mut stage = marked(&story(), "harbor", "delete its builds");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Improve);
    let did = format!("{:?}", stage.did);
    assert!(did.contains("/home/dev/projects/harbor/.worktrees/slot-4"));
    assert!(
        !did.contains("rm "),
        "a path, not a command that deletes it"
    );
}

#[test]
fn a_command_is_copied_with_the_folder_it_must_run_in() {
    let copied = |project: &str, what: &str| {
        let mut stage = marked(&story(), project, what);
        stage.press("c");
        format!("{:?}", stage.did)
    };
    let harbor = copied("harbor", "api: find why its time varies");
    assert!(harbor.contains("cd /home/dev/projects/harbor/"), "{harbor}");
    let command = "&& fastgate times --slowest 20 -- api";
    assert!(harbor.contains(command), "{harbor}");
    // The folder in view is already fastgate's.
    let here = copied("fastgate", "fastgate: set the end");
    assert!(!here.contains("cd /home"), "{here}");
}

#[test]
fn the_danger_of_a_deletion_stands_with_it() {
    let screen = marked(&story(), "harbor", "delete its builds").screen(ROOMY.0, ROOMY.1);
    let says = "Careful Delete only the folders named target in it, not the worktree.";
    assert!(said(&screen).contains(says), "{screen}");
}

#[test]
fn a_folder_that_is_small_or_in_use_is_not_offered() {
    let unused = |doc: &Status| super::at(doc, ">harbor").contains("delete its builds");
    assert!(unused(&story()));
    let mut small = story();
    if let Part::Read(analytics) = &mut small.analytics
        && let Part::Read(builds) = &mut analytics.builds
    {
        let folders = builds.worktrees.iter_mut();
        folders.for_each(|folder| folder.bytes = Some(900_000_000));
    }
    assert!(!unused(&small));
    let mut doc = story();
    let mut run = commands(&mut doc).runs[0].clone();
    run.project = HARBOR.into();
    run.worktree = "/home/dev/projects/harbor/.worktrees/slot-4".into();
    commands(&mut doc).runs.push(run);
    assert!(!unused(&doc));
}

#[test]
fn a_change_that_wins_nothing_says_so_and_stands_after_all_that_win_something() {
    // `web` ends before `api` in every run.
    const KEY: &str = "FG6911:test:web:";
    let mut doc = story();
    for of in &mut super::stored(&mut doc).projects {
        let mut first = of.tracked[0].clone();
        if of.project == HARBOR {
            first.key = KEY.into();
            first.status = "not-started".into();
            of.tracked.push(first);
        }
    }
    let mut stage = Stage::new(doc);
    stage.analyses.follows = Some(KEY);
    stage.styled(ROOMY.0, ROOMY.1);
    stage.press("8 >harbor l end");
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let rows = rows(&screen);
    let last = rows.last().expect("rows");
    let says = "web: review its slowest cases";
    assert!(
        last.starts_with(says) && last.ends_with("nothing"),
        "{screen}"
    );
    let says = "Time nothing: no run of the last 7 days waited for its check alone";
    assert!(said(&screen).contains(says), "{screen}");
}

fn miss(target: &str, name: &str, ms: u64) -> fastgate_analyze::MissAdvice {
    fastgate_analyze::MissAdvice {
        code: "FG6925",
        project: HARBOR.into(),
        kind: "test".into(),
        target: target.into(),
        input: "environment".into(),
        first_name: Some(name.into()),
        misses: 2,
        check_ms: ms,
        group_checks: if name == "PATH" { 2 } else { 1 },
        group_misses: if name == "PATH" { 4 } else { 2 },
        group_check_ms: if name == "PATH" { 48_000 } else { ms },
        message: "Detailed counter notes".into(),
        next: ["fastgate", "analyze", "reuse"].map(str::to_owned).to_vec(),
    }
}

fn comparison(answer: Box<Improved>, code: &str) -> (String, String) {
    let mut stage = Stage::new(story());
    stage.slow_analysis = true;
    stage.styled(ROOMY.0, ROOMY.1);
    stage.press("8 >harbor");
    stage.send(crate::app::Msg::Analysed {
        ask: Ask::Improve {
            project: Some(HARBOR.into()),
        },
        read: Ok(Answer::Improved(answer)),
    });
    let screen = stage.screen(ROOMY.0, ROOMY.1);
    let lines = rows(&screen);
    let at = lines
        .iter()
        .position(|s| s.contains(code))
        .unwrap_or_else(|| panic!("{screen}"));
    assert_eq!(lines.iter().filter(|s| s.contains(code)).count(), 1);
    stage.press("home");
    for _ in 0..at {
        stage.press("down");
    }
    (lines[at].clone(), said(&stage.screen(ROOMY.0, ROOMY.1)))
}

#[test]
fn a_cache_comparison_shows_the_amount_action_and_command_without_the_long_report() {
    let mut answer = told(HARBOR);
    answer.misses = vec![
        miss("api", "PATH", 25_000),
        miss("web", "PATH", 23_000),
        miss("tiny", "HOME", 247),
    ];
    let (title, shown) = comparison(answer, "FG6925");
    assert!(title.ends_with("48s"), "{title}");
    assert!(
        shown.contains("Check which shell") && shown.contains("fastgate analyze reuse"),
        "{shown}"
    );
    assert!(shown.contains("api, web"), "{shown}");
    assert!(!shown.contains("Detailed counter notes"));
}

#[test]
fn builds_that_use_no_ram_stand_with_what_they_wrote_why_and_the_command() {
    let mut answer = told(HARBOR);
    answer.ram = vec![fastgate_analyze::RamAdvice {
        code: "FG6928",
        project: HARBOR.into(),
        runs: 5,
        first_ms: 0,
        written_bytes: 15 << 30,
        reason: Some("a recorded reason".into()),
        config: None,
        may_save_bytes: None,
        message: "The long form".into(),
        next: ["fastgate", "explain", "FG6928"]
            .map(str::to_owned)
            .to_vec(),
        title: "Rust builds skipped the RAM cache".into(),
        action: "Take `target-dir` out".into(),
    }];
    let (title, shown) = comparison(answer, "FG6928");
    assert!(title.ends_with("15.0 GiB"), "{title}");
    for said in [
        "Take `target-dir` out",
        "Builds Rust",
        "fastgate explain FG6928",
    ] {
        assert!(shown.contains(said), "{said}: {shown}");
    }
    assert!(!shown.contains("The long form"), "{shown}");
}

fn writes(outcome: &str) -> fastgate_analyze::WriteAdvice {
    fastgate_analyze::WriteAdvice {
        code: "FG6923",
        project: HARBOR.into(),
        target: "api".into(),
        outcome: outcome.into(),
        counter: "io.stat".into(),
        measured: 3,
        unknown: 0,
        written_bytes: 1_200_000_000,
        baseline_bytes: 400_000_000,
        median_bytes: 400_000_000,
        potential_bytes: 0,
        pass_median_bytes: (outcome == "failed").then_some(400_000_000),
        message: String::new(),
        next: ["fastgate", "analyze", "time"].map(str::to_owned).to_vec(),
    }
}

#[test]
fn both_write_outcomes_share_one_row_with_separate_details() {
    let mut answer = told(HARBOR);
    answer.writes = vec![writes("passed"), writes("failed")];
    let (title, shown) = comparison(answer, "FG6923");
    assert!(title.contains("green runs"), "{title}");
    assert!(shown.contains("red runs wrote"), "{shown}");
    assert!(shown.contains("failure dumps"), "{shown}");
}
