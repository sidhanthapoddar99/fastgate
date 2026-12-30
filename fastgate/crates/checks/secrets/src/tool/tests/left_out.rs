use super::fixture::Project;
use super::settings;
use crate::tool::LIMIT;
use crate::{Base, Place, Report, Secrets, Verdict, kept};
use fastgate_base::test_git::git;
use std::fs;

fn project(mode: &str, path: &str) -> Project {
    let project = Project::new();
    project.scanner(mode);
    let file = project.root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, "first\ndetect this line\n").unwrap();
    project
}

fn starts(project: &Project) -> usize {
    project.read("calls").len()
}

fn no_probe(report: &Report) {
    let prefix = ["gh", "p_"].concat();
    let text = serde_json::to_string(report).unwrap();
    assert!(!text.contains(&prefix));
    assert!(!format!("{report:?}").contains(&prefix));
    assert!(report.less_sure.is_empty() && report.accepted.is_empty());
}

#[test]
fn a_name_left_out_is_checked_again_and_the_finding_has_its_original_location() {
    for path in ["example.omit", "away/code.py"] {
        let project = project("names", path);
        let report = project.check(&Secrets::default());
        no_probe(&report);
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.path, path);
        assert_eq!(finding.line, Some(2));
        assert_eq!(finding.fingerprint, Some("c".repeat(64)));
        assert_eq!(finding.place, Place::Files);
        assert!(report.left_out.is_empty() && report.unknown.is_none());
        assert_eq!(starts(&project), 3);
    }
}

#[test]
fn a_second_look_can_find_a_line_removed_in_a_later_commit() {
    let project = project("names", "away/file");
    git(&project.top, &["add", "-A"]);
    git(&project.top, &["commit", "-qm", "first"]);
    let id = git(&project.top, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(project.root.join("away/file"), "last\n").unwrap();
    git(&project.top, &["commit", "-qam", "second"]);
    let report = project.check(&Secrets::default());
    no_probe(&report);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].path, "away/file");
    assert_eq!(
        report.findings[0].place,
        Place::Commit {
            id,
            pushed: false,
            gone: true,
        }
    );
    assert!(report.left_out.is_empty());
}

/// A branch adds a line, takes it back and is merged. The line is in the history all the same.
#[track_caller]
fn taken_back(path: &str, stays: bool, merged: &[&str]) {
    let project = Project::new();
    project.scanner("names");
    let top = &project.top;
    git(top, &["checkout", "-qb", "another"]);
    fs::write(top.join("elsewhere"), "outside the project\n").unwrap();
    git(top, &["add", "-A"]);
    git(top, &["commit", "-qm", "another folder"]);
    git(top, &["checkout", "-qb", "side", "topic"]);
    let file = project.root.join(path);
    fs::write(&file, "detect this line\n").unwrap();
    git(top, &["add", "-A"]);
    git(top, &["commit", "-qm", "first"]);
    let id = git(top, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::remove_file(&file).unwrap();
    if stays {
        fs::write(project.root.join("other"), "stays\n").unwrap();
    }
    git(top, &["add", "-A"]);
    git(top, &["commit", "-qm", "second"]);
    git(top, &["checkout", "-q", "topic"]);
    git(
        top,
        &[&["merge", "--no-ff", "-qm", "merge"], merged].concat(),
    );
    let parents = git(top, &["rev-list", "--parents", "-n1", "HEAD"]);
    assert_eq!(parents.split_whitespace().count(), merged.len() + 2);
    let report = project.check(&Secrets::default());
    assert!(report.unknown.is_none(), "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    let place = Place::Commit {
        id,
        pushed: false,
        gone: true,
    };
    assert_eq!(report.findings[0].place, place);
}

#[test]
fn a_merged_branch_is_read_even_when_nothing_of_it_is_left() {
    taken_back("code.py", false, &["side"]);
}

#[test]
fn a_merge_of_several_branches_is_read_too() {
    taken_back("code.py", false, &["side", "another"]);
}

#[test]
fn both_looks_read_the_same_commits_of_a_merged_branch() {
    taken_back("example.omit", true, &["side"]);
}

#[test]
fn a_message_left_out_keeps_its_commit_and_line() {
    let project = Project::new();
    project.scanner("messages");
    git(
        &project.top,
        &["commit", "--allow-empty", "-qm", "detect this line"],
    );
    let id = git(&project.top, &["rev-parse", "HEAD"]).trim().to_owned();
    let report = project.check(&Secrets::default());
    no_probe(&report);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].line, Some(1));
    assert_eq!(
        report.findings[0].place,
        Place::Message { id, pushed: false }
    );
    assert!(report.unknown.is_none() && report.left_out.is_empty());
}

#[test]
fn missing_bytes_need_a_proof_even_when_the_tool_says_complete() {
    for mode in ["content", "wrong", "missing", "blind"] {
        let project = project(mode, "example.omit");
        let report = project.check(&Secrets::default());
        no_probe(&report);
        assert_eq!(report.verdict, Verdict::Unknown, "{mode}");
        assert!(report.unknown.is_some(), "{mode}");
    }
}

#[test]
fn unexplained_bytes_do_not_hide_that_no_landing_branch_is_known() {
    let project = project("content", "example.omit");
    let report = project.scan(&Secrets::default(), Base::Landing(None), LIMIT);
    let why = report.unknown.unwrap().why;
    assert!(why.contains("uncommitted") && why.contains("didn't say what it left out"));
}

#[test]
fn files_unread_even_under_plain_names_are_named_once() {
    let project = project("plain", "z.omit");
    fs::write(project.root.join("a.omit"), "another\n").unwrap();
    let report = project.check(&Secrets::default());
    no_probe(&report);
    assert_eq!(report.left_out, ["a.omit", "z.omit"]);
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(kept::Summary::from(&report).left_out, 2);
}

#[test]
fn a_partial_second_look_keeps_its_findings_and_masks_the_list() {
    let name = ["a-detect1", "_this_line.omit"].concat();
    let project = project("partial", &name);
    fs::write(project.root.join("z.omit"), "another\n").unwrap();
    let report = project.check(&Secrets::default());
    no_probe(&report);
    assert_eq!(report.left_out, ["a-….omit", "z.omit"]);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].path, "a-….omit");
    assert!(report.unknown.is_none());
}

#[test]
fn reading_every_byte_takes_one_start() {
    let project = project("names", "ordinary");
    let report = project.check(&Secrets::default());
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(starts(&project), 1);
}

#[test]
fn an_excluded_name_counts_toward_the_proof_but_needs_no_second_look() {
    let project = project("names", "fixtures/example.omit");
    let report = project.check(&settings(&project));
    no_probe(&report);
    assert!(report.findings.is_empty() && report.left_out.is_empty());
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(starts(&project), 2);
}

#[test]
fn a_later_failure_keeps_the_findings_of_the_first_look() {
    for mode in ["fail-probe", "fail-retry"] {
        let project = project(mode, "example.omit");
        fs::write(project.root.join("ordinary"), "detect this line\n").unwrap();
        let report = project.check(&Secrets::default());
        no_probe(&report);
        assert_eq!(report.verdict, Verdict::Unknown, "{mode}");
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].path, "ordinary");
    }
}

#[test]
fn hunk_lines_that_look_like_headers_are_still_content() {
    let project = project("names", "a space\t\"é");
    project.commit("-- a/x\n");
    fs::write(project.root.join("file"), "").unwrap();
    let text = "++ b/x\r\n@@ -1 +1 @@\ndiff --git a/a b/b\nlast";
    fs::write(project.root.join("a space\t\"é"), text).unwrap();
    let report = project.check(&Secrets::default());
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(starts(&project), 1);
}
