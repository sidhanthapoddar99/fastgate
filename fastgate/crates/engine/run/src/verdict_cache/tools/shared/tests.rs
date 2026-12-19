use super::*;
use fastgate_store::Home;
use std::fs;

fn make_executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    // The running test is executable, so its permissions work on every platform.
    let running = fs::metadata(std::env::current_exe().unwrap()).unwrap();
    fs::set_permissions(path, running.permissions()).unwrap();
}

/// Copies the current test binary (a real compiled executable, not a `#!` script) to `path`.
fn make_compiled_executable(path: &Path) {
    let exe = std::env::current_exe().unwrap();
    fs::copy(exe, path).unwrap();
}

fn effective(env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    env.iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

fn test_keys(dir: &Path) -> CaseKeys {
    Home::fixture(dir).case_keys().unwrap()
}

fn ok(text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

fn metadata_fixture(dir: &Path) -> (PathBuf, PathBuf, String) {
    let root_manifest = dir.join("Cargo.toml");
    let pkg_dir = dir.join("pkg");
    fs::create_dir(&pkg_dir).unwrap();
    let pkg_manifest = pkg_dir.join("Cargo.toml");
    fs::write(&root_manifest, "[workspace]\nmembers = ['pkg']\n").unwrap();
    fs::write(
        &pkg_manifest,
        "[package]\nname = 'pkg'\nversion = '0.1.0'\n",
    )
    .unwrap();
    let answer = serde_json::json!({
        "workspace_root": dir,
        "packages": [{ "manifest_path": pkg_manifest }]
    })
    .to_string();
    (root_manifest, pkg_manifest, answer)
}

#[test]
fn script_version_probes_are_never_recorded_or_shared() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    make_executable(&bin.join("rustc"), "#!/bin/sh\necho 1\n");
    make_executable(&bin.join("cargo"), "#!/bin/sh\necho 1\n");
    make_executable(&bin.join("go"), "#!/bin/sh\necho go1.27.4\n");

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    let mut shared = SharedMetadata::default();
    for (program, args) in [
        ("rustc", vec!["-vV".into()]),
        ("cargo", vec!["-vV".into()]),
        ("go", vec!["version".into()]),
        ("go", vec!["env".into(), "-json".into()]),
    ] {
        let query = ToolQuery {
            program: program.into(),
            args,
            cwd: dir.path().to_owned(),
        };
        shared.record(
            &keys,
            &query,
            &effective(&env),
            &env,
            &ok("version 1.100.1\n"),
        );
        assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);
    }
    assert!(shared.is_empty());
}

#[test]
fn compiled_rust_version_probe_shares_and_invalidates_on_toolchain_or_settings_change() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin = dir.path().join("bin");
    let rustup_home = dir.path().join("rustup");
    let project = dir.path().join("repo").join("sub");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&rustup_home).unwrap();
    fs::create_dir_all(&project).unwrap();
    make_compiled_executable(&bin.join("cargo"));
    let settings = rustup_home.join("settings.toml");
    fs::write(&settings, "default_toolchain = \"1.100.1\"\n").unwrap();

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert(
        "RUSTUP_HOME".into(),
        rustup_home.to_string_lossy().into_owned(),
    );
    let query = ToolQuery::new("cargo", ["-vV"], &project);
    let mut shared = SharedMetadata::default();
    shared.record(
        &keys,
        &query,
        &effective(&env),
        &env,
        &ok("cargo 1.100.1\n"),
    );
    assert_eq!(
        shared.lookup(&keys, &query, &effective(&env), &env),
        Some(ok("cargo 1.100.1\n"))
    );

    // Adding a rust-toolchain.toml above cwd invalidates the shared version probe.
    let tc = dir.path().join("repo").join("rust-toolchain.toml");
    fs::write(&tc, "[toolchain]\nchannel = \"1.100.1\"\n").unwrap();
    assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);
    fs::remove_file(&tc).unwrap();
    assert!(
        shared
            .lookup(&keys, &query, &effective(&env), &env)
            .is_some()
    );

    // Editing $RUSTUP_HOME/settings.toml invalidates the shared version probe.
    fs::write(&settings, "default_toolchain = \"nightly\"\n").unwrap();
    assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);
}

#[test]
fn compiled_go_env_and_version_probes_share_and_invalidate_on_goenv_edit() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    make_compiled_executable(&bin.join("go"));
    let goenv = dir.path().join("go.env");
    fs::write(&goenv, "GOFLAGS=-mod=readonly\n").unwrap();

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    let ver_q = ToolQuery::new("go", ["version"], dir.path());
    let env_q = ToolQuery::new("go", ["env", "-json"], dir.path());
    let env_json = serde_json::json!({ "GOENV": goenv }).to_string();

    let mut shared = SharedMetadata::default();
    shared.record(
        &keys,
        &ver_q,
        &effective(&env),
        &env,
        &ok("go version go1.27.4\n"),
    );
    shared.record(&keys, &env_q, &effective(&env), &env, &ok(&env_json));
    assert_eq!(
        shared.lookup(&keys, &ver_q, &effective(&env), &env),
        Some(ok("go version go1.27.4\n"))
    );
    assert_eq!(
        shared.lookup(&keys, &env_q, &effective(&env), &env),
        Some(ok(&env_json))
    );

    // Editing GOENV invalidates `go env -json`.
    fs::write(&goenv, "GOFLAGS=-mod=vendor\n").unwrap();
    assert_eq!(shared.lookup(&keys, &env_q, &effective(&env), &env), None);

    // A forbidden GOENV path (.env) is refused before any filesystem access.
    let secret_json = serde_json::json!({ "GOENV": dir.path().join(".env") }).to_string();
    let mut secret_shared = SharedMetadata::default();
    secret_shared.record(&keys, &env_q, &effective(&env), &env, &ok(&secret_json));
    assert!(secret_shared.is_empty());
}

#[test]
fn manager_which_probe_shares_answer_and_idle_and_invalidates_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin = dir.path().join("bin");
    let target = dir.path().join("installs").join("cargo");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let mise = bin.join("mise");
    make_compiled_executable(&mise);
    make_executable(&target, "#!/bin/sh\necho cargo\n");

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    let query = ToolQuery::new(mise.to_string_lossy(), ["which", "cargo"], dir.path());
    let idle_query = ToolQuery::new(mise.to_string_lossy(), ["which", "cmake"], dir.path());
    let answer = format!("{}\n", target.display());
    let idle_err = Err(format!("`{} which cmake` {NO_ANSWER}", mise.display()));

    let mut shared = SharedMetadata::default();
    shared.record(&keys, &query, &effective(&env), &env, &ok(&answer));
    shared.record(&keys, &idle_query, &effective(&env), &env, &idle_err);
    assert_eq!(
        shared.lookup(&keys, &query, &effective(&env), &env),
        Some(ok(&answer))
    );
    assert_eq!(
        shared.lookup(&keys, &idle_query, &effective(&env), &env),
        Some(idle_err)
    );

    // Changing the resolved target binary invalidates the shared `which` answer.
    make_executable(&target, "#!/bin/sh\necho cargo-v2\n");
    assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);

    // Symlinked targets (such as `~/.cargo/bin/cargo -> rustup`) also share and invalidate on
    // retargeting.
    let link_target_a = dir.path().join("installs").join("rustup-a");
    let link_target_b = dir.path().join("installs").join("rustup-b");
    make_executable(&link_target_a, "#!/bin/sh\necho a\n");
    make_executable(&link_target_b, "#!/bin/sh\necho b-longer\n");
    let link = dir.path().join("installs").join("cargo-link");
    fastgate_base::fs::link::symlink(&link_target_a, &link).unwrap();
    let link_q = ToolQuery::new(mise.to_string_lossy(), ["which", "cargo-link"], dir.path());
    let link_ans = format!("{}\n", link.display());
    shared.record(&keys, &link_q, &effective(&env), &env, &ok(&link_ans));
    assert_eq!(
        shared.lookup(&keys, &link_q, &effective(&env), &env),
        Some(ok(&link_ans))
    );
    fs::remove_file(&link).unwrap();
    fastgate_base::fs::link::symlink(&link_target_b, &link).unwrap();
    assert_eq!(shared.lookup(&keys, &link_q, &effective(&env), &env), None);

    // Non-NO_ANSWER errors (e.g. timeouts) are never recorded.
    let timeout_query = ToolQuery::new(mise.to_string_lossy(), ["which", "go"], dir.path());
    let timeout_err = Err("`mise which go` did not finish in time".to_owned());
    shared.record(&keys, &timeout_query, &effective(&env), &env, &timeout_err);
    assert_eq!(
        shared.lookup(&keys, &timeout_query, &effective(&env), &env),
        None
    );
}

#[test]
fn shared_metadata_uses_keyed_digest_omits_secrets_and_misses_on_changes() {
    let dir = tempfile::tempdir().unwrap();
    let keys_a = test_keys(&dir.path().join("home-a"));
    let keys_b = test_keys(&dir.path().join("home-b"));
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let cargo = bin.join("cargo");
    make_executable(&cargo, "#!/bin/sh\nexit 0\n");

    let (root_manifest, pkg_manifest, answer) = metadata_fixture(dir.path());
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert("API_SECRET".into(), "top-secret-token-value".into());
    let query = ToolQuery {
        program: "cargo".into(),
        args: vec![
            "metadata".into(),
            "--no-deps".into(),
            "--manifest-path".into(),
            root_manifest.to_string_lossy().into_owned(),
        ],
        cwd: dir.path().to_owned(),
    };

    let mut shared = SharedMetadata::default();
    shared.record(&keys_a, &query, &effective(&env), &env, &ok(&answer));
    let json = serde_json::to_string(&shared).unwrap();
    assert!(!json.contains("top-secret-token-value"), "{json}");

    let decoded: SharedMetadata = serde_json::from_str(&json).unwrap();
    assert_eq!(
        decoded.lookup(&keys_a, &query, &effective(&env), &env),
        Some(ok(&answer))
    );
    // Another home's key cannot match the keyed digest.
    assert_eq!(
        decoded.lookup(&keys_b, &query, &effective(&env), &env),
        None
    );

    let mut different = env.clone();
    different.insert("RUSTFLAGS".into(), "-C debuginfo=0".into());
    assert_eq!(
        decoded.lookup(&keys_a, &query, &effective(&different), &different),
        None
    );

    // Editing a member manifest invalidates the shared metadata answer.
    fs::write(
        &pkg_manifest,
        "[package]\nname = 'pkg'\nversion = '0.1.0'\n# edited\n",
    )
    .unwrap();
    assert_eq!(
        decoded.lookup(&keys_a, &query, &effective(&env), &env),
        None
    );
}

#[test]
fn shared_metadata_misses_when_cargo_symlink_or_path_order_changes() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin_a = dir.path().join("bin_a");
    let bin_b = dir.path().join("bin_b");
    fs::create_dir(&bin_a).unwrap();
    fs::create_dir(&bin_b).unwrap();
    let target1 = dir.path().join("cargo-v1");
    let target2 = dir.path().join("cargo-v2");
    make_executable(&target1, "#!/bin/sh\necho v1\n");
    make_executable(&target2, "#!/bin/sh\necho v2-longer\n");
    let link = bin_a.join("cargo");
    fastgate_base::fs::link::symlink(&target1, &link).unwrap();

    let (root_manifest, _, answer) = metadata_fixture(dir.path());
    let mut env = BTreeMap::new();
    let joined = std::env::join_paths([&bin_b, &bin_a]).unwrap();
    env.insert("PATH".into(), joined.to_string_lossy().into_owned());
    let query = ToolQuery {
        program: "cargo".into(),
        args: vec![
            "metadata".into(),
            "--no-deps".into(),
            "--manifest-path".into(),
            root_manifest.to_string_lossy().into_owned(),
        ],
        cwd: dir.path().to_owned(),
    };
    let mut shared = SharedMetadata::default();
    shared.record(&keys, &query, &effective(&env), &env, &ok(&answer));
    assert_eq!(
        shared.lookup(&keys, &query, &effective(&env), &env),
        Some(ok(&answer))
    );

    // Putting another binary earlier on PATH invalidates the shared answer.
    make_executable(&bin_b.join("cargo"), "#!/bin/sh\necho shadow\n");
    assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);
    fs::remove_file(bin_b.join("cargo")).unwrap();
    assert!(
        shared
            .lookup(&keys, &query, &effective(&env), &env)
            .is_some()
    );

    // Retargeting the symlink invalidates the shared answer.
    fs::remove_file(&link).unwrap();
    fastgate_base::fs::link::symlink(&target2, &link).unwrap();
    assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);
}

/// Only a run that hands its answers to workers records them, and only before its commands.
#[cfg(all(test, unix))]
mod recording {
    use super::*;
    use crate::verdict_cache::tools::Answers;
    use std::collections::BTreeSet;

    /// A Cargo that prints the fixture's answer to `cargo metadata` in a folder.
    struct FakeCargo {
        query: ToolQuery,
        env: BTreeMap<String, String>,
        answer: String,
        member: PathBuf,
    }

    impl FakeCargo {
        fn new(dir: &Path) -> Self {
            let (_, member, answer) = metadata_fixture(dir);
            assert!(!answer.contains('\''), "the script quotes {answer}");
            let script = dir.join("cargo-script");
            make_executable(&script, &format!("#!/bin/sh\nprintf '%s' '{answer}'\n"));
            let bin = dir.join("bin");
            fs::create_dir(&bin).unwrap();
            // `cp` writes the program, not this process: a child that another test starts
            // during the write would hold the file open, and starting it would fail with
            // "text file busy".
            let copied = std::process::Command::new("cp")
                .arg(&script)
                .arg(bin.join("cargo"))
                .status()
                .unwrap();
            assert!(copied.success(), "{copied}");
            let query = ToolQuery {
                program: "cargo".into(),
                args: vec!["metadata".into()],
                cwd: dir.to_owned(),
            };
            let path = bin.to_string_lossy().into_owned();
            Self {
                query,
                env: BTreeMap::from([("PATH".to_owned(), path)]),
                answer,
                member,
            }
        }

        fn ask(&self, answers: &Answers) -> String {
            let asked = answers.ask(&self.query, &effective(&self.env), &self.env);
            asked.expect("the fake Cargo answers")
        }
    }

    #[test]
    fn the_shared_answer_names_the_cargo_that_ran_past_a_non_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut cargo = FakeCargo::new(root);
        fs::write(root.join("cargo"), "not executable").unwrap();
        let bin = root.join("bin");
        let path = std::env::join_paths([root, &bin]).unwrap();
        cargo.env.insert("PATH".into(), path.into_string().unwrap());

        let mut coordinator = Answers::new(test_keys(&root.join("home")));
        coordinator.record_shared();
        assert_eq!(cargo.ask(&coordinator), cargo.answer);
        let shared = coordinator.export_shared();
        assert_eq!(shared.entries[0].tool.found_path, bin.join("cargo"));
    }

    #[test]
    fn a_run_not_asked_to_share_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cargo = FakeCargo::new(dir.path());
        let answers = Answers::new(test_keys(&dir.path().join("home")));
        assert_eq!(cargo.ask(&answers), cargo.answer);
        assert_eq!(answers.calls(), 1);
        assert!(answers.export_shared().is_empty());
    }

    #[test]
    fn the_after_phase_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cargo = FakeCargo::new(dir.path());
        let mut answers = Answers::new(test_keys(&dir.path().join("home")));
        answers.record_shared();
        assert_eq!(cargo.ask(&answers), cargo.answer);
        assert!(!answers.export_shared().is_empty());
        // The commands ran, so Cargo is asked again, and that answer is never shared.
        answers.next_phase();
        assert_eq!(cargo.ask(&answers), cargo.answer);
        assert_eq!(answers.calls(), 2);
        assert!(answers.export_shared().is_empty());
    }

    #[test]
    fn workers_still_receive_and_verify_shared_answers() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let cargo = FakeCargo::new(dir.path());
        let mut coordinator = Answers::new(test_keys(&home));
        coordinator.record_shared();
        assert_eq!(cargo.ask(&coordinator), cargo.answer);
        let shared = coordinator.export_shared();
        assert!(!shared.is_empty());

        // The worker takes the coordinator's answer without asking Cargo.
        let mut worker = Answers::new(test_keys(&home));
        worker.install_shared(shared.clone());
        assert_eq!(cargo.ask(&worker), cargo.answer);
        assert_eq!(worker.calls(), 0);

        // A member manifest edited after the coordinator asked makes the worker ask Cargo.
        fs::write(
            &cargo.member,
            "[package]\nname = 'pkg'\nversion = '0.1.0'\n# edited\n",
        )
        .unwrap();
        let mut later = Answers::new(test_keys(&home));
        later.install_shared(shared);
        assert_eq!(cargo.ask(&later), cargo.answer);
        assert_eq!(later.calls(), 1);
    }

    #[test]
    fn shared_settled_query_is_reasked_after_next_phase() {
        use crate::language::Settles;
        use fastgate_cache::files::Files;
        use fastgate_workspace::git::Repo;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let mut cargo = FakeCargo::new(root);
        let path_env = std::env::var("PATH").unwrap_or_default();
        cargo
            .env
            .insert("PATH".into(), format!("{}:{path_env}", cargo.env["PATH"]));
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .env_clear()
                    .env("PATH", &path_env)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["add", "--", "Cargo.toml", "pkg/Cargo.toml"]);

        let mut coordinator = Answers::new(test_keys(&home));
        coordinator.record_shared();
        assert_eq!(cargo.ask(&coordinator), cargo.answer);
        let shared = coordinator.export_shared();

        let repo = Repo::open(root).unwrap();
        let files = Arc::new(
            Files::look(
                &repo,
                &root.join("index"),
                &BTreeSet::new(),
                Instant::now() + Duration::from_secs(10),
            )
            .unwrap(),
        );
        let settler = ToolQuery::new("sh", ["-c", "echo v1"], root);
        let settled_by = vec![Settles {
            query: settler.clone(),
            counted: str::to_owned,
            rests_on: |_| Some(Vec::new()),
        }];
        let env = cargo.env.clone();
        let eff = effective(&env);

        let mut worker = Answers::new(test_keys(&home));
        worker.install_shared(shared);
        worker.look_at(&files);
        assert_eq!(worker.ask(&settler, &eff, &env).unwrap(), "v1\n");
        assert_eq!(
            worker
                .ask_settled(&cargo.query, (&eff, &env), (&files, &settled_by))
                .unwrap(),
            cargo.answer
        );
        assert_eq!(
            worker.calls(),
            1,
            "only settler ran; metadata came from shared"
        );

        // Next phase must NOT settle the metadata query because it came from coordinator shared
        // answers rather than executing locally under `files`.
        worker.next_phase();
        worker.look_at(&files);
        assert_eq!(worker.ask(&settler, &eff, &env).unwrap(), "v1\n");
        assert_eq!(
            worker
                .ask_settled(&cargo.query, (&eff, &env), (&files, &settled_by))
                .unwrap(),
            cargo.answer
        );
        assert_eq!(
            worker.calls(),
            3,
            "after-phase must re-ask metadata fresh when before-phase came from shared"
        );
    }

    #[test]
    fn after_phase_verifies_stamped_tool_without_rerunning_and_reasks_on_change() {
        use fastgate_cache::files::Files;
        use fastgate_workspace::git::Repo;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let bin = dir.path().join("bin");
        let rustup_home = dir.path().join("rustup");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&rustup_home).unwrap();
        fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();
        let settings = rustup_home.join("settings.toml");
        fs::write(&settings, "default_toolchain = \"1.100.1\"\n").unwrap();
        let path_env = std::env::var("PATH").unwrap_or_default();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .env_clear()
                    .env("PATH", &path_env)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["add", "--", "a.rs"]);

        let fake_cargo = bin.join("cargo");
        make_compiled_executable(&fake_cargo);
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), bin.to_string_lossy().into_owned());
        env.insert(
            "RUSTUP_HOME".into(),
            rustup_home.to_string_lossy().into_owned(),
        );
        let eff = effective(&env);
        let query = ToolQuery::new("cargo", ["-vV"], &root);

        let keys = test_keys(&dir.path().join("home"));
        let mut shared = SharedMetadata::default();
        shared.record(&keys, &query, &eff, &env, &ok("cargo 1.100.1\n"));
        assert!(!shared.is_empty());

        let repo = Repo::open(&root).unwrap();
        let files = Arc::new(
            Files::look(
                &repo,
                &dir.path().join("index"),
                &BTreeSet::new(),
                Instant::now() + Duration::from_secs(10),
            )
            .unwrap(),
        );

        let mut worker = Answers::new(keys);
        worker.install_shared(shared);
        worker.look_at(&files);
        assert_eq!(worker.ask(&query, &eff, &env).unwrap(), "cargo 1.100.1\n");
        assert_eq!(worker.calls(), 0, "before-phase reuses coordinator probe");

        // After tests finish, unchanged binary + unchanged state files + unchanged checkout must
        // verify by stamp without spawning the tool again.
        worker.next_phase();
        worker.look_at(&files);
        assert_eq!(worker.ask(&query, &eff, &env).unwrap(), "cargo 1.100.1\n");
        assert_eq!(
            worker.calls(),
            0,
            "after-phase must verify resolved binary and state stamps without re-running cargo"
        );

        // If $RUSTUP_HOME/settings.toml changes mid-run, the stamp must miss and spawn the tool.
        fs::write(&settings, "default_toolchain = \"1.101.0\"\n").unwrap();
        worker.next_phase();
        worker.look_at(&files);
        let _ = worker.ask(&query, &eff, &env);
        assert_eq!(
            worker.calls(),
            1,
            "after-phase must re-run cargo when rustup settings changed"
        );
    }
}
