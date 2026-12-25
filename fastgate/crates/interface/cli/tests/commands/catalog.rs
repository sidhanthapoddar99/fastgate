//! Validate documented commands through the installed binary and a sample project.

use super::schemas::{bundled, check, validator};
use crate::common;
use crate::common::Sample;
use std::collections::HashSet;

#[test]
fn every_error_code_has_a_title_a_long_form_and_a_next_step_that_runs() {
    let s = Sample::of_the_examples();
    let (doc, _) = s.json(&["explain"]);
    check(&validator(&bundled("explain.json")), &doc, "explain");
    let codes = doc["codes"].as_array().expect("codes");
    assert!(!codes.is_empty());
    let mut checked = HashSet::new();
    let mut home_codes = 0;
    for c in codes {
        let id = c["code"].as_str().expect("id");
        assert!(
            !c["title"].as_str().unwrap_or_default().is_empty(),
            "{id} has no title"
        );
        let exit = fastgate_diag::codes::find(id).expect("a known code").exit;
        assert_eq!(c["exit_code"], exit.code(), "{id}");
        assert_eq!(c["exit_class"], serde_json::json!(exit), "{id}");
        let explain = c["explain"].as_str().unwrap_or_default();
        assert!(explain.len() >= 40, "{id}'s long form is too short");
        if id.starts_with("FG5") {
            home_codes += 1;
            let text = explain.to_lowercase();
            for word in ["delete", "remove", "rm -", "rm "] {
                assert!(
                    !text.contains(word),
                    "{id} advises `{word}`: a fix may move state aside, never destroy it",
                );
            }
        }
        let next = c["next"]
            .as_str()
            .unwrap_or_else(|| panic!("{id} has no next step"));
        if checked.insert(next) {
            s.assert_runs(next, id);
        }
    }
    assert!(home_codes > 0, "no home codes listed");
}

#[test]
fn a_retired_code_still_explains_but_is_not_listed() {
    let s = Sample::of_the_examples();
    let (list, _) = s.json(&["explain"]);
    let listed: Vec<&str> = list["codes"]
        .as_array()
        .expect("codes")
        .iter()
        .filter_map(|c| c["code"].as_str())
        .collect();
    for id in ["FG1014", "FG8028", "FG8033"] {
        assert!(!listed.contains(&id), "{id} is retired but still listed");
        let (doc, out) = s.json(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "fastgate explain {id}");
        assert_eq!(doc["code"]["code"], id);
        assert_eq!(doc["code"]["exit_code"], 3);
        let explain = doc["code"]["explain"].as_str().expect("explain");
        assert!(
            explain.starts_with("Retired. fastgate no longer reports this code"),
            "{id}: {explain}"
        );
        let text = common::stdout(&s.run(&["explain", id]));
        assert!(
            text.starts_with(&format!("{id}: "))
                && text.contains("\nRetired. fastgate no longer reports this code"),
            "{text}"
        );
    }
}

/// The words of the config before 0.9.0, for a check, its kind and when it runs.
const OLD_WORDS: [&str; 9] = [
    "target", "targets", "rung", "rungs", "tier", "tiers", "opt-in", "rule", "rules",
];

/// Flags such as `--test-target` keep their names, so only whole words count.
#[test]
fn the_help_of_the_main_commands_speaks_in_the_words_of_the_config() {
    let s = Sample::of_the_examples();
    let guide = ["--skill"].as_slice();
    let helps = [
        "run",
        "plan",
        "why",
        "check",
        "gate",
        "lint",
        "typecheck",
        "times",
        "status",
    ];
    let helps = helps.map(|command| [command, "--help"]);
    let topic = ["help", "selection"].as_slice();
    let all = helps.iter().map(|args| args.as_slice());
    for args in all.chain([guide, topic, &["--help"]]) {
        let text = common::stdout(&s.run(args));
        assert!(!text.is_empty(), "{args:?}");
        let mut words = text.split(|c: char| !c.is_alphanumeric() && !"-_./".contains(c));
        let old = words.find(|word| OLD_WORDS.contains(&word.to_lowercase().trim_matches('.')));
        assert_eq!(old, None, "{args:?}: {text}");
    }
}

#[test]
fn every_related_command_runs() {
    let s = Sample::of_the_examples();
    let catalog = common::catalog();
    let mut checked = HashSet::new();
    for command in catalog["commands"].as_array().expect("commands") {
        for related in command["related"].as_array().expect("related commands") {
            let path = related.as_str().expect("a path");
            if checked.insert(path) {
                s.assert_runs(
                    &format!("fastgate {path}"),
                    &format!("`{}` related", command["path"]),
                );
            }
        }
    }
}

#[test]
fn every_command_line_in_a_topic_runs() {
    let s = Sample::of_the_examples();
    let catalog = common::catalog();
    let mut checked = HashSet::new();
    for t in catalog["topics"].as_array().expect("topics") {
        let name = t["name"].as_str().expect("name");
        let body = common::stdout(&s.run(&["help", name]));
        for line in body.lines().filter_map(|l| l.strip_prefix("  fastgate ")) {
            let command = line.split("  ").next().unwrap_or(line).trim_end();
            let line = format!("fastgate {command}");
            if checked.insert(line.clone()) {
                s.assert_runs(&line, &format!("topic {name}"));
            }
        }
        // A command line in prose sits in backticks, and each one runs.
        for span in body.split('`').skip(1).step_by(2) {
            if span.starts_with("fastgate ") && checked.insert(span.to_owned()) {
                s.assert_runs(span, &format!("topic {name}, in prose"));
            }
        }
    }
}
