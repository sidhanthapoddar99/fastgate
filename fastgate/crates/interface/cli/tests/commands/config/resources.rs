use super::*;

const MAIL: &str = ".fastgate/resources/mail.yaml";
const PLAIN: &str = ".fastgate/boundaries/plain.yaml";
const SERVICE: &str = "\
services:
  top: { run: [mail, serve], cleanup: ['true'], reads: [] }
";
/// Its check uses the service, and only its name starts it.
const BOUND: &str = "\
paths: [api/**]
custom:
  bound: { type: test, when: asked, run: [touch, ran], reads: [], resources: [mail.top] }
";
const FREE: &str = "\
paths: [plain/**]
custom:
  words: { type: test, run: ['true'], reads: [] }
";
fn example() -> Project {
    Project::new(&[(MAIN, ""), (MAIL, SERVICE), (API, BOUND), (PLAIN, FREE)])
}

#[test]
fn check_show_and_explain_report_the_service_and_its_place_without_an_engine() {
    let p = example();
    let out = p.run(&["check"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = p.run(&["config", "show", "--effective"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("mail.top") && text.contains("api.yaml"),
        "{text}"
    );
}

#[test]
fn the_resource_schema_goes_with_no_other_schema_flag() {
    let p = example();
    let out = p.run(&["config", "schema", "--resource"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let schema: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(schema["properties"]["services"].is_object());
    for flag in [
        "--boundary",
        "--recipe",
        "--rules",
        "--skip",
        "--home",
        "--language=rust",
    ] {
        assert_eq!(
            p.run(&["config", "schema", "--resource", flag], &[])
                .status
                .code(),
            Some(2)
        );
    }
}

#[test]
fn a_service_that_a_runner_cannot_give_each_test_stops_the_run_before_a_launch() {
    let go = "\
language: go
paths: [api/**]
lint: false
format: false
typecheck: false
test:
  bound: { resources: [mail.top: { refresh: each-test }] }
";
    let p = Project::new(&[
        (MAIN, ""),
        (
            MAIL,
            "services:\n  top:\n    run: [mail, serve]\n    refresh: { run: ['true'] }\n    \
             cleanup: ['true']\n    reads: []\n",
        ),
        (API, go),
        ("api/go.mod", "module example.com/api\n\ngo 1.24\n"),
        ("api/api_test.go", "package api\n"),
    ]);
    let out = p.run(&["run", "api.bound"], &[]);
    let why = stderr(&out);
    assert!(!out.status.success(), "{why}");
    assert!(why.contains("its own copy of `mail.top`"), "{why}");
}

#[test]
fn an_unselected_service_does_not_block_another_check() {
    let out = example().run(&["run", "plain.words"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn a_service_shows_its_source_and_hides_its_secrets() {
    let secret = "services:\n  top:\n    run: [mail, serve]\n    cleanup: ['true']\n    \
                  reads: []\n    env: { API_TOKEN: hidden-fixture-token }\n";
    let p = Project::new(&[(MAIN, ""), (MAIL, secret), (API, BOUND)]);
    let (doc, out) = p.json(&["config", "show", "--effective", "--json"], &[]);
    assert!(out.status.success(), "{doc}");
    assert!(!doc.to_string().contains("hidden-fixture-token"), "{doc}");
    let mut rows = doc["values"].as_array().unwrap().iter();
    let place = rows.find(|row| row["key"] == "api.bound.resources");
    let place = place.unwrap_or_else(|| panic!("no row of the service: {doc}"));
    assert_eq!(place["source"]["file"], API, "{doc}");
}

#[test]
fn resource_status_and_repeat_gc_need_no_project_or_engine_for_an_empty_home() {
    let p = Project::new(&[]);
    for verb in ["status", "gc", "gc"] {
        let (doc, out) = p.json(&["resources", verb, "--json"], &[]);
        assert!(out.status.success(), "{doc}");
        assert_eq!(doc["resources"], serde_json::json!([]), "{doc}");
        use crate::commands::schemas::{bundled, check, validator};
        let schema = bundled(&format!("resources-{verb}.json"));
        check(&validator(&schema), &doc, verb);
    }
}

#[test]
fn a_file_with_words_that_no_service_has_stops_the_run() {
    let service = "kind: container\nimage: mail:1\nport: 8080\n";
    let p = Project::new(&[(MAIN, ""), (MAIL, service), (API, BOUND)]);
    let out = p.run(&["run", "api.bound"], &[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("mail.yaml"), "{}", stderr(&out));
    assert!(!p.dir.path().join("ran").exists());
}

#[cfg(target_os = "linux")]
mod workers;

#[cfg(target_os = "linux")]
mod cleanup;

#[cfg(target_os = "linux")]
mod live;

#[cfg(target_os = "linux")]
mod manager;

#[cfg(target_os = "linux")]
mod page;
