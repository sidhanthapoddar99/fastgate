use super::fixture::{Project, answer, hit};
use super::settings;
use crate::tool::LIMIT;
use crate::{Base, Place, Secrets, Verdict};
use fastgate_base::test_git::git;
use serde_json::json;
use std::fs;

#[test]
fn the_oldest_commit_survives_a_removal_and_the_current_line_wins_when_present() {
    let project = Project::new();
    let key = format!("example-{}", "xyz".repeat(8));
    let old = project.commit(&format!("{key}\n"));
    let recent = project.commit(&format!("another\n{key}\n"));
    project.commit("original\n");
    project.origin_head();
    let mut first = hit("file", 1, "high", "a");
    first["attributes"] = json!({ "git.sha": old });
    let mut second = hit("file", 2, "high", "a");
    second["attributes"] = json!({ "git.sha": recent });
    project.answer(answer(vec![first.clone(), second.clone()]));
    let rules = Secrets::default();
    let report = project.scan(&rules, Base::Landing(None), LIMIT);
    assert_eq!(report.base.as_deref(), Some("origin/main"));
    assert_eq!(report.findings.len(), 1);
    let place = |gone: bool| Place::Commit {
        id: old.clone(),
        pushed: !gone,
        gone,
    };
    let gone = &report.findings[0];
    assert_eq!(gone.line, Some(1));
    assert_eq!(gone.place, place(true));
    assert!(project.read("input").contains(&format!("+{key}\n")));
    project.remote("other", &old);
    fs::write(project.root.join("file"), format!("a\nb\n{key}\n")).unwrap();
    project.answer(answer(vec![second, hit("file", 3, "high", "a"), first]));
    let now = project.check(&rules);
    let current = &now.findings[0];
    assert_eq!(current.line, Some(3));
    assert_eq!(current.place, place(false));
    let input = project.read("input");
    assert!(input.starts_with("diff --git "));
    assert!(input.contains(&format!("commit {old}")));
}

#[test]
fn a_message_has_its_own_commit_and_line_even_after_a_different_commit_header() {
    let project = Project::new();
    let key = format!("example-{}", "abc".repeat(8));
    let message = format!("title\n\n{key}");
    fs::write(project.root.join("file"), "changed\n").unwrap();
    git(&project.top, &["commit", "-qam", &message]);
    let id = git(&project.top, &["rev-parse", "HEAD"]).trim().to_owned();
    let other = project.commit("changed again\n");
    project.remote("topic", &id);
    let name = format!("../commit-message/{id}");
    let mut entry = hit("file", 3, "high", "a");
    entry["location"]["path"] = json!(name);
    entry["attributes"] = json!({ "git.sha": other });
    project.answer(answer(vec![entry]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.findings.len(), 1);
    let finding = &report.findings[0];
    assert_eq!(finding.path, "");
    assert_eq!(finding.line, Some(3));
    let label = format!("message of {} pushed", &id[..7]);
    assert_eq!(finding.place, Place::Message { id, pushed: true });
    assert_eq!(finding.place.words().0, label);
    let input = project.read("input");
    assert!(input.contains(&format!("+++ b/{name}\n")));
    assert!(input.contains(&format!("+title\n+\n+{key}\n")));
}

#[test]
fn a_push_includes_messages_of_merges_empty_commits_and_changes_outside_the_project() {
    let project = Project::new();
    let top = &project.top;
    git(top, &["checkout", "-qb", "side", "main"]);
    git(top, &["commit", "--allow-empty", "-qm", "empty change"]);
    git(top, &["checkout", "-q", "topic"]);
    fs::write(top.join("elsewhere"), "outside the project\n").unwrap();
    git(top, &["add", "elsewhere"]);
    git(top, &["commit", "-qm", "another folder"]);
    let key = format!("sample-{}", "xyz".repeat(10));
    git(top, &["merge", "--no-ff", "-qm", &key, "side"]);
    let id = git(top, &["rev-parse", "HEAD"]).trim().to_owned();
    let mut entry = hit("file", 1, "high", "c");
    entry["location"]["path"] = json!(format!("../commit-message/{id}"));
    project.answer(answer(vec![entry]));
    let report = project.check(&Secrets::default());
    let message = Place::Message { id, pushed: false };
    assert_eq!(report.findings[0].place, message);
    let input = project.read("input");
    for text in ["empty change", "another folder", &key] {
        assert!(input.contains(&format!("+{text}\n")));
    }
    assert!(!input.contains("outside the project"));
}

#[test]
fn an_unopened_file_and_an_unknown_landing_branch_both_need_attention() {
    let project = Project::new();
    fs::write(project.root.join(".env"), "private\n").unwrap();
    project.answer(answer(vec![]));
    let report = project.scan(&Secrets::default(), Base::Landing(None), LIMIT);
    assert_eq!(report.verdict, Verdict::Unknown);
    let unknown = report.unknown.unwrap();
    assert!(unknown.why.contains("landing branch") && unknown.why.contains("not ignored"));
    assert!(unknown.way_out.contains("--base") && unknown.way_out.contains(".gitignore"));
}

#[test]
fn an_unignored_or_tracked_credential_file_is_named_but_never_in_the_patch() {
    for tracked in [false, true] {
        let project = Project::new();
        let path = project.root.join(".env");
        fs::write(&path, "private original\n").unwrap();
        if tracked {
            git(&project.top, &["add", "-A"]);
            git(&project.top, &["commit", "-qm", "config"]);
            fs::write(&path, "private changed\n").unwrap();
        }
        fs::write(project.root.join(".env.template"), "shareable\n").unwrap();
        project.answer(answer(vec![]));
        let report = project.check(&Secrets::default());
        assert_eq!(report.verdict, Verdict::Unknown);
        assert!(report.tool.is_some());
        assert_eq!(report.closed, [".env"]);
        let way = report.unknown.unwrap().way_out;
        assert!(way.contains(if tracked { "new keys" } else { ".gitignore" }));
        let input = project.read("input");
        assert!(input.contains("+shareable\n"));
        assert!(!input.contains("private"));
    }
}

#[test]
fn a_credential_file_of_a_merged_branch_is_named_even_when_it_is_gone() {
    let project = Project::new();
    let top = &project.top;
    git(top, &["checkout", "-qb", "side"]);
    fs::write(project.root.join(".env"), "private\n").unwrap();
    git(top, &["add", "-A"]);
    git(top, &["commit", "-qm", "add"]);
    fs::remove_file(project.root.join(".env")).unwrap();
    git(top, &["commit", "-qam", "remove"]);
    git(top, &["checkout", "-q", "topic"]);
    git(top, &["merge", "--no-ff", "-qm", "merge", "side"]);
    project.answer(answer(vec![]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.closed, [".env"]);
    assert_eq!(report.verdict, Verdict::Unknown);
}

#[test]
fn ignored_and_excluded_credential_files_stay_out_of_the_report_and_patch() {
    let project = Project::new();
    fs::write(project.top.join(".gitignore"), ".env\n").unwrap();
    fs::write(project.root.join(".env"), "private ignored\n").unwrap();
    fs::create_dir(project.root.join("fixtures")).unwrap();
    let file = project.root.join("fixtures/.env.local");
    fs::write(file, "private excluded\n").unwrap();
    git(&project.top, &["add", "-A"]);
    project.answer(answer(vec![]));
    let report = project.check(&settings(&project));
    assert_eq!(report.verdict, Verdict::Passed);
    assert!(report.closed.is_empty());
    assert!(!project.read("input").contains("private"));
}
