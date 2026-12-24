//! A Cargo hint never changes the evidence required to consume a preparation.
use super::*;

const RULE: &str = "/scratch/rust/";
const WATCH: &str = "watched/debug/app.d";

fn project(script: &str) -> Sample {
    let s = Sample::new();
    let mut text = String::from("[step.stage]\ncommand=['sh','prepare']\n");
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nrunner='command'\ncommand=['sh','check']\nneeds=['stage']\nreads=['published/app','{WATCH}']\n"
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

/// Runs the targets behind a step that moves `path` in both attempts, and gives the advice.
fn moved(s: &Sample, path: &str) -> String {
    let doc = run(s, 0);
    let note = &common::target(&doc, "a")["cache"]["preparation"];
    assert_eq!(note["paths"], serde_json::json!([path]), "{note}");
    let (why, out) = s.json(&["why", "a"]);
    assert_eq!(code(&out), 0);
    assert_eq!(why["explanation"]["cache"]["preparation"], *note);
    note["remedy"].as_str().unwrap().to_owned()
}

#[test]
fn cargo_hint_for_a_profile_still_guards_published_and_transient_inputs() {
    let s = project("echo temporary > scratch/rust/debug/new; rm scratch/rust/debug/new");
    let remedy = moved(&s, "scratch/rust/debug");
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
    let remedy = moved(&s, "watched/debug");
    assert!(
        !remedy.contains(".fastignore") && !remedy.contains("dep-info"),
        "{remedy}"
    );
}

mod programs;
