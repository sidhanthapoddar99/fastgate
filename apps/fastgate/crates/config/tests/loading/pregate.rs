use crate::common::{TARGET, write};
use fastgate_config::{Find, LoadOptions, load, load_global, schema};
use std::path::Path;

const ENABLE: &str = "[pregate]\nenabled = true\ncheckouts = ['/project/worktree']\n";

fn fixture() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
    std::fs::create_dir_all(&root).expect("fixture runtime");
    tempfile::tempdir_in(root).expect("pregate config fixture")
}

fn valid(schema: &serde_json::Value, text: &str) -> bool {
    let toml: toml::Value = toml::from_str(text).expect("TOML");
    let json = serde_json::to_value(toml).expect("JSON");
    jsonschema::validator_for(schema)
        .expect("schema")
        .is_valid(&json)
}

#[test]
fn pregate_global_setting_defaults_to_off_and_sets_an_explicit_allowlist() {
    let home = fixture();
    for (text, enabled, checkouts) in [
        ("", false, vec![]),
        (
            "[pregate]\ncheckouts = ['/project']\n",
            false,
            vec!["/project"],
        ),
        (ENABLE, true, vec!["/project/worktree"]),
    ] {
        write(home.path(), &[("fastgate.toml", text)]);
        let loaded = load_global(home.path()).expect("global config");
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        let global = serde_json::to_value(loaded.global).expect("global fields");
        assert_eq!(global["pregate"]["enabled"], enabled);
        assert_eq!(global["pregate"]["checkouts"], serde_json::json!(checkouts));
        assert!(valid(&schema::global(), text));
    }
}

#[test]
fn pregate_global_schema_and_loader_refuse_invalid_values() {
    let home = fixture();
    let schema = schema::global();
    for key in [
        "enabled = 'true'",
        "checkouts = '/project'",
        "checkouts = [42]",
        "checkouts = ['.worktrees/slot-1']",
        "checkouts = ['']",
        "checkouts = [\"/a\\u0000b\"]",
    ] {
        let text = format!("[pregate]\n{key}\n");
        write(home.path(), &[("fastgate.toml", &text)]);
        assert!(!valid(&schema, &text), "{text}");
        let faults = load_global(home.path()).expect_err("invalid pregate settings");
        assert!(
            faults
                .iter()
                .any(|fault| fault.location.as_ref().is_some_and(|loc| {
                    loc.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("pregate."))
                })),
            "{text}: {faults:?}"
        );
    }
}

#[test]
fn pregate_is_rejected_in_projects_and_fragments() {
    let dir = fixture();
    let project = format!("{ENABLE}{TARGET}");
    let main = format!("[project]\ninclude = ['part.toml']\n{TARGET}");
    assert!(!valid(&schema::project(), &project));
    assert!(!valid(&schema::fragment(), ENABLE));

    let options = LoadOptions::files_only(Find::File(dir.path().join("fastgate.toml")));
    for files in [
        &[("fastgate.toml", project.as_str())][..],
        &[("fastgate.toml", main.as_str()), ("part.toml", ENABLE)][..],
    ] {
        write(dir.path(), files);
        let faults = load(&options).expect_err("pregate is machine-only");
        assert!(faults.iter().any(|fault| {
            fault.location.as_ref().and_then(|loc| loc.key.as_deref()) == Some("pregate")
        }));
    }
}
