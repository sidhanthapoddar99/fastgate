use super::*;
use crate::frame::emit;
use fastgate_workspace::config::Find;

#[test]
fn config_show_effective_includes_defaults() {
    let dir = tempfile::tempdir().expect("project folder");
    let file = dir.path().join("fastgate.toml");
    std::fs::write(
        &file,
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("project config");
    let options = LoadOptions::files_only(Find::File(file));
    let printed = emit::result(
        false,
        "config show",
        show_config(&options, true, Vec::new()),
    );
    assert_eq!(printed.exit, 0, "{}", printed.stderr);
    for row in [
        "test.budget = \"30s\"  built-in default",
        "target.t.tier = \"fast\"  from general.tier, built-in default",
    ] {
        assert!(printed.stdout.contains(row), "{}", printed.stdout);
    }
}

#[cfg(feature = "schema")]
#[test]
fn config_schema_prints_the_committed_schemas() {
    for (flag, file) in [
        (
            None,
            include_str!("../../../../../../schemas/fastgate.schema.json"),
        ),
        (
            Some("--global"),
            include_str!("../../../../../../schemas/fastgate.global.schema.json"),
        ),
        (
            Some("--fragment"),
            include_str!("../../../../../../schemas/fastgate.fragment.schema.json"),
        ),
    ] {
        let args = schema_command()
            .try_get_matches_from(["schema"].into_iter().chain(flag))
            .expect("schema arguments");
        let printed = emit::result(false, "config schema", Ok(schemas::schema(&args)));
        assert_eq!(printed.exit, 0, "{:?}", flag);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&printed.stdout).expect("printed schema"),
            serde_json::from_str::<serde_json::Value>(file).expect("committed schema"),
            "{flag:?}: the committed schema is stale. Write it again with `fastgate config schema \
             {}` into `fastgate/schemas/`",
            flag.unwrap_or_default(),
        );
    }
}
