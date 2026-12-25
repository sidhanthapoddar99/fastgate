//! The flags and variables that set a limit, and what had another name or no place any more.

use crate::common::{Sample, code, stderr, stdout};

#[test]
fn a_flag_and_a_variable_set_a_limit() {
    let sample = Sample::of_the_examples();
    for (args, env) in [
        (&["config", "show", "--case-limit", "7s"][..], &[][..]),
        (&["config", "show"], &[("FASTGATE_CASE_LIMIT", "7s")]),
        (&["config", "show", "--limit", "7s"], &[]),
        (&["config", "show"], &[("FASTGATE_LIMIT", "7s")]),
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

/// A name of an older fastgate is one that nobody knows, like any other.
#[test]
fn an_older_name_is_an_unknown_flag_or_a_variable_that_nothing_reads() {
    let sample = Sample::of_the_examples();
    for (flag, variable) in [
        ("--budget", "FASTGATE_BUDGET"),
        ("--timeout", "FASTGATE_TIMEOUT"),
        ("--tier", "FASTGATE_TIER"),
    ] {
        let out = sample.run(&["config", "show", flag, "7s"]);
        assert_eq!(code(&out), 2, "{flag}: {}", stdout(&out));
        assert!(stderr(&out).contains(flag), "{}", stderr(&out));

        let (doc, out) = sample.json_env(&["config", "show"], &[(variable, "7s")]);
        assert_eq!(code(&out), 0, "{doc:#}");
        let told = doc["diagnostics"].as_array().unwrap();
        assert_eq!(told.len(), 1, "{doc:#}");
        assert_eq!(told[0]["code"], "FG2023");
        assert!(told[0]["cause"].to_string().contains(variable), "{doc:#}");
        assert!(!doc["values"].to_string().contains("7s"), "{doc:#}");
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
    std::fs::remove_dir_all(sample.dir.path().join(".fastgate")).unwrap();
    let (doc, out) = sample.json(&["db", "status"]);
    assert_eq!(code(&out), 0, "{doc:#}");
}
