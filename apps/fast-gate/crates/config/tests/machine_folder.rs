//! The settings folder is selected before any machine config or includes are read.

mod common;

use common::{Setup, TARGET};
use fast_gate_config::LayerKind;
use std::time::Duration;

#[test]
fn the_settings_selector_resolves_every_direct_source_in_order() {
    let project = format!("config-dir = \"one\"\n{TARGET}");
    let s = Setup::new(
        &[
            ("fast-gate.toml", &project),
            ("fast-gate.local.toml", "config-dir = \"two\"\n"),
            ("one/config.toml", "[defaults]\nbudget = \"1s\"\n"),
            ("two/config.toml", "[defaults]\nbudget = \"2s\"\n"),
            ("three/config.toml", "[defaults]\nbudget = \"3s\"\n"),
            ("four/config.toml", "[defaults]\nbudget = \"4s\"\n"),
        ],
        &[("config.toml", "[defaults]\nbudget = \"5s\"\n")],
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
    assert_folder(&[], &[], 2, "fast-gate.local.toml:1:");
    std::fs::remove_file(s.project.path().join("fast-gate.local.toml")).expect("remove local");
    assert_folder(&[], &[], 1, "fast-gate.toml:1:");
    std::fs::write(s.project.path().join("fast-gate.toml"), TARGET).expect("project");
    assert_folder(&[], &[], 5, "built-in default");
}

#[test]
fn moved_settings_use_their_defaults_and_warn_about_their_reserve() {
    let s = Setup::new(
        &[
            ("fast-gate.toml", TARGET),
            (
                "settings/config.toml",
                "[defaults]\nbudget = \"10s\"\n[reserve]\nmemory-floor = \"nonsense\"\n",
            ),
        ],
        &[("config.toml", "[reserve]\nmemory-floor = \"3GiB\"\n")],
    );
    let loaded = s.load(&[], &[("config-dir", "settings")]).expect("loads");
    assert_eq!(loaded.config.budget, Duration::from_secs(10));
    assert!(loaded.warnings.iter().any(|w| w.code.id == "FG2029"));
    assert!(loaded.layers.iter().any(|layer| {
        layer.kind == LayerKind::Reserve && layer.tree.at(&["reserve", "memory-floor"]).is_some()
    }));
    let home = fast_gate_config::load_global(s.home.path()).expect("home policy");
    assert_eq!(home.global.reserve.memory_floor.value, "3GiB");
}

#[test]
fn a_selector_in_an_include_json_or_machine_file_is_refused_even_under_a_flag() {
    let project = format!("[project]\ninclude = [\"part.toml\"]\n{TARGET}");
    let s = Setup::new(
        &[
            ("fast-gate.toml", &project),
            ("part.toml", "config-dir = \"elsewhere\"\n"),
            ("fast-gate.extra.json", r#"{"config-dir": "elsewhere"}"#),
            (
                "chosen/config.toml",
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
    let s = Setup::new(&[("fast-gate.toml", TARGET)], &[]);
    let faults = s
        .load(&[], &[("config-dir", "missing")])
        .expect_err("no file");
    assert!(faults.iter().any(|d| d.code.id == "FG2027"));
    let root = s.project.path();
    std::fs::hard_link(root.join("fast-gate.toml"), root.join("config.toml")).expect("alias");
    let faults = s.load(&[], &[("config-dir", ".")]).expect_err("two roles");
    assert!(faults.iter().any(|d| d.code.id == "FG2031"));
}
