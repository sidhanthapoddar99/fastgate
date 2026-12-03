//! The help catalog, read from `fastgate help --json`: every command and flag has help text, every
//! command has two or three examples that together with its failing examples use each of its flags,
//! and every next command an error code names is a real command.

use crate::common;
use crate::common::Sample;
use serde_json::Value;
use std::collections::HashSet;

fn commands(catalog: &Value) -> &Vec<Value> {
    catalog["commands"].as_array().expect("commands")
}

fn find<'a>(catalog: &'a Value, path: &str) -> Option<&'a Value> {
    commands(catalog).iter().find(|c| c["path"] == path)
}

#[test]
fn every_command_has_a_summary_and_two_or_three_examples() {
    let catalog = common::catalog();
    for c in commands(&catalog) {
        let path = c["path"].as_str().expect("path");
        assert!(
            !c["summary"].as_str().unwrap_or_default().is_empty(),
            "`{path}` has no summary"
        );
        let n = c["examples"].as_array().map_or(0, Vec::len);
        assert!(
            (2..=3).contains(&n),
            "`{path}` has {n} examples, not 2 or 3"
        );
        for e in c["examples"].as_array().into_iter().flatten() {
            let run = e["run"].as_str().unwrap_or_default();
            assert!(
                run == format!("fastgate {path}") || run.starts_with(&format!("fastgate {path} ")),
                "`{path}` has an example for another command: {run}"
            );
            assert!(
                !run.contains(['|', '>', '<', '\'', '"', '$', ';', '&']),
                "`{run}` is not plain words"
            );
            assert!(
                !e["does"].as_str().unwrap_or_default().is_empty(),
                "`{run}` says nothing"
            );
        }
    }
}

#[test]
fn every_flag_and_argument_has_help() {
    let catalog = common::catalog();
    let global = catalog["global_flags"].as_array().expect("globals");
    for c in commands(&catalog) {
        let flags = c["flags"].as_array().expect("flags");
        let args = c["arguments"].as_array().expect("arguments");
        for f in flags.iter().chain(args).chain(global) {
            assert!(
                !f["help"].as_str().unwrap_or_default().is_empty(),
                "`{}` flag `{}` has no help",
                c["path"],
                f["name"]
            );
        }
    }
}

/// The command lines of a command's examples and failing examples. A failing example shows a flag
/// in use too, and a command whose selection flags exclude each other, such as the gate's four,
/// cannot show every one of them in three examples.
fn runs_of(c: &Value) -> Vec<String> {
    ["examples", "failing"]
        .into_iter()
        .flat_map(|key| c[key].as_array().into_iter().flatten())
        .filter_map(|e| e["run"].as_str().map(str::to_owned))
        .collect()
}

/// Whether a command line uses a flag in either spelling, with or without `=value`.
fn uses(run: &str, f: &Value) -> bool {
    run.split(' ').any(|w| {
        let name = w.split('=').next().unwrap_or(w);
        f["long"].as_str() == Some(name) || f["short"].as_str() == Some(name)
    })
}

#[test]
fn every_flag_appears_in_an_example() {
    let catalog = common::catalog();
    let mut all_runs = Vec::new();
    for c in commands(&catalog) {
        let runs = runs_of(c);
        for f in c["flags"].as_array().expect("flags") {
            assert!(
                runs.iter().any(|r| uses(r, f)),
                "no example of `{}` uses `{}`",
                c["path"],
                f["name"]
            );
        }
        all_runs.extend(runs);
    }
    for f in catalog["global_flags"].as_array().expect("globals") {
        assert!(
            all_runs.iter().any(|r| uses(r, f)),
            "no example uses the global flag `{}`",
            f["name"]
        );
    }
}

#[test]
fn json_is_global_and_listed_once() {
    let catalog = common::catalog();
    let json: Vec<&Value> = catalog["global_flags"]
        .as_array()
        .expect("globals")
        .iter()
        .filter(|f| f["long"] == "--json")
        .collect();
    assert_eq!(json.len(), 1);
    let root: Vec<&str> = catalog["root_flags"]
        .as_array()
        .expect("root flags")
        .iter()
        .filter_map(|f| f["long"].as_str())
        .collect();
    assert_eq!(root, ["--skill", "--version"], "both flags are root-only");
}

#[test]
fn no_help_text_marks_a_variable_by_hand() {
    let catalog = common::catalog();
    for c in commands(&catalog) {
        let flags = c["flags"].as_array().expect("flags");
        for f in flags.iter().chain(c["arguments"].as_array().expect("args")) {
            assert!(
                !f["help"].as_str().unwrap_or_default().contains("[env:"),
                "`{}` marks a variable by hand; declare it in the command's env list",
                c["path"]
            );
        }
    }
}

#[test]
fn the_variables_a_command_reads_are_listed() {
    let catalog = common::catalog();
    let status = find(&catalog, "home status").expect("home status");
    assert_eq!(status["environment"][0]["name"], "FASTGATE_HOME");
    assert_eq!(status["environment"][0]["default"], "$HOME/.fastgate");
    let all = catalog["environment"].as_array().expect("environment");
    assert!(all.iter().any(|v| v["name"] == "FASTGATE_HOME"));
    let s = Sample::new();
    let text = common::stdout(&s.run(&["home", "status", "--help"]));
    assert!(text.contains("[env: FASTGATE_HOME]"), "{text}");
}

#[test]
fn a_leaf_lists_only_the_variables_it_reads() {
    let catalog = common::catalog();
    let names = |path: &str| -> Vec<String> {
        find(&catalog, path).expect(path)["environment"]
            .as_array()
            .expect("environment")
            .iter()
            .filter_map(|v| v["name"].as_str().map(str::to_owned))
            .collect()
    };
    assert!(names("config show").contains(&"FASTGATE_CONFIG".to_owned()));
    assert_eq!(names("config explain"), names("config show"));
    assert!(
        names("config schema").is_empty(),
        "{:?}",
        names("config schema")
    );
    // The whole list still names every variable a command reads, for the typo warning.
    let all = catalog["environment"].as_array().expect("environment");
    assert!(all.iter().any(|v| v["name"] == "FASTGATE_CONFIG"));
    let s = Sample::new();
    let text = common::stdout(&s.run(&["config", "explain", "--help"]));
    assert!(text.contains("[env: FASTGATE_CONFIG]"), "{text}");
}

#[test]
fn every_error_code_has_a_title_a_long_form_and_a_next_step_that_runs() {
    let s = Sample::new();
    let (doc, _) = s.json(&["explain"]);
    let codes = doc["codes"].as_array().expect("codes");
    assert!(!codes.is_empty());
    let mut checked = HashSet::new();
    for c in codes {
        let id = c["code"].as_str().expect("id");
        assert!(
            !c["title"].as_str().unwrap_or_default().is_empty(),
            "{id} has no title"
        );
        let explain = c["explain"].as_str().unwrap_or_default();
        assert!(explain.len() >= 40, "{id}'s long form is too short");
        let next = c["next"]
            .as_str()
            .unwrap_or_else(|| panic!("{id} has no next step"));
        if checked.insert(next) {
            s.assert_runs(next, id);
        }
    }
}

#[test]
fn every_related_command_runs() {
    let s = Sample::new();
    let catalog = common::catalog();
    for c in commands(&catalog) {
        for r in c["related"].as_array().expect("related") {
            let line = format!("fastgate {}", r.as_str().expect("a path"));
            s.assert_runs(&line, &format!("`{}` related", c["path"]));
        }
    }
}

#[test]
fn every_command_line_in_a_topic_runs_and_no_topic_hides_a_command() {
    let s = Sample::new();
    let catalog = common::catalog();
    for t in catalog["topics"].as_array().expect("topics") {
        let name = t["name"].as_str().expect("name");
        assert!(
            find(&catalog, name).is_none(),
            "topic `{name}` shares a command's name"
        );
        let body = common::stdout(&s.run(&["help", name]));
        for line in body.lines().filter_map(|l| l.strip_prefix("  fastgate ")) {
            let command = line.split("  ").next().unwrap_or(line).trim_end();
            s.assert_runs(&format!("fastgate {command}"), &format!("topic {name}"));
        }
        // A command line in prose sits in backticks, and each one runs.
        for span in body.split('`').skip(1).step_by(2) {
            if span.starts_with("fastgate ") {
                s.assert_runs(span, &format!("topic {name}, in prose"));
            }
        }
        let bare = bare_command_lines(&body, &top_level(&catalog));
        assert!(
            bare.is_empty(),
            "topic {name} names commands outside backticks: {bare:?}"
        );
    }
}

/// The top-level command names.
fn top_level(catalog: &serde_json::Value) -> Vec<String> {
    catalog["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .filter_map(|c| c["path"].as_str())
        .filter(|p| !p.contains(' '))
        .map(str::to_owned)
        .collect()
}

/// Every `fastgate <command>` or `fastgate -<flag>` in prose outside backticks. Indented lines
/// are example lines, which the test runs as they are.
fn bare_command_lines(body: &str, commands: &[String]) -> Vec<String> {
    let prose: String = body
        .lines()
        .filter(|l| !l.starts_with("  "))
        .collect::<Vec<_>>()
        .join(" ");
    let outside: Vec<&str> = prose.split('`').step_by(2).collect();
    let joined = outside.join(" ");
    let words: Vec<&str> = joined
        .split_whitespace()
        .map(|w| w.trim_end_matches(['.', ',', ';', ':']))
        .collect();
    words
        .windows(2)
        .filter(|w| {
            w[0] == "fastgate" && (w[1].starts_with('-') || commands.iter().any(|c| c == w[1]))
        })
        .map(|w| w.join(" "))
        .collect()
}

#[test]
fn a_bare_command_line_in_prose_is_found() {
    let commands = vec!["home".to_owned()];
    let found = bare_command_lines(
        "Run fastgate home status. `fastgate home` is fine.\n  fastgate home  example",
        &commands,
    );
    assert_eq!(found, ["fastgate home"]);
    assert!(bare_command_lines("every fastgate process", &commands).is_empty());
}

#[test]
fn no_home_code_advises_deleting_state() {
    // The home holds caches, runs and the store; a repair may move them aside, never destroy them.
    // Other codes may advise removing a line from a file the user wrote.
    let (doc, _) = Sample::new().json(&["explain"]);
    let codes = doc["codes"].as_array().expect("codes");
    let home: Vec<_> = codes
        .iter()
        .filter(|c| c["code"].as_str().unwrap_or_default().starts_with("FG5"))
        .collect();
    assert!(!home.is_empty(), "no home codes listed");
    for c in home {
        let text = c["explain"].as_str().unwrap_or_default().to_lowercase();
        for word in ["delete", "remove", "rm -", "rm "] {
            assert!(
                !text.contains(word),
                "{} advises `{word}`: a fix may move state aside, never destroy it",
                c["code"]
            );
        }
    }
}

#[test]
fn the_selection_topic_applies_reads_and_rules_to_one_path() {
    let body = common::stdout(&Sample::new().run(&["help", "selection"]));
    assert!(body.contains("both apply to every path"), "{body}");
    assert!(body.contains("Example: `docs/api.md` changed."), "{body}");
    assert!(body.contains("selected by its reads"), "{body}");
    assert!(body.contains("by the rule"), "{body}");
}
