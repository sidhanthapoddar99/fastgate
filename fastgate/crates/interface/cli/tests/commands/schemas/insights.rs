use super::{bundled, check, validator};
use crate::common::{Sample, code, write};
use fastgate_analytics::insights::{self, track};
use fastgate_analytics::timings::open_reader;
use fastgate_store::{Area, Home, Located, ProjectId, Source};
use serde_json::{Value, json};
use std::fs;

#[test]
fn machine_status_reports_saved_insights_without_changing_them() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../data/status/tests/fixtures/status.json"
    )))
    .unwrap();
    let project = &fixture["insights"]["projects"][0];
    let id = ProjectId::explicit(project["project"].as_str().unwrap()).unwrap();
    let sample = Sample::new();
    let dir = Area::Runs
        .path(&sample.home.path().join("fastgate"))
        .join(id.folder_name())
        .join("insights");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v2.json");
    let stored = json!({
        "project": project["project"],
        "snapshot": {
            "read_at_ms": project["read_at_ms"],
            "suggestions": project["suggestions"],
            "new_or_worse": []
        },
        "observations": {"gates": [], "native_units": [], "memory": []}
    })
    .to_string();
    fs::write(&path, &stored).unwrap();

    let (doc, output) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&output), 0);
    let projects = &doc["status"]["insights"]["projects"];
    assert_eq!(projects, &json!([project]));
    assert_eq!(fs::read_to_string(path).unwrap(), stored);
    check(&validator(&bundled("status.json")), &doc, "saved insights");
}

#[test]
fn suggestions_are_worked_out_when_somebody_asks_and_never_for_a_runs_document() {
    if crate::common::guard_off() {
        return;
    }
    let sample = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: [noise.txt]\ncustom:\n  \
         unit: { type: test, run: [/bin/cat, noise.txt], reads: [] }\n",
    )]);
    let settings = "reserve: { disk-floor: 0KiB }\nshow-insights: false\n";
    write(sample.home.path(), "fastgate/fastgate.yaml", settings);
    write(
        sample.dir.path(),
        "noise.txt",
        &"output from the test\n".repeat(60_000),
    );
    let (doc, out) = sample.json(&["run", "api.unit"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(doc.get("cache").is_none(), "{doc}");
    assert!(doc.get("insights").is_none(), "{doc}");

    // The view works them out for itself and keeps nothing.
    let suggested = |sample: &Sample| {
        let (status, out) = sample.json(&["status", "--machine"]);
        assert_eq!(code(&out), 0);
        status["status"]["insights"]["projects"][0].clone()
    };
    let viewed = suggested(&sample);
    assert_eq!(viewed["suggestions"][0]["code"], "FG6916", "{viewed}");
    assert_eq!(viewed["tracked"][0]["seen"], 1, "{viewed}");
    let (first, _) = sample.json(&["improve"]);
    assert_eq!(first["tracked"][0]["seen"], 1, "{first}");
    assert_eq!(suggested(&sample), viewed, "both looked at the same run");

    // Every reader names the runs that showed it, and the version of fastgate they ran.
    // Reusing the first pass would produce no new output to measure.
    let (gate, out) = sample.json(&["run", "--only", "tests", "--no-cache"]);
    assert_eq!(code(&out), 0, "{gate}");
    assert!(gate.get("insights").is_none(), "{gate}");
    let (improve, _) = sample.json(&["improve"]);
    check(&validator(&bundled("improve.json")), &improve, "followed");
    let (status, _) = sample.json(&["status", "--machine"]);
    let version = &status["status"]["fastgate"];
    let by = |doc: &Value| json!({"fastgate": version, "short_id": doc["short_id"]});
    let project = &status["status"]["insights"]["projects"][0];
    for tracked in [&improve["tracked"][0], &project["tracked"][0]] {
        assert_eq!(tracked["first"], by(&doc), "{tracked}");
        assert_eq!(tracked["last"], by(&gate), "{tracked}");
    }
}

fn home_of(sample: &Sample) -> Home {
    let located = Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    };
    Home::open(&located).unwrap()
}

/// A look at the recorded runs forgets an entry that nobody saw or set for three months.
fn minutes_ago(minutes: u64) -> u64 {
    fastgate_base::time::now_ms() - minutes * 60_000
}

/// The id of the one suggestion `tracked_sample` stores, which the `improve set` example names.
pub(super) const SPLIT_ID: &str = "e9e8e150";

/// A project whose stored snapshot follows one FG6918 suggestion, seen by three looks. The last one
/// was now, so no run of a test is newer.
pub(super) fn tracked_sample() -> (Sample, String) {
    let sample = Sample::new();
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["tracked"], json!([]), "{doc}");
    let project = doc["project"].as_str().expect("the project").to_owned();
    let home = home_of(&sample);
    let dir = Area::Runs
        .path(&sample.home.path().join("fastgate"))
        .join(ProjectId::explicit(&project).unwrap().folder_name())
        .join("insights");
    fs::create_dir_all(&dir).unwrap();
    let split = json!({
        "code": "FG6918", "target": "cli-tests", "kind": "test", "subject": null,
        "evidence": {"groups": 4},
        "message": "Split cli-tests into smaller targets by its test groups. It is long.",
        "next": ["fastgate", "plan", "--json"], "strength": 90000
    });
    let stored = json!({
        "project": project,
        "snapshot": {
            "read_at_ms": fastgate_base::time::now_ms(),
            "suggestions": [split],
            "new_or_worse": []
        },
        "observations": {"gates": [], "native_units": [], "memory": []}
    });
    fs::write(dir.join("v2.json"), stored.to_string()).unwrap();
    // The row three looks would have left in the store.
    fastgate_analytics::Store::open(&home)
        .unwrap()
        .batch(|tx| {
            tx.execute(
                "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status)
                 VALUES (?1, 'FG6918:test:cli-tests:', 1, ?2, 3, 0, 'not-started')",
                (&project, minutes_ago(9)),
            )
        })
        .unwrap();
    (sample, project)
}

#[test]
fn a_person_sets_a_suggestions_status_and_every_reader_sees_it() {
    let (sample, project) = tracked_sample();
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["tracked"][0]["id"], SPLIT_ID);
    assert_eq!(doc["tracked"][0]["seen"], 3);
    let shown = crate::common::stdout(&sample.run(&["improve"]));
    // No run says what it can win.
    let says = "left out: 1 with no measured gain. `fastgate improve --all` lists them\n";
    assert!(shown.contains(says) && !shown.contains(SPLIT_ID), "{shown}");
    let shown = crate::common::stdout(&sample.run(&["improve", "--all"]));
    // Written before fastgate kept which run found it.
    let lines = format!(
        " unknown  cli-tests: split it into smaller checks
          {SPLIT_ID}  not-started    split it into smaller checks
                    seen 3 times, first by an unknown run, last by an unknown run
                    see more: fastgate plan --json\n"
    );
    assert!(shown.contains(&lines), "{shown}");

    let (doc, out) = sample.json(&["improve", "set", SPLIT_ID, "in-progress"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["set"]["status"], "in-progress");
    let (doc, _) = sample.json(&["status", "--machine"]);
    let projects = doc["status"]["insights"]["projects"]
        .as_array()
        .expect("projects");
    let ours = projects
        .iter()
        .find(|p| p["project"] == project.as_str())
        .expect("ours");
    assert_eq!(ours["tracked"][0]["status"], "in-progress", "{ours}");
    check(
        &validator(&bundled("status.json")),
        &doc,
        "tracked suggestions",
    );

    let (doc, out) = sample.json(&["improve", "set", "00000000", "fixed"]);
    assert_eq!(code(&out), 2, "{doc}");
    assert!(
        doc.to_string()
            .contains("no entry of this project has the id"),
        "{doc}"
    );
}

/// Leaves a suggestion that this fastgate does not make beside the split, in both places where
/// another version kept it.
fn keep_one_no_longer_made(home: &Home, project: &ProjectId) -> &'static str {
    let file = Area::Runs
        .path(home.root())
        .join(project.folder_name())
        .join("insights/v2.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let snapshot = &mut saved["snapshot"];
    let old = json!({
        "code": "FG6914", "target": "cli-tests", "kind": "test", "subject": null,
        "evidence": {"recent_median_ms": 6000, "older_median_ms": 4000},
        "message": "Investigate the slowdown", "next": ["fastgate", "times", "cli-tests"], "strength": 5000
    });
    let both = json!([old, snapshot["suggestions"][0]]);
    snapshot["suggestions"] = both.clone();
    snapshot["new_or_worse"] = both;
    fs::write(file, saved.to_string()).unwrap();

    let key = "FG6914:test:cli-tests:";
    fastgate_analytics::Store::open(home)
        .unwrap()
        .batch(|tx| {
            tx.execute(
                "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status)
                 VALUES (?1, ?2, 1, 5, 3, 0, 'in-progress')",
                [project.as_str(), key],
            )
        })
        .unwrap();
    key
}

fn only_the_split_is_visible(sample: &Sample, id: &str) {
    let (doc, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{doc}");
    let page = &doc["status"]["insights"]["projects"][0];
    assert_eq!(page["suggestions"].as_array().unwrap().len(), 1);
    assert_eq!(page["suggestions"][0]["code"], "FG6918");
    assert_eq!(page["tracked"].as_array().unwrap().len(), 1);
    assert_eq!(page["tracked"][0]["id"], SPLIT_ID);
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["tracked"].as_array().unwrap().len(), 1);
    assert_eq!(doc["changes"].as_array().unwrap().len(), 1);
    assert_eq!(doc["tracked"][0]["id"], SPLIT_ID);
    let shown = crate::common::stdout(&sample.run(&["improve", "--all"]));
    assert!(shown.contains(SPLIT_ID) && !shown.contains(id), "{shown}");
    assert!(
        shown.contains("left out: 1 with no measured gain"),
        "{shown}"
    );
}

#[test]
fn a_suggestion_that_this_fastgate_does_not_make_is_absent_and_the_next_write_forgets_it() {
    let (sample, project) = tracked_sample();
    let project = ProjectId::explicit(&project).unwrap();
    let home = home_of(&sample);
    let key = keep_one_no_longer_made(&home, &project);
    let id = track::id(key);
    let kept = insights::read(home.root(), &project).unwrap().unwrap();
    for list in [kept.suggestions, kept.new_or_worse] {
        let codes: Vec<_> = list.iter().map(|found| found.code.as_str()).collect();
        assert_eq!(codes, ["FG6918"]);
    }
    only_the_split_is_visible(&sample, &id);
    let (doc, out) = sample.json(&["improve", "set", &id, "fixed"]);
    assert_eq!(code(&out), 2, "{doc}");
    let why = "no entry of this project has the id";
    assert!(doc.to_string().contains(why), "{doc}");
    let out = sample.run(&["improve", "set", SPLIT_ID, "fixed"]);
    assert_eq!(code(&out), 0);
    let reader = open_reader(&home).unwrap().unwrap();
    let sql = "SELECT count(*) FROM suggestion WHERE key = ?1";
    let left: u32 = (reader.connection().query_row(sql, [key], |row| row.get(0))).unwrap();
    assert_eq!(left, 0);
}

#[test]
fn a_suggestion_says_what_it_can_win_and_the_most_comes_first() {
    let (sample, project) = tracked_sample();
    let mut run = crate::commands::analyze::run(&project, "/code/shop", "aaaa00000001", 9);
    run.targets[0].target = "cli-tests".into();
    sample.keep(&[run]);
    // One about a target that never ran, and seen later.
    let home = home_of(&sample);
    fastgate_analytics::Store::open(&home)
        .unwrap()
        .batch(|tx| {
            tx.execute(
                "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status)
                 VALUES (?1, 'FG6911:test:docs:', 1, ?2, 3, 0, 'not-started')",
                (&project, minutes_ago(5)),
            )
        })
        .unwrap();
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    check(&validator(&bundled("improve.json")), &doc, "with a time");
    let rows = doc["tracked"].as_array().expect("rows");
    let ran = &sample.json(&["analyze"]).0["findings"]["first"][0];
    assert_eq!(ran["rule"], "sets_the_end", "{ran}");
    assert_eq!(rows[0]["id"], SPLIT_ID);
    assert_eq!(rows[0]["time_ms"], ran["time_ms"], "one rule gives both");
    assert_eq!(rows[1]["time_ms"], Value::Null, "{doc}");
    // The finding and the suggestion that answers it are one entry, in the words of `analyze`.
    let changes = doc["changes"].as_array().expect("changes");
    for field in ["title", "message", "time_ms", "sure"] {
        assert_eq!(changes[0][field], ran[field], "{field}");
    }
    assert_eq!(changes[0]["suggestions"], json!([SPLIT_ID]));
    let of_its_own = |id: &Value| {
        let mut others = changes[1..].iter();
        !others.any(|c| {
            c["suggestions"]
                .as_array()
                .is_some_and(|ids| ids.contains(id))
        })
    };
    assert!(of_its_own(&json!(SPLIT_ID)), "one entry has it: {doc}");
    let missed = changes.last().expect("the one about docs");
    assert_eq!(missed["left_out"], "not_found", "{doc}");
    let text = crate::common::stdout(&sample.run(&["improve"]));
    let entry = format!("  {}\n", ran["title"].as_str().expect("a title"));
    assert!(text.contains(&entry), "{text}");
    assert!(text.contains("last 7 days"), "{text}");
    assert!(!text.contains("docs"), "the last look missed it: {text}");
}

#[test]
fn a_suggestion_without_a_time_says_why_and_takes_none_of_another_kind() {
    let (sample, project) = tracked_sample();
    let mut run = crate::commands::analyze::run(&project, "/code/shop", "aaaa00000001", 9);
    run.targets[0].target = "cli-tests".into();
    sample.keep(&[run]);
    let home = home_of(&sample);
    // A lint unit of the same name, a hint about output, and one that is closed.
    let kept = [
        ("FG6910:lint:cli-tests:", "not-started"),
        ("FG6916:test:cli-tests:", "in-progress"),
        ("FG6910:test:cli-tests:", "ignored"),
    ];
    fastgate_analytics::Store::open(&home)
        .unwrap()
        .batch(|tx| {
            for (key, status) in kept {
                tx.execute(
                    "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status)
                     VALUES (?1, ?2, 1, ?4, 3, 0, ?3)",
                    (&project, key, status, minutes_ago(9)),
                )?;
            }
            Ok(())
        })
        .unwrap();
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    check(&validator(&bundled("improve.json")), &doc, "without a time");
    let why = |key: &str| {
        let rows = doc["tracked"].as_array().expect("rows");
        let row = rows.iter().find(|row| row["key"] == key).expect("a row");
        (row["time_ms"].is_null(), row["no_time"].clone())
    };
    assert_eq!(why("FG6918:test:cli-tests:"), (false, Value::Null));
    assert_eq!(why("FG6910:lint:cli-tests:"), (true, json!("unknown")));
    assert_eq!(why("FG6916:test:cli-tests:"), (true, json!("unknown")));
    assert_eq!(why("FG6910:test:cli-tests:"), (true, json!("closed")));
    let text = crate::common::stdout(&sample.run(&["improve", "--all"]));
    let id = track::id("FG6910:test:cli-tests:");
    for said in [
        " unknown  cli-tests: write less output",
        "  in-progress    write less output",
        // An older fastgate kept this one, without a reason.
        &format!("\nignored FG6910  {id}  cli-tests, split the case that it waits for: no reason"),
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
}

/// An entry that somebody ignores keeps its reason in every document, and the files of the project
/// hold it, so the same ID is ignored on every computer.
#[test]
fn an_ignored_entry_is_counted_and_keeps_who_and_why() {
    let (sample, _) = tracked_sample();
    fastgate_base::test_git::git(sample.dir.path(), &["config", "user.name", "Ada"]);
    let (doc, out) = sample.json(&["improve", "set", SPLIT_ID, "ignored"]);
    assert_eq!(code(&out), 2, "{doc}");
    assert!(
        doc.to_string().contains("`ignored` needs a reason"),
        "{doc}"
    );

    let set = ["improve", "set", SPLIT_ID, "ignored", "--reason", "one day"];
    let (doc, out) = sample.json(&set);
    assert_eq!(code(&out), 0, "{doc}");
    check(&validator(&bundled("improve-set.json")), &doc, "ignored");
    for entry in [&doc["set"], &doc["tracked"][0]] {
        assert_eq!(entry["status"], "ignored", "{entry}");
        assert_eq!(entry["ignored"]["reason"], "one day", "{entry}");
        assert_eq!(entry["ignored"]["by"], "Ada", "{entry}");
    }
    let file = fs::read_to_string(sample.dir.path().join(".fastgate/ignored.yaml")).unwrap();
    assert!(
        file.contains(SPLIT_ID) && file.contains("one day"),
        "{file}"
    );
    let text = crate::common::stdout(&sample.run(&["improve", "--all"]));
    let line = format!(
        "ignored FG6918  {SPLIT_ID}  cli-tests, split it into smaller checks: one day (by Ada on "
    );
    assert!(text.contains(&line), "{text}");

    let (doc, _) = sample.json(&["status", "--machine"]);
    check(&validator(&bundled("status.json")), &doc, "ignored");

    let (doc, _) = sample.json(&["improve", "set", SPLIT_ID, "not-started"]);
    assert_eq!(doc["set"]["status"], "not-started", "{doc}");
    assert!(!sample.dir.path().join(".fastgate/ignored.yaml").exists());
}
