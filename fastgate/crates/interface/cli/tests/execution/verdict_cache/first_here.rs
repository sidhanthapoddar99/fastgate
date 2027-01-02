//! What a run says of a target that this checkout has no earlier run of: that there is none, and
//! what the last run in another worktree of the project had that is different here.

use super::git_calls::{calls_by_process, log_git};
use super::*;
use crate::common::{conforms, target};
use std::path::PathBuf;

const ALONE: &str =
    "there is no matching verified pass (no earlier run of it is recorded in this checkout";

/// A repository whose main worktree has run the target, and which keeps its other worktrees below
/// itself. Each call of `git` is logged in the file beside it.
fn fixture() -> (Fixture, tempfile::TempDir, PathBuf) {
    let mut f = Fixture::new();
    let (bin, log) = log_git(&mut f);
    f.write(".gitignore", "/node_modules/\n/.worktrees/\n");
    f.commit_inputs();
    f.prime();
    fs::remove_file(&log).unwrap();
    (f, bin, log)
}

fn worktree(f: &Fixture, name: &str) -> PathBuf {
    let place = format!(".worktrees/{name}");
    f.git(&["worktree", "add", "-q", "--detach", &place, "HEAD"]);
    fastgate_base::path::canonical(f.root().join(place)).unwrap()
}

/// The search path of `f` with one more folder at its end, which holds a file.
fn longer(f: &Fixture, name: &str) -> OsString {
    let folder = f.sample.home.path().join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("note"), "").unwrap();
    format!("{}:{}", f.search.display(), folder.display()).into()
}

fn invoke(f: &Fixture, tree: &Path, search: &OsString, args: &[&str]) -> Output {
    let mut command = f.command("one");
    command.current_dir(tree).env("PATH", search).args(args);
    command.output().unwrap()
}

/// What the run in `tree` says of its target's pass, with a report that its schema allows.
fn ran(f: &Fixture, tree: &Path, search: &OsString) -> Value {
    let report = passed(invoke(f, tree, search, &["run", "--json", CHECK]));
    conforms(&f.sample, &["run"], &report);
    target(&report, CHECK)["cache"].clone()
}

/// Checks that the reason of `note` is one line that names `other`, the one variable and the
/// `folders` of it that differ.
#[track_caller]
fn names_the_search_path(note: &Value, other: &str, folders: &str) {
    let why = note["why"].as_str().unwrap();
    let says = format!(
        "{ALONE}, and the last run in {other} differs in the environment variable PATH; \
         in PATH {folders}). a verified pass was stored"
    );
    assert_eq!(why, says);
    assert_eq!(note["changed_environment"], serde_json::json!(["PATH"]));
    assert_eq!(note["changed"], serde_json::json!(["environment"]));
}

/// How often one process asked for the worktrees at most.
fn most_lists(log: &Path) -> usize {
    let calls = calls_by_process(log);
    let lists = calls.values().map(|calls| {
        let lists = calls.iter().filter(|call| call.contains(" worktree list "));
        lists.count()
    });
    lists.max().unwrap_or_default()
}

#[test]
fn a_first_run_in_a_worktree_names_what_the_last_run_in_another_one_had_different() {
    let (f, _bin, log) = fixture();
    let earlier = worktree(&f, "slot-3");
    let note = ran(&f, &earlier, &longer(&f, "three"));
    let folder = |name| format!("`{}`", f.sample.home.path().join(name).display());
    let added = format!("added {}", folder("three"));
    names_the_search_path(&note, "the main worktree", &added);
    assert_eq!(most_lists(&log), 1);

    let here = worktree(&f, "slot-4");
    let search = longer(&f, "four");
    let note = ran(&f, &here, &search);
    let both = format!("added {}, removed {}", folder("four"), folder("three"));
    names_the_search_path(&note, "`.worktrees/slot-3`", &both);
    assert_eq!(note["compared_with"], earlier.display().to_string());

    let said = invoke(&f, &here, &search, &["why", CHECK, "--json"]);
    let said = crate::common::assert_json_exit(&said, 0);
    conforms(&f.sample, &["why"], &said);
    assert_eq!(said["explanation"]["cache"], note, "{said}");
    let said = stdout(&invoke(&f, &here, &search, &["why", CHECK]));
    assert!(said.contains(note["why"].as_str().unwrap()), "{said}");
    let line = format!("  differs from the last run in {}: ", earlier.display());
    assert!(said.contains(&line), "{said}");

    // This checkout has a run of its own now, so later ones say what changed here.
    fs::write(here.join("shared.in"), "dependency two").unwrap();
    let note = ran(&f, &here, &search);
    let why = note["why"].as_str().unwrap();
    let changed = "there is no matching verified pass (changed: files: shared.in). ";
    assert!(why.starts_with(changed), "{note}");
    assert!(note.get("compared_with").is_none(), "{note}");
}

#[test]
fn a_worktree_that_differs_in_nothing_reuses_the_pass_and_asks_for_no_worktree() {
    let (f, _bin, log) = fixture();
    let tree = worktree(&f, "slot-3");
    let report = passed(invoke(&f, &tree, &f.search, &["run", "--json", CHECK]));
    assert_reused(&report, &[CHECK]);
    let note = &target(&report, CHECK)["cache"];
    assert_eq!(note["state"], "reused", "{note}");
    assert!(note.get("compared_with").is_none(), "{note}");
    assert_eq!(most_lists(&log), 0);
}

#[test]
fn a_first_run_with_the_inputs_of_a_red_one_elsewhere_says_that_it_left_no_pass() {
    let (f, _bin, _log) = fixture();
    let red = worktree(&f, "slot-3");
    let here = worktree(&f, "slot-4");
    let search = longer(&f, "three");
    // Nothing that the key holds makes the command fail.
    let broken = f.root().join(".git/worktrees/slot-3/executions");
    fs::create_dir(&broken).unwrap();
    assert_ne!(code(&invoke(&f, &red, &search, &["run", CHECK])), 0);
    let note = ran(&f, &here, &search);
    let why = note["why"].as_str().unwrap();
    let same = "and the last run in `.worktrees/slot-3` had the same inputs, but no pass of it counts here)";
    assert!(why.starts_with(&format!("{ALONE}, {same}")), "{note}");
    assert_eq!(note["compared_with"], red.display().to_string());
    assert!(note.get("changed").is_none(), "{note}");
}

#[test]
fn a_first_run_with_no_other_worktree_says_only_that() {
    let mut f = Fixture::new();
    let (_bin, log) = log_git(&mut f);
    let report = f.run("one");
    let note = &target(&report, CHECK)["cache"];
    let why = note["why"].as_str().unwrap();
    assert!(why.starts_with(&format!("{ALONE}). ")), "{note}");
    assert!(note.get("compared_with").is_none(), "{note}");
    assert_eq!(most_lists(&log), 0, "a repository with one worktree");
}

#[test]
fn agents_share_passes_only_for_the_same_ignored_content() {
    let f = Fixture::new();
    f.write(".gitignore", "/generated/\n/.worktrees/\n");
    f.write("generated/table.txt", "one");
    f.configure(&CONFIG.replace("paths: [reporter", "paths: ['generated/**', reporter"));
    f.commit_inputs();
    f.prime();
    let tree = worktree(&f, "other");
    let file = tree.join("generated/table.txt");
    fs::create_dir(file.parent().unwrap()).unwrap();
    fs::write(&file, "two").unwrap();
    let note = ran(&f, &tree, &f.search);
    assert_eq!(note["state"], "fresh", "{note}");
    let said = stdout(&invoke(&f, &tree, &f.search, &["why", CHECK]));
    assert!(said.contains("generated/table.txt"), "{said}");
    fs::write(&file, "one").unwrap();
    assert_eq!(ran(&f, &tree, &f.search)["state"], "reused");
}
