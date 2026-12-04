//! Every command's real output against its schema. Each example and failing example in the catalog
//! runs in a sample project and must exit as it says: an example exits 0, a failing example exits
//! the code its `Exit N:` names. Under `--json` its document must pass the schema
//! `fastgate schema <command>` prints, stderr must stay empty, and every next step it names must
//! run. The frame's own documents (a parser error, a bare `fastgate`, a crash, `--version`) are
//! checked against the envelope and the version schema.

mod insights;

use crate::common;
use crate::common::{Sample, code, split};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Output;

fn schemas_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/commands")
}

fn read_schema(name: &str) -> Value {
    let text = std::fs::read_to_string(schemas_dir().join(name)).expect("read schema");
    serde_json::from_str(&text).expect("schema is JSON")
}

/// A schema file with the envelope under `$defs`, as `fastgate schema` bundles it.
fn bundled(name: &str) -> Value {
    let mut schema = read_schema(name);
    let mut envelope = read_schema("envelope.json");
    envelope.as_object_mut().expect("object").remove("$schema");
    envelope["$id"] = Value::from("envelope.json");
    if schema.get("$defs").is_none() {
        schema["$defs"] = Value::Object(Default::default());
    }
    schema["$defs"]["envelope"] = envelope;
    schema
}

fn validator(schema: &Value) -> jsonschema::Validator {
    jsonschema::validator_for(schema).unwrap_or_else(|e| panic!("not a valid schema: {e}"))
}

fn check(v: &jsonschema::Validator, doc: &Value, what: &str) {
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:#?}\n{doc:#}");
}

/// The exit an example promises: 0, or the `N` of a failing example's `Exit N: …`.
fn promised(does: &str, failing: bool) -> i32 {
    if !failing {
        return 0;
    }
    does.strip_prefix("Exit ")
        .and_then(|r| r.split(':').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("a failing example must say `Exit N: …`: {does}"))
}

/// Runs one example under `--json`: it exits as promised, stderr is empty, the document passes `v`
/// and names `path`, and every next step in it runs.
fn run_json(
    sample: &Sample,
    v: &jsonschema::Validator,
    path: &str,
    run: &str,
    exit: i32,
    output: Option<Output>,
) {
    let (env, mut args) = split(run);
    let at = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    let streaming = args[..at].contains(&"--events");
    let out = output.unwrap_or_else(|| {
        if !streaming && !args[..at].contains(&"--json") {
            args.insert(at, "--json");
        }
        sample.run_env(&args, &env)
    });
    assert_eq!(
        code(&out),
        exit,
        "`{run} --json` exits {exit}\n{}\n{}",
        common::stdout(&out),
        common::stderr(&out)
    );
    assert!(out.stderr.is_empty(), "`{run} --json` wrote to stderr");
    let doc: Value = if streaming {
        let (schema, shown) = sample.json(&["schema", "run-events"]);
        assert_eq!(code(&shown), 0, "the event schema is discoverable");
        let events = validator(&schema["schema"]);
        let text = std::str::from_utf8(&out.stdout).expect("UTF-8 JSON Lines");
        let records: Vec<Value> = text
            .lines()
            .map(|line| {
                let record = serde_json::from_str(line).expect("each line is an event");
                check(&events, &record, run);
                record
            })
            .collect();
        assert_eq!(records.first().expect("start")["event"], "start");
        assert_eq!(
            records
                .iter()
                .filter(|value| value["event"] == "summary")
                .count(),
            1
        );
        let summary = records.last().expect("summary");
        assert_eq!(summary["event"], "summary");
        summary["report"].clone()
    } else {
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("`{run}` printed no JSON document: {e}"))
    };
    check(v, &doc, run);
    if !args.contains(&"--help") {
        assert_eq!(doc["command"], path, "{run}");
    }
    assert_eq!(
        i64::from(code(&out)),
        doc["exit_code"].as_i64().unwrap_or(-1)
    );
    for next in doc["next"].as_array().into_iter().flatten() {
        sample.assert_runs(next.as_str().expect("a string"), run);
    }
    for d in doc["diagnostics"].as_array().into_iter().flatten() {
        sample.assert_runs(d["next"].as_str().expect("a next step"), run);
    }
}

fn examples(c: &Value, key: &str) -> Vec<(String, String)> {
    c[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let get = |k: &str| e[k].as_str().expect("a string").to_owned();
            (get("run"), get("does"))
        })
        .collect()
}

#[test]
fn every_example_exits_as_it_says_and_passes_its_commands_schema() {
    let catalog = common::catalog();
    let help = validator(&bundled("help.json"));
    let commands = catalog["commands"].as_array().expect("commands");
    let workers = std::env::var("RUST_TEST_THREADS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(2)
        .clamp(1, 3);
    let failures = example_failures(commands, workers, |command, path| {
        check_examples(command, path, &help);
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn example_failures(
    commands: &[Value],
    workers: usize,
    check: impl Fn(&Value, &str) + Sync,
) -> Vec<String> {
    fastgate_findings::pool::each(commands, workers, |command| {
        let path = command["path"].as_str().expect("path");
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(command, path)))
            .err()
            .map(|failure| {
                let message = failure
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| failure.downcast_ref::<&str>().copied())
                    .unwrap_or("the example check panicked");
                format!("{path}: {message}")
            })
    })
    .into_iter()
    .flatten()
    .collect()
}

#[test]
fn parallel_example_failures_are_reported_in_catalog_order() {
    let commands = [
        serde_json::json!({"path": "first"}),
        serde_json::json!({"path": "second"}),
    ];
    let (send, receive) = std::sync::mpsc::channel();
    let receive = std::sync::Mutex::new(receive);
    let failures = example_failures(&commands, 2, |_, path| {
        if path == "first" {
            receive
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("the second example runs while the first is waiting");
            panic!("first example failure");
        }
        send.send(()).unwrap();
        panic!("second example failure");
    });
    assert_eq!(
        failures,
        [
            "first: first example failure",
            "second: second example failure"
        ]
    );
}

fn check_examples(command: &Value, path: &str, help: &jsonschema::Validator) {
    let sample = match path {
        "lint" | "typecheck" => native_check_sample(),
        "gate" => crate::analysis::gate::fixture(),
        "audit" => audit_sample(),
        _ => Sample::new(),
    };
    let schema = command_schema(command, path, &sample);
    let failing = examples(command, "failing");
    if schema.is_some() {
        assert!(!failing.is_empty(), "`{path}` has no failing example");
    }
    let all = examples(command, "examples")
        .into_iter()
        .map(|e| (e, false));
    for ((run, does), fails) in all.chain(failing.into_iter().map(|e| (e, true))) {
        if path == "gate" && !fails && common::guard_off() {
            continue;
        }
        let exit = promised(&does, fails);
        let write_sample = (path == "init" && !fails).then(init_sample);
        let text_sample = write_sample.as_ref().unwrap_or(&sample);
        let out = text_sample.run_line(&run);
        assert_eq!(
            code(&out),
            exit,
            "`{run}` exits {exit}\n{}\n{}",
            common::stdout(&out),
            common::stderr(&out)
        );
        let validator = if run.contains(" --help") {
            Some(help)
        } else {
            schema.as_ref()
        };
        if let Some(validator) = validator {
            let already_structured = split(&run)
                .1
                .into_iter()
                .take_while(|arg| *arg != "--")
                .any(|arg| matches!(arg, "--json" | "--events"));
            if already_structured {
                run_json(text_sample, validator, path, &run, exit, Some(out));
            } else {
                let json_sample = (path == "init" && !fails).then(init_sample);
                run_json(
                    json_sample.as_ref().unwrap_or(&sample),
                    validator,
                    path,
                    &run,
                    exit,
                    None,
                );
            }
        }
    }
}

fn command_schema(command: &Value, path: &str, sample: &Sample) -> Option<jsonschema::Validator> {
    if !command["has_schema"].as_bool().unwrap_or(false) {
        assert!(
            !command["subcommands"].as_array().expect("subs").is_empty()
                || matches!(path, "lint-tests" | "pregate serve" | "pregate status"),
            "`{path}` runs alone but has no schema"
        );
        return None;
    }
    let words: Vec<&str> = path.split(' ').collect();
    let (doc, out) = sample.json(&[&["schema"], words.as_slice()].concat());
    assert_eq!(code(&out), 0, "schema {path}");
    Some(validator(&doc["schema"]))
}

fn audit_sample() -> Sample {
    let sample = Sample::new();
    std::fs::write(
        sample.dir.path().join("fastgate.toml"),
        format!(
            "{}\n[target.t]\nrunner = \"command\"\ncommand = [\"/bin/sh\",\"-c\",\":\"]\n",
            common::audit_system_roots()
        ),
    )
    .expect("write the documented audit fixture");
    sample
}

fn init_sample() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::remove_file(root.join("fastgate.toml")).expect("fixture has no gate config yet");
    std::fs::write(root.join("pyproject.toml"), "[project]\nname = 'example'\n").expect("manifest");
    sample
}

fn native_check_sample() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let file = root.join("fastgate.toml");
    let config = std::fs::read_to_string(&file).expect("sample config");
    std::fs::write(
        &file,
        config
            + r#"
[target.python]
runner = "ruff"
rung = "lint"
version = "0.17.6"
root = "app"
paths = ["a.py"]
launcher = ["sh"]
executable = "./ruff"
reads = ["app/*.py"]

[target.python-types]
runner = "mypy"
rung = "typecheck"
version = "2.4.1"
root = "app"
paths = ["pkg"]
launcher = ["sh"]
executable = "./mypy"
reads = ["app/pkg/*.py"]
"#,
    )
    .expect("lint sample config");
    std::fs::create_dir_all(root.join("app/pkg")).expect("native working folder");
    std::fs::write(root.join("app/a.py"), "value = 1\n").expect("lint source");
    std::fs::write(root.join("app/pkg/a.py"), "value: int = 1\n").expect("typecheck source");
    std::fs::write(
        root.join("app/mypy"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../lint/tests/fakes/mypy.sh"
        ))
        .replace(">> calls.log", ">> ../.git/calls.log"),
    )
    .expect("pinned mypy fixture");
    std::fs::write(
        root.join("app/ruff"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../lint/tests/fakes/ruff.sh"
        ))
        .replace(">> calls.log", ">> ../.git/calls.log"),
    )
    .expect("pinned Ruff fixture");
    std::fs::write(root.join(".git/info/exclude"), ".fastgate-settings/\n")
        .expect("ignore only generated fixture files");
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "configure Python lint"]);
    // Run the examples through a real worker and verify the unit fields, too.
    std::fs::write(root.join("app/pkg/a.py"), "value: int = 2\n").expect("changed typecheck input");
    sample
}

#[test]
fn the_frames_own_documents_pass_the_envelope() {
    let s = Sample::new();
    let envelope = validator(&read_schema("envelope.json"));
    for (args, exit) in [
        (&["explian"][..], 2),
        (&["explain", "FG1001", "FG1002"], 2),
        (&[], 2),
        (&["__crash"], 70),
        (&["__crash", "thread"], 70),
        (&["__crash", "late"], 70),
    ] {
        let mut all = args.to_vec();
        all.push("--json");
        let out = s.run(&all);
        assert_eq!(code(&out), exit, "{all:?}");
        assert!(out.stderr.is_empty(), "{all:?} wrote to stderr");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("one document");
        check(&envelope, &doc, &format!("{all:?}"));
    }
}

#[test]
fn agent_guide_matches_the_installed_catalog_and_schema() {
    let sample = Sample::new();
    let output = sample.run(&["--skill"]);
    assert_eq!(code(&output), 0);
    assert!(common::stdout(&output).contains("fastgate last --failed"));
    let (doc, out) = sample.json(&["--skill"]);
    assert_eq!(code(&out), 0);
    let (schema, out) = sample.json(&["schema", "skill"]);
    assert_eq!(code(&out), 0);
    let validator = validator(&schema["schema"]);
    check(&validator, &doc, "--skill");
    assert_eq!(doc["command"], "skill");

    let catalog = common::catalog();
    let guide = &doc["guide"];
    assert_eq!(guide["version"], catalog["version"]);
    assert_eq!(guide["exit_codes"], catalog["exit_codes"]);
    let paths = |commands: &Value| {
        commands
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["path"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&guide["commands"]), paths(&catalog["commands"]));
    let (refusal, out) = sample.json(&["--skill", "status"]);
    assert_eq!(code(&out), 2);
    check(&validator, &refusal, "--skill with a subcommand");
}

#[test]
fn skill_run_conflicts_are_usage_errors_without_run_output() {
    let sample = Sample::new();
    for args in [
        ["--skill", "run"].as_slice(),
        &["--skill", "run", "--events"],
    ] {
        let out = sample.run(args);
        assert_eq!(code(&out), 2, "{args:?}");
        assert!(out.stdout.is_empty(), "{}", common::stdout(&out));
        assert!(common::stderr(&out).contains("error[FG1001]: --skill takes no subcommand"));
    }
    let (doc, out) = sample.json(&["--skill", "run"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["command"], "skill");
    assert_eq!(doc["diagnostics"][0]["code"], "FG1001");
    for field in ["event", "verdict", "next_action", "log"] {
        assert!(doc.get(field).is_none(), "{doc:#}");
    }
    let out = sample.run(&["--skill", "run", "--events", "--not-a-flag"]);
    assert_eq!(code(&out), 2);
    assert!(out.stdout.is_empty(), "{}", common::stdout(&out));
}

#[test]
fn version_is_a_document_in_every_spelling() {
    let s = Sample::new();
    let (printed, out) = s.json(&["schema", "version"]);
    assert_eq!(code(&out), 0, "fastgate schema version");
    assert_eq!(
        printed["schema"],
        bundled("version.json"),
        "the binary's copy"
    );
    let v = validator(&printed["schema"]);
    for args in [
        &["--version", "--json"][..],
        &["--json", "--version"],
        &["-V", "--json"],
    ] {
        let out = s.run(args);
        assert_eq!(code(&out), 0, "{args:?}");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("one document");
        check(&v, &doc, &format!("{args:?}"));
        assert_eq!(doc["version"], crate::common::product_version());
    }
}

#[test]
fn every_schema_file_belongs_to_a_command_or_the_frame() {
    let files: BTreeSet<String> = std::fs::read_dir(schemas_dir())
        .expect("schemas/commands")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    let (doc, _) = Sample::new().json(&["schema"]);
    let mut expected: BTreeSet<String> = doc["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .map(|p| format!("{}.json", p.as_str().expect("path").replace(' ', "-")))
        .collect();
    expected.insert("envelope.json".into());
    assert_eq!(
        files, expected,
        "each schema file is a name `fastgate schema` lists, with dashes for spaces, or envelope.json"
    );
}

#[test]
fn every_command_schema_refers_to_the_envelope() {
    for entry in std::fs::read_dir(schemas_dir()).expect("schemas/commands") {
        let path = entry.expect("entry").path();
        if path
            .file_name()
            .is_some_and(|n| n == "envelope.json" || n == "run-events.json")
        {
            continue;
        }
        let schema: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("JSON");
        let refs = schema["allOf"]
            .as_array()
            .is_some_and(|all| all.iter().any(|s| s["$ref"] == "envelope.json"));
        assert!(
            refs,
            "{} is not allOf a $ref to envelope.json",
            path.display()
        );
    }
}

#[test]
fn a_run_with_failures_passes_its_schema() {
    let s = Sample::new();
    let path = s.dir.path().join("fails.toml");
    let text = "[target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n\n\
                [target.worse]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n";
    std::fs::write(&path, text).expect("write");
    let (doc, out) = s.json(&["run", "--config", path.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 1);
    assert!(!doc["failures"].as_array().expect("failures").is_empty());
    check(&validator(&bundled("run.json")), &doc, "run with failures");
}

#[test]
fn the_status_fixture_the_views_draw_passes_the_status_schema() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../status/tests/fixtures/status.json"))
            .expect("the fixture is JSON");
    let doc = serde_json::json!({
        "schema_version": 1, "command": "status --machine", "ok": true, "exit_code": 0,
        "diagnostics": [], "next": [], "status": fixture,
    });
    check(
        &validator(&bundled("status.json")),
        &doc,
        "the status fixture",
    );
}

#[test]
fn status_pressure_reads_and_validates_the_home_trace_without_creating_it() {
    let s = Sample::new();
    let path = s.home.path().join("fastgate/queue/pressure-v1.jsonl");
    let (doc, out) = s.json(&["status", "--machine", "--pressure"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["status"]["pressure"]["state"], "none");
    assert!(!path.exists());

    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let sample = serde_json::json!({
        "boot":"fixture", "at_ms":250, "tick_ms":250, "memory_available":4096,
        "stall":{"span_ms":250, "some_usec":6000, "full_usec":5000}, "trend":"holding",
        "grants":[{"run":"run", "registration":1, "memory_current":null}],
        "grants_complete":true, "outside":[], "outside_complete":false
    });
    let data = format!("{sample}\n");
    std::fs::write(&path, &data).unwrap();
    let (doc, out) = s.json(&["status", "--machine", "--pressure"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["status"]["pressure"]["samples"][0], sample);
    assert_eq!(doc["status"]["pressure"]["freshness"]["stale"], true);
    assert!(doc["status"]["pressure"]["freshness"]["newest_sample_age_ms"].is_null());
    assert_eq!(std::fs::read_to_string(path).unwrap(), data);
    check(
        &validator(&bundled("status.json")),
        &doc,
        "status with pressure history",
    );
}

#[test]
fn a_status_document_says_why_each_part_is_missing() {
    let s = Sample::new();
    let (doc, out) = s.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0);
    let status = &doc["status"];
    assert_eq!(status["format"], 1);
    for part in [
        "machine",
        "queue",
        "share",
        "history",
        "timings",
        "analytics",
        "insights",
        "config",
    ] {
        let state = status[part]["state"].as_str().expect("a state");
        assert!(
            matches!(state, "read" | "none" | "unknown"),
            "{part}: {state}"
        );
        if state != "read" {
            assert!(
                !status[part]["why"].as_str().expect("why").is_empty(),
                "{part}"
            );
        }
    }
    assert_eq!(
        status["history"]["state"], "none",
        "a fresh home has no runs"
    );
    assert_eq!(status["insights"]["state"], "none");
    assert_eq!(
        status["analytics"]["builds"]["state"], "none",
        "build folders are measured only with --disk"
    );
    assert_eq!(status["remote"]["state"], "none-configured");
}
