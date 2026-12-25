//! A check unit with its own `follows` list no longer follows its boundary, so an edit there can
//! leave out a unit that would fail. The run says so.

use crate::common::{FIXED_QUEUE, Sample, code, commit};
use serde_json::Value;

/// A lint unit of `web` that follows the tests of `api`, and a gate without type checks.
fn project(follows: &str) -> Sample {
    let sample = Sample::new();
    let config = format!(
        r#"
[gate]
without = ["typecheck"]

[boundary.web]
paths = ["web/**"]

[boundary.api]
paths = ["api/**"]

[target.web-tests]
boundary = "web"
runner = "command"
command = ["sh", "-c", "true # web"]

[target.api-tests]
boundary = "api"
runner = "command"
command = ["sh", "-c", "true # api"]

[target.style]
boundary = "web"
runner = "command"
rung = "lint"
command = ["sh", "web/style"]
follows = {follows}
"#
    );
    sample.write("fastgate.toml", &config);
    sample.write("web/style", "! grep -rqf web/word web/pages\n");
    sample.write("web/word", "bad\n");
    sample.write("web/pages/one", "good\n");
    sample.write("api/app", "one\n");
    commit(sample.dir.path(), "a unit that follows another boundary");
    sample
}

fn left_out(doc: &Value) -> Vec<&str> {
    let diagnostics = doc["diagnostics"].as_array().expect("diagnostics");
    diagnostics
        .iter()
        .filter(|d| d["code"] == "FG9021")
        .map(|d| {
            assert_eq!(d["severity"], "warning", "{d}");
            d["cause"].as_str().expect("a cause")
        })
        .collect()
}

#[test]
fn a_run_names_the_unit_that_an_edit_in_its_own_boundary_leaves_out() {
    let sample = project(r#"["api-tests"]"#);
    sample.write("web/pages/one", "bad\n");
    let commands: [&[&str]; 3] = [
        &["gate"],
        &["lint"],
        &["plan", "--changed", "HEAD", "--rung", "lint"],
    ];
    for command in commands {
        let (doc, out) = sample.json_env(command, &[FIXED_QUEUE]);
        assert_eq!(code(&out), 0, "{command:?}: {doc}");
        let found = left_out(&doc);
        assert_eq!(found.len(), 1, "{command:?}: {doc}");
        for said in ["`style`", "`web/pages/one`", "Add \"web\" to `follows`"] {
            assert!(found[0].contains(said), "{said}: {}", found[0]);
        }
    }
    sample.write("web/pages/one", "good\n");
    sample.write("api/app", "two\n");
    let (doc, out) = sample.json_env(&["gate"], &[FIXED_QUEUE]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(left_out(&doc).is_empty(), "the unit ran: {doc}");
}

/// A kept pass counts the files that a check's commands name, so a change of one brings the check
/// back whichever boundary has the file.
#[test]
fn a_check_runs_for_each_file_that_its_commands_name_whatever_boundary_has_it() {
    let pages = "paths: [web/pages/**]\ncustom:\n  \
                 style: { type: lint, run: [sh, tools/style], reads: [] }\n";
    let tools = "paths: [tools/**]\ncustom:\n  \
                 unit: { type: test, run: ['true'], reads: [] }\n";
    let edits: [(&str, Option<&str>); 3] = [
        ("tools/word", Some("good\n")),
        ("tools/style", Some("exit 1\n")),
        ("tools/style", None),
    ];
    for (path, text) in edits {
        let sample = Sample::with_config(&[
            ("fastgate.yaml", "gate: { without: [typecheck] }\n"),
            ("boundaries/pages.yaml", pages),
            ("boundaries/tools.yaml", tools),
        ]);
        sample.write("tools/style", "! grep -rqf tools/word web/pages\n");
        sample.write("tools/word", "bad\n");
        sample.write("web/pages/one", "good\n");
        commit(
            sample.dir.path(),
            "a check that names files of another boundary",
        );
        match text {
            Some(text) => sample.write(path, text),
            None => std::fs::remove_file(sample.dir.path().join(path)).unwrap(),
        }
        let (doc, out) = sample.json_env(&["gate"], &[FIXED_QUEUE]);
        assert_eq!(code(&out), 1, "{path} {text:?}: {doc}");
    }
}

#[test]
fn a_unit_that_its_boundary_reaches_is_run_without_a_word() {
    for follows in [r#"["api-tests", "web"]"#, "[]"] {
        let sample = project(follows);
        sample.write("web/pages/one", "bad\n");
        let (doc, out) = sample.json_env(&["gate"], &[FIXED_QUEUE]);
        assert_eq!(code(&out), 1, "{follows}: {doc}");
        assert!(left_out(&doc).is_empty(), "{follows}: {doc}");
    }
}
