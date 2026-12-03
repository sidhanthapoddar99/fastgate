use super::{RUFF, fixture};
use crate::common::{Sample, code};
use serde_json::Value;
use std::fs;

#[test]
fn shadow_keeps_pass_and_failure_verdicts_and_records_the_shape() {
    let sample = fixture();
    let plain_tool = RUFF
        .lines()
        .filter(|line| !line.contains("calls.log"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            "grep -q bad \"$file\"",
            "read -r word < \"$file\" && [ \"$word\" = bad ]",
        );
    fs::write(sample.dir.path().join("app/ruff"), plain_tool).unwrap();
    for (source, exit) in [("clean\n", 0), ("bad\n", 1)] {
        fs::write(sample.dir.path().join("app/b.py"), source).unwrap();
        set_mode(&sample, "off");
        let plain = run(&sample, exit, &[]);
        assert!(records(&sample, &plain).is_empty());
        set_mode(&sample, "shadow");
        let shadow = run(&sample, exit, &[]);
        assert_eq!(verdict(&plain), verdict(&shadow));
        let evidence = record(&sample, &shadow);
        assert_eq!(evidence["keyable"], true, "{evidence}");
        assert_eq!(evidence["refusal"], Value::Null);
        assert_eq!(evidence["shape_digest"].as_str().unwrap().len(), 64);
        assert!(evidence["label_count"].as_u64().unwrap() > 0);
        assert!(evidence["added_ms"].as_f64().unwrap() > 0.0);
    }
    set_mode(&sample, "on");
    let reserved = run(&sample, 1, &[]);
    assert!(records(&sample, &reserved).is_empty());
}

#[test]
fn a_sanitizer_refusal_uses_the_fresh_verdict() {
    let sample = fixture();
    fs::write(sample.dir.path().join("app/b.py"), "bad\n# changed\n").unwrap();
    let environment = [("LSAN_OPTIONS", "detect_leaks=1")];
    let plain = run(&sample, 1, &environment);
    set_mode(&sample, "shadow");
    let shadow = run(&sample, 1, &environment);
    assert_eq!(verdict(&plain), verdict(&shadow));
    let evidence = record(&sample, &shadow);
    assert_eq!(evidence["keyable"], false);
    assert_eq!(evidence["shape_digest"], Value::Null);
    assert!(
        evidence["refusal"]
            .as_str()
            .unwrap()
            .contains("ASan or LSan"),
        "{evidence}"
    );
}

#[test]
fn a_shadow_write_failure_keeps_the_worker_report_and_exit() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/b.py"), "bad\n# changed\n").unwrap();
    let plain = run(&sample, 1, &[]);
    let project = fastgate_home::ProjectId::from_git_common_dir(&root.join(".git"));
    let runs = sample.home.path().join("fastgate/runs");
    fs::create_dir_all(&runs).unwrap();
    fs::write(runs.join(project.folder_name()), "not a directory").unwrap();
    set_mode(&sample, "shadow");
    let shadow = run(&sample, 1, &[]);
    assert_eq!(verdict(&plain), verdict(&shadow));
    assert!(records(&sample, &shadow).is_empty());
}

fn set_mode(sample: &Sample, mode: &str) {
    fs::write(
        sample.dir.path().join(".fastgate-settings/fastgate.toml"),
        format!("[defaults]\nbudget = '45s'\n[cache]\ntree = '{mode}'\n"),
    )
    .unwrap();
}

fn run(sample: &Sample, exit: i32, env: &[(&str, &str)]) -> Value {
    let config = sample.dir.path().join(".fastgate-settings");
    let config = config.to_str().unwrap();
    let (doc, output) = sample.json_with_closed_inheritance(
        &["lint", "python", "--no-cache", "--config-dir", config],
        env,
    );
    assert_eq!(code(&output), exit, "{doc}");
    doc
}

fn verdict(doc: &Value) -> (Value, Value) {
    let mut units = doc["units"].clone();
    for unit in units.as_array_mut().unwrap() {
        unit.as_object_mut().unwrap().remove("millis");
    }
    (doc["summary"].clone(), units)
}

fn record(sample: &Sample, doc: &Value) -> Value {
    let records = records(sample, doc);
    let [path] = records.as_slice() else {
        panic!("expected one shadow record, got {records:?}");
    };
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn records(sample: &Sample, doc: &Value) -> Vec<std::path::PathBuf> {
    let lease = doc["lease"].as_str().expect("the native lease is reported");
    let runs = sample.home.path().join("fastgate/runs");
    let relative = format!("{lease}/native-shadow/lint/python.json");
    fs::read_dir(runs)
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().path().join(&relative))
        .filter(|path| path.is_file())
        .collect()
}
