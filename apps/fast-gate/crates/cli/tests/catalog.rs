//! The help catalog, read from `fast-gate help --json`: every command and flag has help text, every
//! command has two or three examples that together use each of its flags, and every next command an
//! error code names is a real command.

mod common;

use common::Sample;
use serde_json::Value;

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
                run == format!("fast-gate {path}")
                    || run.starts_with(&format!("fast-gate {path} ")),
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

#[test]
fn every_flag_appears_in_one_of_its_commands_examples() {
    let catalog = common::catalog();
    for c in commands(&catalog) {
        let runs: Vec<&str> = c["examples"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["run"].as_str())
            .collect();
        for f in c["flags"].as_array().expect("flags") {
            let Some(long) = f["long"].as_str() else {
                continue;
            };
            assert!(
                runs.iter().any(|r| r
                    .split(' ')
                    .any(|w| w == long || w.starts_with(&format!("{long}=")))),
                "no example of `{}` uses {long}",
                c["path"]
            );
        }
    }
}

#[test]
fn the_global_json_flag_is_listed_once() {
    let catalog = common::catalog();
    let json: Vec<&Value> = catalog["global_flags"]
        .as_array()
        .expect("globals")
        .iter()
        .filter(|f| f["long"] == "--json")
        .collect();
    assert_eq!(json.len(), 1);
    for c in commands(&catalog) {
        let own = c["flags"].as_array().expect("flags");
        assert!(
            own.iter().all(|f| f["long"] != "--json"),
            "`{}` defines its own --json; the frame's global one serves every command",
            c["path"]
        );
    }
}

/// Whether `line`, such as `fast-gate config explain <key>`, names a real command and only flags it
/// takes. Words that are not flags and not subcommands are arguments or placeholders.
fn resolves(catalog: &Value, line: &str) -> Result<(), String> {
    let mut words = line.split(' ');
    if words.next() != Some("fast-gate") {
        return Err("does not start with fast-gate".into());
    }
    let globals = catalog["global_flags"].as_array().expect("globals");
    let mut path = String::new();
    for w in words {
        if w.starts_with('-') {
            let name = w.split('=').next().unwrap_or(w);
            let own = if path.is_empty() {
                None
            } else {
                find(catalog, &path).map(|c| c["flags"].as_array().expect("flags").clone())
            };
            let known = globals
                .iter()
                .chain(own.iter().flatten())
                .any(|f| f["long"].as_str() == Some(name) || f["short"].as_str() == Some(name))
                || name == "--help"
                || name == "-h";
            if !known {
                return Err(format!("`{name}` is not a flag of `fast-gate {path}`"));
            }
            continue;
        }
        let next = if path.is_empty() {
            w.to_owned()
        } else {
            format!("{path} {w}")
        };
        if find(catalog, &next).is_some() {
            path = next;
        } else if path.is_empty() {
            return Err(format!("`{w}` is not a command"));
        }
    }
    Ok(())
}

#[test]
fn every_error_code_has_a_title_a_long_form_and_a_next_step_that_resolves() {
    let catalog = common::catalog();
    let (doc, _) = Sample::new().json(&["explain"]);
    let codes = doc["codes"].as_array().expect("codes");
    assert!(!codes.is_empty());
    for c in codes {
        let id = c["code"].as_str().expect("id");
        assert!(
            !c["title"].as_str().unwrap_or_default().is_empty(),
            "{id} has no title"
        );
        let explain = c["explain"].as_str().unwrap_or_default();
        assert!(
            explain.len() >= 40,
            "{id}'s long form is too short to explain anything"
        );
        // A code with no next command hints at `fast-gate explain <code>`, which always resolves.
        let next = c["next"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or(format!("fast-gate explain {id}"));
        if let Err(why) = resolves(&catalog, &next) {
            panic!("{id}'s next command `{next}`: {why}");
        }
    }
}

#[test]
fn every_related_command_resolves() {
    let catalog = common::catalog();
    for c in commands(&catalog) {
        for r in c["related"].as_array().expect("related") {
            let line = format!("fast-gate {}", r.as_str().expect("a path"));
            let first = r
                .as_str()
                .unwrap_or_default()
                .split(' ')
                .next()
                .unwrap_or_default();
            let is_topic = c["path"] == "help"
                || catalog["topics"]
                    .as_array()
                    .expect("topics")
                    .iter()
                    .any(|t| t["name"] == first);
            if !is_topic {
                resolves(&catalog, &line)
                    .unwrap_or_else(|why| panic!("`{}` related `{line}`: {why}", c["path"]));
            }
        }
    }
}
