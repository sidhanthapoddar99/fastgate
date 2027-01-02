//! Every command's real output against its schema. Each example and failing example in the catalog
//! runs in a sample project and must exit as it says: an example exits 0, a failing example exits
//! the code its `Exit N:` names. Under `--json` its document must pass the schema
//! `fastgate schema <command>` prints, stderr must stay empty, and every next step it names must
//! run. The frame's own documents (a parser error, a bare `fastgate`, a crash, `--version`) are
//! checked against the envelope and the version schema.

mod cache_advice;
mod config_advice;
mod insights;

use crate::common;
use crate::common::{Sample, code, split};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;

fn schemas_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas/commands")
}

fn read_schema(name: &str) -> Value {
    let text = std::fs::read_to_string(schemas_dir().join(name)).expect("read schema");
    serde_json::from_str(&text).expect("schema is JSON")
}

/// A schema file with the ones it refers to under `$defs`, as `fastgate schema` bundles it.
pub(crate) fn bundled(name: &str) -> Value {
    let mut schema = read_schema(name);
    let mut read = schema.to_string();
    if schema.get("$defs").is_none() {
        schema["$defs"] = Value::Object(Default::default());
    }
    for other in ["run.json", "inspect.json", "envelope.json"] {
        if other == name || !read.contains(other) {
            continue;
        }
        let mut inner = read_schema(other);
        inner.as_object_mut().expect("object").remove("$schema");
        inner["$id"] = Value::from(other);
        read += &inner.to_string();
        schema["$defs"][other.trim_end_matches(".json")] = inner;
    }
    schema
}

pub(crate) fn validator(schema: &Value) -> jsonschema::Validator {
    jsonschema::validator_for(schema).unwrap_or_else(|e| panic!("not a valid schema: {e}"))
}

pub(crate) fn check(v: &jsonschema::Validator, doc: &Value, what: &str) {
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:#?}\n{doc:#}");
}

fn example_output(sample: &Sample, run: &str, json: bool) -> Output {
    let (env, mut args) = split(run);
    let at = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    let managed = sample.home.path().join("fastgate/logs/run.log");
    if let Some(flag) = args[..at]
        .windows(2)
        .position(|pair| pair == ["--log", "~/.fastgate/logs/run.log"])
    {
        args[flag + 1] = managed.to_str().expect("fixture log path");
    }
    if json
        && !args[..at]
            .iter()
            .any(|arg| matches!(*arg, "--events" | "--json"))
    {
        args.insert(at, "--json");
    }
    common::fixture::run_example(sample, &args, &env)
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
    let (_, args) = split(run);
    let at = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    let streaming = args[..at].contains(&"--events");
    let out = output.unwrap_or_else(|| example_output(sample, run, true));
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

/// One test for each command of the catalog, so the slowest command alone sets how long they take.
macro_rules! every_example_exits_as_it_says_and_passes_its_commands_schema {
    ($($name:ident: $path:literal;)*) => {
        mod every_example_exits_as_it_says_and_passes_its_commands_schema {
            $(#[test]
            fn $name() {
                super::check_examples_of($path);
            })*

            #[test]
            fn every_command_has_a_test() {
                let catalog = crate::common::catalog();
                let commands = catalog["commands"].as_array().expect("commands");
                let paths = commands.iter().map(|command| command["path"].as_str().expect("path"));
                assert_eq!([$($path),*].to_vec(), paths.collect::<Vec<_>>());
            }
        }
    };
}

every_example_exits_as_it_says_and_passes_its_commands_schema! {
    plan: "plan";
    run: "run";
    merge: "merge";
    times: "times";
    improve: "improve";
    improve_set: "improve set";
    status: "status";
    last: "last";
    analyze: "analyze";
    analyze_run: "analyze run";
    analyze_compare: "analyze compare";
    analyze_trend: "analyze trend";
    analyze_reuse: "analyze reuse";
    analyze_time: "analyze time";
    analyze_machine: "analyze machine";
    analyze_failures: "analyze failures";
    analyze_code: "analyze code";
    tui: "tui";
    tui_theme: "tui theme";
    why: "why";
    help: "help";
    explain: "explain";
    schema: "schema";
    check: "check";
    drift: "drift";
    inspect: "inspect";
    vulnerabilities: "vulnerabilities";
    vulnerabilities_refresh: "vulnerabilities refresh";
    vulnerabilities_show: "vulnerabilities show";
    secrets: "secrets";
    init: "init";
    config: "config";
    config_show: "config show";
    config_explain: "config explain";
    config_schema: "config schema";
    doctor: "doctor";
    home: "home";
    home_init: "home init";
    home_status: "home status";
    setup: "setup";
    update: "update";
    uninstall: "uninstall";
    cache: "cache";
    cache_status: "cache status";
    cache_clear_ram: "cache clear-ram";
    cache_prune: "cache prune";
    projects: "projects";
    projects_remove: "projects remove";
    resources: "resources";
    resources_status: "resources status";
    resources_gc: "resources gc";
    queue: "queue";
    queue_why: "queue why";
    queue_cancel: "queue cancel";
    queue_exec: "queue exec";
    report: "report";
    report_draft: "report draft";
    report_send: "report send";
    report_decline: "report decline";
    export: "export";
}

fn check_examples_of(path: &str) {
    let catalog = common::catalog();
    let mut commands = catalog["commands"].as_array().expect("commands").iter();
    let command = commands.find(|command| command["path"] == path);
    let command = command.unwrap_or_else(|| panic!("the catalog has no command `{path}`"));
    check_examples(command, path, &validator(&bundled("help.json")));
}

fn check_examples(command: &Value, path: &str, help: &jsonschema::Validator) {
    let sample = sample_of(path);
    if path == "init" {
        // Its failing example is a project that has its config already.
        assert_eq!(code(&sample.run(&["init"])), 0, "the first init writes");
    }
    let schema = command_schema(command, path, &sample);
    // The drift command is exercised in its external fixture, outside fastgate's own gate.
    if path == "drift" {
        return;
    }
    let failing = examples(command, "failing");
    if schema.is_some() {
        assert!(!failing.is_empty(), "`{path}` has no failing example");
    }
    let all = examples(command, "examples")
        .into_iter()
        .map(|e| (e, false));
    for ((run, does), fails) in all.chain(failing.into_iter().map(|e| (e, true))) {
        if path == "merge" && !fails && common::guard_off() {
            continue;
        }
        if !fails
            && path == "run"
            && split(&run).1.contains(&"--write-cap")
            && !common::fixture::readable_write_counter("commands::schemas run --write-cap example")
        {
            continue;
        }
        let exit = promised(&does, fails);
        let write_sample = (path == "init" && !fails).then(init_sample);
        let text_sample = write_sample.as_ref().unwrap_or(&sample);
        let out = example_output(text_sample, &run, false);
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

/// The project and the home that the examples of the command run in.
fn sample_of(path: &str) -> Sample {
    match path {
        "merge" => Sample::of_the_merge_examples(),
        "run" => Sample::of_the_run_examples(),
        "init" => init_sample(),
        "improve set" => insights::tracked_sample().0,
        "analyze code" => {
            let sample = Sample::new();
            common::write(sample.dir.path(), "src/sum.rs", "fn sum() {}\n");
            common::commit(sample.dir.path(), "add code");
            sample
        }
        path if path.starts_with("analyze") => super::analyze::shop_and_its_export(),
        _ => Sample::of_the_examples(),
    }
}

fn command_schema(command: &Value, path: &str, sample: &Sample) -> Option<jsonschema::Validator> {
    if !command["has_schema"].as_bool().unwrap_or(false) {
        assert!(
            !command["subcommands"].as_array().expect("subs").is_empty(),
            "`{path}` runs alone but has no schema"
        );
        return None;
    }
    let words: Vec<&str> = path.split(' ').collect();
    let (doc, out) = sample.json(&[&["schema"], words.as_slice()].concat());
    assert_eq!(code(&out), 0, "schema {path}");
    Some(validator(&doc["schema"]))
}

fn init_sample() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let _ = std::fs::remove_dir_all(root.join(".fastgate"));
    std::fs::write(root.join("pyproject.toml"), "[tool.pytest]\n").expect("manifest");
    std::fs::write(root.join("test_a.py"), "\n").expect("test file");
    sample
}

/// A rule about a field that the document does not have never holds, so it checks nothing.
#[test]
fn what_a_field_asks_for_is_asked_by_a_field_that_there_is() {
    fn rules(at: &Value, file: &str, met: &mut usize) {
        let inner: Vec<&Value> = match at {
            Value::Object(fields) => fields.values().collect(),
            Value::Array(rows) => rows.iter().collect(),
            _ => return,
        };
        if let Some(rule) = at["dependentRequired"].as_object() {
            *met += 1;
            for (field, asked) in rule {
                let asked = asked.as_array().expect("a list of fields");
                for name in asked.iter().filter_map(Value::as_str).chain([&**field]) {
                    let known = at["properties"].get(name).is_some();
                    assert!(known, "{file}: no field is named {name}");
                }
            }
        }
        inner.into_iter().for_each(|of| rules(of, file, met));
    }
    let mut met = 0;
    for file in std::fs::read_dir(schemas_dir()).expect("the schemas") {
        let name = file.expect("a schema").file_name();
        let name = name.to_str().expect("a plain name");
        rules(&read_schema(name), name, &mut met);
    }
    assert!(met > 0, "no schema has such a rule");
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
fn a_run_with_failures_passes_its_schema() {
    let s = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  \
         bad: { type: test, run: [sh, -c, echo broken; exit 4], reads: [] }\n  \
         worse: { type: test, run: [sh, -c, echo broken; exit 4], reads: [] }\n",
    )]);
    let (doc, out) = s.json(&["run"]);
    assert_eq!(code(&out), 1);
    assert!(!doc["failures"].as_array().expect("failures").is_empty());
    check(&validator(&bundled("run.json")), &doc, "run with failures");
}

#[test]
fn the_status_fixture_the_views_draw_passes_the_status_schema() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../data/status/tests/fixtures/status.json"
    ))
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
fn status_machine_keeps_live_pressure_without_the_archive_option() {
    let s = Sample::new();
    let (doc, out) = s.json(&["status", "--machine"]);
    assert_eq!(code(&out), 0);
    assert!(doc["status"].get("pressure").is_none());
    let (invalid, out) = s.json(&["status", "--machine", "--pressure"]);
    assert_eq!(code(&out), 2);
    assert_eq!(invalid["ok"], false);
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

#[cfg(target_os = "linux")]
#[test]
fn a_cmake_run_with_program_notes_passes_its_schema() {
    for tool in ["cmake", "ctest", "cc"] {
        if !std::process::Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
        {
            eprintln!("ignored: `{tool}` is not installed here");
            return;
        }
    }
    let lists = "\
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_executable(test_a test_a.c)
add_executable(test_b test_b.c)
add_test(NAME a COMMAND test_a)
add_test(NAME b COMMAND test_b)
";
    let s = Sample::with_config(&[
        (
            "boundaries/c.yaml",
            "language: c\npaths: ['**']\ncase-limit: 20s\ntest: { unit: {} }\n",
        ),
        ("languages/c.yaml", "share-compiles: false\n"),
    ]);
    let root = s.dir.path();
    common::write(root, "CMakeLists.txt", lists);
    common::write(root, "test_a.c", "int main(void) { return 0; }\n");
    common::write(root, "test_b.c", "int main(void) { return 0; }\n");
    common::commit(root, "initial cmake tests");

    let (first, out) = s.json(&["run", "c.unit"]);
    assert_eq!(code(&out), 0, "{first:#}");
    common::write(
        root,
        "test_a.c",
        "int main(void) { volatile int x = 0; return x; }\n",
    );
    let (second, out) = s.json(&["run", "c.unit"]);
    assert_eq!(code(&out), 0, "{second:#}");
    let programs = second["targets"][0]["cache"]["programs"]
        .as_array()
        .expect("CMake run emits per-program cache notes");
    assert!(!programs.is_empty(), "{second:#}");
    check(
        &validator(&bundled("run.json")),
        &second,
        "cmake run with program notes",
    );
}
