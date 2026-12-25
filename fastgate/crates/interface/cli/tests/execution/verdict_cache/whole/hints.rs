//! Advice in the latest cache decision follows the current rules. A run by ID stays as recorded.

use super::{CHECK, CUSTOM, NOTE, Project, commit, document, why};

#[track_caller]
pub(in super::super) fn assert_hint(text: &str, path: &str) {
    for part in [
        format!("`/{path}`"),
        format!("`!/{path}`"),
        ".fastignore".to_owned(),
    ] {
        assert!(text.contains(&part), "{part}: {text}");
    }
}

#[test]
fn latest_why_suppresses_a_settled_report_hint() {
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/report.xml\n");
    project.write("note", &format!("{NOTE}echo same > report.xml\n"));
    commit(project.root(), "a test that writes an ignored report");
    project.fresh("the report is new");
    let report = project.fresh("the same report is written again");
    assert_hint(why(&report), "report.xml");
    let explanation = |args: &[&str]| {
        let output = project
            .sample
            .kept_command()
            .args(["why", CHECK, "--json"])
            .args(args)
            .output()
            .unwrap();
        let (doc, exit) = document(&output);
        assert_eq!(exit, 0, "{doc}");
        doc["explanation"]["cache"]["why"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_hint(&explanation(&[]), "report.xml");
    project.write(".fastignore", "!/report.xml\n");
    commit(project.root(), "keep the report as an input");
    let settled = explanation(&[]);
    assert!(
        settled.contains("`report.xml`") && !settled.contains(".fastignore"),
        "{settled}"
    );
    let run_id = report["run_id"].as_str().unwrap();
    assert_hint(&explanation(&["--run", run_id]), "report.xml");
}

#[test]
fn git_hidden_rules_cannot_narrow_coverage_but_force_added_rules_apply() {
    let p = Project::custom(CUSTOM);
    p.write(".gitignore", "**/.fastignore\n/out/\n");
    p.write("sub/in", "A");
    p.write("sub/.fastignore", "/in\n");
    commit(p.root(), "an input and hidden rules");
    p.fresh_once("hidden nested rules are inactive");
    p.write("sub/in", "B");
    p.fresh_once("the hidden rule cannot hide a tracked edit");
    super::git(p.root(), &["add", "-f", "sub/.fastignore"]);
    commit(p.root(), "commit the rule despite Git's pattern");
    p.fresh_once("activate a committed nested rule");
    p.write("sub/in", "C");
    p.reused("committed rule applies");
    p.write(".fastignore", "/note\n");
    let check = |args: &[&str]| {
        let out = p
            .sample
            .kept_command()
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let (doc, exit) = document(&out);
        assert_eq!(exit, 0, "{doc}");
        let text = doc["diagnostics"].to_string();
        assert!(
            text.contains("FG2059") && text.contains("git add -f -- .fastignore"),
            "{text}"
        );
        assert!(!text.contains("sub/.fastignore"), "{text}");
    };
    check(&["run", CHECK]);
    check(&["check"]);
    check(&["why", CHECK]);
}

#[test]
fn a_rule_file_below_a_nested_fastgate_folder_is_never_loaded() {
    let p = Project::custom(CUSTOM);
    p.write("sub/.fastgate/.fastignore", "*\n");
    commit(p.root(), "misplaced project rules");
    let out = p
        .sample
        .kept_command()
        .args(["check", "--json"])
        .output()
        .unwrap();
    let (report, code) = document(&out);
    assert_eq!(code, 2, "{report}");
    assert!(
        report
            .to_string()
            .contains("Move the file outside that folder"),
        "{report}"
    );
}
