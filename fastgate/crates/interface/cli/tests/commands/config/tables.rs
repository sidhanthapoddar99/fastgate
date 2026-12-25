//! `config explain <target> <key>` with the tables of `fastgate.toml`: which one won, and why the others
//! lost.

use super::Project;

#[test]
fn config_explain_for_target_reports_winner_and_losers() {
    let project = Project::new(&[
        (
            "fastgate.toml",
            "[rust.test]\nparallel = true\n[boundary.fixture]\npaths = ['**']\n[target.api]\nboundary = 'fixture'\nrunner = \"rust\"\npackages = [\"api\"]\n",
        ),
        ("fastgate.local.toml", "[test]\nparallel = false\n"),
    ]);
    let (doc, out) = project.json(
        &["config", "explain", "api", "rust.test.parallel", "--json"],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{doc}");
    assert_eq!(doc["applies"], true);
    assert_eq!(doc["target"], "api");
    assert_eq!(doc["value"], false);
    assert_eq!(doc["winner"]["table"], "[test] parallel");
    assert_eq!(doc["losers"][0]["table"], "[rust.test] parallel");
    assert_eq!(
        doc["losers"][0]["reason"],
        "a higher file wins, even through a wider table"
    );
    assert_eq!(doc["in_pass_key"], true);
    assert_eq!(doc["in_group_key"], false);

    let text = project.run(&["config", "explain", "api", "rust.test.parallel"], &[]);
    assert_eq!(text.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains("rust.test.parallel = false   for target api"),
        "{stdout}"
    );
    assert!(stdout.contains("[test] parallel"), "{stdout}");
    assert!(stdout.contains("[rust.test] parallel"), "{stdout}");
}

#[test]
fn config_explain_for_target_reports_not_applicable_and_unknown_target() {
    let project = Project::new(&[(
        "fastgate.toml",
        "[boundary.fixture]\npaths = ['**']\n[target.web]\nboundary = 'fixture'\nrunner = \"command\"\ncommand = [\"true\"]\n",
    )]);
    let (na_doc, na_out) = project.json(
        &["config", "explain", "web", "rust.test.parallel", "--json"],
        &[],
    );
    assert_eq!(na_out.status.code(), Some(0), "{na_doc}");
    assert_eq!(na_doc["applies"], false);
    assert!(
        na_doc["not_applicable_reason"]
            .as_str()
            .is_some_and(|s| s.contains("command"))
    );

    let (bad_doc, bad_out) = project.json(
        &["config", "explain", "missing", "test.budget", "--json"],
        &[],
    );
    assert_eq!(bad_out.status.code(), Some(2), "{bad_doc}");
    assert_eq!(bad_doc["diagnostics"][0]["code"], "FG6029");
}

#[test]
fn config_explain_shows_builtin_debug_zero_and_project_opt_back_in() {
    let project = Project::new(&[(
        "fastgate.toml",
        "[boundary.fixture]\npaths = ['**']\n[target.api]\nboundary = 'fixture'\nrunner = \"rust\"\npackages = [\"api\"]\n",
    )]);
    let key = "languages.rust.profile.debug";
    let (key_doc, key_out) = project.json(&["config", "explain", key, "--json"], &[]);
    assert_eq!(key_out.status.code(), Some(0), "{key_doc}");
    assert_eq!(key_doc["default"], 0, "{key_doc}");

    let text = project.run(
        &["config", "explain", "api", "rust.test.profile.debug"],
        &[],
    );
    assert_eq!(text.status.code(), Some(0));
    let out = String::from_utf8_lossy(&text.stdout);
    assert!(
        out.contains("rust.test.profile.debug = 0   for target api"),
        "{out}"
    );
    assert!(out.contains("built-in"), "{out}");
    assert!(
        out.contains("to use the project's own value: debug = \"project\""),
        "{out}"
    );
    assert!(out.contains("in the pass key: yes"), "{out}");
    assert!(out.contains("in the build group: yes"), "{out}");

    let deps = project.run(
        &[
            "config",
            "explain",
            "api",
            "rust.test.profile.dependencies.debug",
        ],
        &[],
    );
    assert_eq!(deps.status.code(), Some(0));
    let deps_out = String::from_utf8_lossy(&deps.stdout);
    assert!(deps_out.contains("built-in"), "{deps_out}");
    assert!(
        deps_out.contains("to use the project's own value: debug = \"project\""),
        "{deps_out}"
    );

    let opted_out = Project::new(&[(
        "fastgate.toml",
        "[rust.test.profile]\ndebug = \"project\"\n[boundary.fixture]\npaths = ['**']\n[target.api]\nboundary = 'fixture'\nrunner = \"rust\"\npackages = [\"api\"]\n",
    )]);
    let text2 = opted_out.run(
        &["config", "explain", "api", "rust.test.profile.debug"],
        &[],
    );
    assert_eq!(text2.status.code(), Some(0));
    let out2 = String::from_utf8_lossy(&text2.stdout);
    assert!(
        out2.contains("rust.test.profile.debug = project   for target api"),
        "{out2}"
    );
    assert!(!out2.contains("to use the project's own value"), "{out2}");
}
