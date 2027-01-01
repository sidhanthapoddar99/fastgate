//! The views of many runs as a person runs them: `fastgate analyze time`, `machine` and
//! `failures`. Their numbers are tested in `fastgate-analyze`.

use super::{analyze, failed, held, project, run, same_project};
use crate::common::{Sample, code, stderr, stdout};
use fastgate_analytics::commands::Reused;
use fastgate_base::starter::Starter;
use serde_json::{Value, json};

/// Runs of two worktrees by an agent and a person, three of them red.
fn busy(sample: &Sample) {
    let (project, root) = (project(sample), sample.dir.path().display().to_string());
    let made = |id: &str, minutes| {
        let mut run = run(&project, &root, id, minutes);
        (run.commit, run.saved_ms) = (Some("2".repeat(40)), Some(7));
        run
    };
    let red = |id: &str, minutes| {
        let mut run = failed(made(id, minutes), "login");
        run.targets[0].writes = Err("not measured".into());
        run
    };
    let mut agent = made("dddd00000004", 7);
    agent.started_by = Starter::Agent {
        name: "Codex".into(),
        session: Some("5f0c1d2e-0000-4000-8000-000000000001".into()),
    };
    let elsewhere = run(&project, "/elsewhere/slot-1", "eeee00000005", 6);
    sample.keep(&[
        made("aaaa00000001", 10),
        red("bbbb00000002", 9),
        red("cccc00000003", 8),
        agent,
        elsewhere,
        red("ffff00000006", 5),
    ]);
}

#[test]
fn a_store_and_its_export_have_the_same_numbers_in_every_view() {
    let sample = Sample::new();
    busy(&sample);
    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let zip = export["path"].as_str().expect("a path");
    let same = |words: &[&str], view: &str| {
        let mut here = analyze(&sample, words)[view].take();
        let mut there = analyze(&sample, &[words, &["--from", zip]].concat())[view].take();
        same_project(&mut here);
        same_project(&mut there);
        assert_eq!(here, there, "{words:?}");
        assert!(here.is_object(), "{words:?}");
    };
    // The export hides where the other worktree was, and gives a project a name of its own.
    for by in ["target", "command", "starter", "day", "hour"] {
        same(&["time", "--by", by], "time");
    }
    same(&["machine"], "machine");
    same(&["failures"], "failures");
}

/// One run has no counter of the SSD, and one reused the pass of the others.
#[test]
fn analyze_and_the_machine_status_give_the_same_bytes() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let made = |id: &str, minutes| run(&project, &root, id, minutes);
    let mut blind = made("bbbb00000002", 8);
    blind.targets[0].writes = Err("not measured".into());
    let mut reusing = made("cccc00000003", 7);
    reusing.targets.clear();
    reusing.reused = vec![Reused {
        target: "t".into(),
        origin: "1-1-aaaa00000001".into(),
        saved: None,
        saved_bytes: None,
    }];
    sample.keep(&[made("aaaa00000001", 9), blind, reusing]);
    let told = json!({
        "written_bytes": 4096 + 2 * 8192, "ssd_bytes": 4096, "ram_bytes": 2 * 8192,
        "reused_bytes": 4096 + 8192, "off_ssd_bytes": 3 * 8192 + 4096, "cached": 0.875,
        "unknown": {"ssd": 1, "ram": 0, "reused": 0},
    });
    let summary = analyze(&sample, &["--since", "1h"])["summary"].take();
    assert_eq!(summary["written"], told);
    let (doc, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{doc}");
    let sums = doc["status"]["commands"]["written"].as_array();
    let sums = sums.expect("the sums of the last days");
    let week = sums.iter().find(|sum| sum["project"] == project.as_str());
    let week = week.expect("the project's").as_object().expect("a sum");
    for (name, value) in told.as_object().expect("numbers") {
        assert_eq!(&week[name], value, "{name}");
    }
    let text = stdout(&sample.run(&["analyze", "run", "aaaa00"]));
    let line = "written 12.0 KiB: 4.0 KiB to the SSD, 8.0 KiB to RAM";
    assert!(text.contains(line), "{text}");
}

#[test]
fn the_core_time_that_nobody_measured_is_one_number_of_targets() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let mut lacks = run(&project, &root, "aaaa00000001", 9);
    lacks.targets[0].cpu = Err("not measured".into());
    lacks.targets.push(lacks.targets[0].clone());
    lacks.targets[1].target = "u".into();
    let whole = |id: &str, minutes| run(&project, &root, id, minutes);
    let mut kept = vec![lacks];
    kept.extend([("bbbb00000002", 8), ("cccc00000003", 7)].map(|(id, at)| whole(id, at)));
    sample.keep(&kept);
    let text = stdout(&sample.run(&["analyze"]));
    assert!(
        !text.contains("excludes containers outside the run"),
        "{text}"
    );
    for part in [
        "(2 checks unknown)",
        "of these runs, 2 checks lack their core time",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let read = analyze(&sample, &[])["read"].take();
    let lacking = json!({"stages": 0, "core": 1, "core_targets": 2, "threads": 0});
    assert_eq!(read["lacking"], lacking);
}

/// Two runs with 48 s of processor time in the 27 s past the line. With 4 threads for 9 s and 12 for
/// 18 s the newer one was allowed 252 thread-seconds, which are 9.3 threads on average. The 4 at its
/// start make 108.
fn grown_and_older() -> Sample {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let mut grown = run(&project, &root, "aaaa00000001", 9);
    grown.widths = Some(held(&[(3, 4), (12, 12)]));
    // As one that an older fastgate kept: it says only on how many threads it started.
    let mut older = run(&project, &root, "bbbb00000002", 8);
    older.widths = None;
    sample.keep(&[grown, older]);
    sample
}

#[test]
fn a_run_that_grew_has_one_share_of_its_threads_in_every_view() {
    let sample = grown_and_older();
    let percent = |cost: &Value| (cost["utilisation"].as_f64().unwrap() * 100.0).round() as u64;
    let all = analyze(&sample, &[]);
    assert_eq!(percent(&all["summary"]["cost"]), 19);
    assert_eq!(
        all["summary"]["cost"]["held"],
        json!({"ms": 252_000, "recorded": 1, "unknown": 1})
    );
    assert_eq!(all["read"]["lacking"]["threads"], 1);
    let by_day = analyze(&sample, &["time"])["time"].take();
    assert_eq!(percent(&by_day["cost"]), 19);
    let one = analyze(&sample, &["run", "aaaa00"])["run"].take();
    assert_eq!(percent(&one["cost"]), 19);
    assert_eq!(one["grant"]["threads"], 4);

    let (doc, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{doc}");
    let runs = &doc["status"]["commands"]["runs"];
    let [older, grown] = [&runs[0], &runs[1]];
    assert_eq!(
        grown["allowed_threads"],
        json!({"least": 4, "most": 12, "thread_ms": 252_000})
    );
    assert_eq!(grown["grant_threads"], 4);
    assert_eq!(older.get("allowed_threads"), None, "{older}");
}

#[test]
fn a_run_that_grew_says_its_share_of_its_threads_in_words() {
    let sample = grown_and_older();
    let text = |words: &[&str]| stdout(&sample.run(&[&["analyze"], words].concat()));
    let of_both = [
        "granted threads used 19%",
        "of these runs, 1 do not say how many threads they had",
    ];
    for said in of_both {
        assert!(text(&[]).contains(said), "{said}: {}", text(&[]));
    }
    let said = text(&["run", "aaaa00"]);
    assert!(
        said.contains("threads: 1.8 used on average of 9.3 granted;"),
        "{said}"
    );
    let said = text(&["run", "bbbb00"]);
    for part in [
        "threads: 1.8 used on average of 4 granted at its start;",
        "granted threads used unknown",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    let said = text(&["compare", "aaaa00", "bbbb00"]);
    for part in [
        "granted 9.3 threads, of which 19% was used",
        "granted 4 threads at its start, of which unknown was used",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[test]
fn time_goes_by_day_unless_something_else_is_named() {
    let sample = Sample::new();
    busy(&sample);
    let rows = |by: &str| analyze(&sample, &["time", "--by", by])["time"].take();
    let day = analyze(&sample, &["time"])["time"].take();
    assert_eq!(day["by"], "day");
    assert_eq!(
        day["cost"]["wall"],
        json!({"ms": 180_000, "recorded": 6, "unknown": 0})
    );
    let worktrees = rows("worktree");
    assert_eq!(worktrees["in_all"], 2);
    assert_eq!(worktrees["rows"][0]["runs"], 5);
    assert_eq!(worktrees["rows"][1]["name"], "/elsewhere/slot-1");
    let session = rows("session")["rows"][1].take();
    assert_eq!(session["session"], "5f0c1d2e-0000-4000-8000-000000000001");
    let targets = rows("target");
    assert_eq!(targets["rows"], json!([]));
    assert_eq!(targets["targets"][0]["whole"]["runs"], 3);

    let text = |words: &[&str]| stdout(&sample.run(&[&["analyze", "time"], words].concat()));
    let said = text(&["--by", "starter"]);
    for part in [
        "Where the time went by starter, all 2.",
        // Three of the person's five targets did not record what they wrote.
        "unknown (2 of 5 recorded)",
        "granted threads used",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(text(&["--by", "session"]).contains("Codex 5f0c1d2e "));
    let said = text(&["--by", "target"]);
    for part in ["3 (50%)", "What one run takes", "usual spread"] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[test]
fn machine_says_what_follows_for_the_memory_only_of_enough_runs_that_held_little() {
    let sample = Sample::new();
    busy(&sample);
    let follows = "fastgate could charge such a run less";
    let text = |words: &[&str]| stdout(&sample.run(&[&["analyze", "machine"], words].concat()));
    // Each was granted 1 GiB, and its target held 200 MiB.
    let all = text(&[]);
    assert!(all.contains(follows), "{all}");
    assert!(all.contains("for threads (threads)"), "{all}");
    let few = text(&["--result", "failed"]);
    assert!(!few.contains(follows), "three runs are few: {few}");
    let doc = analyze(&sample, &["machine"]);
    assert_eq!(doc["machine"]["memory"]["rows"][0]["targets"], json!(["t"]));
    assert_eq!(
        doc["machine"]["longest"][0]["reason"],
        "it needs 4 threads and 1 is free"
    );
}

#[test]
fn failures_name_each_cause_once_and_what_was_red_and_green() {
    let sample = Sample::new();
    busy(&sample);
    let found = analyze(&sample, &["failures"])["failures"].take();
    assert_eq!(
        (&found["failed"], &found["causes_in_all"]),
        (&json!(3), &json!(1))
    );
    assert_eq!(found["causes"][0]["runs"], 3);
    assert_eq!(found["causes"][0]["first"]["short_id"], "bbbb00000002");
    assert_eq!(found["both_ways"][0]["red"], 3);
    let text = stdout(&sample.run(&["analyze", "failures"]));
    for part in [
        "3 runs failed",
        "ffff00000006",
        "Red and green in one state, 1 of 1",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let green = stdout(&sample.run(&["analyze", "failures", "--result", "passed"]));
    assert!(green.contains("No run was red in them."), "{green}");
}

#[test]
fn a_word_that_is_another_view_names_it() {
    let sample = Sample::new();
    for (word, view) in [
        ("targets", "fastgate analyze time --by target"),
        ("who", "fastgate analyze time --by starter"),
        ("disk", "fastgate analyze time --by day"),
        ("waits", "fastgate analyze machine"),
        ("cases", "fastgate times"),
    ] {
        let out = sample.run(&["analyze", word, "--since", "7d"]);
        assert_eq!(code(&out), 2, "{word}");
        let said = stderr(&out);
        assert!(said.contains(&format!("`{view}` shows it")), "{said}");
    }
}
