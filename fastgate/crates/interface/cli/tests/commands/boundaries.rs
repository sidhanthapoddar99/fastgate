//! The public entry check, explicit test scopes and the three location warnings.

use crate::common::{Sample, code, commit};
use serde_json::Value;
use std::fs;

const CONFIG: &str = r#"
[boundary.client]
paths = ["apps/web/**", "apps/admin/**"]

[boundary.server]
paths = ["svc/**"]

[target.browser]
boundary = "client"
runner = "command"
command = ["true"]

[target.dashboard]
boundary = "client"
runner = "command"
command = ["true"]
selection = "opt-in"

[target.api]
boundary = "server"
runner = "command"
command = ["true"]
"#;

fn sample(warnings: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!("{CONFIG}\n[warnings]\n{warnings}"),
    );
    for name in [
        "apps/web/view.js",
        "apps/admin/panel.js",
        "svc/main.go",
        "outside/extra.rs",
    ] {
        sample.write(name, "");
    }
    commit(sample.dir.path(), "two boundaries");
    sample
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
    let mut names: Vec<_> = doc["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, want, "{doc}");
    doc
}

#[test]
fn missing_project_stops_project_work_before_opening_the_home_and_names_init() {
    let sample = Sample::without_home();
    fs::remove_file(sample.dir.path().join("fastgate.toml")).unwrap();
    for args in [
        &["run"][..],
        &["gate"],
        &["check"],
        &["plan"],
        &["lint"],
        &["typecheck"],
        &["why", "browser"],
        &["times"],
        &["last"],
        &["drift"],
        &["status"],
        &["config", "show"],
        &["config", "explain", "browser", "case-limit"],
        &["config", "migrate"],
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
        &["config", "migrate", "--global"],
        &["db", "status"],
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
    let sample = sample("");
    sample.write("outside/nested/.git/HEAD", "ref: refs/heads/main\n");
    sample.write("outside/nested/custom.toml", CONFIG);
    for args in [
        &["--dir", "outside/nested", "status"][..],
        &["--dir", "outside/nested", "plan", "--config", "custom.toml"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2043", "{doc}");
    }
    let (doc, out) = sample.json(&["--dir", "apps/web", "plan"]);
    assert_eq!(code(&out), 0, "{doc}");
}

#[test]
fn named_boundary_and_all_are_unions_including_opt_in_targets() {
    let sample = sample("");
    selected(
        &sample,
        &["run", "client", "browser"],
        &["browser", "dashboard"],
    );
    for args in [
        &["run", "--all"][..],
        &["--all"],
        &["run", "api", "client", "api"],
    ] {
        selected(&sample, args, &["api", "browser", "dashboard"]);
    }
    for args in [&["run", "--all", "api"], &["run", "missing", "browser"]] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{doc}");
    }
}

#[test]
fn named_boundary_caps_changed_selection() {
    let sample = sample("");
    sample.write("apps/web/view.js", "new");
    sample.write("svc/main.go", "new");
    selected(&sample, &["run", "server", "--changed", "HEAD"], &["api"]);
}

#[test]
fn boundary_warnings_are_independent_and_the_root_is_a_valid_start() {
    let sample = sample("");
    let doc = selected(&sample, &["run", "api"], &["api"]);
    assert!(
        warning(&doc, "FG2046") && doc.to_string().contains("outside/extra.rs"),
        "{doc}"
    );
    assert!(
        !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
        "{doc}"
    );
    let doc = selected(&sample, &["run", "api", "--dir", "outside"], &["api"]);
    assert!(warning(&doc, "FG2044"), "{doc}");
    let doc = selected(&sample, &["run", "api", "--dir", "apps/web"], &["api"]);
    assert!(warning(&doc, "FG2045"), "{doc}");
    let doc = selected(
        &sample,
        &["run", "client", "--dir", "apps/admin"],
        &["browser", "dashboard"],
    );
    assert!(
        !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
        "{doc}"
    );
}

#[test]
fn boundary_warnings_can_be_suppressed_by_kind_or_by_directory() {
    for config in [
        "project-dir-check=false",
        "outside-boundaries=false\nother-boundary=false",
    ] {
        let sample = sample(config);
        for dir in ["outside", "apps/admin"] {
            let doc = selected(&sample, &["run", "api", "--dir", dir], &["api"]);
            assert!(
                !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
                "{doc}"
            );
            assert!(warning(&doc, "FG2046"), "{doc}");
        }
    }
    let sample = sample("unowned-code=false");
    let doc = selected(&sample, &["run", "api", "--dir", "outside"], &["api"]);
    assert!(!warning(&doc, "FG2046") && warning(&doc, "FG2044"), "{doc}");
}

#[test]
fn overlapping_folders_match_either_boundary_and_force_include_has_its_own_warning() {
    let sample = sample("");
    sample.write("apps/web/docs/api.json", "a reference");
    let config = CONFIG.replace(
        "paths = [\"svc/**\"]",
        "paths = [\"svc/**\", \"apps/web/**\"]\ninclude = [\"apps/web/docs/api.json\"]",
    );
    sample.write("fastgate.toml", &config);
    commit(
        sample.dir.path(),
        "a tracked document included by a second boundary",
    );
    let args = ["run", "api", "--dir", "apps/web"];
    let doc = selected(&sample, &args, &["api"]);
    assert!(warning(&doc, "FG2049") && warning(&doc, "FG2050"), "{doc}");
    assert!(doc.to_string().contains("apps/web/docs/api.json"), "{doc}");
    assert!(!warning(&doc, "FG2045"), "{doc}");
    sample.write(
        "fastgate.toml",
        &format!("{config}\n[warnings]\ntracked-ignored=false\nforce-include=false\n"),
    );
    let doc = selected(&sample, &args, &["api"]);
    assert!(
        !warning(&doc, "FG2049") && !warning(&doc, "FG2050"),
        "{doc}"
    );
    assert!(warning(&doc, "FG2046"), "{doc}");
}

/// Nearly every project keeps such files in Git, and no test reads them.
#[test]
fn documents_that_every_project_has_get_no_warning() {
    let sample = sample("");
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
    let sample = sample("");
    sample.write("apps/web/README.md", "a reference");
    sample.write("outside/extra.rs", "external change");
    let doc = selected(&sample, &["run", "--changed", "HEAD"], &[]);
    assert_eq!(doc["width"], 0, "{doc}");
}

#[test]
fn a_literal_include_warns_even_before_the_file_is_added_to_git() {
    let sample = sample("");
    sample.write("apps/web/README.md", "pending");
    sample.write(
        "fastgate.toml",
        &format!("include = ['apps/web/README.md']\n{CONFIG}"),
    );
    let (doc, out) = sample.json(&["plan"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(!warning(&doc, "FG2049") && warning(&doc, "FG2050"), "{doc}");
    assert!(
        doc.to_string().contains("client → apps/web/README.md"),
        "{doc}"
    );
}

const OVERLAP: &str = r#"
[boundary.app]
paths = ["app/**", "lib/**"]

[boundary.lib]
paths = ["lib/**"]

[target.whole]
boundary = "app"
runner = "parts"
parts = ["one", "two"]

[target.one]
boundary = "app"
selection = "opt-in"
runner = "command"
command = ["sh", "app/one.sh"]

[target.two]
boundary = "app"
selection = "opt-in"
runner = "command"
command = ["sh", "app/two.sh"]

[target.small]
boundary = "lib"
runner = "command"
command = ["sh", "lib/small.sh"]
covered-by = ["whole"]
"#;

/// Two boundaries that both own `lib/`, a target with parts, and one that it covers.
fn overlap(more: &str) -> Sample {
    let sample = Sample::new();
    sample.write("fastgate.toml", &format!("{OVERLAP}{more}"));
    for name in ["app/one.sh", "app/two.sh", "lib/small.sh"] {
        sample.write(name, "exit 0\n");
    }
    commit(sample.dir.path(), "two boundaries that overlap");
    sample
}

fn left_out<'a>(doc: &'a Value, name: &str) -> &'a str {
    let mut rows = doc["left_out"].as_array().unwrap().iter();
    let row = rows.find(|row| row["target"] == name);
    row.unwrap_or_else(|| panic!("{name} ran: {doc}"))["why"]
        .as_str()
        .unwrap()
}

#[test]
fn a_boundary_and_all_run_each_part_once_and_leave_out_what_another_target_covers() {
    let sample = overlap("");
    for args in [&["run", "--all"][..], &["run", "app", "lib"]] {
        let doc = selected(&sample, args, &["whole"]);
        for name in ["one", "two", "small"] {
            assert_eq!(left_out(&doc, name), "covered by whole", "{args:?}: {doc}");
        }
        assert_eq!(doc["cases"]["selected"], 2, "{doc}");
    }
    selected(&sample, &["run", "lib"], &["small"]);
}

#[test]
fn a_target_typed_by_name_runs_unless_it_is_a_part_of_one_that_runs() {
    let sample = overlap("");
    selected(&sample, &["run", "app", "small"], &["small", "whole"]);
    selected(&sample, &["run", "one", "whole"], &["whole"]);
    selected(&sample, &["run", "one"], &["one"]);
}

#[test]
fn a_changed_boundary_runs_each_part_once() {
    let sample = overlap("");
    sample.write("app/one.sh", "true\n");
    let args = ["run", "app", "--changed", "HEAD"];
    let doc = selected(&sample, &args, &["whole"]);
    assert_eq!(left_out(&doc, "one"), "covered by whole", "{doc}");
}

#[test]
fn one_case_is_looked_for_in_the_part_and_in_the_target_that_holds_it() {
    let sample = overlap("");
    let ran = |case: &str| {
        let (doc, out) = sample.json(&["run", "app", "--case", case]);
        assert_eq!(code(&out), 0, "{case}: {doc}");
        assert_eq!(doc["cases"]["selected"], 1, "{case}: {doc}");
        let rows = doc["targets"].as_array().unwrap().clone();
        let hit = rows.iter().find(|row| row["cases"]["selected"] == 1);
        hit.unwrap()["name"].as_str().unwrap().to_owned()
    };
    assert_eq!(ran("one"), "one");
    assert_eq!(ran("one::one"), "whole");
}

const AGAIN: &str = r#"
[target.again]
boundary = "lib"
runner = "command"
command = ["sh", "lib/small.sh"]
"#;

#[test]
fn a_case_that_two_targets_judge_is_counted_as_overlap() {
    let sample = overlap(AGAIN);
    let doc = selected(&sample, &["run", "lib", "--no-cache"], &["again", "small"]);
    assert_eq!(doc["cases"]["selected"], 2, "{doc}");
    assert_eq!(doc["cases"]["overlap"], 1, "{doc}");
    let rows = doc["targets"].as_array().unwrap();
    let of = |name: &str| &rows.iter().find(|row| row["name"] == name).unwrap()["cases"];
    assert!(of("again").get("overlap").is_none(), "{doc}");
    assert_eq!(of("small")["overlap"], 1, "{doc}");
    let out = sample.run(&["run", "lib", "--no-cache", "--agent"]);
    let said = crate::common::stdout(&out);
    assert!(said.contains("2 cases, 1 overlap"), "{said}");
    // A pass that is reused judges nothing, so nothing is judged twice.
    selected(&sample, &["run", "lib"], &["again", "small"]);
    let doc = selected(&sample, &["run", "lib"], &["again", "small"]);
    assert!(doc["cases"].get("overlap").is_none(), "{doc}");
}

#[test]
fn check_names_two_targets_that_run_the_same_tests_until_one_covers_the_other() {
    let found = |more: &str| {
        let sample = overlap(more);
        let (doc, out) = sample.json(&["check"]);
        assert_eq!(code(&out), 0, "{doc}");
        warning(&doc, "FG4023").then(|| doc.to_string())
    };
    assert_eq!(found(""), None);
    let said = found(AGAIN).expect("a warning");
    assert!(
        said.contains("`small` runs the same tests as `again`"),
        "{said}"
    );
    assert!(said.contains("give each its own tests with"), "{said}");
    assert_eq!(found(&format!("{AGAIN}covered-by = [\"small\"]\n")), None);
    // A part runs inside its parent, so the parent is the one that can cover another target.
    let part = AGAIN.replace("lib/small.sh", "app/one.sh");
    let said = found(&part).expect("a warning");
    assert!(
        said.contains("`again` runs the same tests as `one`, a part of `whole`,"),
        "{said}"
    );
    assert!(said.contains("a part of `whole`"), "{said}");
    assert_eq!(found(&format!("{part}covered-by = [\"whole\"]\n")), None);
    assert_eq!(found(&format!("{AGAIN}env = {{ MODE = \"b\" }}\n")), None);
}

#[test]
fn a_plan_names_every_boundary_that_owns_a_path() {
    let sample = overlap("");
    let (doc, out) = sample.json(&["plan", "--explain", "lib/small.sh"]);
    assert_eq!(code(&out), 0, "{doc}");
    let path = &doc["paths"][0];
    let owners = [&path["owner"], &path["also_owned"][0]["owner"]];
    assert!(
        owners.contains(&&Value::from("app")) && owners.contains(&&Value::from("lib")),
        "{doc}"
    );
    assert_eq!(path["also_owned"][0]["rule"]["glob"], "lib/**", "{doc}");
    let (doc, _) = sample.json(&["plan", "--explain", "app/one.sh"]);
    assert_eq!(
        doc["paths"][0]["also_owned"],
        serde_json::json!([]),
        "{doc}"
    );
}

#[test]
fn protected_ignored_examples_are_counted_even_when_force_included() {
    let sample = sample("");
    let token = "private-doc-71";
    sample.write("apps/web/docs/private-doc-71.json", "fixture");
    let config = CONFIG.replace(
        "paths = [\"svc/**\"]",
        "paths = [\"svc/**\",\"apps/web/**\"]\ninclude = [\"apps/web/docs/*.json\"]",
    );
    sample.write("fastgate.toml", &config);
    commit(sample.dir.path(), "tracked document");
    let out = sample
        .kept_command()
        .env("GITHUB_TOKEN", token)
        .args(["run", "api", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0);
    for code in ["FG2049", "FG2050"] {
        let d = doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == code)
            .expect("warning");
        assert!(!d.to_string().contains(token));
        assert!(d["cause"].as_str().unwrap().contains("protected"));
    }
}
