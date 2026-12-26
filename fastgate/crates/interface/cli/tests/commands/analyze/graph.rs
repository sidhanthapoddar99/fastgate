//! `fastgate analyze graph` as a person runs it. The numbers are tested in `fastgate-analyze`, and
//! what a real run keeps of its graph beside the tests of that comparison.

use super::{analyze, project, run, same_project, secs};
use crate::common::{Sample, code, stdout};
use fastgate_analytics::commands::Beside;
use serde_json::json;

fn beside(target: &str, result: &str) -> Beside {
    Beside {
        kind: "test".into(),
        target: target.into(),
        result: result.into(),
        ran: true,
        time: Some(secs(10)),
        core: Some(secs(20)),
        ..Beside::default()
    }
}

/// A run with one green of the graph that was red, and one of a fastgate without a graph.
fn kept(sample: &Sample) {
    let (project, root) = (project(sample), sample.dir.path().display().to_string());
    let made = |id: &str, minutes| run(&project, &root, id, minutes);
    sample.keep(&[made("aaaa00000001", 9)]);
    let wrong = Beside {
        part: Some("one".into()),
        origin: Some("1-1-aaaa00000001".into()),
        ended: Some(Beside::WRONG_GREEN.into()),
        why: Some(format!("another tools; {} changed", "long/".repeat(30))),
        ..beside("api", Beside::ONLY_GRAPH_REUSES)
    };
    let rows = [
        beside("web", Beside::BOTH_RUN),
        Beside {
            why: Some("the run did not ask".into()),
            ..beside("db", Beside::NOT_COMPARED)
        },
        Beside {
            kind: "lint".into(),
            ..beside("ruff", Beside::BOTH_RUN)
        },
        wrong,
    ];
    sample.keep_beside(&made("bbbb00000002", 8), &rows);
}

#[test]
fn a_green_that_was_red_is_told_whole_from_a_store_and_from_its_export() {
    let sample = Sample::new();
    kept(&sample);
    let mut here = analyze(&sample, &["graph", "--top", "1"]);
    let graph = &here["graph"];
    assert_eq!((&graph["runs"], &graph["unstated"]), (&json!(1), &json!(1)));
    let counts = ["both_run", "only_graph_reuses", "not_compared"];
    let counts = counts.map(|of| graph["results"][of]["times"].as_u64());
    assert_eq!(counts, [Some(2), Some(1), Some(1)], "{graph}");
    assert_eq!(graph["red"][0]["run"]["short_id"], "bbbb00000002");
    assert_eq!(graph["red"][0]["origin_short_id"], "aaaa00000001");

    let text = stdout(&sample.run(&["analyze", "graph", "--top", "1"]));
    let whole = format!(
        "the passes saw: another tools; {} changed\n",
        "long/".repeat(30)
    );
    for said in [
        "1 run says how the run graph compared with the kept passes. The run graph decides by default",
        "Not counted here: 1 run without an answer",
        "both run it",
        "4 targets and checks started and took 40s, core time 1m20s",
        "compared: 3 of them, 75% of the time",
        "of those that ran, the graph alone had a green result for 0 that did not end red",
        "and 1 more reason",
        "1 target or check ended red though the graph had a green result for it",
        "test api (one): WRONG GREEN, red over the same files\n",
        "the green of run aaaa00000001, in ",
        &whole,
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }

    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let from = export["path"].as_str().expect("a path");
    let mut there = analyze(&sample, &["graph", "--top", "1", "--from", from]);
    let (mut here, mut there) = (here["graph"].take(), there["graph"].take());
    same_project(&mut here);
    same_project(&mut there);
    assert_eq!(here, there);
}

#[test]
fn an_empty_list_says_on_how_much_it_rests() {
    let said = |result: &str| {
        let sample = Sample::new();
        let (project, root) = (project(&sample), sample.dir.path().display().to_string());
        let rows = ["web", "api"].map(|target| beside(target, result));
        sample.keep_beside(&run(&project, &root, "aaaa00000001", 9), &rows);
        stdout(&sample.run(&["analyze", "graph"]))
    };
    let some = said(Beside::BOTH_RUN);
    let of_two = "Of the 2 targets and checks that started and were compared, none ended red";
    assert!(some.contains(of_two), "{some}");
    let none = said(Beside::NOT_COMPARED);
    assert!(none.contains("Nothing that started was compared"), "{none}");
    assert!(!none.contains("none ended red"), "{none}");
}

#[test]
fn runs_without_a_graph_say_so() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    sample.keep(&[run(&project, &root, "aaaa00000001", 9)]);
    let text = stdout(&sample.run(&["analyze", "graph"]));
    let none = "None of them says how the run graph compared with the kept passes,";
    assert!(text.contains(none), "{text}");
    let doc = analyze(&sample, &["graph"]);
    assert_eq!(doc["graph"]["unstated"], 1, "{doc}");
}
