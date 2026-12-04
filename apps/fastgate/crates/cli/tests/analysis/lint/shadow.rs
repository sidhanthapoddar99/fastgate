mod interrupt;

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
fn the_recorded_recipe_binds_the_tools_umask_and_no_new_privileges() {
    let sample = fixture();
    let root = sample.dir.path();
    let script = r#"
while read -r label value rest; do
    case "$label" in
        Umask:) actual_mask=$value ;;
        NoNewPrivs:) no_new_privs=$value ;;
    esac
done < /proc/self/status
[ "$no_new_privs" = 1 ] && [ "$actual_mask" = "$EXPECTED_MASK" ] || exit 12
"#;
    let tool = RUFF
        .lines()
        .filter(|line| !line.contains("calls.log"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(root.join("app/ruff"), format!("{script}\n{tool}")).unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    set_mode(&sample, "shadow");
    let run = |umask, mask| {
        let settings = root.join(".fastgate-settings");
        let (doc, output) = sample.json_with_umask(
            &[
                "lint",
                "python",
                "--no-cache",
                "--config-dir",
                settings.to_str().unwrap(),
            ],
            &[("PATH", "/usr/bin:/bin"), ("EXPECTED_MASK", mask)],
            umask,
        );
        assert_eq!(code(&output), 0, "{doc}");
        let evidence = record(&sample, &doc);
        assert_eq!(
            evidence["launch_facts_digest"].as_str().map(str::len),
            Some(64),
            "{evidence}"
        );
        evidence
    };
    let private = run(0o077, "0077");
    let repeated = run(0o077, "0077");
    let shared = run(0o022, "0022");
    assert_eq!(
        private["launch_facts_digest"],
        repeated["launch_facts_digest"]
    );
    assert_ne!(
        private["launch_facts_digest"],
        shared["launch_facts_digest"]
    );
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
fn a_launcher_with_a_missing_interpreter_has_the_plain_start_failure() {
    use std::os::unix::fs::PermissionsExt;

    let sample = fixture();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let launcher = root.join("app/missing-interpreter");
    fs::write(&launcher, "#!/fastgate-absent-interpreter\n").unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    let text = fs::read_to_string(&config).unwrap().replace(
        "launcher = [\"sh\"]",
        "launcher = [\"./missing-interpreter\"]",
    );
    fs::write(config, text).unwrap();
    let plain = run(&sample, 3, &[]);
    set_mode(&sample, "shadow");
    let shadow = run(&sample, 3, &[]);
    assert_eq!(verdict(&plain), verdict(&shadow));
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
    let mut environment = vec![("PATH", "/usr/bin:/bin")];
    environment.extend_from_slice(env);
    let (doc, output) = sample.json_with_closed_inheritance(
        &["lint", "python", "--no-cache", "--config-dir", config],
        &environment,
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
