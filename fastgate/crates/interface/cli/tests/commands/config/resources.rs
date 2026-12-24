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

/// The files that the commands of a resource name and its `inputs` do not list, each once: what a
/// command reads, a Compose file after `-f`, and a script that it runs. A listed script can read
/// more, so it is told too, and one in the folder for scripts never is. No command starts.
#[test]
fn check_warns_once_of_each_file_that_a_resource_uses_without_starting_a_command() {
    let p = example();
    let root = p.dir.path();
    let recipes = [
        (
            "seed",
            "inputs: []\nidentity: {run: [touch, invoked]}\nstart: [{run: [cat, seed.sql, seed.sql]}]\nstop: []\n",
        ),
        (
            "stack",
            r#"inputs: []
start:
  - run: [docker, compose, -p, "{id}", -f, stack.yaml, -f, override.yaml, up, -d, --wait]
stop:
  - run: [sh, -c, 'docker compose -p "$FASTGATE_ID" -f stack.yaml -f override.yaml down -v']
"#,
        ),
        (
            "mail",
            r#"inputs: [direct, shell.sh, data.sh]
start:
  - run: [./direct]
  - run: [sh, shell.sh]
  - run: [sh, -c, 'python3 nested.py']
  - run: [cat, data.sh]
  - run: [sh, .fastgate/resources/scripts/inside.sh]
stop: []
"#,
        ),
        (
            "warm",
            r#"inputs: []
prepare: [{run: [touch, invoked]}]
release: [{run: [sh, cleanup.sh]}]
max-copies: 3
start: [{run: [touch, invoked]}]
ready: [{run: ['true']}]
stop: []
"#,
        ),
    ];
    for (name, recipe) in recipes {
        common::write(root, &format!(".fastgate/resources/{name}.yaml"), recipe);
    }
    for file in ["stack.yaml", "override.yaml", "seed.sql"] {
        common::write(root, file, "services: {}\n");
    }
    for file in ["direct", "shell.sh", "nested.py", "data.sh", "cleanup.sh"] {
        common::write_script(&root.join(file), "#!/bin/sh\ntouch invoked\n");
    }
    common::write(root, ".fastgate/resources/scripts/inside.sh", "exit 0");
    let api = root.join(".fastgate/boundaries/api.toml");
    let text = std::fs::read_to_string(&api).unwrap();
    let text = text.replace("['mail']", "['seed','stack','mail','warm']");
    std::fs::write(api, text).unwrap();
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(
        out.status.success() && !root.join("invoked").exists(),
        "{doc}"
    );
    let mut told: Vec<_> = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|told| told["code"] == "FG2062")
        .map(|told| told["cause"].as_str().unwrap())
        .collect();
    let moves = "Move it to `.fastgate/resources/scripts/` or list everything it reads in `inputs`";
    let mut missing = Vec::new();
    for (resource, file, script) in [
        ("seed", "seed.sql", false),
        ("stack", "stack.yaml", false),
        ("stack", "override.yaml", false),
        ("mail", "direct", true),
        ("mail", "shell.sh", true),
        ("mail", "nested.py", true),
        ("warm", "cleanup.sh", true),
    ] {
        let of = |cause: &&str| {
            let [resource, file] = [resource, file].map(|name| format!("`{name}`"));
            let says = cause.contains(moves) == script && cause.contains("inputs");
            says && cause.contains(&resource) && cause.contains(&file)
        };
        match told.iter().position(of) {
            Some(at) => drop(told.remove(at)),
            None => missing.push(file),
        }
    }
    assert!(
        missing.is_empty() && told.is_empty(),
        "missing {missing:?}, beyond {told:?}"
    );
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
