//! `fastgate analyze` as a person runs it: over this machine's store, over an export of it, and
//! over one run. The rules of the numbers are tested in `fastgate-analyze`.

mod change;
mod findings;
mod many;
mod reuse;

use crate::common::{Sample, code, conforms, stderr, stdout, write};
use fastgate_analytics::commands::{Busy, Cases, Cause, Command, Failed, Parts, Phases};
use fastgate_analytics::commands::{Held, Reused, TargetCost, Waits};
use fastgate_base::starter::Starter;
use fastgate_base::widths::{Kind, Width, Widths};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

const MINUTE: i64 = 60_000;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A green run of the target `t`, with every number, that began so many minutes ago.
pub(super) fn run(project: &str, worktree: &str, id: &str, minutes: i64) -> Command {
    let now = i64::try_from(fastgate_base::time::now_ms()).expect("a time");
    let target = TargetCost {
        kind: "test".into(),
        target: "t".into(),
        status: "passed".into(),
        span: Some((secs(4), secs(28))),
        wall: secs(24),
        cases: Some(Cases {
            passed: 7,
            ..Cases::default()
        }),
        writes: Ok((4096, "blocks".into())),
        cpu: Ok(Busy {
            cpu: secs(48),
            waiting: None,
        }),
        phases: Ok(Phases {
            build: Some(secs(6)),
            test: Some(secs(18)),
            lock_wait: Some(secs(0)),
        }),
        placement: None,
        peak_bytes: Some(200 << 20),
        waits: Waits {
            others: Some(secs(0)),
        },
        held: Held::default(),
        why_ran: None,
        ram_bytes: Some(8192),
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        average_bytes: None,
        log: None,
    };
    Command {
        id: format!("1-1-{id}"),
        short_id: Some(id.into()),
        project: project.into(),
        started_ms: now - minutes * MINUTE,
        saved_ms: None,
        uncommitted: None,
        command: "run".into(),
        args: Some(vec!["t".into()]),
        started_by: Starter::Person,
        worktree: worktree.into(),
        commit: Some("2".repeat(40)),
        filter: None,
        fastgate: "0.7.0".into(),
        report: None,
        exit: 0,
        whole: secs(30),
        parts: Ok(Parts {
            waited: secs(3),
            ready: secs(1),
            built: secs(6),
            tested: secs(18),
            finished: secs(2),
        }),
        wait_reason: Some("it needs 4 threads and 1 is free".into()),
        wait_kind: Some("threads".into()),
        edited: None,
        grant_bytes: Some(1 << 30),
        grant_threads: Some(4),
        widths: Some(held(&[(3, 4)])),
        targets: vec![target],
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

/// What a run held that had these numbers of threads, each from this second after its command on.
fn held(threads: &[(u64, u32)]) -> Widths {
    let entry = |(at, &(second, threads)): (usize, &(u64, u32))| Width {
        kind: if at == 0 {
            Kind::Started
        } else {
            Kind::Changed
        },
        at_ms: second * 1000,
        threads,
        memory_bytes: 1 << 30,
        runner_memory_bytes: None,
        service_memory_bytes: None,
        queue_saw: None,
    };
    Widths {
        entries: threads.iter().enumerate().map(entry).collect(),
        ..Widths::default()
    }
}

/// Red for this reason: a case of its own and one more with the same cause.
fn failed(mut run: Command, why: &str) -> Command {
    run.exit = 1;
    run.targets[0].status = "failed".into();
    run.failures.push(Failed {
        cause: Cause {
            target: "t".into(),
            location: Some("tests/t.rs:3:5".into()),
            lines: vec![why.into(), "right is 2".into()],
        },
        case_id: why.into(),
        status: "failed".into(),
        why: None,
        same_cause: 1,
        same_cases: vec!["logout".into()],
        rerun: Some("fastgate run t --case login".into()),
        log: None,
    });
    run
}

/// The ID of the sample's own project.
fn project(sample: &Sample) -> String {
    let (times, out) = sample.json(&["times"]);
    assert_eq!(code(&out), 0, "{times}");
    times["project"].as_str().expect("an ID").to_owned()
}

/// A home that kept a run of the project `shop` with each of two versions of fastgate, and
/// `export.zip` with the same rows in the project's folder.
pub(crate) fn shop_and_its_export() -> Sample {
    let sample = Sample::new();
    let mut older = run("shop", "/code/shop/main", "5b3c8e1d0a42", 9);
    older.fastgate = "0.6.2".into();
    sample.keep(&[older, run("shop", "/code/shop/main", "4f2a9c01d7be", 5)]);
    let mut tables: BTreeMap<String, String> = BTreeMap::new();
    let mut each = |table: &str, row: Value| {
        let rows = tables.entry(table.to_owned()).or_default();
        rows.push_str(&format!("{row}\n"));
        Ok(())
    };
    sample.history().dump(&mut each).expect("its rows");
    let file = std::fs::File::create(sample.dir.path().join("export.zip")).expect("a file");
    let mut zip = zip::ZipWriter::new(file);
    for (table, rows) in tables {
        let plain = zip::write::SimpleFileOptions::default();
        zip.start_file(format!("analytics/{table}.jsonl"), plain)
            .expect("a member");
        zip.write_all(rows.as_bytes()).expect("its rows");
    }
    zip.finish().expect("a zip");
    sample
}

/// The document of `fastgate analyze` with these words, which must be green and fit its schema.
fn analyze(sample: &Sample, words: &[&str]) -> Value {
    let (doc, out) = sample.json(&[&["analyze"], words].concat());
    assert_eq!(code(&out), 0, "{words:?}: {doc} {}", stderr(&out));
    let path: &[&str] = match words.first() {
        Some(&view) if !view.starts_with('-') => &["analyze", view],
        _ => &["analyze"],
    };
    conforms(sample, path, &doc);
    doc
}

/// `value` with each project under one name, because an export gives them plain ones.
fn same_project(value: &mut Value) {
    match value {
        Value::Object(fields) => fields.iter_mut().for_each(|(name, value)| match &**name {
            "project" => *value = "p".into(),
            // The export shows the folder of the project as `.`.
            "worktree" => *value = "w".into(),
            _ => same_project(value),
        }),
        Value::Array(items) => items.iter_mut().for_each(same_project),
        _ => {}
    }
}

#[test]
fn a_store_and_its_export_give_the_same_answer() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let made = |id: &str, minutes| run(&project, &root, id, minutes);
    let mut reusing = made("eeee00000005", 6);
    reusing.targets.clear();
    (reusing.grant_threads, reusing.widths) = (None, None);
    reusing.reused = vec![Reused {
        target: "t".into(),
        origin: "1-1-aaaa00000001".into(),
        saved: None,
        saved_bytes: None,
    }];
    let mut untold = made("ffff00000006", 5);
    untold.parts = Err("the run was stopped".into());
    untold.exit = 130;
    sample.keep(&[
        made("aaaa00000001", 10),
        made("bbbb00000002", 9),
        made("cccc00000003", 8),
        failed(made("dddd00000004", 7), "login"),
        reusing,
        untold,
        failed(failed(made("abab00000007", 4), "logout"), "login"),
        run(&project, "/elsewhere/slot-1", "cdcd00000008", 3),
    ]);
    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let zip = export["path"].as_str().expect("a path");

    let same = |words: &[&str], part: &str| {
        let mut here = analyze(&sample, words)[part].take();
        let mut there = analyze(&sample, &[words, &["--from", zip]].concat())[part].take();
        same_project(&mut here);
        same_project(&mut there);
        assert_eq!(here, there, "{words:?}");
        here
    };
    let summary = same(&["--since", "1h"], "summary");
    assert_eq!(
        summary["cost"]["wall"],
        json!({"ms": 240_000, "recorded": 8, "unknown": 0})
    );
    assert_eq!(summary["targets"][0]["ran"], 7);
    assert_eq!(summary["targets"][0]["reused"], 1);
    same(&["--result", "failed", "--starter", "person"], "summary");
    for id in ["bbbb00000002", "eeee00", "ffff00000006"] {
        same(&["run", id], "run");
    }
    let red = same(&["run", "dddd00000004"], "run");
    assert_eq!(red["failures"][0]["cases"], 2);
    assert_eq!(red["usual"]["runs"], 3);
    assert_eq!(red["later"]["next"]["short_id"], "eeee00000005");
    let red = same(&["run", "abab00000007"], "run");
    let before = |at: usize| red["failures"][at]["earlier_runs"].clone();
    assert_eq!((before(0), before(1)), (json!(0), json!(1)));
    // The export hides where the other worktree was, and two hidden ones could be two.
    let elsewhere = analyze(&sample, &["run", "cdcd00", "--from", zip])["run"].take();
    assert_eq!(elsewhere["about"]["worktree"], Value::Null);
    assert_eq!(elsewhere["later"], Value::Null);
}

#[test]
fn it_reads_the_project_of_the_folder_unless_another_one_is_named() {
    let sample = Sample::new();
    let ours = project(&sample);
    sample.keep(&[
        run(&ours, "/code/ours", "aaaa00000001", 10),
        run(
            "bakery-0123456789ab",
            "/code/bakery/main",
            "bbbb00000002",
            9,
        ),
        run("bakery-0123456789ab", "/code/bakery/fix", "cccc00000003", 8),
    ]);
    let runs = |words: &[&str]| analyze(&sample, words)["read"]["runs"].take();
    assert_eq!(runs(&[]), 1);
    assert_eq!(runs(&["--all-projects"]), 3);
    assert_eq!(runs(&["--project", "bakery"]), 2);
    assert_eq!(runs(&["--project", "bakery", "--in-worktree", "fix"]), 1);
    assert_eq!(runs(&["--all-projects", "--since", "0.7.0"]), 3);
    assert_eq!(runs(&["--all-projects", "--until", "9m"]), 2);
    // One run is found wherever its project is.
    assert_eq!(
        analyze(&sample, &["run", "bbbb00"])["run"]["about"]["run_id"],
        "1-1-bbbb00000002"
    );

    let outside = tempfile::tempdir_in("/dev/shm").expect("a folder without a project");
    let out = sample.run_in(outside.path(), &["analyze", "--json"], &[]);
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(doc["read"]["runs"], 3, "there is no project here");
    for (words, said) in [
        (["--project", "shop"], "bakery-0123456789ab"),
        (
            ["--since", "0.1.0"],
            "no kept run was made by fastgate 0.1.0",
        ),
        (["--until", "8d"], "holds no time"),
    ] {
        let out = sample.run(&[&["analyze"], &words[..]].concat());
        assert_eq!(code(&out), 2, "{words:?}");
        assert!(stderr(&out).contains(said), "{words:?}: {}", stderr(&out));
    }
}

#[test]
fn a_home_that_kept_nothing_has_an_answer_and_no_run() {
    let sample = Sample::new();
    let doc = analyze(&sample, &[]);
    assert_eq!(doc["read"]["runs"], 0);
    assert_eq!(doc["summary"]["cost"]["utilisation"], Value::Null);
    let text = stdout(&sample.run(&["analyze"]));
    assert!(text.contains("Nothing to add up."), "{text}");
    let out = sample.run(&["analyze", "run", "4f2a9c01d7be"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("no kept run has the ID 4f2a9c01d7be"));
}

#[test]
fn a_run_still_on_disk_names_its_report_its_log_and_why_a_target_ran_again() {
    let sample = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: [src/**]\ncustom:\n  words: { type: test, run: ['false'], reads: [] }\n",
    )]);
    write(sample.dir.path(), "src/a.txt", "one");
    let (run, out) = sample.json(&["run", "api.words"]);
    assert_eq!(code(&out), 1, "{run}");
    let id = run["short_id"].as_str().expect("an ID");
    let doc = analyze(&sample, &["run", id]);
    assert_eq!(doc["run"]["about"]["run_id"], run["run_id"]);
    assert_eq!(doc["run"]["about"]["exit"], 1);
    for file in ["report", "log"] {
        let path = doc["kept"][file].as_str().expect(file);
        assert!(Path::new(path).is_file(), "{file}: {path}");
    }
    let again = &doc["kept"]["again"][0];
    assert_eq!(again["target"], "api.words", "{:#}", doc["kept"]);
    let why = run["targets"][0]["cache"]["why"].clone();
    assert_eq!(again["why"], why);
    let text = stdout(&sample.run(&["analyze", "run", id]));
    assert!(text.contains("What failed, 1 cause"), "{text}");
}
