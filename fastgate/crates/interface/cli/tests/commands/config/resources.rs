use super::*;

fn example() -> Project {
    Project::new(&[
        ("fastgate.toml", ""),
        (
            ".fastgate/resources/mail.yaml",
            "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []",
        ),
        (
            ".fastgate/boundaries/api.toml",
            "paths=['**']\nresources=['mail']\n[target.suite]\nrunner='parts'\nparts=['bound']\n[target.bound]\nselection='opt-in'\nrunner='command'\ncommand=['touch','ran']\n[target.plain]\nrunner='command'\ncommand=['true']\nresources=[]",
        ),
    ])
}

#[test]
fn check_show_and_explain_report_bindings_and_origins_without_an_engine() {
    let p = example();
    for args in [
        &["check"][..],
        &["config", "show", "--effective"],
        &["config", "explain", "bound", "resources"],
    ] {
        let out = p.run(args, &[]);
        assert!(out.status.success(), "{args:?} {}", stderr(&out));
        if args[0] == "config" {
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(text.contains("mail") && text.contains("api.toml"), "{text}");
        }
    }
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
fn unavailable_resources_stop_direct_and_parts_runs_before_reuse_or_launch() {
    let p = example();
    let api = p.dir.path().join(".fastgate/boundaries/api.toml");
    let text = std::fs::read_to_string(&api).unwrap();
    std::fs::write(
        api,
        text.replace("runner='command'\ncommand=['touch','ran']", "runner='go'"),
    )
    .unwrap();
    for name in ["bound", "suite"] {
        let out = p.run(&["run", name], &[]);
        let why = stderr(&out);
        assert!(
            why.contains("mail") && why.contains("bound") && why.contains("not yet"),
            "{why}"
        );
        assert!(!out.status.success() && !p.dir.path().join("ran").exists());
    }
}

#[test]
fn an_unselected_resource_does_not_block_a_plain_target() {
    let out = example().run(&["run", "plain"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn resource_explanation_tracks_override_and_hides_sensitive_service_values() {
    let p = example();
    let source = p.dir.path().join(".fastgate/resources/mail.yaml");
    let mut text = std::fs::read_to_string(&source).unwrap();
    text.push_str("\nready: [{run: [check], env: {API_TOKEN: 'hidden-fixture-token'}}]\n");
    std::fs::write(source, text).unwrap();
    let (doc, out) = p.json(&["config", "show", "--effective", "--json"], &[]);
    assert!(out.status.success() && !doc.to_string().contains("hidden-fixture-token"));
    let mut rows = doc["values"].as_array().unwrap().iter();
    let row = rows.find(|row| row["key"] == "target.bound.resources[0]");
    assert_eq!(
        row.unwrap()["from_key"],
        "boundary.api.resources[0]",
        "{doc}"
    );
    for (name, expected) in [
        ("bound", serde_json::json!(["mail"])),
        ("plain", serde_json::json!([])),
    ] {
        let (doc, out) = p.json(&["config", "explain", name, "resources", "--json"], &[]);
        assert!(out.status.success(), "{doc}");
        assert_eq!(doc["value"], expected, "{doc}");
        assert_eq!(doc["in_pass_key"], true, "{doc}");
        assert!(
            doc["winner"]["file"]
                .as_str()
                .unwrap()
                .ends_with("api.toml"),
            "{doc}"
        );
    }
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
fn a_superseded_container_declaration_cannot_create_a_service() {
    let service = "kind: container\nimage: mail:1\nport: 8080\nhealth: {tcp: true}";
    let p = Project::new(&[
        ("fastgate.toml", ""),
        (".fastgate/resources/team/web.yaml", service),
        (
            ".fastgate/boundaries/api.toml",
            "paths=['**']\nresources=['web']\n[target.a]\nrunner='command'\ncommand=['touch','ran']",
        ),
    ]);
    let out = p.run(&["run", "a"], &[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("web.yaml"), "{}", stderr(&out));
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
