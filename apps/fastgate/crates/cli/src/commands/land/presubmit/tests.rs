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
        configure_run(&mut loaded, vec![root.join(path)]).unwrap();
        assert_eq!(requires_parity(&loaded).unwrap(), expected, "{path}");
    }
}
use sha2::{Digest, Sha256};

#[test]
fn the_migration_keeps_the_repos_approved_smoke_list() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .unwrap();
    let mut loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(
        root.join(PROJECT_FILE),
    )))
    .unwrap();
    assert!(loaded.project.target["fastgate"].value.presubmit.is_none());
    assert!(policies(&loaded).is_empty());
    configure_run(&mut loaded, Vec::new()).unwrap();
    let policy = policy_for(&loaded, "fastgate").unwrap();
    assert!(policy.selected);
    assert_eq!(policy.mode, PresubmitMode::ChangedMembers);
    assert_eq!(policy.smoke.len(), 327);
    assert_eq!(
        policy.heavy_binaries,
        ["fastgate::bin/fastgate", "fastgate::integration"]
    );
    let file = root.join(migration::CASES);
    assert!(matches!(
        loaded.consulted_files.get(&file),
        Some(fastgate_config::ConfigFile::Required)
    ));
    let bytes = std::fs::read(file).unwrap();
    let hash = fastgate_tree::Digest(Sha256::digest(bytes).into()).to_string();
    assert_eq!(
        hash,
        "490a0ac529e9dfac28ce22234f42aec5a6e97f51b418e267cc06c0ab05f05e97"
    );
}

#[test]
fn a_migration_landing_requires_the_shared_smoke_list_to_be_tracked() {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let dir = tempfile::tempdir_in(scratch).unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("apps/fastgate/crates/cli")).unwrap();
    std::fs::write(root.join("apps/fastgate/crates/cli/Cargo.toml"), "").unwrap();
    std::fs::write(root.join("apps/fastgate/Cargo.toml"), "").unwrap();
    std::fs::write(
        root.join(PROJECT_FILE),
        r#"[target.fastgate]
runner = "rust"
cwd = "apps/fastgate"
manifest = "apps/fastgate/Cargo.toml"
"#,
    )
    .unwrap();
    git(&root, &["init", "-qb", "main"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "base"]);
    std::fs::write(
        root.join(migration::CASES),
        "fastgate::integration worker_case\n",
    )
    .unwrap();
    let base = Repo::open(&root).unwrap().head().unwrap().unwrap();
    let mut command = Command::new("ctl");
    assert!(
        configure(&mut command, &root, &base)
            .unwrap_err()
            .cause
            .contains("tracked smoke list")
    );

    git(&root, &["add", migration::CASES]);
    git(&root, &["commit", "-qm", "track the list"]);
    assert!(configure(&mut command, &root, &base).unwrap());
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
    // This looks like the old workspace, and only its declared list exists.
    assert!(configure(&mut Command::new("ctl"), &worker, &base).unwrap());
    let mut loaded = load(&LoadOptions::files_only(Find::File(
        worker.join("fastgate.toml"),
    )))
    .unwrap();
    assert!(policies(&loaded).is_empty());
    apply_worker(&mut loaded, &repo, &base).unwrap();
    let recorded = policy_for(&loaded, "fastgate").unwrap();
    assert_eq!(recorded.smoke, ["fastgate::integration worker_case"]);
    let database = policy_for(&loaded, "db").unwrap();
    assert_eq!(database.mode, PresubmitMode::SmokeOnly);
    assert!(!database.selected);
    assert!(!includes_test(&loaded, "db"));
    assert_eq!(database.smoke, ["storage::database db_case"]);
    let paths = ["committed", "staged", "unstaged", "untracked"]
        .map(|name| loaded.root.join("apps/fastgate/crates").join(name));
    assert_eq!(recorded.changed, paths);

    configure_run(&mut loaded, vec![worker.join("crates/storage/src/lib.rs")]).unwrap();
    assert!(includes_test(&loaded, "db"));
    assert!(includes_test(&loaded, "fastgate"));

    configure_run(&mut loaded, vec![worker.join("unowned.txt")]).unwrap();
    assert!(!includes_test(&loaded, "db"));
    assert!(includes_test(&loaded, "fastgate"));
    let mut missing = loaded.clone();
    std::fs::remove_file(worker.join("db.cases")).unwrap();
    assert!(
        configure_run(&mut missing, paths.to_vec())
            .unwrap_err()
            .cause
            .contains("db.cases")
    );
}

fn fixture_main(main: &Path, worker: &Path) {
    std::fs::create_dir_all(main.join("apps/fastgate/crates/cli")).unwrap();
    std::fs::write(main.join("apps/fastgate/crates/cli/Cargo.toml"), "").unwrap();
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
owns = ["apps/fastgate/**"]

[target.fastgate.presubmit]
smoke = "fastgate.cases"
mode = "changed-members"

[target.db]
runner = "rust"
manifest = "apps/fastgate/Cargo.toml"
run-ignored = "only"
owns = ["crates/storage/**"]

[target.db.presubmit]
smoke = "db.cases"
mode = "smoke-only"
"#,
    )
    .unwrap();
    std::fs::write(
        main.join("fastgate.cases"),
        "fastgate::integration worker_case\n",
    )
    .unwrap();
    std::fs::write(main.join("db.cases"), "storage::database db_case\n").unwrap();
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
