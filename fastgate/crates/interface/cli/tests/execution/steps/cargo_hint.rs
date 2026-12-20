//! A Cargo hint never changes the evidence required to consume a preparation.
use super::*;

const RULE: &str = "/scratch/rust/";
const WATCH: &str = "watched/debug/app.d";

fn project(extra: &str, script: &str) -> Sample {
    let s = Sample::new();
    let mut text = String::from("[step.stage]\ncommand=['sh','prepare']\n");
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\nreads=['published/app','{WATCH}'{extra}]\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write(".gitignore", "/scratch/\n/watched/\n/published/\n");
    for root in ["scratch/rust", "watched"] {
        s.write(&format!("{root}/.rustc_info.json"), "{}");
        s.write(&format!("{root}/debug/app.d"), "deps\n");
    }
    s.write("prepare", &format!("set -e\n{script}\n"));
    s.write("published/app", "good\n");
    s.write("check", "grep -q good published/app\n");
    common::commit(s.dir.path(), "two prepared commands and a Cargo profile");
    s
}

fn run(s: &Sample, expected: i32) -> Value {
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), expected, "{}", doc["targets"][0]["cache"]);
    doc
}

fn blocked(s: &Sample, path: &str) -> String {
    let doc = run(s, 3);
    let note = &common::target(&doc, "a")["cache"]["preparation"];
    assert_eq!(note["paths"], serde_json::json!([path]), "{note}");
    let (why, out) = s.json(&["why", "a"]);
    assert_eq!(code(&out), 0);
    assert_eq!(why["explanation"]["cache"]["preparation"], *note);
    let remedy = note["remedy"].as_str().unwrap();
    assert!(doc["diagnostics"].to_string().contains("FG6025"));
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["cause"].as_str().is_some_and(|c| c.contains(remedy))),
        "{doc}"
    );
    remedy.to_owned()
}

const REPLACE: &str = "echo deps > .git/next; mv .git/next scratch/rust/debug/app.d";

#[test]
fn cargo_hint_for_a_profile_still_guards_published_and_transient_inputs() {
    let s = project(
        "",
        "echo temporary > scratch/rust/debug/new; rm scratch/rust/debug/new",
    );
    let remedy = blocked(&s, "scratch/rust/debug");
    assert!(
        remedy.contains("`/scratch/rust/`") && remedy.contains(".fastignore"),
        "{remedy}"
    );
    assert!(
        !remedy.contains("dep-info") && !remedy.contains("app.d"),
        "{remedy}"
    );
    s.write(".fastignore", &format!("{RULE}\n"));
    common::commit(s.dir.path(), "ignore only the unused build tree");
    run(&s, 0);
    assert!(names(&run(&s, 0), "steps").is_empty());
    s.write("published/app", "bad\n");
    assert_eq!(run(&s, 1)["cases"]["failed"], 2);
    s.write("published/app", "good\n");
    s.write(
        "prepare",
        "set -e\necho present > watched/debug/new; cat watched/debug/new; rm watched/debug/new\n",
    );
    common::commit(s.dir.path(), "a temporary input in a watched profile");
    let remedy = blocked(&s, "watched/debug");
    assert!(
        !remedy.contains(".fastignore") && !remedy.contains("dep-info"),
        "{remedy}"
    );
}

#[test]
fn cargo_hint_only_identifies_visible_dep_info_and_respects_reads_and_keeps() {
    for keep in [false, true] {
        let s = project(
            if keep {
                ""
            } else {
                ",'scratch/rust/debug/*.d'"
            },
            REPLACE,
        );
        if keep {
            s.write(".fastignore", "!/scratch/rust/\n");
            common::commit(s.dir.path(), "count the build tree");
        }
        let remedy = blocked(&s, "scratch/rust/debug/app.d");
        assert!(remedy.contains("probable Cargo dep-info"), "{remedy}");
        assert!(!remedy.contains(".fastignore"), "{remedy}");
    }
}

#[test]
fn cargo_hint_skips_an_unrelated_cache() {
    let s = project(",'scratch/rust/debug/*.d'", REPLACE);
    std::fs::remove_file(s.dir.path().join("scratch/rust/.rustc_info.json")).unwrap();
    s.write(
        "scratch/rust/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    );
    let remedy = blocked(&s, "scratch/rust/debug/app.d");
    assert!(
        !remedy.contains("Cargo") && !remedy.contains(".fastignore"),
        "{remedy}"
    );
}

#[test]
fn cargo_hint_respects_step_inputs() {
    let s = project("", REPLACE);
    let config = s.dir.path().join("fastgate.toml");
    let body = std::fs::read_to_string(&config).unwrap();
    s.write(
        "fastgate.toml",
        &body.replace(
            "[step.stage]",
            "[step.stage]\ninputs=['scratch/rust/debug/app.d']",
        ),
    );
    common::commit(s.dir.path(), "the shared step reads dep-info");
    let remedy = blocked(&s, "scratch/rust/debug/app.d");
    assert!(
        remedy.contains("probable Cargo dep-info") && !remedy.contains(".fastignore"),
        "{remedy}"
    );
}

#[test]
fn cargo_hint_respects_an_unselected_reader_of_a_sibling_program() {
    for command in [
        "command=['sh','check']\nreads=['scratch/rust/release/tool']",
        "cwd='scratch'\ncommand=['rust/release/tool']",
        "cwd='scratch/tests'\ncommand=['../rust/release/tool']",
    ] {
        let s = project("", REPLACE);
        let body = common::project_text(s.dir.path().join("fastgate.toml")).unwrap();
        let reader = format!(
            "[target.reader]\nboundary='fixture'\nselection='opt-in'\nrunner='command'\n{command}\n"
        );
        s.write("scratch/rust/release/tool", "program");
        s.write("scratch/tests/keep", "cwd");
        s.write("fastgate.toml", &format!("{body}\n{reader}"));
        common::commit(s.dir.path(), "another target reads a program in this tree");
        let remedy = blocked(&s, "scratch/rust/debug/app.d");
        assert!(
            remedy.contains("probable Cargo dep-info") && !remedy.contains(".fastignore"),
            "{command}: {remedy}"
        );
    }
}

mod programs;
