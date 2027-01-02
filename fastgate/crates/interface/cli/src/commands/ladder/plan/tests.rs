use super::{Inputs, Scope, Selection, Sight};
use crate::frame::spec::Failure;
use crate::selection::asked::Asked;
use clap::ArgMatches;
use fastgate_workspace::config::test_project;
use fastgate_workspace::git::Repo;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

const BOUNDARY: &str = "boundaries/fixture.yaml";
const CONFIG: &str = "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n";

fn git(dir: &Path, args: &[&str]) {
    let status = fastgate_base::test_git::command(dir)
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

/// What `fastgate run --delta HEAD` asks for.
fn uncommitted() -> Asked {
    Asked::project(Some("HEAD"))
}

fn whole() -> Asked {
    Asked::project(None)
}

/// The real config loader always locates its home. Set it only on a
/// subprocess, so parallel tests cannot see this fixture's settings.
fn with_home(test: impl FnOnce()) {
    const CHILD: &str = "FG_TEST_GATE_PLAN";
    let thread = std::thread::current();
    let name = thread.name().expect("a named test");
    if std::env::var(CHILD).as_deref() == Ok(name) {
        test();
        return;
    }
    let home = tempfile::tempdir().expect("a private gate home");
    let child = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", name])
        .env(CHILD, name)
        .env("FASTGATE_HOME", home.path())
        .output()
        .expect("start a gate fixture");
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && out.contains("1 passed;"),
        "{name}: {out}\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
}

fn args(root: &Path) -> ArgMatches {
    let config = root.join("project/.fastgate/fastgate.yaml");
    let mut matches = crate::frame::tree::tree()
        .try_get_matches_from(["fastgate", "run", "--config", config.to_str().unwrap()])
        .unwrap();
    matches.remove_subcommand().unwrap().1
}

fn load(root: &Path, asked: &Asked) -> Result<Inputs, Failure> {
    select(&args(root), asked)
}

fn select(args: &ArgMatches, asked: &Asked) -> Result<Inputs, Failure> {
    let loaded = crate::selection::load(args)?;
    let repo = Repo::open(&loaded.root)?;
    Inputs::select(loaded, repo, asked)
}

fn binding(root: &Path, asked: &Asked) -> String {
    load(root, asked).unwrap().binding(None).unwrap()
}

/// The repository opened first, as the supervisor does before it locks the checkout.
fn opened(root: &Path) -> (fastgate_workspace::config::Loaded, Repo) {
    let loaded = crate::selection::load(&args(root)).unwrap();
    let repo = Repo::open(&loaded.root).unwrap();
    (loaded, repo)
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    test_project::write(&root.join("project"), &[(BOUNDARY, CONFIG)]);
    fs::write(root.join(".gitignore"), "project/.fastgate/\n").unwrap();
    fs::write(root.join("project/inside"), "original").unwrap();
    fs::write(root.join("outside"), "outside").unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "fixture"]);
    dir
}

#[test]
fn clean_file_metadata_and_index_refresh_leave_the_handoff_binding_unchanged() {
    with_home(|| {
        let dir = fixture();
        let root = dir.path();
        let before = binding(root, &uncommitted());
        fs::File::options()
            .write(true)
            .open(root.join("project/inside"))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        git(root, &["update-index", "--refresh"]);
        assert_eq!(binding(root, &uncommitted()), before);
    });
}

#[test]
fn the_handoff_binding_covers_dirty_files_outside_paths_config_index_and_head() {
    with_home(|| {
        for asked in [uncommitted(), whole()] {
            let dir = fixture();
            let root = dir.path();
            let path = |name| root.join(name);
            let clean = binding(root, &asked);
            git(root, &["commit", "--allow-empty", "-qm", "advance HEAD"]);
            let head = binding(root, &asked);
            assert_ne!(head, clean);
            fs::write(path("project/inside"), "dirty").unwrap();
            let before = binding(root, &asked);
            assert_ne!(before, head);
            git(root, &["add", "project/inside"]);
            let staged = binding(root, &asked);
            assert_ne!(staged, before, "the working file did not change");
            fs::write(path("outside"), "outside edit").unwrap();
            let outside = binding(root, &asked);
            assert_ne!(outside, staged);
            let edited = format!("{CONFIG}# config edit\n");
            test_project::write(&path("project"), &[(BOUNDARY, &edited)]);
            let config = binding(root, &asked);
            assert_ne!(config, outside, "Git ignores the config");
        }
    });
}

#[test]
fn opening_then_selecting_binds_the_same_as_loading_at_once() {
    with_home(|| {
        for asked in [uncommitted(), whole()] {
            let dir = fixture();
            let root = dir.path();
            fs::write(root.join("project/inside"), "dirty").unwrap();
            let (loaded, repo) = opened(root);
            let selection = Selection::make(loaded, repo, &asked, Sight::Save(None)).unwrap();
            let tests = selection.tests.as_ref().ok();
            assert!(tests.is_some(), "the test plan is kept with its inputs");
            let at_once = load(root, &asked).unwrap();
            assert_eq!(
                selection.inputs.binding(tests).unwrap(),
                at_once
                    .binding(at_once.tests(&asked).as_ref().ok())
                    .unwrap()
            );
            assert_eq!(selection.inputs.base(), at_once.base());
        }
    });
}

#[test]
fn the_scope_step_selects_the_tree_as_it_is_when_the_step_runs() {
    with_home(|| {
        let dir = fixture();
        let root = dir.path();
        let (loaded, repo) = opened(root);
        let before = binding(root, &uncommitted());
        fs::write(root.join("project/inside"), "edited after opening").unwrap();
        let selection = Selection::make(loaded, repo, &uncommitted(), Sight::Save(None)).unwrap();
        let Scope::Changed(changed, _) = &selection.inputs.scope else {
            panic!("a run of a change compares against its base");
        };
        assert_eq!(changed.paths, ["inside"]);
        let after = selection.inputs.binding(None).unwrap();
        assert_ne!(after, before);
        assert_eq!(after, binding(root, &uncommitted()));
    });
}

#[test]
fn a_whole_run_selects_every_tracked_file_and_no_base() {
    with_home(|| {
        let dir = fixture();
        let root = dir.path();
        let (loaded, repo) = opened(root);
        let selection = Selection::make(loaded, repo, &whole(), Sight::Save(None)).unwrap();
        let Scope::All { tracked, .. } = &selection.inputs.scope else {
            panic!("a whole run lists the tracked files");
        };
        assert_eq!(tracked, &["inside"]);
        assert_eq!(selection.inputs.base(), None);
        assert_eq!(selection.tests.unwrap().targets, ["fixture.t"]);
    });
}

/// An index flag can hide an edit from Git's diff. The run still selects and binds with
/// and without a base: the tests of a change are every automatic one, with the warning that says why.
#[test]
fn a_hidden_index_flag_selects_every_automatic_test_and_is_bound() {
    with_home(|| {
        for asked in [uncommitted(), whole()] {
            let dir = fixture();
            let root = dir.path();
            let clean = binding(root, &asked);
            git(
                root,
                &["update-index", "--assume-unchanged", "project/inside"],
            );
            fs::write(root.join("project/inside"), "hidden edit").unwrap();
            assert_ne!(binding(root, &asked), clean, "the flag is bound");
            let inputs = load(root, &asked).unwrap();
            let tests = inputs.tests(&asked).unwrap();
            assert_eq!(tests.targets, ["fixture.t"]);
            let warned: Vec<_> = tests.warnings.iter().map(|w| w.code.id).collect();
            let changed = asked.since.is_some();
            assert_eq!(warned, if changed { vec!["FG3007"] } else { vec![] });
        }
    });
}

#[test]
fn gate_binding_seals_the_cost_loaded_before_the_first_snapshot() {
    with_home(|| {
        let dir = fixture();
        test_project::write(
            &dir.path().join("project"),
            &[
                (
                    "resources/web.yaml",
                    "services:\n  server:\n    run: ['true']\n    ready: ['true']\n    \
                     cleanup: ['true']\n    reads: []\n",
                ),
                (
                    BOUNDARY,
                    "paths: ['**']\ncustom:\n  \
                     a: { type: test, run: ['true'], reads: [], resources: [web] }\n  \
                     b: { type: test, run: ['true'], reads: [], resources: [web] }\n",
                ),
            ],
        );
        let global = Path::new(&std::env::var_os("FASTGATE_HOME").unwrap()).join("fastgate.yaml");
        let asked = whole();
        fs::write(&global, "{}\n").unwrap();
        let unset = load(dir.path(), &asked).unwrap();
        fs::write(&global, "resources: { container-memory: 1GiB }\n").unwrap();
        let before = load(dir.path(), &asked).unwrap();
        fs::write(&global, "resources: { container-memory: 2GiB }\n").unwrap();
        let tests = before.tests(&asked).unwrap();
        let after = load(dir.path(), &asked).unwrap();
        assert_ne!(
            before.loaded.container_memory(),
            after.loaded.container_memory()
        );
        let binding = before.binding(Some(&tests)).unwrap();
        assert_ne!(binding, after.binding(Some(&tests)).unwrap());
        let default = unset.binding(Some(&tests)).unwrap();
        assert_ne!(binding, default, "the gate treated unset as 1 GiB");
    });
}
