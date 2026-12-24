use super::*;

const MAIL: &str = ".fastgate/resources/mail.yaml";
const SERVICE: &str =
    "inputs: []\nstart:\n  - run: [mail, serve, '{port}']\n    env: {MODE: 'test'}\nstop: []\n";
const BOUND: &str = "paths = ['api/**']\nresources = ['mail']\n";

#[test]
fn two_boundaries_share_one_resource_without_starting_an_engine() {
    let web = api(BOUND)
        .replace("api", "web")
        .replace("target.t", "target.w");
    let loaded = loads(&[(MAIL, SERVICE), (API, &api(BOUND)), (WEB, &web)]);
    for leaf in ["t", "w"] {
        assert!(loaded.tree.at(&["target", leaf, "resources"]).is_some());
    }
}

#[test]
fn resource_files_reject_bad_names_wrong_extensions_and_case_collisions() {
    for name in [
        "bad name.yaml",
        "nested/Mail.yaml",
        "nested/db.toml",
        "notes.txt",
    ] {
        let path = format!(".fastgate/resources/{name}");
        let errors = refused(&[(MAIL, SERVICE), (API, &api(BOUND)), (&path, SERVICE)]);
        assert!(
            errors
                .iter()
                .any(|e| e.1.contains("resources") || e.3.contains("resources")),
            "{errors:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn resource_links_are_refused() {
    let (dir, _) = project(&[(API, &api("paths=['api/**']")), ("safe.yaml", SERVICE)]);
    let root = dir.path();
    std::fs::create_dir(root.join(".fastgate/resources")).unwrap();
    std::os::unix::fs::symlink(root.join("safe.yaml"), root.join(MAIL)).unwrap();
    assert!(
        load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml")
        )))
        .is_err()
    );
}

#[test]
fn resources_reject_includes_and_local_overrides() {
    for (path, text) in [
        ("fastgate.toml", "[resource.mail]\nimage='other'"),
        (".fastgate/local/me.toml", "[target.t]\nresources=[]"),
        (".fastgate/local/me.toml", "[boundary.api]\nresources=[]"),
    ] {
        let why = refused(&[(MAIL, SERVICE), (API, &api(BOUND)), (path, text)]);
        assert!(why.iter().any(|e| e.0 == "FG2018"), "{why:?}");
    }
    refused(&[
        (MAIL, &format!("include: ['x']\n{SERVICE}")),
        (API, &api(BOUND)),
    ]);
}

#[test]
fn only_test_leaves_inherit_resources() {
    let mixed = format!(
        "{}\n[target.l]\nrunner='ruff'\nversion='1.2.3'\nrung='lint'\n[target.c]\nrunner='command'\ncommand=['true']\nrung='check'",
        api(BOUND)
    );
    let loaded = loads(&[(MAIL, SERVICE), (API, &mixed)]);
    for name in ["l", "c"] {
        assert!(loaded.tree.at(&["target", name, "resources"]).is_none());
    }
}

#[test]
fn explicit_lists_replace_or_clear_the_boundary_default() {
    let text = format!(
        "{}resources=[]\n[target.b]\nrunner='command'\ncommand=['true']\nresources=['other']",
        api(BOUND)
    );
    let loaded = loads(&[
        (MAIL, SERVICE),
        (".fastgate/resources/other.yaml", SERVICE),
        (API, &text),
    ]);
    for (name, len) in [("t", 0), ("b", 1)] {
        let v = &loaded
            .tree
            .at(&["target", name, "resources"])
            .unwrap()
            .value;
        assert!(matches!(v,crate::config::tree::Value::Array(a) if a.len()==len));
    }
}

#[test]
fn uses_does_not_lend_resources_and_parts_keep_their_leaf_bindings() {
    let text = format!(
        "{}selection='opt-in'\n[target.p]\nrunner='parts'\nparts=['t']",
        api(BOUND)
    );
    let web = api("paths=['web/**']\nuses=['api']").replace("target.t", "target.w");
    let loaded = loads(&[(MAIL, SERVICE), (API, &text), (WEB, &web)]);
    for name in ["p", "w"] {
        assert!(loaded.tree.at(&["target", name, "resources"]).is_none());
    }
    assert!(loaded.tree.at(&["target", "t", "resources"]).is_some());
}

#[test]
fn explicit_resources_on_checks_or_parts_fail_with_fg6002() {
    for def in [
        "runner='parts'\nparts=['t']",
        "runner='command'\nrung='check'\ncommand=['true']",
        "runner='ruff'\nversion='1.2.3'\nrung='lint'",
    ] {
        let text = format!("{}\n[target.x]\n{def}\nresources=[]", api(BOUND));
        let why = refused(&[(MAIL, SERVICE), (API, &text)]);
        assert!(
            why.iter()
                .any(|e| e.0 == "FG6002" && e.3.contains("resources")),
            "{why:?}"
        );
    }
}

#[test]
fn check_warns_about_unused_resources_without_refusing_load() {
    let loaded = loads(&[(MAIL, SERVICE), (API, &api("paths=['api/**']"))]);
    assert!(loaded.warnings.iter().any(|w| w.cause.contains("mail")));
}

#[test]
fn opt_in_leaves_count_when_checking_unused_resources() {
    let loaded = loads(&[
        (MAIL, SERVICE),
        (API, &format!("{}selection='opt-in'", api(BOUND))),
    ]);
    assert!(!loaded.warnings.iter().any(|w| w.cause.contains("mail")));
}

#[test]
fn unknown_and_duplicate_resources_name_the_source() {
    for list in ["'wrong'", "'mail','mail'"] {
        let why = refused(&[(MAIL, SERVICE), (API, &api(&BOUND.replace("'mail'", list)))]);
        assert!(why.iter().any(|e| e.1 == API && e.2 == Some(2)), "{why:?}");
    }
}

#[test]
fn command_resource_rejects_bad_arguments_globs_and_environment() {
    for (before, after) in [
        ("inputs: []", "inputs: ['../escape']"),
        ("inputs: []", "inputs: ['[']"),
        ("[mail, serve, '{port}']", "[]"),
        ("[mail, serve, '{port}']", "['']"),
        ("'{port}'", "'{unknown}'"),
        ("'{port}'", "'{identity}'"),
        ("mail, serve", "'{dir}', serve"),
        ("MODE", "FASTGATE_ID"),
        ("MODE", "FASTGATE_HOME"),
        ("MODE", "bad=name"),
        ("run: [mail", "background: true\n    run: [mail"),
    ] {
        let why = refused(&[(MAIL, &SERVICE.replace(before, after)), (API, &api(BOUND))]);
        assert!(why.iter().any(|e| e.1 == MAIL), "{after} {why:?}");
    }
}

/// The memory of a resource is a size above zero, and `{memory}` stands for it.
#[test]
fn a_memory_is_a_size_above_zero_and_its_placeholder_needs_one() {
    let bound = api(BOUND);
    let recipe = |memory: &str| memory.to_owned() + &SERVICE.replace("{port}", "{memory}");
    for size in ["0MiB", "50%", "lots", "1g"] {
        let why = refused(&[(MAIL, &recipe(&format!("memory: {size}\n"))), (API, &bound)]);
        let told = |e: &(_, String, _, String)| e.1 == MAIL && e.3.contains("768MiB");
        assert!(why.iter().any(told), "{size}: {why:?}");
    }
    let why = refused(&[(MAIL, &recipe("")), (API, &bound)]);
    let needs = "needs the resource's `memory` key";
    assert!(why.iter().any(|e| e.3.contains(needs)), "{why:?}");
    loads(&[(MAIL, &recipe("memory: 1.5GiB\n")), (API, &bound)]);
}

/// The memory that a service without a size of its own counts for is a matter of the machine, so only
/// the global config sets it.
#[test]
fn the_memory_of_every_service_is_a_size_in_the_global_config_alone() {
    let (dir, _) = project(&[(API, &api("paths=['api/**']"))]);
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let with = |size: &str| {
        let text = format!("[resources]\ncontainer-memory='{size}'\n");
        std::fs::write(home.join("fastgate.toml"), text).unwrap();
        let project = Find::File(dir.path().join("fastgate.toml"));
        load(&LoadOptions {
            home: Some(home.clone()),
            ..LoadOptions::files_only(project)
        })
    };
    for size in ["0MiB", "50%", "invalid"] {
        let Err(faults) = with(size) else {
            panic!("{size} is no size")
        };
        let told = |fault: &Diagnostic| fault.cause.contains("container-memory");
        assert!(faults.iter().any(told), "{size}: {faults:?}");
    }
    let loaded = with("256MiB").unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let own = "[resources]\ncontainer-memory='256MiB'\n";
    let why = refused(&[("fastgate.toml", own)]);
    assert!(why.iter().any(|e| e.0 == "FG2018"), "{why:?}");
}

#[test]
fn resource_files_count_toward_config_trust() {
    let (root, result) = project(&[(MAIL, SERVICE), (API, &api(BOUND))]);
    let loaded = result.unwrap();
    // The loader resolves the project's folder, and macOS reaches a temporary one through a link.
    let path = root.path().canonicalize().unwrap().join(MAIL);
    assert!(loaded.keyed_configs().any(|p| p == &path));
    let stable = || loaded.unchanged(std::time::Instant::now() + std::time::Duration::from_secs(5));
    assert!(stable());
    std::fs::write(path, SERVICE.replace("serve", "check")).unwrap();
    assert!(!stable());
}

#[test]
fn command_environment_is_private_to_the_step() {
    let database = "[database.orders]\nimage='postgres:18'\nschemas=['app']\ninputs=['fastgate.toml']\nbuild-template=['true']\nenv={MODE='{url}'}";
    let text = format!("{}database='orders'", api(BOUND));
    loads(&[(MAIL, SERVICE), ("fastgate.toml", database), (API, &text)]);
}

#[test]
fn overriding_a_target_cannot_hide_an_invalid_default() {
    let why = refused(&[(API, &format!("{}resources=[]", api(BOUND)))]);
    assert!(
        why.iter()
            .any(|e| e.3.contains("unknown resource") && e.1 == API),
        "{why:?}"
    );
}

#[test]
fn one_missing_boundary_resource_gives_one_diagnostic() {
    let text = format!(
        "{}\n[target.other]\nrunner='command'\ncommand=['true']",
        api(BOUND)
    );
    let why = refused(&[(API, &text)]);
    assert_eq!(why.len(), 1, "{why:?}");
}

const NESTED: &str = ".fastgate/resources/clients/dev/mail.yaml";
const YAML: &str = "inputs: []\nstart: [{run: [serve]}]\nstop: []\n";

#[test]
fn yaml_resources_use_the_stem_and_preserve_yaml12_strings_and_locations() {
    let service = format!(
        "{YAML}identity:\n  run: [identify, '*.sql']\n  env:\n    SEND: no\n    MODE: on\n"
    );
    let loaded = loads(&[(NESTED, &service), (API, &api(BOUND))]);
    let run = loaded
        .tree
        .at(&["resource", "mail", "identity", "run"])
        .unwrap();
    assert_eq!(run.to_json(), serde_json::json!(["identify", "*.sql"]));
    assert_eq!(
        loaded
            .tree
            .at(&["resource", "mail", "identity", "env"])
            .unwrap()
            .to_json(),
        serde_json::json!({"SEND":"no","MODE":"on"})
    );
    assert_eq!(run.source.file(), Some(Path::new(NESTED)));
    assert_eq!(run.source.location("").unwrap().line, Some(5));
}

#[test]
fn yaml_diagnostics_name_the_file_and_line_and_explain_bare_globs() {
    for (body, line, word) in [
        ("ready: &h [{run: [serve]}]", 4, "anchor"),
        ("ready: *other", 4, "alias"),
        ("identity:\n  run: [serve]\n  typo: no", 6, "typo"),
        ("extra: on", 4, "extra"),
        ("identity:\n  run:\n    - *.sql", 6, "quote"),
        ("identity: {run: [**/sql/*]}", 4, "quote"),
        ("identity:\n  env:\n    X: &anchor foo", 6, "anchor"),
        ("stop: []", 4, "stop"),
    ] {
        let text = format!("{YAML}{body}\n");
        let faults = refused(&[(NESTED, &text), (API, &api(BOUND))]);
        assert!(
            faults.iter().any(|(_, file, at, why)| file == NESTED
                && *at == Some(line)
                && why.to_lowercase().contains(word)),
            "{body}: {faults:?}"
        );
    }
}

#[test]
fn yaml_resources_reject_duplicate_stems_multiple_documents_and_non_yaml_files() {
    for path in [
        ".fastgate/resources/mail.yaml",
        ".fastgate/resources/other.yml",
        ".fastgate/resources/db/other.toml",
    ] {
        let errors = refused(&[(NESTED, YAML), (path, YAML), (API, &api(BOUND))]);
        assert!(
            errors
                .iter()
                .any(|(_, _, _, why)| why.replace('\\', "/").contains(path)),
            "{errors:?}"
        );
    }
    for text in [
        format!("{YAML}---\n{YAML}"),
        "[]".into(),
        format!("{YAML}ready: [{{run: [true, 1]}}]"),
    ] {
        assert!(
            refused(&[(NESTED, &text), (API, &api(BOUND))])
                .iter()
                .any(|(_, file, _, _)| file == NESTED)
        );
    }
}

#[test]
fn command_resource_lists_inputs_and_stops_explicitly() {
    let text = "inputs: []\nshare: per-worker\ncache: never\nidentity: {run: [tool, version]}\nstart:\n  - run: [tool, serve, '{port}']\n    background: true\nready:\n  - run: [tool, wait, '{id}']\nstop: []\n";
    let loaded = loads(&[(NESTED, text), (API, &api(BOUND))]);
    assert!(
        loaded
            .tree
            .at(&["resource", "mail", "identity", "run"])
            .is_some()
    );
    for missing in ["inputs: []\n", "stop: []\n"] {
        let errors = refused(&[(NESTED, &text.replace(missing, "")), (API, &api(BOUND))]);
        assert!(
            errors
                .iter()
                .any(|e| e.1 == NESTED && e.3.contains(missing.split(':').next().unwrap())),
            "{errors:?}"
        );
    }
}

#[test]
fn command_resource_refuses_old_fields_and_unavailable_phases() {
    let text = "inputs: []\nstart: [{run: [tool]}]\nstop: []\n";
    for extra in [
        "kind: container",
        "image: name",
        "share: global",
        "prepare: [{run: [seed], background: true}]",
        "postgres: {}",
        "depends_on: []",
        "identity: {run: []}",
        "ready: [{run: [probe], background: true}]",
    ] {
        let errors = refused(&[(NESTED, &format!("{text}{extra}\n")), (API, &api(BOUND))]);
        assert!(
            errors.iter().any(|e| e.1 == NESTED && e.2 == Some(4)),
            "{extra} {errors:?}"
        );
    }
}

#[test]
fn a_literal_identity_brace_needs_no_probe() {
    loads(&[
        (MAIL, &SERVICE.replace("{port}", "{{identity}}")),
        (API, &api(BOUND)),
    ]);
}

#[test]
fn a_stop_command_has_no_output_channel() {
    let text = SERVICE.replace("stop: []", "stop: [{run: [cleanup, '{output}']}]");
    assert!(
        refused(&[(MAIL, &text), (API, &api(BOUND))])
            .iter()
            .any(|d| d.1 == MAIL)
    );
}

#[test]
fn only_a_completed_command_can_export_values() {
    let text = "inputs: []\nstart: [{run: [serve, '{output}'], background: true}]\nready: [{run: [probe]}]\nstop: []";
    assert!(
        refused(&[(MAIL, text), (API, &api(BOUND))])
            .iter()
            .any(|d| d.1 == MAIL && d.2 == Some(2))
    );
}

#[test]
fn resource_prepare_commands_can_only_bind_preparation_values() {
    let prep = SERVICE
        .replace("start:", "prepare: [{run: [seed, '{prepared}']}]\nstart:")
        .replace("serve,", "serve, '{prepared}',");
    loads(&[(MAIL, &prep), (API, &api(BOUND))]);
    for invalid in ["{dir}", "{id}", "{port}", "{output}"] {
        let wrong = prep.replacen("{prepared}", invalid, 1);
        assert!(!refused(&[(MAIL, &wrong), (API, &api(BOUND))]).is_empty());
    }
    let missing = SERVICE.replace("{port}", "{prepared}");
    assert!(!refused(&[(MAIL, &missing), (API, &api(BOUND))]).is_empty());
}

#[test]
fn shared_lifetime_is_opt_in_for_each_resource() {
    let service = format!("share: run\n{SERVICE}");
    loads(&[(MAIL, &service), (API, &api(BOUND))]);
}

#[test]
fn resource_helpers_are_data_even_when_named_yaml() {
    let loaded = loads(&[
        (MAIL, SERVICE),
        (API, &api(BOUND)),
        (
            ".fastgate/resources/scripts/deep/build",
            "#!/bin/sh\nexit 0\n",
        ),
        (".fastgate/resources/scripts/mail.yaml", "not a resource"),
        (".fastgate/resources/scripts/manifest.json", "{}"),
    ]);
    assert_eq!(loaded.project.resource.len(), 1);
    refused(&[
        (MAIL, SERVICE),
        (API, &api(BOUND)),
        (".fastgate/resources/scripts-extra/runner.sh", ""),
    ]);
    refused(&[
        (MAIL, SERVICE),
        (API, &api(BOUND)),
        (".fastgate/resources/team/scripts/runner.sh", ""),
    ]);
}

#[cfg(unix)]
#[test]
fn resource_helper_links_are_rejected_before_use() {
    let (dir, _) = project(&[(MAIL, SERVICE), (API, &api(BOUND)), ("unrelated", "")]);
    let root = dir.path();
    let path = root.join(".fastgate/resources/scripts");
    std::fs::create_dir_all(&path).unwrap();
    std::os::unix::fs::symlink(root.join("unrelated"), path.join("build")).unwrap();
    assert!(
        load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml")
        )))
        .is_err()
    );
}

#[test]
fn multiple_resource_copies_are_private_and_need_a_final_ready_command() {
    let recipe = format!("copies: 3\n{SERVICE}ready: [{{run: [publish]}}]\n");
    loads(&[(MAIL, &recipe), (API, &api(BOUND))]);
    for wrong in [
        recipe.replace("copies: 3", "copies: 0"),
        format!("share: run\n{recipe}"),
        format!("copies: 3\n{SERVICE}"),
    ] {
        let errors = refused(&[(MAIL, &wrong), (API, &api(BOUND))]);
        assert!(errors.iter().any(|e| e.1 == MAIL), "{errors:?}");
    }
}

#[test]
fn warm_resource_phases_and_limits_are_checked_at_the_source() {
    let recipe = r#"inputs: []
prepare: [{run: [build, "{generation}", "{id}", "{port}", "{dir}", "{prepared}", "{output}"]}]
release: [{run: [retire, "{id}", "{dir}", "{generation}", "{prepared}"]}]
copies: 2
max-copies: 2
start: [{run: [copy, "{generation}", "{prepared}"]}]
ready: [{run: [probe, "{generation}"]}]
stop: [{run: [drop, "{generation}"]}]
"#;
    loads(&[(MAIL, recipe), (API, &api(BOUND))]);
    for wrong in [
        recipe.replace("max-copies: 2", "max-copies: 1"),
        recipe.replace("max-copies: 2", "max-copies: 0"),
        recipe.replace("[retire,", r#"[retire, "{output}","#),
        recipe.replace(recipe.lines().nth(2).unwrap(), "release: []"),
        format!("max-copies: 2\n{SERVICE}"),
        format!("release: [{{run: [retire]}}]\n{SERVICE}ready: [{{run: [probe]}}]\n"),
        format!("prepare: [{{run: [build]}}]\nrelease: [{{run: [retire]}}]\n{SERVICE}"),
        SERVICE.replace("{port}", "{generation}"),
        format!("prepare: [{{run: [build, '{{generation}}']}}]\n{SERVICE}"),
    ] {
        let errors = refused(&[(MAIL, &wrong), (API, &api(BOUND))]);
        assert!(errors.iter().any(|e| e.1 == MAIL), "{errors:?}");
    }
}

mod ranges;
