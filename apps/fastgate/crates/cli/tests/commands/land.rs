mod configured;

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

struct Repo {
    _temp: tempfile::TempDir,
    main: PathBuf,
    home: PathBuf,
    scratch: Option<tempfile::TempDir>,
}

impl Repo {
    fn new(gate: &str) -> Self {
        let parent = Path::new(env!("CARGO_TARGET_TMPDIR"));
        fs::create_dir_all(parent).unwrap();
        let temp = tempfile::tempdir_in(parent).unwrap();
        let main = temp.path().join("main");
        let home = temp.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["config", "user.name", "Landing Fixture"]);
        git(&main, &["config", "user.email", "landing@example.test"]);
        let ctl = main.join("ctl");
        fs::write(&ctl, format!("#!/bin/sh\nset -eu\n{gate}\n")).unwrap();
        fs::set_permissions(&ctl, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(main.join("input"), "base\n").unwrap();
        git(&main, &["add", "."]);
        git(&main, &["commit", "-qm", "base"]);
        Self {
            _temp: temp,
            main,
            home,
            scratch: None,
        }
    }

    fn configured() -> Self {
        let mut repo = Self::new(r#"test "$1" = gate"#);
        repo.scratch = Some(tempfile::tempdir_in("/dev/shm").unwrap());
        repo
    }

    fn branch(&self, name: &str, input: &str) -> PathBuf {
        let checkout = self.main.with_file_name(name);
        git(
            &self.main,
            &["worktree", "add", "-qb", name, checkout.to_str().unwrap()],
        );
        let path = checkout.join("input");
        if fs::read_to_string(&path).unwrap() != input {
            fs::write(path, input).unwrap();
            git(&checkout, &["commit", "-qam", name]);
        }
        checkout
    }

    fn land(&self, args: &[&str]) -> (Value, i32) {
        let command = std::iter::once("land")
            .chain(args.iter().copied())
            .chain(["--json"])
            .collect::<Vec<_>>();
        let homes = crate::common::fixture::tool_homes();
        let mut env = vec![("FASTGATE_POSTSUBMIT_WINDOW", "1ms")];
        env.extend(
            homes
                .iter()
                .filter_map(|(key, value)| Some((*key, value.to_str()?))),
        );
        if let Some(scratch) = &self.scratch {
            env.push(("FG_TEST_RUNTIME", scratch.path().to_str().unwrap()));
        }
        let output = crate::common::fastgate(&self.main, &self.home, &command, &env);
        let doc = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|why| panic!("{why}: {output:?}"));
        (doc, output.status.code().unwrap())
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args)
        .output()
        .unwrap();
    assert_success(&output);
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) fn schema_sample() -> crate::common::Sample {
    let sample = crate::common::Sample::in_target_dir();
    let root = sample.dir.path();
    git(root, &["config", "user.name", "Landing Example"]);
    git(root, &["config", "user.email", "landing@example.test"]);
    let ctl = root.join("ctl");
    fs::write(&ctl, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&ctl, fs::Permissions::from_mode(0o755)).unwrap();
    git(root, &["add", "ctl"]);
    git(root, &["commit", "-qm", "add gate fixture"]);
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join(".git/info/exclude"))
        .unwrap()
        .write_all(b"\n/.landing-example/\n")
        .unwrap();
    let slot = root.join(".landing-example");
    git(
        root,
        &["worktree", "add", "-qb", "topic", slot.to_str().unwrap()],
    );
    sample
}

#[test]
fn landing_wait_distinguishes_all_three_verdicts() {
    for (gate, verdict, expected) in [(0, "landed", 0), (1, "red", 1), (3, "could-not-run", 3)] {
        let repo = Repo::new(&format!("exit {gate}"));
        let topic = repo.branch("topic", "topic\n");
        let before = git(&repo.main, &["rev-parse", "HEAD"]);
        let (doc, code) = repo.land(&["topic", "--wait"]);
        assert_eq!(code, expected, "{doc}");
        assert_eq!(doc["verdict"], verdict, "{doc}");
        let after = git(&repo.main, &["rev-parse", "HEAD"]);
        if gate == 0 {
            assert_eq!(doc["new_main"], after);
            assert_eq!(after, git(&topic, &["rev-parse", "HEAD"]));
        } else {
            assert_eq!(before, after);
            assert_eq!(
                fs::read_to_string(repo.main.join("input")).unwrap(),
                "base\n"
            );
        }
    }
}

#[test]
fn enqueues_without_waiting_and_rejects_a_conflict_before_the_gate() {
    let repo = Repo::new("[ \"$1\" != gate ] || touch ../gate-ran");
    repo.branch("first", "first\n");
    repo.branch("second", "second\n");
    assert_eq!(repo.land(&["--wait-for", "999"]).1, 3);
    let fifo = repo.home.join("run/fastgate/queue/v1/landings-v1");
    fs::create_dir_all(&fifo).unwrap();
    let guard = fastgate_home::flock::FileLock::exclusive(
        fs::File::create(fifo.join("worker.lock")).unwrap(),
    )
    .unwrap();
    let started = Instant::now();
    let (first, code) = repo.land(&["first"]);
    assert_eq!(code, 0, "{first}");
    assert_eq!(first["event"], "landing-queued");
    assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
    let (conflict, code) = repo.land(&["second"]);
    assert_eq!(code, 3, "{conflict}");
    assert!(conflict.to_string().contains("input"), "{conflict}");
    assert!(!repo.main.with_file_name("gate-ran").exists());
    drop(guard);
    let id = first["id"].as_str().unwrap();
    let (result, code) = repo.land(&["--wait-for", id, "--postsubmit"]);
    assert_eq!(code, 0, "{result}");
    assert!(repo.main.with_file_name("gate-ran").exists());
}

#[test]
fn exact_preparation_hits_and_a_one_byte_change_runs_the_gate() {
    let repo = Repo::new("[ \"$1\" != gate ] || echo gate >> ../gates");
    for (branch, input) in [("same", "same\n"), ("edited", "edit\n")] {
        let slot = repo.branch(branch, input);
        let (prepared, code) = repo.land(&[branch, "--wait", "--prepare"]);
        assert_eq!(code, 0, "{prepared}");
        assert_eq!(prepared["verdict"], "prepared");
        if branch == "edited" {
            fs::write(slot.join("input"), "edIt\n").unwrap();
            git(&slot, &["commit", "-qam", "one byte different"]);
        }
        let (landed, code) = repo.land(&[branch, "--wait"]);
        assert_eq!(code, 0, "{landed}");
        let id = landed["id"].as_str().unwrap();
        assert_eq!(repo.land(&["--wait-for", id, "--postsubmit"]).1, 0);
        let expected = if branch == "same" { 1 } else { 3 };
        assert_eq!(
            fs::read_to_string(repo.main.with_file_name("gates"))
                .unwrap()
                .lines()
                .count(),
            expected
        );
    }
}

#[test]
fn a_new_commit_with_the_same_tree_cannot_borrow_the_old_receipt() {
    let repo = Repo::new("[ \"$1\" != gate ] || git rev-parse HEAD >> ../gates");
    let slot = repo.branch("topic", "topic\n");
    assert_eq!(repo.land(&["topic", "--prepare", "--wait"]).1, 0);
    let before = git(&slot, &["rev-parse", "HEAD^{tree}"]);
    git(&slot, &["commit", "--allow-empty", "-qm", "different head"]);
    assert_eq!(git(&slot, &["rev-parse", "HEAD^{tree}"]), before);
    let (landed, code) = repo.land(&["topic", "--wait"]);
    assert_eq!(code, 0, "{landed}");
    let id = landed["id"].as_str().unwrap();
    assert_eq!(repo.land(&["--wait-for", id, "--postsubmit"]).1, 0);
    let log = fs::read_to_string(repo.main.with_file_name("gates")).unwrap();
    assert_eq!(log.lines().count(), 2);
}

#[test]
fn ctl_merge_delegates_and_rechecks_a_version_change_without_a_proof() {
    let repo = Repo::new("[ \"$1\" != gate ] || cat version >> ../gates");
    install_merge_fixture(&repo);
    repo.branch("topic", "topic\n");
    let bin = repo.main.with_file_name("bin");
    fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fastgate"), bin.join("fastgate")).unwrap();
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let runtime = repo.home.join("run");
    fs::create_dir(&runtime).unwrap();
    let output = Command::new("bash")
        .current_dir(&repo.main)
        .env_clear()
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("HOME", &repo.home)
        .env("FASTGATE_PRIVATE_QUEUE", &runtime)
        .env("CTL_ROOT", &repo.main)
        .args(["scripts/release/merge.sh", "topic", "--minor=cli", "--wait"])
        .output()
        .unwrap();
    assert_success(&output);
    assert_eq!(
        fs::read_to_string(repo.main.join("version")).unwrap(),
        "1.1.0\n"
    );
    assert_eq!(
        fs::read_to_string(repo.main.with_file_name("gates")).unwrap(),
        "1.0.0\n1.1.0\n"
    );
    assert_eq!(repo.land(&["--wait-for", "1", "--postsubmit"]).1, 0);
}

fn install_merge_fixture(repo: &Repo) {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    for group in ["common", "worktree", "release"] {
        fs::create_dir_all(repo.main.join("scripts").join(group)).unwrap();
    }
    fs::copy(
        project.join("scripts/release/merge.sh"),
        repo.main.join("scripts/release/merge.sh"),
    )
    .unwrap();
    fs::write(repo.main.join("scripts/common/_lib.sh"), "").unwrap();
    fs::write(repo.main.join("scripts/worktree/_git.sh"), "").unwrap();
    fs::write(repo.main.join("scripts/release/_landing.sh"), "").unwrap();
    fs::write(
        repo.main.join("scripts/release/versions.sh"),
        r#"set -eu
test "$3" = --minor=cli
printf '1.1.0\n' > version
printf 'cli 1.0.0 → 1.1.0\n'
"#,
    )
    .unwrap();
    fs::write(repo.main.join("version"), "1.0.0\n").unwrap();
    git(&repo.main, &["add", "."]);
    git(&repo.main, &["commit", "-qm", "prepare merge fixture"]);
}

#[test]
fn postsubmit_checks_the_new_default_commit_and_reports_red() {
    let repo = Repo::new("if [ \"$1\" = test ]; then test \"$(cat input)\" = topic && exit 1; fi");
    repo.branch("topic", "topic\n");
    let (landed, code) = repo.land(&["topic", "--wait"]);
    assert_eq!(code, 0, "{landed}");
    let id = landed["id"].as_str().unwrap();
    let (postsubmit, code) = repo.land(&["--wait-for", id, "--postsubmit"]);
    assert_eq!(code, 1, "{postsubmit}");
    assert_eq!(
        postsubmit["receipt"]["postsubmit"]["result"]["verdict"],
        "red"
    );
    assert_eq!(git(&repo.main, &["rev-parse", "HEAD"]), landed["new_main"]);
}

#[test]
fn pushable_tip_advances_only_after_passing_postsubmit() {
    let repo = Repo::new("if [ \"$1\" = test ] && grep -q '^unavailable$' input; then exit 3; fi");
    let (empty, code) = repo.land(&["status"]);
    assert_eq!(code, 0, "{empty}");
    assert!(empty["pushable"].is_null());
    let proven = land_and_check(&repo, "verified", "verified\n", 0);
    assert_eq!(repo.land(&["status"]).0["pushable"], proven["new_main"]);
    let unavailable = land_and_check(&repo, "unavailable", "unavailable\n", 3);
    assert_eq!(
        unavailable["receipt"]["postsubmit"]["result"]["verdict"],
        "could-not-run"
    );
    assert_eq!(repo.land(&["status"]).0["pushable"], proven["new_main"]);
}

fn land_and_check(repo: &Repo, branch: &str, input: &str, code: i32) -> Value {
    repo.branch(branch, input);
    check_branch(repo, branch, code)
}

fn check_branch(repo: &Repo, branch: &str, code: i32) -> Value {
    let (landed, result) = repo.land(&[branch, "--wait"]);
    assert_eq!(result, 0, "{landed}");
    let id = landed["id"].as_str().unwrap();
    let (postsubmit, result) = repo.land(&["--wait-for", id, "--postsubmit"]);
    assert_eq!(
        result,
        code,
        "{postsubmit}\n{}",
        postsubmit_log(&postsubmit)
    );
    postsubmit
}

fn postsubmit_log(result: &Value) -> String {
    result["receipt"]["postsubmit"]["result"]["log"]
        .as_str()
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default()
}

#[test]
fn grouped_red_reverts_the_culprit_and_preserves_the_next_landing() {
    let repo = Repo::new(
        r#"if [ "$1" = test ]; then
        result=passed
        if grep -q '^bad$' input; then result=failed; fi
        printf '[{"suite":"parity","binary":"fixture::parity","case":"behavior","outcome":"%s"}]\n' "$result" > "$FG_LANDING_POSTSUBMIT_REPORT"
        [ "$result" = passed ]
    fi"#,
    );
    assert_eq!(repo.land(&["status"]).1, 0);
    let lock = repo
        .home
        .join("run/fastgate/queue/v1/landings-v1/postsubmit-worker.lock");
    let held = fastgate_home::flock::FileLock::exclusive(fs::File::create(lock).unwrap()).unwrap();
    repo.branch("culprit", "bad\n");
    let good = repo.branch("later", "base\n");
    fs::write(good.join("later"), "keep\n").unwrap();
    git(&good, &["add", "later"]);
    git(&good, &["commit", "-qm", "later good change"]);
    let (one, code_one) = repo.land(&["culprit", "--wait"]);
    assert_eq!(code_one, 0, "{one}");
    let (two, code_two) = repo.land(&["later", "--wait"]);
    assert_eq!(code_two, 0, "{two}");
    drop(held);
    let (result, code) = repo.land(&["--wait-for", two["id"].as_str().unwrap(), "--postsubmit"]);
    assert_eq!(code, 1, "{result}");
    assert_eq!(
        result["receipt"]["batch"]["culprit"].to_string(),
        one["id"].as_str().unwrap(),
        "{result}"
    );
    assert_eq!(
        result["receipt"]["batch"]["reverted_main"],
        git(&repo.main, &["rev-parse", "HEAD"]),
        "{result}"
    );
    assert_eq!(
        fs::read_to_string(repo.main.join("input")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(repo.main.join("later")).unwrap(),
        "keep\n"
    );
    assert_eq!(git(&repo.main, &["rev-parse", "HEAD^"]), two["new_main"]);
    assert!(repo.land(&["status"]).0["pushable"].is_null());
}
