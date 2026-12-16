//! A name on the shared list of caches makes a folder an output only where Git ignores it, because
//! a folder such as `.claude` or `coverage` is also source, and Git's ignore is the project's word
//! that it is not. `coverage` lies outside every boundary by name, so `.claude` shows what counts.

use super::whole::{COMMAND, NOTE, Project};
use crate::common::commit;
use std::fs;

#[test]
fn a_new_file_in_a_source_folder_named_like_a_cache_counts() {
    let project = Project::command(COMMAND);
    project.write(".claude/hooks/a.json", "tracked");
    commit(project.root(), "a source folder named like a cache");
    project.fresh_once("the first run");
    project.write(".claude/hooks/b.json", "one");
    project.fresh_once("a new file that Git would add");
    project.write(".claude/hooks/b.json", "two");
    project.fresh_once("an edit to that file");
}

#[test]
fn an_ignored_folder_named_like_a_cache_still_counts_for_nothing() {
    let project = Project::command(COMMAND);
    let ignore = project.root().join(".gitignore");
    let mut text = fs::read_to_string(&ignore).unwrap_or_default();
    text.push_str("/coverage/\n/.claude/\n");
    fs::write(&ignore, text).expect("written");
    commit(project.root(), "Git ignores the coverage folder");
    project.fresh_once("the first run");
    project.write("coverage/b.txt", "one");
    project.write(".claude/b.json", "one");
    project.reused("files in the ignored folders");
}

/// Such as the storage folder that a benchmark plugin makes on each run and leaves empty. Git can
/// neither track, ignore nor list an empty folder, so its cache name decides. A file that Git
/// tracks under the name still counts.
#[test]
fn an_empty_folder_named_like_a_cache_that_a_run_makes_counts_for_nothing() {
    let project = Project::command(COMMAND);
    project.write("note", &format!("{NOTE}mkdir -p .benchmarks\n"));
    commit(project.root(), "a suite that makes an empty cache folder");
    project.fresh("the first run");
    project.reused("the empty folder that the first run made");
    project.write(".benchmarks/kept.json", "one");
    commit(project.root(), "a file Git tracks under the name");
    project.fresh_once("a tracked file under the name");
    project.write(".benchmarks/kept.json", "two");
    project.fresh_once("an edit to that file");
}
