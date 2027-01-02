//! `--dir` and `--worktree`: a run started in another folder is the one after `cd`, and what it
//! prints works where it was started.

#[cfg(unix)]
mod linked;

use crate::common::{Sample, conforms, document, git, stdout};
use fastgate_workspace::config::test_project;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The config of a project whose one check reads one note.
const CONFIG: &[(&str, &str)] = &[(
    "boundaries/lane.yaml",
    "paths: [note.txt]\n\
     custom: { note: { type: test, run: [sh, -c, grep -q good note.txt], reads: [] } }\n",
)];

/// A repository in a folder with a space in its name, its worktree on the branch `feature`, and an
/// unrelated folder to start from.
struct Places {
    sample: Sample,
    _base: tempfile::TempDir,
    repo: PathBuf,
    slot: PathBuf,
    away: PathBuf,
}

impl Places {
    fn new() -> Self {
        let base = tempfile::tempdir().expect("a folder");
        let top = base.path().canonicalize().expect("a real path");
        let repo = top.join("my repo");
        let away = top.join("away");
        fs::create_dir_all(repo.join("deep/er")).expect("folders");
        fs::create_dir(&away).expect("a folder");
        test_project::write(&repo, CONFIG);
        fs::write(repo.join("note.txt"), "good\n").expect("a file");
        fs::write(repo.join("deep/er/file"), "\n").expect("a file");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "start"]);
        let slot = top.join("slot-1");
        let path = slot.to_str().expect("text");
        git(&repo, &["worktree", "add", "-q", "-b", "feature", path]);
        Self {
            sample: Sample::new(),
            _base: base,
            repo,
            slot,
            away,
        }
    }

    /// fastgate as a shell in `from` starts it.
    fn fastgate(&self, from: &Path, args: &[&str]) -> Output {
        let pwd = from.to_str().expect("text");
        self.sample
            .run_in(from, args, &[("PWD", pwd), ("SHLVL", "2")])
    }

    #[track_caller]
    fn json(&self, from: &Path, args: &[&str], exit: i32) -> Value {
        let mut words = args.to_vec();
        words.push("--json");
        let (doc, ended) = document(&self.fastgate(from, &words));
        assert_eq!(ended, exit, "{words:?}: {doc}");
        doc
    }
}

fn reused(doc: &Value) -> bool {
    doc["targets"][0]["reused"].is_object()
}

fn cause(doc: &Value) -> &str {
    doc["diagnostics"][0]["cause"].as_str().unwrap_or_default()
}

#[test]
fn a_run_from_another_folder_is_the_run_after_cd() {
    let p = Places::new();
    let named = p.json(&p.away, &["run", "--dir", "../my repo"], 0);
    assert!(!reused(&named), "{named}");
    assert_eq!(named["root"], p.repo.to_str().unwrap());
    assert_eq!(named["checkout"]["folder"], "my repo");
    assert_eq!(named["checkout"]["branch"], "main");
    conforms(&p.sample, &["run"], &named);
    let inside = p.json(&p.repo, &["run"], 0);
    assert!(reused(&inside), "a pass from outside: {inside}");
    assert_eq!(inside["root"], named["root"]);
    assert_eq!(inside["project"], named["project"]);

    fs::write(p.repo.join("note.txt"), "good again\n").unwrap();
    assert!(!reused(&p.json(&p.repo, &["run"], 0)));
    for form in [
        &["--dir=../my repo", "run"][..],
        &["-C", "../my repo/deep/er", "run"],
        &["run", "lane.note", "-C../my repo"],
    ] {
        let doc = p.json(&p.away, form, 0);
        assert!(reused(&doc), "{form:?}, a pass from inside: {doc}");
    }
}

#[test]
fn a_relative_path_counts_from_the_new_folder() {
    let p = Places::new();
    test_project::write(&p.repo.join("deep"), CONFIG);
    fs::write(p.repo.join("deep/note.txt"), "good\n").unwrap();
    let args = ["run", "--dir", "../my repo", "--config"];
    let config = "deep/.fastgate/fastgate.yaml";
    let doc = p.json(&p.away, &[&args[..], &[config]].concat(), 0);
    assert_eq!(doc["root"], p.repo.join("deep").to_str().unwrap());
}

#[test]
fn a_worktree_is_named_by_its_branch_or_its_folder() {
    let p = Places::new();
    let slot = p.slot.to_str().unwrap();
    for (from, args) in [
        (&p.repo, &["run", "--worktree", "feature"][..]),
        (&p.repo, &["--worktree=slot-1", "run"]),
        (
            &p.away,
            &["run", "--worktree", "feature", "--dir", "../my repo"],
        ),
    ] {
        let doc = p.json(from, args, 0);
        assert_eq!(doc["root"], slot, "{args:?}: {doc}");
        assert_eq!(doc["checkout"]["branch"], "feature", "{args:?}");
    }
    let text = stdout(&p.fastgate(&p.repo, &["run", "--worktree", "feature"]));
    let verdict = text.lines().find(|line| line.contains("green")).unwrap();
    assert!(verdict.ends_with(" · in slot-1 (feature)"), "{text}");
}

#[test]
fn a_name_that_is_not_one_place_is_refused_with_what_there_is() {
    let p = Places::new();
    let doc = p.json(&p.away, &["run", "--dir", "../nowhere/at all"], 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG1001", "{doc}");
    let top = p.away.parent().unwrap().to_str().unwrap();
    assert_eq!(
        doc["diagnostics"][0]["notes"][0],
        format!("{top} is there"),
        "{doc}"
    );
    let file = p.json(&p.away, &["run", "--dir", "../my repo/note.txt"], 2);
    assert!(cause(&file).ends_with("is not a folder"), "{file}");

    let doc = p.json(&p.repo, &["status", "--worktree", "nothing"], 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3010", "{doc}");
    for there in ["my repo (main)", "slot-1 (feature)"] {
        assert!(cause(&doc).contains(there), "{doc}");
    }

    // The branch of one worktree is the folder name of another.
    let twin = p.away.parent().unwrap().join("feature");
    let words = ["worktree", "add", "-q", "-b", "other"];
    git(&p.repo, &[&words[..], &[twin.to_str().unwrap()]].concat());
    let doc = p.json(&p.repo, &["run", "--worktree", "feature"], 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3009", "{doc}");
    assert!(cause(&doc).contains("slot-1 (feature)"), "{doc}");
    assert!(cause(&doc).contains("feature (other)"), "{doc}");
    assert!(doc["run_id"].is_null(), "nothing ran: {doc}");
}

#[test]
fn a_printed_command_works_where_the_run_was_started() {
    let p = Places::new();
    fs::write(p.repo.join("note.txt"), "bad\n").unwrap();
    let out = p.fastgate(&p.away, &["run", "--dir", "../my repo"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    let rerun = text.lines().find_map(|l| l.trim().strip_prefix("rerun: "));
    let rerun = rerun.unwrap_or_else(|| panic!("no rerun in {text}"));
    let folder = p.repo.to_str().unwrap();
    assert!(
        rerun.starts_with(&format!("fastgate --dir '{folder}' run ")),
        "{rerun}"
    );
    let doc = p.json(&p.away, &["run", "--dir", "../my repo"], 1);
    assert_eq!(doc["failures"][0]["rerun"], rerun, "{doc}");
    assert_eq!(doc["next"][0], rerun, "{doc}");

    let pasted = |exit: i32| {
        let fastgate = p.sample.command();
        let binary = fastgate.get_program().to_str().unwrap();
        let script = format!("fastgate() {{ '{binary}' \"$@\"; }}; {rerun}");
        let mut shell = Command::new("sh");
        shell
            .args(["-c", &script])
            .current_dir(&p.away)
            .env_clear()
            .envs(fastgate.get_envs().filter_map(|(k, v)| Some((k, v?))));
        let out = shell.output().unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
    };
    pasted(1);
    fs::write(p.repo.join("note.txt"), "good\n").unwrap();
    pasted(0);

    let inside = p.json(&p.repo, &["run"], 0);
    assert!(reused(&inside), "{inside}");
}

#[test]
fn a_hooks_repository_stays_behind() {
    let p = Places::new();
    let other = tempfile::tempdir().unwrap();
    git(other.path(), &["init", "-q"]);
    let git_dir = other.path().join(".git");
    let index = git_dir.join("index");
    let env = [
        ("GIT_DIR", git_dir.to_str().unwrap()),
        ("GIT_INDEX_FILE", index.to_str().unwrap()),
    ];
    fs::write(p.repo.join("note.txt"), "good again\n").unwrap();
    let folder = p.repo.to_str().unwrap();
    let args = ["run", "--changed", "HEAD", "--json", "--dir", folder];
    let (doc, exit) = document(&p.sample.run_in(other.path(), &args, &env));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["checkout"]["folder"], "my repo", "{doc}");
}

#[test]
fn a_gate_runs_in_the_named_folder_and_may_name_a_worktree_of_it() {
    let p = Places::new();
    let args = ["run", "--only", "tests", "--dir", "../my repo"];
    let doc = p.json(&p.away, &args, 0);
    assert_eq!(doc["root"], p.repo.to_str().unwrap(), "{doc}");
    conforms(&p.sample, &["run"], &doc);
    let doc = p.json(&p.away, &[&args[..], &["--worktree", "slot-1"]].concat(), 0);
    assert_eq!(doc["root"], p.slot.to_str().unwrap(), "{doc}");
    assert_eq!(doc["checkout"]["branch"], "feature", "{doc}");

    fs::write(p.repo.join("note.txt"), "bad\n").unwrap();
    let out = p.fastgate(&p.away, &args);
    let text = stdout(&out);
    let folder = p.repo.to_str().unwrap();
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains(&format!("rerun: fastgate --dir '{folder}' run ")),
        "{text}"
    );
    assert!(
        text.contains("fastgate run: red · ") && text.contains(" · in my repo (main)"),
        "{text}"
    );
}

#[test]
fn a_folder_with_no_project_says_how_to_name_another() {
    let p = Places::new();
    let doc = p.json(&p.away, &["run"], 2);
    let notes = doc["diagnostics"][0]["notes"].to_string();
    assert!(
        notes.contains("--dir <folder>") && notes.contains("--worktree <name>"),
        "{doc}"
    );
}
