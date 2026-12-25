use super::{Inputs, Mode, Scope, Selection, Sight};
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_workspace::git::Repo;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

const CONFIG: &str = "[boundary.fixture]\npaths = ['**']\n[target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['true']\n";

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

fn load(root: &Path, mode: &Mode<'_>) -> Result<Inputs, Failure> {
    let loaded = crate::selection::load(&args(root))?;
    let repo = Repo::open(&loaded.root)?;
    Inputs::select(loaded, repo, mode)
}

fn binding(root: &Path, mode: &Mode<'_>) -> String {
    load(root, mode).unwrap().binding(None).unwrap()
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
    fs::create_dir(root.join("project")).unwrap();
    fastgate_workspace::config::migrate::write_test_project(
        root.join("project/fastgate.toml"),
        CONFIG,
    )
    .unwrap();
    fs::write(
        root.join(".gitignore"),
        "project/fastgate.toml\nproject/.fastgate/\n",
    )
    .unwrap();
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
        let before = binding(root, &Mode::Changed);
        fs::File::options()
            .write(true)
            .open(root.join("project/inside"))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        git(root, &["update-index", "--refresh"]);
        assert_eq!(binding(root, &Mode::Changed), before);
    });
}

#[test]
fn the_handoff_binding_covers_dirty_files_outside_paths_config_index_and_head() {
    with_home(|| {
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
            fastgate_workspace::config::migrate::write_test_project(
                path("project/fastgate.toml"),
                format!("{CONFIG}# config edit\n"),
            )
            .unwrap();
            let config = binding(root, &mode);
            assert_ne!(config, outside, "Git ignores the config");
        }
    });
}

#[test]
fn opening_then_selecting_binds_the_same_as_loading_at_once() {
    with_home(|| {
        for mode in [Mode::Changed, Mode::All] {
            let dir = fixture();
            let root = dir.path();
            fs::write(root.join("project/inside"), "dirty").unwrap();
            let (loaded, repo) = opened(root);
            let selection = Selection::make(loaded, repo, &mode, Sight::Save(None)).unwrap();
            let tests = selection.tests.as_ref().ok();
            assert!(tests.is_some(), "the test plan is kept with its inputs");
            let at_once = load(root, &mode).unwrap();
            assert_eq!(
                selection.inputs.binding(tests).unwrap(),
                at_once.binding(at_once.tests(&mode).as_ref().ok()).unwrap()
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
        let before = binding(root, &Mode::Changed);
        fs::write(root.join("project/inside"), "edited after opening").unwrap();
        let selection = Selection::make(loaded, repo, &Mode::Changed, Sight::Save(None)).unwrap();
        let Scope::Changed(changed, _) = &selection.inputs.scope else {
            panic!("a changed gate compares against its base");
        };
        assert_eq!(changed.paths, ["inside"]);
        let after = selection.inputs.binding(None).unwrap();
        assert_ne!(after, before);
        assert_eq!(after, binding(root, &Mode::Changed));
    });
}

#[test]
fn an_all_gate_selects_every_tracked_file_and_no_base() {
    with_home(|| {
        let dir = fixture();
        let root = dir.path();
        let (loaded, repo) = opened(root);
        let selection = Selection::make(loaded, repo, &Mode::All, Sight::Save(None)).unwrap();
        let Scope::All { tracked, .. } = &selection.inputs.scope else {
            panic!("an all gate lists the tracked files");
        };
        assert_eq!(tracked, &["inside"]);
        assert_eq!(selection.inputs.base(), None);
        assert_eq!(selection.tests.unwrap().targets, ["t"]);
    });
}

#[test]
fn delta_keeps_its_mode_name_and_reference() {
    let matches = super::super::command()
        .try_get_matches_from(["gate", "--delta", "HEAD~1"])
        .unwrap();
    let mode = Mode::from(&matches);
    assert!(matches!(mode, Mode::Delta("HEAD~1")));
    assert_eq!(mode.name(), "delta");
    assert_eq!(mode.reference(), Some("HEAD~1"));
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

/// An index flag can hide an edit from Git's diff. The gate still selects and binds in both
/// modes: its changed-only tests are every automatic target, with the warning that says why.
#[test]
fn a_hidden_index_flag_selects_every_automatic_test_and_is_bound() {
    with_home(|| {
        for mode in [Mode::Changed, Mode::All] {
            let dir = fixture();
            let root = dir.path();
            let clean = binding(root, &mode);
            git(
                root,
                &["update-index", "--assume-unchanged", "project/inside"],
            );
            fs::write(root.join("project/inside"), "hidden edit").unwrap();
            assert_ne!(binding(root, &mode), clean, "the flag is bound");
            let inputs = load(root, &mode).unwrap();
            let tests = inputs.tests(&mode).unwrap();
            assert_eq!(tests.targets, ["t"]);
            let warned: Vec<_> = tests.warnings.iter().map(|w| w.code.id).collect();
            let changed = matches!(mode, Mode::Changed);
            assert_eq!(warned, if changed { vec!["FG3007"] } else { vec![] });
        }
    });
}

#[test]
fn unavailable_resources_stop_gate_selection_before_reuse() {
    with_home(|| {
        let dir = fixture();
        let folder = dir.path().join("project/.fastgate");
        fs::create_dir(folder.join("resources")).unwrap();
        fs::write(
            folder.join("resources/mail.yaml"),
            "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []",
        )
        .unwrap();
        fs::write(
            folder.join("boundaries/fixture.toml"),
            "paths=['**']\nresources=['mail']\n[target.t]\nrunner='go'",
        )
        .unwrap();
        let mode = Mode::Test(vec!["t".into()]);
        let inputs = load(dir.path(), &mode).unwrap();
        let Err(error) = inputs.tests(&mode) else {
            panic!("unsupported resource reached the gate")
        };
        assert!(error.0.iter().any(|d| d.cause.contains("mail")));
    });
}

#[test]
fn gate_binding_seals_the_cost_loaded_before_the_first_snapshot() {
    with_home(|| {
        let dir = fixture();
        let folder = dir.path().join("project/.fastgate");
        fs::create_dir(folder.join("resources")).unwrap();
        fs::write(folder.join("resources/web.yaml"),"inputs: []\ncopies: {min: 2, max: 9}\nstart: [{run: ['true']}]\nready: [{run: ['true']}]\nstop: []").unwrap();
        fs::write(
            folder.join("boundaries/fixture.toml"),
            "paths=['**']\n[target.a]\nrunner='parts'\nparts=['api']\n\
  [target.b]\nrunner='parts'\nparts=['api']\n\
  [target.api]\nselection='opt-in'\nrunner='pytest'\nsplit=false\nresources=['web']",
        )
        .unwrap();
        let global = Path::new(&std::env::var_os("FASTGATE_HOME").unwrap()).join("fastgate.toml");
        fs::write(&global, "[resources]\ncontainer-memory='1GiB'").unwrap();
        let mode = Mode::Test(vec!["a".into(), "b".into()]);
        let before = load(dir.path(), &mode).unwrap();
        fs::write(&global, "[resources]\ncontainer-memory='2GiB'").unwrap();
        let tests = before.tests(&mode).unwrap();
        let after = load(dir.path(), &mode).unwrap();
        assert_ne!(
            before.loaded.container_memory(),
            after.loaded.container_memory()
        );
        assert_ne!(
            before.binding(Some(&tests)).unwrap(),
            after.binding(Some(&tests)).unwrap()
        );
    });
}
