use super::*;

/// What the services of most fixtures are charged. They are small scripts, and the default of 1 GiB
/// for each copy would ask for more than the run of these tests may have left.
const LIGHT_SERVICE: &str = "64MiB";

/// Sets what fastgate charges for a service that names no size of its own.
fn container_memory(p: &Project, size: &str) {
    let text = format!("[resources]\ncontainer-memory='{size}'\n");
    common::write(p.home.path(), ".fastgate/fastgate.toml", &text);
}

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
fn resource_schema_matches_the_loader_and_rejects_other_schema_flags() {
    let p = example();
    let out = p.run(&["config", "schema", "--resource"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let schema: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(schema["properties"]["start"].is_object());
    assert!(schema["properties"].get("kind").is_none());
    for flag in ["--boundary", "--fragment", "--global"] {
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
fn effective_show_names_the_boundary_that_supplied_the_resource() {
    let (doc, out) = example().json(&["config", "show", "--effective", "--json"], &[]);
    assert!(out.status.success());
    let row = doc["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["key"] == "target.bound.resources[0]")
        .unwrap();
    assert_eq!(row["from_key"], "boundary.api.resources[0]", "{row}");
}

#[test]
fn resource_budget_is_global_and_must_be_a_positive_size() {
    let p = example();
    let env = [("FASTGATE_HOME", p.home.path().to_str().unwrap())];
    let global = p.home.path().join("fastgate.toml");
    for value in ["0MiB", "50%", "invalid"] {
        std::fs::write(
            &global,
            format!("[resources]\ncontainer-memory='{value}'\n"),
        )
        .unwrap();
        let out = p.run(&["check"], &env);
        assert!(
            !out.status.success() && stderr(&out).contains("container-memory"),
            "{out:?}"
        );
    }
    std::fs::write(&global, "[resources]\ncontainer-memory='256MiB'").unwrap();
    let out = p.run(&["check"], &env);
    assert!(
        out.status.success() && !stderr(&out).contains("unknown"),
        "{out:?}"
    );
    std::fs::write(
        p.dir.path().join("fastgate.toml"),
        "[resources]\ncontainer-memory='256MiB'",
    )
    .unwrap();
    let out = p.run(&["check"], &env);
    assert!(
        !out.status.success() && stderr(&out).contains("FG2018"),
        "{out:?}"
    );
}

#[test]
fn a_resource_memory_is_a_positive_size_and_its_placeholder_needs_it() {
    let p = example();
    let file = p.dir.path().join(".fastgate/resources/mail.yaml");
    let check = |memory: &str, arg: &str| {
        let text = format!("{memory}inputs: []\nstart: [{{run: [mail, '{arg}']}}]\nstop: []");
        std::fs::write(&file, text).unwrap();
        p.run(&["check"], &[])
    };
    for size in ["0MiB", "50%", "lots", "1g"] {
        let out = check(&format!("memory: {size}\n"), "serve");
        let said = stderr(&out);
        assert!(
            !out.status.success() && said.contains("768MiB") && said.contains("mail.yaml"),
            "{size}: {said}"
        );
    }
    let out = check("", "{memory}");
    let said = stderr(&out);
    assert!(
        !out.status.success() && said.contains("needs the resource's `memory` key"),
        "{said}"
    );
    let out = check("memory: 1.5GiB\n", "{memory}");
    assert!(out.status.success(), "{}", stderr(&out));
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

#[test]
fn check_warns_once_per_added_resource_file_without_running_commands() {
    let p = example();
    let root = p.dir.path();
    std::fs::write(root.join("seed.sql"), "select 1").unwrap();
    std::fs::write(root.join(".fastgate/resources/mail.yaml"),"inputs: []\nidentity: {run: [touch, invoked]}\nstart: [{run: [cat, seed.sql, seed.sql]}]\nstop: []").unwrap();
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(out.status.success(), "{doc}");
    let added = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| {
            d["cause"]
                .as_str()
                .is_some_and(|s| s.contains("seed.sql") && s.contains("inputs"))
        })
        .count();
    assert_eq!(added, 1, "{doc}");
    assert!(!root.join("invoked").exists());
}

#[test]
fn resource_compose_files_following_f_warn_once_each_without_running_docker() {
    let p = example();
    let root = p.dir.path();
    for name in ["stack.yaml", "override.yaml"] {
        std::fs::write(root.join(name), "services: {}\n").unwrap();
    }
    std::fs::write(
        root.join(".fastgate/resources/mail.yaml"),
        r#"inputs: []
start:
  - run: [docker, compose, -p, "{id}", -f, stack.yaml, -f, override.yaml, up, -d, --wait]
stop:
  - run: [sh, -c, 'docker compose -p "$FASTGATE_ID" -f stack.yaml -f override.yaml down -v']
"#,
    )
    .unwrap();
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(out.status.success(), "{doc}");
    for name in ["stack.yaml", "override.yaml"] {
        let matches = doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "FG2062" && d["cause"].as_str().unwrap().contains(name))
            .count();
        assert_eq!(matches, 1, "{doc}");
    }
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
mod prepare;

#[cfg(target_os = "linux")]
mod recipes;

#[test]
fn resource_helpers_warn_on_outside_scripts_even_when_listed() {
    let p = example();
    let root = p.dir.path();
    for file in ["direct", "shell.sh", "nested.py", "data.sh"] {
        common::write_script(&root.join(file), "#!/bin/sh\ntouch invoked\n");
    }
    std::fs::write(
        root.join(".fastgate/resources/mail.yaml"),
        r#"inputs: [direct, shell.sh, data.sh]
start:
  - run: [./direct]
  - run: [sh, shell.sh]
  - run: [sh, -c, 'python3 nested.py']
  - run: [cat, data.sh]
stop: []
"#,
    )
    .unwrap();
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(
        out.status.success() && !root.join("invoked").exists(),
        "{doc}"
    );
    let warnings: Vec<_> = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "FG2062")
        .collect();
    assert_eq!(warnings.len(), 3, "{doc}");
    for file in ["direct", "shell.sh", "nested.py"] {
        assert!(
            warnings.iter().any(|d| {
                let cause = d["cause"].as_str().unwrap();
                cause.contains(file)
                    && cause.contains(".fastgate/resources/scripts/")
                    && cause.contains("inputs")
            }),
            "{doc}"
        );
    }
}

#[test]
fn resource_helpers_inside_the_folder_need_no_extra_declaration() {
    let p = example();
    let root = p.dir.path();
    common::write(root, ".fastgate/resources/scripts/inside.sh", "exit 0");
    std::fs::write(
        root.join(".fastgate/resources/mail.yaml"),
        "inputs: []\nstart: [{run: [sh, .fastgate/resources/scripts/inside.sh]}]\nstop: []",
    )
    .unwrap();
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(
        out.status.success() && !doc.to_string().contains("FG2062"),
        "{doc}"
    );
}

#[test]
fn warm_resource_checks_the_release_script() {
    let p = example();
    let root = p.dir.path();
    common::write(
        root,
        ".fastgate/resources/first.yaml",
        "inputs: []\nstart: [{run: [touch, launched]}]\nstop: []",
    );
    common::write(
        root,
        ".fastgate/resources/mail.yaml",
        r#"inputs: []
prepare: [{run: [touch, prepared]}]
release: [{run: [sh, cleanup.sh]}]
max-copies: 3
start: [{run: [touch, launched]}]
ready: [{run: ['true']}]
stop: []
"#,
    );
    common::write(root, "cleanup.sh", "exit 0");
    let path = root.join(".fastgate/boundaries/api.toml");
    std::fs::write(
        &path,
        std::fs::read_to_string(&path)
            .unwrap()
            .replace("['mail']", "['first','mail']"),
    )
    .unwrap();
    common::commit(root, "warm resource");
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(
        out.status.success() && doc.to_string().contains("cleanup.sh"),
        "{doc}"
    );
}
