use super::{Inputs, Mode};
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

fn seal(root: &Path, mode: &Mode<'_>) -> String {
    let mut matches = crate::frame::tree::tree()
        .try_get_matches_from([
            "fast-gate",
            "gate",
            "--config",
            root.join("project/fast-gate.toml").to_str().unwrap(),
        ])
        .unwrap();
    let (_, args) = matches.remove_subcommand().unwrap();
    Inputs::load(&args, mode).unwrap().seal(None).unwrap()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("project")).unwrap();
    fs::write(root.join("project/fast-gate.toml"), CONFIG).unwrap();
    fs::write(root.join(".gitignore"), "project/fast-gate.toml\n").unwrap();
    fs::write(root.join("project/inside"), "original").unwrap();
    fs::write(root.join("outside"), "outside").unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "fixture"]);
    dir
}

#[test]
fn clean_file_metadata_and_index_refresh_leave_the_handoff_seal_unchanged() {
    let dir = fixture();
    let root = dir.path();
    let before = seal(root, &Mode::Changed);
    fs::File::options()
        .write(true)
        .open(root.join("project/inside"))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    git(root, &["update-index", "--refresh"]);
    assert_eq!(seal(root, &Mode::Changed), before);
}

#[test]
fn the_handoff_seal_binds_dirty_files_outside_paths_config_index_and_head() {
    for mode in [Mode::Changed, Mode::All] {
        let dir = fixture();
        let root = dir.path();
        let path = |name| root.join(name);
        let clean = seal(root, &mode);
        git(root, &["commit", "--allow-empty", "-qm", "advance HEAD"]);
        let head = seal(root, &mode);
        assert_ne!(head, clean);
        fs::write(path("project/inside"), "dirty").unwrap();
        let before = seal(root, &mode);
        assert_ne!(before, head);
        git(root, &["add", "project/inside"]);
        let staged = seal(root, &mode);
        assert_ne!(staged, before, "the working file did not change");
        fs::write(path("outside"), "outside edit").unwrap();
        let outside = seal(root, &mode);
        assert_ne!(outside, staged);
        fs::write(
            path("project/fast-gate.toml"),
            format!("{CONFIG}# config edit\n"),
        )
        .unwrap();
        let config = seal(root, &mode);
        assert_ne!(config, outside, "Git ignores the config");
    }
}
