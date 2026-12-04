use super::*;

#[test]
fn presubmit_parity_reaches_the_shared_toolchain_and_parity_inputs() {
    use fastgate_config::{Find, LoadOptions, load};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let mut loaded = load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    for (path, expected) in [
        ("apps/fastgate/crates/cli/src/main.rs", false),
        ("apps/fastgate/VERSION", false),
        ("rust-toolchain.toml", true),
        ("apps/fastgate/crates/select/src/lib.rs", true),
        ("tools/parity/Cargo.lock", true),
    ] {
        let settings = settings(
            loaded.config.runs.get_mut("fastgate").unwrap(),
            &root.join("apps/fastgate"),
        )
        .unwrap();
        settings.presubmit = Some(RustPresubmit {
            changed: vec![root.join(path)],
            smoke: Vec::new(),
        });
        assert_eq!(requires_parity(&loaded).unwrap(), expected, "{path}");
    }
}
use sha2::{Digest, Sha256};

#[test]
fn approved_smoke_manifest_keeps_the_two_cli_binaries_and_all_rows() {
    assert_eq!(smoke(SMOKE).unwrap().len(), 327);
    let hash = fastgate_tree::Digest(Sha256::digest(SMOKE.as_bytes()).into()).to_string();
    assert_eq!(
        hash,
        "490a0ac529e9dfac28ce22234f42aec5a6e97f51b418e267cc06c0ab05f05e97"
    );
}

#[test]
fn rejects_a_duplicate_case_and_a_manifest_missing_a_binary() {
    let duplicate =
        "fastgate::integration one\nfastgate::integration one\nfastgate::bin/fastgate two\n";
    assert!(smoke(duplicate).unwrap_err().cause.contains("repeated"));
    assert!(
        smoke("fastgate::integration one\n")
            .unwrap_err()
            .cause
            .contains("both")
    );
}

#[test]
fn an_old_log_marker_cannot_attest_to_a_second_gate_tree() {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let dir = tempfile::tempdir_in(scratch).unwrap();
    let log = dir.path().join("gate.log");
    std::fs::write(&log, "fastgate-presubmit-verified base previous\n").unwrap();
    assert!(!verified(&log, "base", "current").unwrap());
    std::fs::write(&log, "fastgate-presubmit-verified base current\n").unwrap();
    assert!(verified(&log, "base", "current").unwrap());
}

#[test]
fn worker_presubmit_includes_committed_and_local_edits_since_the_merge_base() {
    use fastgate_config::{Find, LoadOptions, load};
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .canonicalize()
        .unwrap();
    let fixture = tempfile::tempdir_in(scratch).unwrap();
    let main = fixture.path().join("main");
    let worker = fixture.path().join("worker");
    fixture_main(&main, &worker);
    fixture_edit(&worker, "committed");
    git(&worker, &["add", "."]);
    git(&worker, &["commit", "-qm", "worker edit"]);
    fixture_edit(&worker, "staged");
    git(&worker, &["add", "."]);
    fixture_edit(&worker, "unstaged");
    fixture_edit(&worker, "untracked");
    fixture_edit(&main, "main-only");
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "main edit"]);

    let repo = Repo::open_with(&worker, &fastgate_git::Inherited::default()).unwrap();
    let base = repo.merge_base("refs/heads/main").unwrap();
    let mut loaded = load(&LoadOptions::files_only(Find::File(
        worker.join("fastgate.toml"),
    )))
    .unwrap();
    assert!(policy(&loaded).is_none());
    apply_worker(&mut loaded, &repo, &base).unwrap();
    let recorded = policy(&loaded).unwrap();
    assert_eq!(recorded.smoke, smoke(SMOKE).unwrap());
    let paths = ["committed", "staged", "unstaged", "untracked"]
        .map(|name| loaded.root.join("apps/fastgate/crates").join(name));
    assert_eq!(recorded.changed, paths);
}

fn fixture_main(main: &Path, worker: &Path) {
    std::fs::create_dir_all(main.join("apps/fastgate/crates")).unwrap();
    std::fs::write(
        main.join("apps/fastgate/Cargo.toml"),
        "[workspace]\nmembers = []",
    )
    .unwrap();
    std::fs::write(
        main.join("fastgate.toml"),
        r#"[defaults]
rust-runner = "fastgate"
[target.fastgate]
runner = "rust"
cwd = "apps/fastgate"
manifest = "apps/fastgate/Cargo.toml"
"#,
    )
    .unwrap();
    std::fs::write(main.join("apps/fastgate/crates/unstaged"), "before").unwrap();
    git(main, &["init", "-qb", "main"]);
    git(main, &["add", "."]);
    git(main, &["commit", "-qm", "base"]);
    git(
        main,
        &["worktree", "add", "-qb", "worker", worker.to_str().unwrap()],
    );
}

fn fixture_edit(root: &Path, name: &str) {
    std::fs::write(root.join("apps/fastgate/crates").join(name), "after").unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let out = git_command(root)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
