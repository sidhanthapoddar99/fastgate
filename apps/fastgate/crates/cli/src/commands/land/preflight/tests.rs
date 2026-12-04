use super::*;
use std::process::{Child, Command, Stdio};

struct Fixture {
    _temp: tempfile::TempDir,
    main: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let temp = tempfile::tempdir_in(scratch).unwrap();
        let main = temp.path().join("main:tree\nroot");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "--initial-branch=main"]);
        git(&main, &["config", "user.name", "Landing Test"]);
        git(&main, &["config", "user.email", "landing@example.invalid"]);
        git(&main, &["config", "commit.gpgsign", "false"]);
        commit(&main, "conflict\npath", "base");
        Self { _temp: temp, main }
    }

    fn branch(&self, name: &str) -> PathBuf {
        let slot = self.main.parent().unwrap().join(name);
        git(
            &self.main,
            &["worktree", "add", "-b", name, slot.to_str().unwrap()],
        );
        slot
    }
}

fn git(dir: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn commit(dir: &Path, file: &str, content: &str) {
    std::fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "--", file]);
    git(dir, &["commit", "-m", content]);
}

#[test]
fn queued_conflict_names_the_file_before_running_any_gate() {
    let fixture = Fixture::new();
    let a = fixture.branch("a");
    let b = fixture.branch("b");
    commit(&a, "conflict\npath", "a");
    commit(&b, "conflict\npath", "b");
    let first = discover(&fixture.main, "a").unwrap();
    let second = discover(&fixture.main, "b").unwrap();
    check_queue(&first, "a", []).unwrap();
    check_queue(&second, "b", []).unwrap();
    let denied = check_queue(&second, "b", [("a", first.head.as_str())]).unwrap_err();
    assert!(denied.cause.contains("`a`"), "{denied}");
    assert!(
        denied
            .notes
            .iter()
            .any(|path| path.contains("conflict\\npath")),
        "{denied:?}"
    );
    assert_eq!(denied.exit_code(), 3);
}

#[test]
fn compatible_queue_checks_a_cumulative_merge() {
    let fixture = Fixture::new();
    let a = fixture.branch("a");
    let b = fixture.branch("b");
    let c = fixture.branch("c");
    commit(&a, "one", "a");
    commit(&b, "two", "b");
    commit(&c, "three", "c");
    let first = discover(&fixture.main, "a").unwrap();
    let second = discover(&fixture.main, "b").unwrap();
    let third = discover(&fixture.main, "c").unwrap();
    check_queue(
        &third,
        "c",
        [("a", first.head.as_str()), ("b", second.head.as_str())],
    )
    .unwrap();
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_process_in_the_source_subdirectory_blocks_queue_admission() {
    let fixture = Fixture::new();
    let slot = fixture.branch("a");
    let below = slot.join("child");
    std::fs::create_dir(&below).unwrap();
    let process = Running(
        Command::new("cat")
            .current_dir(below)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let denied = discover(&fixture.main, "a").unwrap_err();
    assert!(
        denied.cause.contains(&format!("PID {}", process.0.id())),
        "{denied}"
    );
    assert!(denied.cause.contains("cat"), "{denied}");
    assert_eq!(denied.exit_code(), 3);
}

#[test]
fn worker_rejects_a_source_moved_after_submission() {
    let fixture = Fixture::new();
    let slot = fixture.branch("a");
    let draft = discover(&fixture.main, "a").unwrap();
    commit(&slot, "source", "changed");
    let denied = validate(&draft, "a", &draft.head, None).unwrap_err();
    assert!(denied.cause.contains("moved"), "{denied}");
}

#[test]
fn a_gate_lock_blocks_even_when_the_holder_is_outside_the_slot() {
    let fixture = Fixture::new();
    let slot = fixture.branch("a");
    let repo = Repo::open_with(&slot, &Inherited::default()).unwrap();
    let lock = crate::commands::run::ordinary_cache::checkout_lock(&repo.git_dir, false).unwrap();
    let denied = discover(&fixture.main, "a").unwrap_err();
    assert!(denied.cause.contains("ctl-gate.lock"), "{denied}");
    drop(lock);
    discover(&fixture.main, "a").unwrap();
}
