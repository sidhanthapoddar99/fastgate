//! The public entry check, explicit test scopes and the three location warnings.

mod overlap;

use crate::common::{Sample, code, commit};
use serde_json::Value;
use std::fs;

const CLIENT: &str = "\
paths: [apps/web/**, apps/admin/**]
custom:
  browser: { type: test, run: ['true'], reads: [] }
  dashboard: { type: test, run: ['true'], reads: [], when: asked }
";
const SERVER: &str = "\
paths: [svc/**]
custom:
  api: { type: test, run: ['true'], reads: [] }
";

/// Two boundaries and a file that neither has.
fn sample() -> Sample {
    let sample = Sample::with_config(&[
        ("fastgate.yaml", ""),
        ("boundaries/client.yaml", CLIENT),
        ("boundaries/server.yaml", SERVER),
    ]);
    add_files(&sample);
    sample
}

fn add_files(sample: &Sample) {
    for name in [
        "apps/web/view.js",
        "apps/admin/panel.js",
        "svc/main.go",
        "outside/extra.rs",
    ] {
        sample.write(name, "");
    }
    commit(sample.dir.path(), "two boundaries");
}

fn warning(doc: &Value, code: &str) -> bool {
    doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == code && d["severity"] == "warning")
}

fn selected(sample: &Sample, args: &[&str], want: &[&str]) -> Value {
    let (doc, out) = sample.json(args);
    assert_eq!(code(&out), 0, "{args:?}: {doc}");
    holds_only(&doc, want);
    doc
}

/// Asserts that the run had exactly the checks `want`.
#[track_caller]
fn holds_only(doc: &Value, want: &[&str]) {
    let mut names: Vec<_> = doc["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, want, "{doc}");
}

#[test]
fn missing_project_stops_project_work_before_opening_the_home_and_names_init() {
    let sample = Sample::without_home();
    let root = sample.dir.path();
    let _ = fs::remove_dir_all(root.join(".fastgate"));
    for args in [
        &["run"][..],
        &["gate"],
        &["check"],
        &["plan"],
        &["lint"],
        &["typecheck"],
        &["why", "client.browser"],
        &["times"],
        &["last"],
        &["drift"],
        &["status"],
        &["config", "show"],
        &["config", "explain", "client.browser", "case-limit"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{args:?}: {doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2043", "{args:?}: {doc}");
        assert!(doc.to_string().contains("fastgate init"), "{doc}");
        assert!(!sample.home.path().join("fastgate").exists(), "{args:?}");
    }
}

#[test]
fn machine_and_reference_commands_work_outside_a_project() {
    let sample = Sample::of_the_examples();
    fs::remove_dir_all(sample.dir.path().join(".fastgate")).unwrap();
    for args in [
        &["help"][..],
        &["--version"],
        &["run", "--help"],
        &["--skill"],
        &["schema", "run"],
        &["explain", "FG1001"],
        &["queue"],
        &["status", "--machine"],
        &["setup"],
        &["home", "status"],
        &["doctor"],
        &["cache", "status"],
        &["uninstall", "--dry-run"],
        #[cfg(feature = "schema")]
        &["config", "schema"],
        #[cfg(feature = "schema")]
        &["config", "explain", "checks.case-limit"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 0, "{args:?}: {doc}");
    }
    let (doc, out) = sample.json(&[]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG1006", "{doc}");
    let (_, out) = sample.json(&["init", "--print"]);
    assert!(!crate::common::stdout(&out).contains("FG2043"));
}

#[test]
fn project_presence_uses_the_chosen_directory_and_stops_at_a_nested_checkout() {
    let sample = sample();
    sample.write("outside/nested/.git/HEAD", "ref: refs/heads/main\n");
    sample.write("outside/nested/.fastgate/another.yaml", "strict: true\n");
    let another = ".fastgate/another.yaml";
    for args in [
        &["--dir", "outside/nested", "status"][..],
        &["--dir", "outside/nested", "plan", "--config", another],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2043", "{doc}");
    }
    let (doc, out) = sample.json(&["--dir", "apps/web", "plan"]);
    assert_eq!(code(&out), 0, "{doc}");
}

#[test]
fn named_boundary_leaves_out_opt_in_targets_while_explicit_name_and_all_include_them() {
    let sample = sample();
    let doc = selected(
        &sample,
        &["run", "client", "client.browser"],
        &["client.browser"],
    );
    assert_eq!(
        doc["only_when_asked"]["targets"],
        serde_json::json!(["client.dashboard"])
    );
    selected(
        &sample,
        &["run", "client", "client.dashboard"],
        &["client.browser", "client.dashboard"],
    );
    for args in [
        &["run", "--all"][..],
        &["--all"],
        &[
            "run",
            "server.api",
            "client",
            "client.dashboard",
            "server.api",
        ],
    ] {
        selected(
            &sample,
            args,
            &["client.browser", "client.dashboard", "server.api"],
        );
    }
    selected(
        &sample,
        &["run", "server.api", "client", "server.api"],
        &["client.browser", "server.api"],
    );
    for args in [
        &["run", "--all", "server.api"],
        &["run", "missing", "client.browser"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{doc}");
    }
}

#[test]
fn named_boundary_caps_changed_selection() {
    let sample = sample();
    sample.write("apps/web/view.js", "new");
    sample.write("svc/main.go", "new");
    let args = ["run", "server", "--changed", "HEAD"];
    selected(&sample, &args, &["server.api"]);
}

#[test]
fn boundary_warnings_are_independent_and_the_root_is_a_valid_start() {
    let sample = sample();
    let doc = selected(&sample, &["run", "server.api"], &["server.api"]);
    assert!(
        warning(&doc, "FG2046") && doc.to_string().contains("outside/extra.rs"),
        "{doc}"
    );
    assert!(
        !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
        "{doc}"
    );
    let doc = selected(
        &sample,
        &["run", "server", "--dir", "outside"],
        &["server.api"],
    );
    assert!(warning(&doc, "FG2044"), "{doc}");
    let doc = selected(
        &sample,
        &["run", "server", "--dir", "apps/web"],
        &["server.api"],
    );
    assert!(warning(&doc, "FG2045"), "{doc}");
    let doc = selected(
        &sample,
        &["run", "client", "--dir", "apps/admin"],
        &["client.browser"],
    );
    assert!(
        !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
        "{doc}"
    );
}

/// The list of what is ignored is no input of a check, also of one that counts the whole checkout,
/// and no change for which a check has to run.
#[test]
fn ignoring_a_warning_costs_no_pass_and_starts_no_check() {
    let sample = sample();
    let whole = SERVER.replace("reads: []", "reads: [], reuse: whole");
    sample.config(&[
        ("fastgate.yaml", ""),
        ("boundaries/client.yaml", CLIENT),
        ("boundaries/server.yaml", &whole),
    ]);
    commit(sample.dir.path(), "a check that counts the whole checkout");
    let ask = |args: &[&str]| {
        let out = sample.kept_command().args(args).output().unwrap();
        crate::common::document(&out)
    };
    let kept = |args: &[&str]| {
        let (doc, exit) = ask(args);
        assert_eq!(exit, 0, "{args:?}: {doc}");
        doc
    };
    let run = || kept(&["run", "server", "--cache", "--json"]);
    run();
    let before = run();
    assert!(before["targets"][0]["reused"].is_object(), "{before}");
    let rows = before["warnings"].as_array().expect("the open warnings");
    let row = rows.iter().find(|row| row["code"] == "FG2046");
    let id = row.expect("a file of no boundary")["id"].as_str().unwrap();
    let reason = ["ignored", "--reason", "samples", "--json"];
    kept(&[&["improve", "set", id][..], &reason].concat());
    assert!(sample.dir.path().join(".fastgate/ignored.yaml").is_file());

    let after = run();
    assert!(after["targets"][0]["reused"].is_object(), "{after}");
    assert_eq!(after["warnings_ignored"], 1, "{after}");
    let mut stages = after["stages"].as_array().expect("its stages").iter();
    assert!(stages.any(|one| one["name"] == "warnings"), "{after}");
    // Git finds the new file, and the run says that no path changed.
    let (changed, exit) = ask(&["run", "--changed", "HEAD", "--json"]);
    assert_eq!((exit, changed["width"].as_u64()), (3, Some(0)), "{changed}");
    let said = changed["diagnostics"].as_array().expect("diagnostics");
    let errors = said.iter().filter(|one| one["severity"] == "error");
    let errors: Vec<_> = errors.map(|one| &one["code"]).collect();
    assert_eq!(errors, ["FG6026"], "the list is no change: {changed}");
}

/// An ignored warning stays in the document with its mark, and its line in the output goes.
#[test]
fn a_kind_of_boundary_warning_is_ignored_by_its_code() {
    let sample = sample();
    let run = ["run", "server", "--dir", "outside"];
    let open = |doc: &Value| -> Vec<String> {
        let rows = doc["warnings"].as_array().expect("the open warnings");
        let codes = rows.iter().map(|row| row["code"].as_str().unwrap());
        codes.map(str::to_owned).collect()
    };
    let before = open(&selected(&sample, &run, &["server.api"]));
    assert!(before.contains(&"FG2044".into()) && before.contains(&"FG2046".into()));
    let out = sample.run(&["improve", "set", "FG2046", "ignored", "--reason", "samples"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let doc = selected(&sample, &run, &["server.api"]);
    let after = open(&doc);
    assert!(after.contains(&"FG2044".into()), "{doc}");
    assert!(!after.contains(&"FG2046".into()), "{doc}");
    assert_eq!(doc["warnings_ignored"], 1, "{doc}");
}

#[test]
fn a_folder_of_two_boundaries_matches_either_and_a_tracked_document_has_its_own_warning() {
    let both = SERVER.replace("[svc/**]", "[svc/**, apps/web/**]");
    let config = [
        ("fastgate.yaml", ""),
        ("boundaries/client.yaml", CLIENT),
        ("boundaries/server.yaml", both.as_str()),
    ];
    let sample = sample();
    sample.write("apps/web/docs/api.json", "a reference");
    sample.config(&config);
    commit(sample.dir.path(), "a tracked document of two boundaries");
    let args = ["run", "server", "--dir", "apps/web"];
    let doc = selected(&sample, &args, &["server.api"]);
    assert!(warning(&doc, "FG2049"), "{doc}");
    assert!(doc.to_string().contains("apps/web/docs/api.json"), "{doc}");
    assert!(!warning(&doc, "FG2045"), "{doc}");
}

/// Nearly every project keeps such files in Git, and no test reads them.
#[test]
fn documents_that_every_project_has_get_no_warning() {
    let sample = sample();
    let documents = ["README.md", "LICENSE", "CHANGELOG.md", "docs/guide.md"];
    for name in documents {
        sample.write(name, "a document");
    }
    commit(sample.dir.path(), "documents");
    for command in ["check", "plan"] {
        let (doc, out) = sample.json(&[command]);
        assert_eq!(code(&out), 0, "{doc}");
        assert!(!warning(&doc, "FG2049"), "{command}: {doc}");
    }
    sample.write("docs/api.json", "{}");
    commit(sample.dir.path(), "data that a test may read");
    let (doc, _) = sample.json(&["check"]);
    let told = (doc["diagnostics"].as_array().unwrap().iter())
        .find(|note| note["code"] == "FG2049")
        .unwrap_or_else(|| panic!("no word of the data: {doc}"));
    let cause = told["cause"].as_str().unwrap();
    assert!(cause.contains("`docs/api.json`"), "{cause}");
    for name in documents {
        assert!(!cause.contains(name), "{cause}");
    }
}

#[test]
fn an_unowned_or_default_ignored_edit_never_runs_the_whole_project() {
    let sample = sample();
    sample.write("apps/web/README.md", "a reference");
    sample.write("outside/extra.rs", "external change");
    let doc = selected(&sample, &["run", "--changed", "HEAD"], &[]);
    assert_eq!(doc["width"], 0, "{doc}");
}

#[test]
fn a_protected_name_among_the_ignored_files_is_only_counted() {
    let sample = sample();
    let token = "private-doc-71";
    sample.write(&format!("apps/web/docs/{token}.json"), "fixture");
    commit(sample.dir.path(), "tracked document");
    let mut command = sample.kept_command();
    command.env("GITHUB_TOKEN", token);
    let out = command.args(["run", "server.api", "--json"]).output();
    let (doc, exit) = crate::common::document(&out.unwrap());
    assert_eq!(exit, 0, "{doc}");
    let mut told = doc["diagnostics"].as_array().unwrap().iter();
    let told = told.find(|d| d["code"] == "FG2049").expect("a warning");
    assert!(!told.to_string().contains(token), "{told}");
    assert!(
        told["cause"].as_str().unwrap().contains("protected"),
        "{told}"
    );
}

#[test]
fn why_answers_in_a_project_without_any_test() {
    let sample = Sample::new();
    sample.write("scripts/check.sh", "echo ok\n");
    sample.config(&[
        ("fastgate.yaml", "checks: { reuse: true }\n"),
        (
            "boundaries/repo.yaml",
            "paths: [scripts/**]\ncustom:\n  links:\n    type: check\n    run: [sh, scripts/check.sh]\n    reads: []\n",
        ),
    ]);
    commit(sample.dir.path(), "check only");

    let (doc, out) = sample.json(&["why", "repo.links"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["target"], "repo.links", "{doc:#}");
    assert_eq!(doc["explanation"]["selection"]["selected"], true, "{doc:#}");

    let (doc, out) = sample.json(&["why", "repo.links", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(
        doc["explanation"]["selection"]["selected"], false,
        "{doc:#}"
    );

    sample.write("scripts/check.sh", "echo edited\n");
    let (doc, out) = sample.json(&["why", "repo.links", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["explanation"]["selection"]["selected"], true, "{doc:#}");
}
