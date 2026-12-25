use super::*;
use crate::frame::emit;
use fastgate_workspace::config::{Find, LoadOptions, test_project};

#[test]
fn config_show_effective_includes_defaults() {
    let dir = tempfile::tempdir().expect("project folder");
    test_project::write(
        dir.path(),
        &[(
            "boundaries/api.yaml",
            "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n",
        )],
    );
    let options = LoadOptions::files_only(Find::Upward(dir.path().to_owned()));
    let printed = emit::result(
        false,
        "config show",
        show::show_config(&options, true, Vec::new()),
    );
    assert_eq!(printed.exit, 0, "{}", printed.stderr);
    for row in [
        "checks.case-limit = \"30s\"  built-in default",
        "api.t.limit = \"60m\"  from checks.limit, built-in default",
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
