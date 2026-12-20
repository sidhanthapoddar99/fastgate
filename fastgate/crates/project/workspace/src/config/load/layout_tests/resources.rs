use super::*;

const MAIL: &str = ".fastgate/resources/mail.toml";
const SERVICE: &str = "kind = 'container'\nimage = 'mail:1'\nport = 8025\nhealth = {tcp=true}\nenv = {MAIL='http://{endpoint}'}\n";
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
fn resource_files_reject_bad_names_links_subfolders_and_case_collisions() {
    for name in ["bad name.toml", "Mail.toml", "nested/db.toml", "notes.txt"] {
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
    let (dir, _) = project(&[(API, &api("paths=['api/**']")), ("safe.toml", SERVICE)]);
    let root = dir.path();
    std::fs::create_dir(root.join(".fastgate/resources")).unwrap();
    std::os::unix::fs::symlink(root.join("safe.toml"), root.join(MAIL)).unwrap();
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
        (MAIL, &format!("include=['x']\n{SERVICE}")),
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
        (".fastgate/resources/other.toml", SERVICE),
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
fn binding_collisions_show_both_sites() {
    let why = refused(&[
        (MAIL, SERVICE),
        (API, &format!("{}env={{MAIL='override'}}", api(BOUND))),
    ]);
    assert!(
        why.iter().any(|e| e.3.contains("MAIL")
            && format!("{e:?}").contains("api.toml")
            && format!("{e:?}").contains("mail.toml")),
        "{why:?}"
    );
}

#[test]
fn container_fields_reject_bad_ports_probes_placeholders_and_reserved_names() {
    for (before, after) in [
        ("8025", "0"),
        ("8025", "65536"),
        ("tcp=true", "tcp=false"),
        ("tcp=true", "http='bad'"),
        ("tcp=true", "tcp=true,http='/'"),
        ("tcp=true", "tcp=true,timeout='0s'"),
        ("endpoint", "url"),
        ("MAIL", "PATH"),
        ("container", "compose"),
        ("mail:1", "--bad"),
    ] {
        let why = refused(&[(MAIL, &SERVICE.replace(before, after)), (API, &api(BOUND))]);
        assert!(why.iter().any(|e| e.1 == MAIL), "{after} {why:?}");
    }
}

#[test]
fn resource_files_count_toward_config_trust() {
    let (root, result) = project(&[(MAIL, SERVICE), (API, &api(BOUND))]);
    let loaded = result.unwrap();
    let path = root.path().join(MAIL);
    assert!(loaded.keyed_configs().any(|p| p == &path));
    let stable = || loaded.unchanged(std::time::Instant::now() + std::time::Duration::from_secs(5));
    assert!(stable());
    std::fs::write(path, SERVICE.replace("mail:1", "mail:2")).unwrap();
    assert!(!stable());
}

#[test]
fn database_env_and_resource_env_must_be_distinct() {
    let database = "[database.orders]\nimage='postgres:18'\nschemas=['app']\nbuild-template=['true']\nenv={MAIL='{url}'}";
    let text = format!("{}database='orders'", api(BOUND));
    let errors = refused(&[(MAIL, SERVICE), ("fastgate.toml", database), (API, &text)]);
    assert!(
        errors
            .iter()
            .any(|e| e.3.contains("MAIL") && e.3.contains("fastgate.toml")),
        "{errors:?}"
    );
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
