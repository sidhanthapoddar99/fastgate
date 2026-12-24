//! `fastgate analyze compare` and `fastgate analyze trend` as a person runs them. The rule and the
//! numbers are tested in `fastgate-analyze`.

use super::{analyze, failed, project, run, same_project, secs};
use crate::common::{Sample, code, stderr, stdout};
use fastgate_analytics::commands::{Command, Waits};
use serde_json::{Value, json};
use std::time::Duration;

const DAY: i64 = 24 * 60;

/// Five runs of `t` so many days ago, whose target took so long with two threads busy.
fn five(project: &str, worktree: &str, days: i64, time: u64) -> Vec<Command> {
    let made = |nth: i64| {
        let id = format!("{days:04}{time:04}000{nth}");
        let mut run = run(project, worktree, &id, days * DAY + nth);
        run.targets[0].wall = secs(time);
        run.targets[0].cpu = Ok(fastgate_analytics::commands::Busy {
            cpu: secs(2 * time),
            waiting: None,
        });
        run.whole = secs(time + 6);
        run
    };
    (0..5).map(made).collect()
}

/// A store in which `t` took 40 s with 0.7.0, ten days ago, and 20 s with 0.7.1 since two days ago.
/// Only 0.7.1 says what it waited for others.
fn got_faster(sample: &Sample) -> String {
    let (project, root) = (project(sample), sample.dir.path().display().to_string());
    let mut runs = five(&project, &root, 10, 40);
    for run in &mut runs {
        run.targets[0].waits = Waits::default();
    }
    let mut later = five(&project, &root, 2, 20);
    later.push(failed(run(&project, &root, "eeee00000009", DAY), "login"));
    for run in &mut later {
        run.fastgate = "0.7.1".into();
    }
    runs.extend(later);
    sample.keep(&runs);
    project
}

fn verdicts(doc: &Value, table: &str) -> [Value; 3] {
    ["time_ms", "core_ms", "threads_used"]
        .map(|number| doc["comparison"][table]["pairs"][0][number]["verdict"].clone())
}

#[test]
fn two_periods_and_two_versions_give_one_answer_from_a_store_and_from_its_export() {
    let sample = Sample::new();
    got_faster(&sample);
    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let zip = export["path"].as_str().expect("a path");
    // An export's period counts back from its last run, a day ago.
    let asked: [&[&str]; 3] = [
        &["compare", "--fastgate", "0.7.0", "v0.7.1"],
        &["compare", "--since", "5d", "--before", "20d"],
        &["trend", "t"],
    ];
    for words in asked {
        let mut here = analyze(&sample, words);
        let mut there = analyze(&sample, &[words, &["--from", zip]].concat());
        for part in ["comparison", "trends"] {
            let (mut here, mut there) = (here[part].take(), there[part].take());
            same_project(&mut here);
            same_project(&mut there);
            assert_eq!(here, there, "{words:?}");
        }
    }
    let doc = analyze(&sample, asked[0]);
    for table in ["targets", "commands"] {
        let [time, core, threads] = verdicts(&doc, table);
        assert_eq!((time, core), (json!("less"), json!("less")), "{table}");
        // Nothing around the target changed, so the whole run used fewer threads and it did not.
        if table == "targets" {
            assert_eq!(threads, "no_clear_difference");
        }
        assert_eq!(doc["comparison"][table]["after"]["not_green"], 1);
    }
    assert_eq!(doc["comparison"]["targets"]["clear_time_ms"], -100_000.0);
    assert_eq!(doc["after"]["read"]["runs"], 6);
    assert_eq!(doc["filter"]["fastgate"], Value::Null);
    let text = stdout(&sample.run(&[&["analyze"], asked[0]].concat()));
    for said in [
        "after: 6 runs of fastgate 0.7.1",
        "50% less",
        "at least 5 runs",
        "  time          1 faster, 0 slower, 0 no clear difference; 1 of the clear ones can be a wait",
        "50% less, can be a wait",
        "not compared of 6 after: 1 not green",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
}

#[test]
fn a_period_is_held_against_the_one_before_it_as_long_as_it_is_unless_one_is_named() {
    let sample = Sample::new();
    got_faster(&sample);
    let runs = |words: &[&str]| {
        let doc = analyze(&sample, &[&["compare"], words].concat());
        let period = |side: &str| doc[side]["period"].clone();
        assert_eq!(period("before")["until_ms"], period("after")["since_ms"]);
        ["before", "after"].map(|side| doc[side]["read"]["runs"].as_u64().expect("a count"))
    };
    assert_eq!(runs(&[]), [5, 6], "seven days and the seven before them");
    assert_eq!(runs(&["--since", "4d"]), [0, 6]);
    assert_eq!(runs(&["--since", "4d", "--before", "2w"]), [5, 6]);
    assert_eq!(runs(&["--since", "0.7.1", "--before", "0.7.0"]), [5, 6]);
    assert_eq!(
        runs(&["--since", "4d", "--until", "36h", "--before", "3d"]),
        [0, 5]
    );
    let text = stdout(&sample.run(&["analyze", "compare", "--since", "4d"]));
    assert!(text.contains("One side has no runs"), "{text}");
}

#[test]
fn two_runs_stand_side_by_side_with_the_usual_spread_of_those_like_them() {
    let sample = Sample::new();
    let project = got_faster(&sample);
    let mut other = run(&project, "/elsewhere", "ffff00000001", 3);
    other.whole = Duration::from_secs(90);
    other.targets[0].wall = secs(80);
    sample.keep(&[other]);
    let doc = analyze(&sample, &["compare", "000200200001", "ffff00"]);
    let runs = &doc["runs"];
    assert_eq!(runs["unlike"], json!([]));
    // The nine others took 20 or 40 s, and these two are 60 s apart.
    let time = &runs["targets"][0]["time_ms"];
    assert_eq!(
        (&time["before"], &time["after"]),
        (&json!(20_000.0), &json!(80_000.0))
    );
    assert_eq!(
        (&time["usual"]["runs"], &time["verdict"]),
        (&json!(9), &json!("more"))
    );
    assert_eq!(
        runs["run"]["time_ms"]["after"], 87_000.0,
        "without 3 s in line"
    );
    let near = analyze(&sample, &["compare", "000200200001", "001000400001"]);
    let near = &near["runs"]["targets"][0]["time_ms"];
    assert_eq!(near["verdict"], "no_clear_difference");
    let text = stdout(&sample.run(&["analyze", "compare", "000200200001", "eeee00"]));
    assert!(text.contains("They are not alike"), "{text}");
    assert!(text.contains("not both were green"), "{text}");
}

#[test]
fn the_trend_names_the_day_and_the_version_of_a_change() {
    let sample = Sample::new();
    got_faster(&sample);
    let doc = analyze(&sample, &["trend", "t"]);
    let trend = &doc["trends"][0];
    assert_eq!(
        (&trend["runs"], &trend["left_out"]),
        (&json!(10), &json!(1))
    );
    let turn = &trend["time_turns"][0];
    assert_eq!(turn["versions"], json!(["0.7.1"]));
    assert_eq!(turn["change"]["by"], -0.5);
    // The runs of one side can lie on both sides of midnight.
    let days = trend["days"].as_array().expect("days");
    assert!(
        days.iter().any(|day| day["day"] == turn["day"]),
        "{trend:#}"
    );
    assert_eq!(trend["threads_turns"], json!([]));
    let text = stdout(&sample.run(&["analyze", "trend", "t"]));
    for said in [
        "on 50% less, can be a wait: 40s",
        "5 of the 10 runs do not say what the target waited for others",
        "fastgate records that since 0.7.1",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let waited = |version: usize| &trend["versions"][version]["waited_ms"];
    assert_eq!(waited(0)["unknown"], 5, "0.7.0 did not record it");
    assert_eq!(
        (&waited(1)["runs"], &waited(1)["middle"]),
        (&json!(5), &json!(0.0))
    );
    let none = analyze(&sample, &["trend", "no-such-target"]);
    assert_eq!(
        (&none["trends"], &none["read"]["runs"]),
        (&json!([]), &json!(0))
    );
    let text = stdout(&sample.run(&["analyze", "trend", "no-such-target"]));
    assert!(text.contains("The target did not run in them."), "{text}");
}

#[test]
fn what_cannot_be_compared_is_refused_with_the_reason() {
    let sample = Sample::new();
    got_faster(&sample);
    let refused: [(&[&str], &str); 5] = [
        (&["000200200001"], "2 values required"),
        (
            &["000200200001", "0123456789ab"],
            "no kept run has the ID 0123456789ab",
        ),
        (
            &["--fastgate", "0.7.0", "0.1.0"],
            "no kept run was made by fastgate 0.1.0",
        ),
        (
            &["--since", "3d", "--before", "0.7.1"],
            "holds no time before --since",
        ),
        (
            &["--fastgate", "0.7.0", "0.7.1", "--before", "7d"],
            "cannot be used with",
        ),
    ];
    for (words, said) in refused {
        let out = sample.run(&[&["analyze", "compare"], words].concat());
        assert_eq!(code(&out), 2, "{words:?}: {}", stdout(&out));
        assert!(stderr(&out).contains(said), "{words:?}: {}", stderr(&out));
    }
}
