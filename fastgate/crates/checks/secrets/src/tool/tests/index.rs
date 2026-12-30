use super::fixture::{Project, answer};
use crate::tool::LIMIT;
use crate::{Base, Secrets, Verdict};
use fastgate_base::test_git::git;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[test]
fn diffs_keep_the_index_untouched_and_see_staged_and_same_second_unstaged_edits() {
    let project = Project::new();
    let index = project.top.join(".git/index");
    let file = project.root.join("file");
    let staged = project.root.join("added");
    let time = std::time::SystemTime::now() - Duration::from_secs(10);
    let stamp = |path: &Path| {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    };
    git(&project.top, &["config", "core.trustctime", "false"]);
    fs::write(&staged, "staged\n").unwrap();
    stamp(&file);
    git(&project.top, &["add", "-A"]);
    // The edit keeps both the recorded size and time. A newer copy could hide it.
    fs::write(&file, "modified\n").unwrap();
    stamp(&file);
    stamp(&index);
    // Unchanged content with a new timestamp gives Git a reason to refresh the index.
    stamp(&staged);
    let before = fs::read(&index).unwrap();
    let modified = || fs::metadata(&index).unwrap().modified().unwrap();
    let written = modified();
    project.answer(answer(vec![]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(modified(), written);
    assert_eq!(fs::read(&index).unwrap(), before);
    let patch = project.read("input");
    assert!(patch.contains("+staged\n") && patch.contains("+modified\n"));
}

#[test]
fn a_checkout_without_a_commit_or_an_index_still_checks_new_files() {
    let project = Project::unborn();
    let index = project.top.join(".git/index");
    fs::write(project.root.join("first"), "untracked\n").unwrap();
    project.answer(answer(vec![]));
    assert!(!index.try_exists().unwrap());
    let report = project.scan(&Secrets::default(), Base::Landing(None), LIMIT);
    assert_eq!(report.verdict, Verdict::Unknown);
    assert!(report.tool.is_some());
    assert!(project.read("input").contains("+untracked\n"));
    assert!(!index.try_exists().unwrap());
}
