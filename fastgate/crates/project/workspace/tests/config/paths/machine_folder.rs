//! The settings folder is selected before any machine config or includes are read.

use crate::config::common::{Setup, TARGET};
use crate::config::form::{Project, texts};
use fastgate_workspace::config::LayerKind;
use std::time::Duration;

#[test]
fn a_flag_wins_over_the_variable_and_both_over_the_home() {
    let project = Project::new(&[
        (".fastgate/boundaries/api.yaml", "paths: ['**']\n"),
        ("three/fastgate.yaml", "checks: { case-limit: 3s }\n"),
        ("four/fastgate.yaml", "checks: { case-limit: 4s }\n"),
    ])
    .home(&[(
        "fastgate.yaml",
        "checks: { case-limit: 5s, fail-fast: false }\n",
    )]);
    let env = [("FASTGATE_CONFIG_DIR", "three")];
    let flag = [("config-dir", "four")];
    for (env, flags, limit, fail_fast, source) in [
        (&env[..], &flag[..], 4, true, "flag --config-dir"),
        (&env[..], &[][..], 3, true, "env FASTGATE_CONFIG_DIR"),
        (&[][..], &[][..], 5, false, "built-in default"),
    ] {
        let loaded = project.with(env, flags);
        let loaded = loaded.unwrap_or_else(|faults| panic!("{:?}", texts(&faults)));
        assert_eq!(loaded.config.budget, Duration::from_secs(limit), "{source}");
        // A chosen folder stands in place of the home and adds nothing to it.
        assert_eq!(loaded.config.fail_fast, fail_fast, "{source}");
        let folder = loaded.machine_folder.expect("a settings folder");
        assert!(folder.source.to_string().contains(source), "{folder:?}");
    }
    for name in ["missing", ".fastgate/boundaries"] {
        let faults = project.with(&[], &[("config-dir", name)]).map(|_| ());
        let faults = faults.expect_err("no settings there");
        assert!(faults.iter().any(|d| d.code.id == "FG2027"), "{faults:?}");
    }
}

#[test]
fn the_settings_selector_resolves_every_direct_source_in_order() {
    let project = format!("config-dir = \"one\"\n{TARGET}");
    let s = Setup::new(
        &[
            ("fastgate.toml", &project),
            ("fastgate.local.toml", "config-dir = \"two\"\n"),
            ("one/fastgate.toml", "[defaults]\nbudget = \"1s\"\n"),
            ("two/fastgate.toml", "[defaults]\nbudget = \"2s\"\n"),
            ("three/fastgate.toml", "[defaults]\nbudget = \"3s\"\n"),
            ("four/fastgate.toml", "[defaults]\nbudget = \"4s\"\n"),
        ],
        &[("fastgate.toml", "[defaults]\nbudget = \"5s\"\n")],
    );
    let env = [("FASTGATE_CONFIG_DIR", "three")];
    let flag = [("config-dir", "four")];
    let assert_folder = |env: &[(&str, &str)], flags: &[(&str, &str)], budget, source: &str| {
        let loaded = s.load(env, flags).expect("loads");
        let folder = loaded.machine_folder.expect("settings directory");
        assert_eq!(loaded.config.budget, Duration::from_secs(budget));
        assert!(folder.source.to_string().contains(source), "{folder:?}");
        for warning in loaded.warnings.iter().filter(|w| w.code.id == "FG2028") {
            assert!(warning.cause.contains(folder.path.to_str().unwrap()));
            assert_eq!(warning.location.as_ref().and_then(|l| l.line), Some(1));
        }
    };
    assert_folder(&env, &flag, 4, "flag --config-dir");
    assert_folder(&env, &[], 3, "env FASTGATE_CONFIG_DIR");
    assert_folder(&[], &[], 2, "fastgate.local.toml:1:");
    std::fs::remove_file(s.project.path().join("fastgate.local.toml")).expect("remove local");
    assert_folder(&[], &[], 1, "fastgate.toml:1:");
    fastgate_workspace::config::migrate::write_test_project(
        s.project.path().join("fastgate.toml"),
        TARGET,
    )
    .expect("project");
    assert_folder(&[], &[], 5, "built-in default");
}

#[test]
fn moved_settings_use_their_defaults_and_warn_about_their_reserve() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                "settings/fastgate.toml",
                "[defaults]\nbudget = \"10s\"\n[reserve]\nmemory-floor = \"nonsense\"\n",
            ),
        ],
        &[("fastgate.toml", "[reserve]\nmemory-floor = \"3GiB\"\n")],
    );
    let loaded = s.load(&[], &[("config-dir", "settings")]).expect("loads");
    assert_eq!(loaded.config.budget, Duration::from_secs(10));
    assert!(loaded.warnings.iter().any(|w| w.code.id == "FG2029"));
    assert!(loaded.layers.iter().any(|layer| {
        layer.kind == LayerKind::Reserve && layer.tree.at(&["reserve", "memory-floor"]).is_some()
    }));
    let home = fastgate_workspace::config::load_global(s.home.path()).expect("home policy");
    assert_eq!(home.global.reserve.memory_floor.value, "3GiB");
}

#[test]
fn a_selector_in_an_include_json_or_machine_file_is_refused_even_under_a_flag() {
    let project = format!("[project]\ninclude = [\"part.toml\"]\n{TARGET}");
    let s = Setup::new(
        &[
            ("fastgate.toml", &project),
            ("part.toml", "config-dir = \"elsewhere\"\n"),
            ("fastgate.extra.json", r#"{"config-dir": "elsewhere"}"#),
            (
                "chosen/fastgate.toml",
                "config-dir = \"elsewhere\"\n[target.bad]\n",
            ),
        ],
        &[],
    );
    let faults = s
        .load(&[], &[("config-dir", "chosen")])
        .expect_err("forbidden");
    let at: Vec<_> = faults
        .iter()
        .filter(|d| d.code.id == "FG2018")
        .map(|d| d.location.as_ref().expect("source"))
        .collect();
    assert_eq!(at.len(), 4, "{faults:?}");
    assert!(
        at.iter()
            .all(|loc| loc.line == Some(1) || loc.key.as_deref() == Some("target"))
    );
}

#[test]
fn a_missing_explicit_settings_file_and_an_alias_to_the_project_are_errors() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    let faults = s
        .load(&[], &[("config-dir", "missing")])
        .expect_err("no file");
    assert!(faults.iter().any(|d| d.code.id == "FG2027"));
    let root = s.project.path();
    let machine = root.join("machine");
    std::fs::create_dir(&machine).expect("machine folder");
    std::fs::hard_link(root.join("fastgate.toml"), machine.join("fastgate.toml")).expect("alias");
    for settings in [".", "machine"] {
        let faults = s
            .load(&[], &[("config-dir", settings)])
            .expect_err("two roles");
        assert!(faults.iter().any(|d| d.code.id == "FG2031"));
    }
}
