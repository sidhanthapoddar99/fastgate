use super::{Inputs, Mode, Scope, Selection};
use clap::ArgMatches;
use fastgate_git::Repo;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

const CONFIG: &str = "[target.t]\nrunner = 'command'\ncommand = ['true']\n";

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

fn args(root: &Path) -> ArgMatches {
    let mut matches = crate::frame::tree::tree()
        .try_get_matches_from([
            "fastgate",
            "gate",
            "--config",
            root.join("project/fastgate.toml").to_str().unwrap(),
        ])
        .unwrap();
    matches.remove_subcommand().unwrap().1
}

fn binding(root: &Path, mode: &Mode<'_>) -> String {
    Inputs::load(&args(root), mode)
        .unwrap()
        .binding(None)
        .unwrap()
}

/// The repository opened first, as the supervisor does before it locks the checkout.
fn opened(root: &Path) -> (fastgate_config::Loaded, Repo) {
    let loaded = crate::selection::load(&args(root)).unwrap();
    let repo = Repo::open(&loaded.root).unwrap();
    (loaded, repo)
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("project")).unwrap();
    fs::write(root.join("project/fastgate.toml"), CONFIG).unwrap();
    fs::write(root.join(".gitignore"), "project/fastgate.toml\n").unwrap();
    fs::write(root.join("project/inside"), "original").unwrap();
    fs::write(root.join("outside"), "outside").unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "fixture"]);
    dir
}

#[test]
fn clean_file_metadata_and_index_refresh_leave_the_handoff_binding_unchanged() {
    let dir = fixture();
    let root = dir.path();
    let before = binding(root, &Mode::Changed);
    fs::File::options()
        .write(true)
        .open(root.join("project/inside"))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    git(root, &["update-index", "--refresh"]);
    assert_eq!(binding(root, &Mode::Changed), before);
}

#[test]
fn the_handoff_binding_covers_dirty_files_outside_paths_config_index_and_head() {
    for mode in [Mode::Changed, Mode::All] {
        let dir = fixture();
        let root = dir.path();
        let path = |name| root.join(name);
        let clean = binding(root, &mode);
        git(root, &["commit", "--allow-empty", "-qm", "advance HEAD"]);
        let head = binding(root, &mode);
        assert_ne!(head, clean);
        fs::write(path("project/inside"), "dirty").unwrap();
        let before = binding(root, &mode);
        assert_ne!(before, head);
        git(root, &["add", "project/inside"]);
        let staged = binding(root, &mode);
        assert_ne!(staged, before, "the working file did not change");
        fs::write(path("outside"), "outside edit").unwrap();
        let outside = binding(root, &mode);
        assert_ne!(outside, staged);
        fs::write(
            path("project/fastgate.toml"),
            format!("{CONFIG}# config edit\n"),
        )
        .unwrap();
        let config = binding(root, &mode);
        assert_ne!(config, outside, "Git ignores the config");
    }
}

#[test]
fn opening_then_selecting_binds_the_same_as_loading_at_once() {
    for mode in [Mode::Changed, Mode::All] {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("project/inside"), "dirty").unwrap();
        let (loaded, repo) = opened(root);
        let selection = Selection::make(loaded, repo, &mode, false).unwrap();
        let tests = selection.tests.as_ref().ok();
        assert!(tests.is_some(), "the test plan is kept with its inputs");
        let at_once = Inputs::load(&args(root), &mode).unwrap();
        assert_eq!(
            selection.inputs.binding(tests).unwrap(),
            at_once
                .binding(at_once.tests(&mode, false).as_ref().ok())
                .unwrap()
        );
        assert_eq!(selection.inputs.base(), at_once.base());
    }
}

#[test]
fn the_scope_step_selects_the_tree_as_it_is_when_the_step_runs() {
    let dir = fixture();
    let root = dir.path();
    let (loaded, repo) = opened(root);
    let before = binding(root, &Mode::Changed);
    fs::write(root.join("project/inside"), "edited after opening").unwrap();
    let selection = Selection::make(loaded, repo, &Mode::Changed, false).unwrap();
    let Scope::Changed(changed, _) = &selection.inputs.scope else {
        panic!("a changed gate compares against its base");
    };
    assert_eq!(changed.paths, ["inside"]);
    let after = selection.inputs.binding(None).unwrap();
    assert_ne!(after, before);
    assert_eq!(after, binding(root, &Mode::Changed));
}

#[test]
fn an_all_gate_selects_every_tracked_file_and_no_base() {
    let dir = fixture();
    let root = dir.path();
    let (loaded, repo) = opened(root);
    let selection = Selection::make(loaded, repo, &Mode::All, false).unwrap();
    let Scope::All { tracked } = &selection.inputs.scope else {
        panic!("an all gate lists the tracked files");
    };
    assert_eq!(tracked, &["inside"]);
    assert_eq!(selection.inputs.base(), None);
    assert_eq!(selection.tests.unwrap().targets, ["t"]);
}

#[test]
fn delta_git_selects_as_delta_and_keeps_its_mode_name() {
    for words in [["--delta", "HEAD~1"], ["--delta-git", "HEAD~1"]] {
        let matches = super::super::command()
            .try_get_matches_from(std::iter::once("gate").chain(words))
            .unwrap();
        let mode = Mode::from(&matches);
        assert!(matches!(mode, Mode::Delta("HEAD~1")), "{words:?}");
        assert_eq!(
            mode.name(),
            "delta",
            "the JSON mode and the hook's mode stay `delta`"
        );
        assert_eq!(mode.reference(), Some("HEAD~1"));
    }
}

#[test]
fn a_gate_can_use_the_tree_store_without_changing_machine_defaults() {
    use fastgate_config::{Find, LoadOptions, global::CacheTree, load};

    let dir = fixture();
    let options = LoadOptions::files_only(Find::File(dir.path().join("project/fastgate.toml")));
    let loaded = load(&options).unwrap();
    let plain = args(dir.path());
    assert_eq!(
        super::cache_policy(&plain, loaded.clone()).cache_tree(),
        CacheTree::Off
    );

    let opted_in = super::super::command()
        .try_get_matches_from(["gate", "--tree-cache"])
        .unwrap();
    assert_eq!(
        super::cache_policy(&opted_in, loaded.clone()).cache_tree(),
        CacheTree::On
    );
    assert_eq!(loaded.cache_tree(), CacheTree::Off);
    assert!(
        super::super::command()
            .try_get_matches_from(["gate", "--tree-cache", "--no-cache"])
            .is_err()
    );
}

#[test]
fn test_only_selection_keeps_all_exact_names_in_one_gate() {
    let command = super::super::command;
    let named = command()
        .try_get_matches_from(["gate", "--test-target", "a", "--test-target", "b"])
        .unwrap();
    assert!(matches!(Mode::from(&named), Mode::Test(names) if names == ["a", "b"]));
    let all = command()
        .try_get_matches_from(["gate", "--test-all"])
        .unwrap();
    assert!(matches!(Mode::from(&all), Mode::Test(names) if names.is_empty()));
    assert!(
        command()
            .try_get_matches_from(["gate", "--test-all", "--test-target", "a"])
            .is_err()
    );
}
