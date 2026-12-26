//! The folders that a Go target's tests are built in and write to.

use super::{project, run};
use crate::common::go_seed;
use serde_json::Value;
use std::fs;
use std::time::{Duration, SystemTime};

#[test]
fn test_programs_are_linked_in_the_projects_own_folder_and_old_leftovers_go() {
    let sample = project(
        r#"package fixture
import ("os"; "path/filepath"; "testing")
func TestLinkedHere(t *testing.T) {
    program, err := os.Executable()
    if err != nil { t.Fatal(err) }
    folder, err := filepath.EvalSymlinks(os.Getenv("GOTMPDIR"))
    if err != nil { t.Fatal(err) }
    program, err = filepath.EvalSymlinks(program)
    if err != nil { t.Fatal(err) }
    if below, err := filepath.Rel(folder, program); err != nil || !filepath.IsLocal(below) {
        t.Fatal(program, "is not in", folder)
    }
    if want := os.Getenv("WANTED"); want != "" && filepath.Base(folder) != want { t.Fatal(folder) }
    if err := os.WriteFile(os.Getenv("REPORT"), []byte(folder), 0600); err != nil { t.Fatal(err) }
}"#,
    );
    let dir = sample.dir.path();
    let report = sample.home.path().join("folder");
    let tell = ("REPORT", report.to_str().unwrap());
    let (doc, exit) = run(&sample, dir, &[], &[tell]);
    assert_eq!(exit, 0, "{doc}");
    let folder = std::path::PathBuf::from(fs::read_to_string(&report).unwrap());
    let legacy = go_seed::project_cache(&sample).with_file_name("go-tmp");
    assert_ne!(folder, legacy);
    let jobs = [folder, legacy].map(leftovers);
    let (doc, exit) = run(&sample, dir, &["--no-cache"], &[tell]);
    assert_eq!(exit, 0, "{doc}");
    for (old, young) in jobs {
        assert!(!old.exists() && young.exists());
    }

    let mine = tempfile::tempdir().expect("a person's folder");
    let mine = mine.path().join("mine");
    fs::create_dir(&mine).expect("mine");
    let env = [
        tell,
        ("WANTED", "mine"),
        ("GOTMPDIR", mine.to_str().expect("text")),
    ];
    let (doc, exit) = run(&sample, dir, &["--no-cache"], &env);
    assert_eq!(exit, 0, "{doc}");
}

fn leftovers(folder: std::path::PathBuf) -> (std::path::PathBuf, std::path::PathBuf) {
    let old = folder.join("go-build1");
    let young = folder.join("go-build2");
    for left in [&old, &young] {
        fs::create_dir_all(left).expect("a killed run's folder");
    }
    let before = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    fs::File::open(&old)
        .and_then(|left| left.set_modified(before))
        .expect("an old time");
    (old, young)
}

#[test]
fn a_test_that_asks_for_a_temporary_folder_is_answered_from_its_saved_result() {
    let sample = project(
        r#"package fixture
import ("os"; "path/filepath"; "testing")
func TestTemporary(t *testing.T) {
    file := filepath.Join(t.TempDir(), "fixture-file")
    if err := os.WriteFile(file, nil, 0o600); err != nil { t.Fatal(err) }
}"#,
    );
    let mut cached = Vec::new();
    for _ in 0..2 {
        let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        cached.push(doc["targets"][0]["cached_by_go"].clone());
    }
    assert_eq!(cached[0], Value::Null);
    assert_ne!(cached[1], Value::Null);
}

#[test]
fn a_go_test_can_bind_a_socket_in_its_temporary_folder() {
    let sample = project(
        r#"package fixture
import ("net"; "path/filepath"; "testing")
func TestSocketBetweenPairedClients(t *testing.T) {
    path := filepath.Join(t.TempDir(), "client.sock")
    server, err := net.Listen("unix", path)
    if err != nil { t.Fatal(err) }
    server.Close()
}"#,
    );
    let home = tempfile::tempdir_in("/tmp").expect("ordinary home");
    let home = home.path().join("fastgate");
    crate::common::fixture::configure_home(&home);
    let (doc, exit) = run(
        &sample,
        sample.dir.path(),
        &[],
        &[("FASTGATE_HOME", home.to_str().unwrap())],
    );
    assert_eq!(exit, 0, "{doc}");
}

#[test]
fn each_worktree_links_tests_in_its_own_private_directory() {
    use crate::common::git;
    use std::os::unix::fs::PermissionsExt;

    let sample = project(
        r#"package fixture
import ("os"; "testing")
func TestPlace(t *testing.T) {
    path := os.Getenv("GOTMPDIR")
    if err := os.WriteFile(os.Getenv("REPORT"), []byte(path), 0600); err != nil { t.Fatal(err) }
}"#,
    );
    let dir = sample.dir.path();
    let second = sample.home.path().join("second");
    git(
        dir,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            second.to_str().unwrap(),
        ],
    );
    let place = |tree: &std::path::Path| {
        let report = sample.home.path().join("place");
        let env = [("REPORT", report.to_str().unwrap())];
        let (doc, exit) = run(&sample, tree, &["--no-cache"], &env);
        assert_eq!(exit, 0, "{doc}");
        let path = std::path::PathBuf::from(fs::read_to_string(report).unwrap());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        path
    };
    let first = place(dir);
    assert_ne!(place(&second), first);
    assert_eq!(place(dir), first);
}
