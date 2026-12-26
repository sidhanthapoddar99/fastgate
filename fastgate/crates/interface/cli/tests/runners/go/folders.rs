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
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(&folder).unwrap().permissions().mode() & 0o077,
        0
    );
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

const TEMP_TEST: &str = r#"package fixture
import "testing"
func TestTempDir(t *testing.T) { t.TempDir() }
"#;

fn two_packages() -> crate::common::Sample {
    let sample = project(TEMP_TEST);
    let dir = sample.dir.path();
    crate::common::write(dir, "other/other_test.go", TEMP_TEST);
    crate::common::commit(dir, "Two packages using temporary folders");
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    sample
}

fn edit_one(sample: &crate::common::Sample, dir: &std::path::Path) {
    let edited = TEMP_TEST.replace("TestTempDir", "TestAnotherTempDir");
    crate::common::write(dir, "fixture_test.go", &edited);
    let (doc, exit) = run(sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 1, "{doc}");
}

#[test]
fn a_new_worktree_reuses_the_other_packages_tempdir_result() {
    let sample = two_packages();
    let second = sample.home.path().join("second");
    crate::common::git(
        sample.dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            second.to_str().unwrap(),
        ],
    );
    edit_one(&sample, &second);
}

#[test]
fn a_stopped_run_keeps_the_other_packages_tempdir_result() {
    let sample = two_packages();
    let tools = tempfile::tempdir().unwrap();
    let stop = r#"if [ "$1" = test ]; then kill -KILL $$; fi"#;
    let path = crate::common::fixture::shim(tools.path(), "go", stop);
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[("PATH", &path)]);
    assert_ne!(exit, 0, "{doc}");
    edit_one(&sample, dir);
}

/// The sampler charges each name's blocks. Link one real test program under enough names to
/// exercise a large build without taking a gigabyte of RAM from the other tests.
#[test]
fn a_custom_build_can_stage_more_than_a_gib_of_test_programs() {
    let sample = go_seed::sample();
    super::config(
        &sample,
        "paths: ['**']\ncustom:\n  unit:\n    type: test\n    \
         run: [go, test, -work, -trimpath, -count=1, .]\n",
    );
    let sample = super::committed(sample, MANY_PROGRAMS);
    sample.machine("cpu=1 memory=4GiB");
    let out = sample
        .kept_command()
        .env_remove("GOTMPDIR")
        .env_remove("GOCACHEPROG")
        .env("GOCACHE", go_seed::cache(sample.home.path()))
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .env("GOENV", "off")
        .env("GOFLAGS", "")
        .env("GOTOOLCHAIN", "local")
        .args(["run", "go.unit", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0, "{doc:#}");
    let usage = &doc["tmpfs"];
    assert!(usage["tmpdir_peak_bytes"].as_u64().unwrap() > 1 << 30);
    assert!(usage["tmpdir_limit_bytes"].as_u64().unwrap() <= 2 << 30);
}

const MANY_PROGRAMS: &str = r#"package fixture
import ("os"; "path/filepath"; "strconv"; "testing")
func TestPrograms(t *testing.T) {
    program, err := os.Executable()
    if err != nil { t.Fatal(err) }
    file, err := os.Stat(program)
    if err != nil { t.Fatal(err) }
    for n := 0; n < int((1152 << 20) / file.Size()); n++ {
        path := filepath.Join(filepath.Dir(program), strconv.Itoa(n))
        if err := os.Link(program, path); err != nil { t.Fatal(err) }
    }
}"#;
