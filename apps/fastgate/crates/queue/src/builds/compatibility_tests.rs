use super::*;
use serde_json::Value;
use std::os::unix::fs::DirBuilderExt;
use std::process::{Command, Output};

const LEGACY_PROJECT_FILE: &str = "fast-gate.toml";
const LEGACY_GLOBAL_FILE: &str = "config.toml";

#[test]
fn an_old_owner_marker_is_neither_reused_nor_pruned_by_this_catalogue() {
    let temp = fixture_tmpfs();
    let store = Store::at(&temp.path().join("queue")).expect("queue");
    let cache = fixture_cache(&store, temp.path());
    let bucket = cache.dir.parent().unwrap().to_owned();
    let artifact = seed_prunable(&cache.dir);
    drop(cache);
    fs::rename(bucket.join(disk::MARK), bucket.join("owner.json")).unwrap();

    assert!(claim(&store, 1 << 20, 4096, temp.path(), None).is_err());
    assert!(inventory(Some(&store)).unwrap().checkouts.is_empty());
    let report = prune::run(Some(&store)).expect("report the unverified entry");
    assert_eq!(report.kept.len(), 1);
    assert_eq!(report.removed_sessions, 0);
    assert!(artifact.is_file());
}

#[test]
#[ignore = "requires the pinned 0.1.30 executable with the private-queue test feature"]
fn the_pinned_old_binary_never_uses_or_removes_current_catalogue_targets() {
    let temp = fixture_tmpfs();
    let old = Old::new(temp.path());
    let old_version = old.command().arg("--version").output().unwrap();
    assert!(old_version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&old_version.stdout).trim(),
        "fast-gate 0.1.30"
    );
    let absent = temp.path().join("missing-runtime");
    let private = old
        .command()
        .env("FASTGATE_PRIVATE_QUEUE", &absent)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(private.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&private.stdout).contains("private runtime"));

    let store = Store::at(&temp.path().join("fastgate/queue"))
        .expect("private queue")
        .activate_jobs()
        .expect("same active queue as the old executable")
        .store()
        .unwrap();
    let first = project(temp.path(), "first");
    let second = project(temp.path(), "second");
    let current = fixture_cache(&store, &first);
    let current_dir = current.dir.clone();
    let current_probe = seed_prunable(&current_dir);
    drop(current);

    // The old executable can still build and prune. Those operations reach only its own root.
    old.build(&first);
    let old_root = disk::path(&store).with_file_name("ram-builds-v1");
    let first_old = old_root.join(ProjectId::from_git_common_dir(&first).folder_name());
    assert!(first_old.join("owner.json").is_file());
    let old_probe = seed_prunable(&first_old.join(disk::PAYLOAD));
    old.success(&first, &["builds", "prune", "--json"]);
    assert!(
        !old_probe.exists(),
        "the old prune actually removed its own files"
    );
    assert!(current_probe.is_file());
    assert!(current_dir.parent().unwrap().join(disk::MARK).is_file());

    // Reserving the whole old budget for the second build forces a real old-catalogue eviction.
    let current = fixture_cache(&store, &first);
    old.build(&second);
    assert!(!first_old.exists(), "the old eviction actually ran");
    assert!(current_probe.is_file());
    // That eviction cannot credit space to this catalogue or displace its pinned checkout.
    let refused = claim(&store, 8192, 8192, &second, None).err().unwrap();
    assert!(refused.to_string().contains("has no room"), "{refused}");
    drop(current);
    assert!(claim(&store, 8192, 8192, &second, None).is_ok());
    assert!(!current_probe.exists());
    assert!(
        old_root
            .join(ProjectId::from_git_common_dir(&second).folder_name())
            .is_dir()
    );
}

struct Old {
    binary: PathBuf,
    runtime: PathBuf,
}

impl Old {
    fn new(runtime: &Path) -> Self {
        let binary = fs::canonicalize(
            std::env::var_os("FG_TEST_OLD_RAM_BIN").expect("pinned old executable"),
        )
        .unwrap();
        fs::create_dir(runtime.join("fastgate")).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(runtime.join("scratch"))
            .unwrap();
        let home = runtime.join("old-home");
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join(LEGACY_GLOBAL_FILE),
            "[reserve]\ndisk-floor = '0KiB'\n[builds]\nram-budget = '4GiB'\n",
        )
        .unwrap();
        Self {
            binary,
            runtime: runtime.to_path_buf(),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .env("FASTGATE_HOME", self.runtime.join("old-home"))
            .env("FASTGATE_PRIVATE_QUEUE", &self.runtime)
            .env("FG_TEST_RUNTIME", self.runtime.join("scratch"))
            .env_remove(crate::LEASE_ENV)
            .env_remove("FASTGATE_GUARD")
            .env_remove("FG_TEST_LIVE_MACHINE")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .current_dir(&self.runtime);
        command
    }

    fn success(&self, root: &Path, args: &[&str]) -> Output {
        let out = self
            .command()
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn build(&self, root: &Path) {
        let out = self.success(root, &["run", "rust", "--json"]);
        let doc: Value = serde_json::from_slice(&out.stdout).expect("old run frame");
        assert_eq!(doc["targets"][0]["build_placement"], "ram", "{doc}");
    }
}

fn project(parent: &Path, name: &str) -> PathBuf {
    let root = parent.join(name);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "#[test]\nfn passed() {}\n").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!("[package]\nname = '{name}'\nversion = '0.0.0'\nedition = '2024'\n"),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        format!("version = 4\n[[package]]\nname = '{name}'\nversion = '0.0.0'\n"),
    )
    .unwrap();
    fs::write(
        root.join(LEGACY_PROJECT_FILE),
        "[defaults]\nrust-runner = 'cargo-test'\n[target.rust]\nrunner = 'rust'\n",
    )
    .unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(
        &root,
        &[
            "add",
            "Cargo.toml",
            "Cargo.lock",
            LEGACY_PROJECT_FILE,
            "src",
        ],
    );
    git(&root, &["commit", "-qm", "private Cargo fixture"]);
    root
}

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn seed_prunable(target: &Path) -> PathBuf {
    let incremental = target.join("fixture/debug/incremental/sample");
    for name in ["s-a-1-c", "s-b-2-d"] {
        let session = incremental.join(name);
        fs::create_dir_all(&session).unwrap();
        fs::write(session.join("dep-graph.bin"), [1; 4096]).unwrap();
        fs::write(session.join("work-products.bin"), []).unwrap();
    }
    for name in ["s-a-1.lock", "s-b-2.lock"] {
        fs::write(incremental.join(name), []).unwrap();
    }
    incremental.join("s-a-1-c/dep-graph.bin")
}
