//! The commands, flags and variables that had another name before, or no place any more.

use crate::common::{Sample, code, stderr, stdout};

/// Scripts of projects hold the older names, so they go on setting the same limit.
#[test]
fn a_limit_has_its_older_name_too() {
    let sample = Sample::of_the_examples();
    for (args, env) in [
        (&["config", "show", "--case-limit", "7s"][..], &[][..]),
        (&["config", "show", "--budget", "7s"], &[]),
        (&["config", "show"], &[("FASTGATE_CASE_LIMIT", "7s")]),
        (&["config", "show"], &[("FASTGATE_BUDGET", "7s")]),
        (&["config", "show", "--limit", "7s"], &[]),
        (&["config", "show", "--timeout", "7s"], &[]),
        (&["config", "show"], &[("FASTGATE_LIMIT", "7s")]),
        (&["config", "show"], &[("FASTGATE_TIMEOUT", "7s")]),
    ] {
        let (doc, out) = sample.json_env(args, env);
        assert_eq!(code(&out), 0, "{args:?} {env:?}: {doc:#}");
        assert!(
            doc.to_string().contains("\"7s\""),
            "{args:?} {env:?}: {doc:#}"
        );
        // A name that nothing reads gets a warning.
        assert_eq!(doc["diagnostics"].as_array().unwrap().len(), 0, "{doc:#}");
    }
}

/// A tier that chose nothing in silence would hide that other tests run.
#[test]
fn a_tier_is_an_error_that_says_what_to_do_now() {
    let sample = Sample::of_the_examples();
    for (args, env, name) in [
        (&["run", "--tier", "fast"][..], &[][..], "--tier"),
        (&["run"], &[("FASTGATE_TIER", "fast")], "FASTGATE_TIER"),
    ] {
        let (doc, out) = sample.json_env(args, env);
        assert_eq!(code(&out), 2, "{doc:#}");
        let told = doc["diagnostics"].as_array().unwrap();
        assert_eq!(told.len(), 1, "{doc:#}");
        assert_eq!(told[0]["code"], "FG1001");
        let why = format!("`{name}` can't be used here: this project's config has no tiers");
        assert_eq!(told[0]["cause"], why);
        let hint = told[0]["notes"].to_string();
        assert!(hint.contains("name the group of tests"), "{hint}");
    }
}

/// "No servers" would tell a person that the project's PostgreSQL does not run.
#[test]
fn a_command_of_the_old_databases_says_where_they_are_now() {
    let sample = Sample::of_the_examples();
    for args in [
        &["db", "status", "--json"][..],
        &["db", "copy", "--json"],
        &["db", "drop", "fgc_one", "--json"],
        &["db", "session", "shop", "--", "true"],
        &["wrap-db", "true"],
    ] {
        let out = sample.run(args);
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert_eq!(code(&out), 2, "{args:?}: {said}");
        for part in [
            "FG1001",
            ".fastgate/resources/database.yaml",
            "templates/resources/database.yaml",
            "fastgate db gc --stop",
        ] {
            assert!(said.contains(part), "{args:?} leaves out {part}: {said}");
        }
    }
    // What an older fastgate left can still go.
    let (doc, out) = sample.json(&["db", "gc"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let help = stdout(&sample.run(&["--help"]));
    assert!(
        !help.contains("wrap-db") && !help.contains("\n  db "),
        "{help}"
    );
}

/// In a folder without a project there is nothing to point at, so the servers are listed.
#[test]
fn the_old_servers_are_listed_outside_a_project() {
    let sample = Sample::new();
    let (doc, out) = sample.json(&["db", "status"]);
    assert_eq!(code(&out), 0, "{doc:#}");
}
