//! The ID of a run: the same in every document that tells of it, and enough to ask about the run.

use crate::common::{Sample, code, conforms, stderr, stdout};
use serde_json::Value;
use std::path::Path;

/// The ID in this document, which must have the shape every ID has.
fn id_in(doc: &Value) -> String {
    let id = doc["short_id"].as_str().unwrap_or_default().to_owned();
    let hex = id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    assert!(id.len() == 12 && hex, "{doc:#}");
    id
}

/// The kept runs of `fastgate status --machine --json`, the newest first.
fn kept(sample: &Sample) -> Vec<Value> {
    let (mut doc, out) = sample.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0, "{doc}");
    conforms(sample, &["status"], &doc);
    let runs = doc["status"]["commands"]["runs"].take();
    runs.as_array().expect("runs").clone()
}

#[test]
fn a_run_has_one_id_in_every_document_and_why_takes_it() {
    let sample = Sample::new();
    let config = "[target.t]\nrunner = 'command'\ncommand = ['true']\n";
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).expect("config");
    let (first, out) = sample.json(&["run", "t", "--no-cache"]);
    assert_eq!(code(&out), 0, "{first}");
    conforms(&sample, &["run"], &first);
    let id = id_in(&first);
    let (second, _) = sample.json(&["run", "t", "--no-cache"]);
    assert_ne!(id, id_in(&second), "the same command again is another run");
    let runs = kept(&sample);
    assert_eq!(runs[0]["short_id"], second["short_id"]);
    assert_eq!(runs[1]["short_id"], first["short_id"]);
    let (last, _) = sample.json(&["last"]);
    conforms(&sample, &["last"], &last);
    assert_eq!(last["last"]["report"]["short_id"], second["short_id"]);
    let text = stdout(&sample.run(&["last"]));
    assert!(
        text.lines()
            .next()
            .is_some_and(|l| l.contains(&id_in(&second))),
        "{text}"
    );

    let internal = first["run_id"].as_str().expect("an internal ID");
    for named in [id.as_str(), &id[..6], internal] {
        let (why, out) = sample.json(&["why", "t", "--run", named]);
        assert_eq!(code(&out), 0, "{named}: {why}");
        assert_eq!(why["run_id"], internal, "{named}");
        assert!(why["explanation"].is_object(), "{named}: {why}");
    }
    let unknown = sample.run(&["why", "t", "--run", "ffffff000000"]);
    assert_eq!(code(&unknown), 0, "{}", stderr(&unknown));
    assert!(stdout(&unknown).contains("no explanation was recorded"));
}

/// `fastgate report draft` about the run that `named` names. Only a person's words go in it.
fn draft(sample: &Sample, named: &str) -> std::process::Output {
    let words = ["report", "draft", "--title", "t", "--what", "w", "--run"];
    sample.run(&[&words[..], &[named]].concat())
}

#[test]
fn a_report_takes_the_same_ids_and_too_short_a_one_is_said_to_be() {
    let sample = Sample::new();
    let (run, out) = sample.json(&["run", "t", "--no-cache"]);
    assert_eq!(code(&out), 0, "{run}");
    let id = id_in(&run);
    let internal = run["run_id"].as_str().expect("an internal ID");
    let shouted = id[..6].to_uppercase();
    for named in [id.as_str(), &shouted, internal] {
        let out = draft(&sample, named);
        assert_eq!(code(&out), 0, "{named}: {}", stderr(&out));
    }
    let short = &id[..5];
    for out in [
        draft(&sample, short),
        sample.run(&["why", "t", "--run", short]),
    ] {
        assert_eq!(code(&out), 2);
        let said = stderr(&out);
        assert!(said.contains("at least the first 6"), "{said}");
    }
}

#[test]
fn a_gate_has_an_id_and_its_log_folder_names_it_too() {
    if crate::common::guard_off() {
        return;
    }
    let sample = crate::analysis::gate::fixture();
    let (gate, out) = sample.json(&["gate", "--all", "--no-cache"]);
    assert_eq!(code(&out), 0, "{gate}");
    conforms(&sample, &["gate"], &gate);
    let run = kept(&sample).swap_remove(0);
    assert_eq!(run["short_id"], id_in(&gate));
    let (last, _) = sample.json(&["last"]);
    assert_eq!(last["last"]["report"]["short_id"], gate["short_id"]);
    // The report's folder has a name of its own, which finds the same command.
    let report = last["last"]["report_path"].as_str().expect("a path");
    let folder = Path::new(report).parent().and_then(Path::file_name);
    let folder = folder.expect("a folder").to_str().expect("a name");
    assert_ne!(run["id"], folder);
    let home = sample.home.path().join("fastgate");
    let reader = fastgate_analytics::timings::open_reader_at(&home);
    let reader = reader.expect("it opens").expect("a history");
    let found = fastgate_analytics::commands::find(&reader, folder).expect("a read");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].short_id.as_deref(), gate["short_id"].as_str());
    assert_eq!(found[0].report.as_deref(), Some(report));
    let short = id_in(&gate);
    for named in [short.as_str(), folder] {
        let out = draft(&sample, named);
        assert_eq!(code(&out), 0, "{named}: {}", stderr(&out));
    }
}

#[test]
fn an_id_of_another_project_is_said_to_be_one_and_never_looked_into() {
    let sample = Sample::new();
    let (run, out) = sample.json(&["run", "t", "--no-cache"]);
    assert_eq!(code(&out), 0, "{run}");
    let home = sample.home.path().join("fastgate");
    let reader = fastgate_analytics::timings::open_reader_at(&home);
    let reader = reader.expect("it opens").expect("a history");
    let internal = run["run_id"].as_str().expect("an internal ID");
    let ours = fastgate_analytics::commands::find(&reader, internal).expect("a read");
    // Two runs of another project: one fits no run of this one, and one starts as ours does.
    let start = &id_in(&run)[..6];
    let theirs = [
        ("5-1-0", "abcdef000001".to_owned()),
        ("5-1-1", format!("{start}{start}")),
    ];
    let located = fastgate_store::Located {
        path: home,
        source: fastgate_store::Source::Variable,
    };
    let home = fastgate_store::Home::open(&located).expect("the home");
    let mut store = fastgate_analytics::Store::open(&home).expect("the store");
    for (id, short_id) in theirs {
        let command = fastgate_analytics::commands::Command {
            id: id.into(),
            short_id: Some(short_id),
            project: "elsewhere".into(),
            ..ours[0].clone()
        };
        let ended = fastgate_analytics::commands::Ended {
            command: Some(&command),
            ..Default::default()
        };
        fastgate_analytics::commands::record_ended(&mut store, ended).expect("kept");
    }
    let (why, out) = sample.json(&["why", "t", "--run", start]);
    assert_eq!(code(&out), 0, "{why}");
    assert_eq!(why["run_id"], internal, "only this project's runs count");
    for named in ["abcdef", "5-1-0"] {
        let out = sample.run(&["why", "t", "--run", named]);
        assert_eq!(code(&out), 2, "{}", stdout(&out));
        let said = stderr(&out);
        assert!(said.contains("no kept run of this project"), "{said}");
        assert!(said.contains("in elsewhere"), "{said}");
    }
}
