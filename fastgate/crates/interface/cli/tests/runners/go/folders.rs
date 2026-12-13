//! The folders that a Go target's tests are built in and write to.

use super::{project, project_cache, run};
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
    if filepath.Base(folder) != os.Getenv("WANTED") { t.Fatal(folder) }
}"#,
    );
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[("WANTED", "go-tmp")]);
    assert_eq!(exit, 0, "{doc}");
    let folder = project_cache(&sample).with_file_name("go-tmp");
    let old = folder.join("go-build1");
    let young = folder.join("go-build2");
    for left in [&old, &young] {
        fs::create_dir(left).expect("a killed run's folder");
    }
    let before = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    fs::File::open(&old)
        .and_then(|left| left.set_modified(before))
        .expect("an old time");
    let (doc, exit) = run(&sample, dir, &["--no-cache"], &[("WANTED", "go-tmp")]);
    assert_eq!(exit, 0, "{doc}");
    assert!(!old.exists() && young.exists());

    let mine = tempfile::tempdir().expect("a person's folder");
    let mine = mine.path().join("mine");
    fs::create_dir(&mine).expect("mine");
    let env = [
        ("WANTED", "mine"),
        ("GOTMPDIR", mine.to_str().expect("text")),
    ];
    let (doc, exit) = run(&sample, dir, &["--no-cache"], &env);
    assert_eq!(exit, 0, "{doc}");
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
