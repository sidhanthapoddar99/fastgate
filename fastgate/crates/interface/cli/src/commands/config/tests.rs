use super::*;
use crate::frame::emit;
use fastgate_workspace::config::{Find, LoadOptions};

#[test]
fn config_show_effective_includes_defaults() {
    let dir = tempfile::tempdir().expect("project folder");
    let file = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(
        &file,
        "[boundary.fixture]\npaths = ['**']\n[target.t]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )
    .expect("project config");
    let options = LoadOptions::files_only(Find::File(file));
    let printed = emit::result(
        false,
        "config show",
        show::show_config(&options, true, Vec::new()),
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
fn each_flag_of_config_schema_prints_the_schema_of_its_file() {
    for (flags, file) in [
        (&[][..], ".fastgate/fastgate.yaml"),
        (&["--boundary"], ".fastgate/boundaries/<name>.yaml"),
        (&["--recipe"], ".fastgate/recipes/<name>.yaml"),
        (&["--resource"], ".fastgate/resources/<name>.yaml"),
        (&["--skip"], ".fastgate/skip.yaml"),
        (&["--language", "csharp"], ".fastgate/languages/csharp.yaml"),
        (&["--home"], "~/.fastgate/fastgate.yaml"),
        (
            &["--home", "--language", "rust"],
            "~/.fastgate/languages/rust.yaml",
        ),
    ] {
        let args = ["schema"].iter().chain(flags);
        let args = schema_command().try_get_matches_from(args);
        let schema = schemas::schema(&args.expect("schema arguments"));
        let printed = emit::result(false, "config schema", schema);
        assert_eq!(printed.exit, 0, "{flags:?}");
        let schema: serde_json::Value = serde_json::from_str(&printed.stdout).expect("a schema");
        assert_eq!(schema["title"], file, "{flags:?}");
    }
    let two = schema_command().try_get_matches_from(["schema", "--skip", "--language", "go"]);
    assert!(two.is_err(), "two files at once");
    let home = schema_command().try_get_matches_from(["schema", "--home", "--language", "go"]);
    assert!(schemas::schema(&home.expect("schema arguments")).is_err());
}
