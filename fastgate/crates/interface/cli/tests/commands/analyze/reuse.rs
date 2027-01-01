//! `fastgate analyze reuse` as a person runs it. The numbers are tested in `fastgate-analyze`.

use super::{analyze, project, run, same_project};
use crate::common::{Sample, code, stdout};
use fastgate_analytics::commands::{Command, Reused, UnitCost, WhyRan};
use std::time::Duration;

fn because(mut run: Command, why: WhyRan) -> Command {
    run.targets[0].why_ran = Some(why);
    run
}

/// A gate whose lint ran for one unit and answered from a pass for the other.
fn gate(mut run: Command) -> Command {
    run.command = "gate".into();
    run.uncommitted = Some(0);
    let unit = |name: &str, reused| UnitCost {
        step: "lint".into(),
        unit: name.into(),
        status: "passed".into(),
        reused,
        time: (!reused).then_some(Duration::from_secs(4)),
        why_ran: (!reused).then(|| WhyRan::new(WhyRan::FIRST)),
    };
    run.units = vec![unit("py", false), unit("web", true)];
    run
}

/// Two runs for a changed variable, one with chosen cases, one of an older fastgate and one that
/// reused its pass.
fn kept(sample: &Sample) {
    let (project, root) = (project(sample), sample.dir.path().display().to_string());
    let made = |id: &str, minutes| run(&project, &root, id, minutes);
    let changed = || WhyRan {
        why: WhyRan::CHANGED.into(),
        changed: vec!["environment".into()],
        name: Some("PATH".into()),
    };
    let mut chose = made("cccc00000003", 7);
    chose.filter = Some("login".into());
    let mut reusing = made("eeee00000005", 5);
    reusing.targets.clear();
    reusing.reused = vec![Reused {
        target: "t".into(),
        origin: "1-1-aaaa00000001".into(),
        saved: None,
        saved_bytes: None,
    }];
    sample.keep(&[
        because(made("aaaa00000001", 9), changed()),
        because(made("bbbb00000002", 8), changed()),
        chose,
        made("dddd00000004", 6),
        reusing,
    ]);
}

#[test]
fn the_reasons_are_the_same_from_a_store_and_from_its_export() {
    let sample = Sample::new();
    kept(&sample);
    let mut here = analyze(&sample, &["reuse"]);
    let reuse = &here["reuse"];
    let counts = ["/reused", "/ran/times", "/chosen/runs", "/chosen/unstated"];
    let counts = counts.map(|at| reuse.pointer(at).and_then(serde_json::Value::as_u64));
    assert_eq!(counts, [1, 4, 1, 1].map(Some), "{reuse}");
    let first = &reuse["reasons"][0];
    assert_eq!(
        (&first["why"], &first["times"]),
        (&"changed".into(), &2.into())
    );
    assert_eq!(first["names"][0]["name"], "PATH");

    let text = stdout(&sample.run(&["analyze", "reuse"]));
    for said in [
        "An earlier pass answered 1 time for a test group or a unit of a gate",
        "changed: environment",
        "PATH (2)",
        "the command chose some of the cases",
        "unknown ",
        "1 run took",
        "1 of them do not say in what state they ran",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let whole = stdout(&sample.run(&["analyze", "reuse", "--full"]));
    assert!(!whole.contains("chose some"), "{whole}");
    let none = stdout(&sample.run(&["analyze", "reuse", "--target", "none"]));
    assert!(none.contains("No test group ran in them"), "{none}");

    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let mut there = analyze(
        &sample,
        &["reuse", "--from", export["path"].as_str().expect("a path")],
    );
    let (mut here, mut there) = (here["reuse"].take(), there["reuse"].take());
    same_project(&mut here);
    same_project(&mut there);
    assert_eq!(here, there);
}

#[test]
fn a_run_whose_report_is_gone_still_says_why_its_target_ran() {
    let sample = Sample::new();
    kept(&sample);
    let text = stdout(&sample.run(&["analyze", "run", "aaaa00000001"]));
    let said = "Why they ran again\n  t: changed: environment (first PATH)\n";
    assert!(text.contains(said), "{text}");
    let doc = analyze(&sample, &["run", "aaaa00000001"]);
    let why = &doc["run"]["targets"][0]["why_ran"];
    assert_eq!(why["changed"][0], "environment", "{doc}");
    let older = analyze(&sample, &["run", "dddd00000004"]);
    assert!(older["run"]["targets"][0]["why_ran"].is_null(), "{older}");
}

#[test]
fn a_gate_says_which_of_its_units_ran_and_what_held_it_up() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let mut before = run("other-1", "/code/other", "aaaa00000001", 9);
    before.whole = Duration::from_secs(150);
    let mut waited = gate(run(&project, &root, "bbbb00000002", 8));
    waited.started_ms = before.started_ms + 60_000;
    sample.keep(&[before, waited]);
    let doc = analyze(&sample, &["run", "bbbb00000002"]);
    let run = &doc["run"];
    let behind = &run["behind"];
    assert_eq!(behind["in_all"], 1, "{doc}");
    assert_eq!(behind["runs"][0]["run"]["short_id"], "aaaa00000001");
    assert_eq!(behind["runs"][0]["together_ms"], 3_000, "{doc}");
    let units: Vec<_> = (run["units"].as_array().expect("units").iter())
        .map(|u| {
            (
                u["unit"].as_str(),
                u["reused"].as_bool(),
                u["time_ms"].as_u64(),
            )
        })
        .collect();
    let known = [
        (Some("py"), Some(false), Some(4_000)),
        (Some("web"), Some(true), None),
    ];
    assert_eq!(units, known, "{doc}");
    let text = stdout(&sample.run(&["analyze", "run", "bbbb00000002"]));
    for said in [
        "  no uncommitted file\n",
        "Who had been granted threads while it waited, 1 run of 1",
        "The units of its other rungs",
        "reused, the time of its pass",
        "  py: the first run in this checkout\n",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let reuse = analyze(&sample, &["reuse"]);
    let rows = reuse["reuse"]["targets"].as_array().expect("rows");
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| (&row["kind"], &row["target"]))
        .collect();
    assert!(kinds.contains(&(&"lint".into(), &"web".into())), "{reuse}");

    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let from = export["path"].as_str().expect("a path");
    let there = analyze(&sample, &["run", "bbbb00000002", "--from", from]);
    assert_eq!(there["run"]["units"], run["units"], "{there}");
    assert_eq!(there["run"]["about"]["uncommitted"], 0, "{there}");
}
