//! The run graphs of a home: what is shown of them, and how they go.

use super::Machine;
use crate::common::{code, stderr, stdout};
use fastgate_store::run_graphs::Place;
use fastgate_store::{Home, ProjectId};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A graph of `project` for the repository at `git`, last used so many days ago.
fn graph(m: &Machine, project: &str, git: &Path, days: u64) -> PathBuf {
    let place = Place {
        project: &ProjectId::explicit(project).expect("id"),
        common_git_dir: git,
        prefix: "",
    };
    let home = Home::fixture(m.sample.home.path().join("fastgate"));
    let folder = place.make(&home).expect("made");
    fs::write(folder.join("1-1.log"), vec![1; 64 << 10]).expect("write");
    let note = fs::File::options()
        .append(true)
        .open(folder.join("place.json"));
    let used = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    note.expect("note").set_modified(used).expect("a time");
    folder
}

#[test]
fn every_graph_of_a_project_is_shown_with_it_and_goes_with_it() {
    let m = Machine::new();
    let repo = tempfile::tempdir().expect("temp");
    let one = graph(&m, "shop", repo.path(), 1);
    let two = graph(&m, "shop", &repo.path().join("clone"), 1);
    let other = graph(&m, "trial-new", &repo.path().join("other"), 1);

    let preview = m.json(&["projects", "remove", "shop"]);
    let bytes = preview["projects"][0]["bytes"]["graph"].as_u64();
    assert!(bytes >= Some(128 << 10), "{preview}");
    let text = stdout(&m.ask(&["projects", "remove", "shop"]));
    let head = text.lines().nth(1).expect("a head");
    assert!(head.contains("builds") && head.contains("graph"), "{text}");
    assert!(one.exists() && two.exists());

    m.json(&["projects", "remove", "shop", "--apply"]);
    assert!(!one.exists() && !two.exists() && other.exists());
    assert_eq!(m.listed(), json!(["trial-new", "trial-old"]));
}

#[test]
fn the_look_of_the_day_removes_a_graph_that_nobody_needs_and_says_so_once() {
    let m = Machine::new();
    let repo = tempfile::tempdir().expect("temp");
    let used = graph(&m, "shop", repo.path(), 30);
    let unused = graph(&m, "shop", &repo.path().join(".."), 40);
    let gone = graph(&m, "shop", &repo.path().join("gone"), 10);
    let out = m.ask(&["run", "api.unit"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let said = stderr(&out);
    assert!(said.contains("removed 2 run graphs"), "{said}");
    assert!(used.exists() && !unused.exists() && !gone.exists());
    let again = stderr(&m.ask(&["run", "api.unit"]));
    assert!(!again.contains("run graph"), "{again}");
}
