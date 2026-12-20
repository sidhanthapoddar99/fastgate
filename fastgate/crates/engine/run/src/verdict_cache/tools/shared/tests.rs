use super::super::NO_ANSWER;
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
fn pre_post_probe_state_mismatch_refuses_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin = dir.path().join("bin");
    let rustup_home = dir.path().join("rustup");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&rustup_home).unwrap();
    let settings = rustup_home.join("settings.toml");
    fs::write(&settings, "default_toolchain = \"1.100.1\"\n").unwrap();
    make_compiled_executable(&bin.join("cargo"));

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    env.insert(
        "RUSTUP_HOME".into(),
        rustup_home.to_string_lossy().into_owned(),
    );
    let eff = effective(&env);
    let query = ToolQuery::new("cargo", ["-vV"], dir.path());

    // Capture pre-state, mutate settings.toml during the probe, then try to capture post-entry:
    // the mismatch must refuse to stamp the stale answer.
    let pre = capture_pre_state(&query, &env).expect("pre-state captured");
    fs::write(&settings, "default_toolchain = \"1.101.0\"\n").unwrap();
    assert!(
        capture_entry(
            &keys,
            &query,
            &eff,
            &env,
            &ok("cargo 1.100.1\n"),
            Some(&pre)
        )
        .is_none(),
        "selector state change during probe must prevent pairing old answer with new stamp"
    );
}

#[test]
fn manager_which_probes_are_never_shared_or_handed_off() {
    let dir = tempfile::tempdir().unwrap();
    let keys = test_keys(&dir.path().join("home"));
    let bin = dir.path().join("bin");
    let target = dir.path().join("installs").join("cargo");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let mise = bin.join("mise");
    let rustup = bin.join("rustup");
    make_compiled_executable(&mise);
    make_compiled_executable(&rustup);
    make_executable(&target, "#!/bin/sh\necho cargo\n");

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), bin.to_string_lossy().into_owned());
    let answer = format!("{}\n", target.display());

    let mut shared = SharedMetadata::default();
    for manager in [&mise, &rustup] {
        let query = ToolQuery::new(manager.to_string_lossy(), ["which", "cargo"], dir.path());
        shared.record(&keys, &query, &effective(&env), &env, &ok(&answer));
        assert_eq!(shared.lookup(&keys, &query, &effective(&env), &env), None);
        assert!(blocks_before_handoff(&query));

        let idle_query = ToolQuery::new(manager.to_string_lossy(), ["which", "cmake"], dir.path());
        let idle_err = Err(format!("`{} which cmake` {NO_ANSWER}", manager.display()));
        shared.record(&keys, &idle_query, &effective(&env), &env, &idle_err);
        assert_eq!(
            shared.lookup(&keys, &idle_query, &effective(&env), &env),
            None
        );
        assert!(blocks_before_handoff(&idle_query));
    }
    assert!(shared.is_empty());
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
        let path_env = crate::verdict_cache::test_path::host();
        let fake = std::path::PathBuf::from(&cargo.env["PATH"]);
        cargo.env.insert(
            "PATH".into(),
            crate::verdict_cache::test_path::with(&[fake]),
        );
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
                &Default::default(),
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
        let path_env = crate::verdict_cache::test_path::host();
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
                &Default::default(),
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

    #[test]
    fn p1_unsupported_script_and_negative_manager_probes_never_reuse_or_allow_handoff() {
        use fastgate_cache::files::Files;
        use fastgate_workspace::git::Repo;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let bin = dir.path().join("bin");
        let installs = dir.path().join("installs");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&installs).unwrap();
        fs::write(root.join("a.txt"), "ok\n").unwrap();
        let ruby_a = installs.join("ruby-a");
        let ruby_b = installs.join("ruby-b");
        make_executable(&ruby_a, "#!/bin/sh\nexit 1\n");
        make_executable(&ruby_b, "#!/bin/sh\nexit 0\n");

        let version_file = dir.path().join("rbenv-version");
        fs::write(&version_file, format!("{}\n", ruby_a.display())).unwrap();
        let rbenv_script = bin.join("rbenv");
        make_executable(
            &rbenv_script,
            &format!(
                "#!/bin/sh\nIFS= read -r line < '{}'\nprintf '%s\\n' \"$line\"\n",
                version_file.display()
            ),
        );
        let rbenv_bin = dir.path().join("bin2/rbenv");
        fs::create_dir_all(rbenv_bin.parent().unwrap()).unwrap();
        make_compiled_executable(&rbenv_bin);

        let keys = test_keys(&dir.path().join("home"));
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), bin.to_string_lossy().into_owned());
        let eff = effective(&env);

        let compiled_q = ToolQuery::new(rbenv_bin.to_string_lossy(), ["which", "ruby"], &root);
        let mut shared = SharedMetadata::default();
        shared.record(
            &keys,
            &compiled_q,
            &eff,
            &env,
            &ok(&format!("{}\n", ruby_a.display())),
        );
        assert!(
            shared.is_empty(),
            "unsupported manager rbenv must never be shared"
        );

        let script_mise = bin.join("mise");
        make_executable(&script_mise, "#!/bin/sh\necho /bin/true\n");
        let script_mise_q = ToolQuery::new(script_mise.to_string_lossy(), ["which", "ruby"], &root);
        shared.record(
            &keys,
            &script_mise_q,
            &eff,
            &env,
            &ok(&format!("{}\n", ruby_a.display())),
        );
        assert!(
            shared.is_empty(),
            "script version manager must never be shared"
        );

        let compiled_mise = dir.path().join("bin2/mise");
        make_compiled_executable(&compiled_mise);
        let neg_q = ToolQuery::new(compiled_mise.to_string_lossy(), ["which", "missing"], &root);
        let neg_err = Err(format!(
            "`{} which missing` {NO_ANSWER}",
            compiled_mise.display()
        ));
        shared.record(&keys, &neg_q, &eff, &env, &neg_err);
        assert!(
            shared.is_empty(),
            "negative manager answer must never be shared"
        );

        let path_env = crate::verdict_cache::test_path::host();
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
        git(&["add", "--", "a.txt"]);
        let repo = Repo::open(&root).unwrap();
        let files = Arc::new(
            Files::look(
                &repo,
                &dir.path().join("idx"),
                &Default::default(),
                Instant::now() + Duration::from_secs(10),
            )
            .unwrap(),
        );
        let script_q = ToolQuery::new(rbenv_script.to_string_lossy(), ["which", "ruby"], &root);
        let mut local = Answers::new(keys);
        local.record_shared();
        local.look_at(&files);
        let first = local.ask(&script_q, &eff, &env).unwrap();
        assert_eq!(first.trim(), ruby_a.to_string_lossy());
        assert!(
            !local.export_manager_checks().is_empty(),
            "manager probe must record a live verification check for any worker handoff"
        );

        fs::write(&version_file, format!("{}\n", ruby_b.display())).unwrap();
        local.next_phase();
        local.look_at(&files);
        let second = local.ask(&script_q, &eff, &env).unwrap();
        assert_eq!(
            second.trim(),
            ruby_b.to_string_lossy(),
            "post-run check must observe rbenv switch from A to B"
        );

        fs::write(&version_file, format!("{}\n", ruby_a.display())).unwrap();
        local.next_phase();
        local.look_at(&files);
        let third = local.ask(&script_q, &eff, &env).unwrap();
        assert_eq!(third.trim(), ruby_a.to_string_lossy());
    }

    #[test]
    fn p2_and_s1_go_version_and_env_are_never_shared_or_leaked() {
        let dir = tempfile::tempdir().unwrap();
        let keys = test_keys(&dir.path().join("home"));
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        make_compiled_executable(&bin.join("go"));
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), bin.to_string_lossy().into_owned());
        let eff = effective(&env);

        let ver_q = ToolQuery::new("go", ["version"], dir.path());
        let env_q = ToolQuery::new("go", ["env", "-json"], dir.path());
        let secret_env = serde_json::json!({
            "GOPROXY": "https://user:s3cr3t-proxy-token@proxy.internal",
            "GOWORK": ""
        })
        .to_string();

        let mut shared = SharedMetadata::default();
        shared.record(&keys, &ver_q, &eff, &env, &ok("go version go1.26.0\n"));
        shared.record(&keys, &env_q, &eff, &env, &ok(&secret_env));
        assert!(
            shared.is_empty(),
            "go version and go env -json must never be shared or written to shared metadata"
        );
        let json = serde_json::to_string(&shared).unwrap();
        assert!(!json.contains("s3cr3t-proxy-token"), "{json}");

        // Parent go.work creation and removal above checkout with unchanged module files must be
        // observed across phases, and Go version/env probes must block before_handoff.
        let parent = dir.path().join("outer");
        let repo = parent.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("go.mod"), "module example.com/m\n\ngo 1.26.0\n").unwrap();
        let go_bin = dir.path().join("go-bin/go");
        fs::create_dir_all(go_bin.parent().unwrap()).unwrap();
        make_executable(
            &go_bin,
            &format!(
                "#!/bin/sh\n\
                 if [ -f '{}/go.work' ]; then\n\
                     if [ \"$1\" = version ]; then echo 'go version go1.27.0 linux/amd64'; exit 0; fi\n\
                     printf '{{\"GOWORK\":\"{}/go.work\"}}\\n'\n\
                 else\n\
                     if [ \"$1\" = version ]; then echo 'go version go1.26.0 linux/amd64'; exit 0; fi\n\
                     printf '{{\"GOWORK\":\"\"}}\\n'\n\
                 fi\n",
                parent.display(),
                parent.display()
            ),
        );
        let mut go_env = BTreeMap::new();
        go_env.insert(
            "PATH".into(),
            go_bin.parent().unwrap().to_string_lossy().into_owned(),
        );
        let go_eff = effective(&go_env);
        let ver_q = ToolQuery::new("go", ["version"], &repo);
        let env_q = ToolQuery::new("go", ["env", "-json"], &repo);

        let mut answers = Answers::new(keys);
        answers.record_shared();
        assert!(
            answers
                .ask(&ver_q, &go_eff, &go_env)
                .unwrap()
                .contains("go1.26.0")
        );
        assert!(
            answers
                .ask(&env_q, &go_eff, &go_env)
                .unwrap()
                .contains("\"GOWORK\":\"\"")
        );
        assert!(answers.has_unshareable_probe());

        fs::write(parent.join("go.work"), "go 1.27.0\nuse ./repo\n").unwrap();
        answers.next_phase();
        assert!(
            answers
                .ask(&ver_q, &go_eff, &go_env)
                .unwrap()
                .contains("go1.27.0")
        );
        assert!(
            answers
                .ask(&env_q, &go_eff, &go_env)
                .unwrap()
                .contains("go.work")
        );

        fs::remove_file(parent.join("go.work")).unwrap();
        answers.next_phase();
        assert!(
            answers
                .ask(&ver_q, &go_eff, &go_env)
                .unwrap()
                .contains("go1.26.0")
        );
        assert!(
            answers
                .ask(&env_q, &go_eff, &go_env)
                .unwrap()
                .contains("\"GOWORK\":\"\"")
        );
    }

    #[test]
    fn s2_imported_handoff_worker_reasks_cargo_metadata_after_tests() {
        use fastgate_cache::files::Files;
        use fastgate_workspace::git::Repo;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let mut cargo = FakeCargo::new(root);
        let path_env = crate::verdict_cache::test_path::host();
        let fake = std::path::PathBuf::from(&cargo.env["PATH"]);
        cargo.env.insert(
            "PATH".into(),
            crate::verdict_cache::test_path::with(&[fake]),
        );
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
        assert!(!shared.is_empty());

        let repo = Repo::open(root).unwrap();
        let files = Arc::new(
            Files::look(
                &repo,
                &root.join("idx"),
                &Default::default(),
                Instant::now() + Duration::from_secs(10),
            )
            .unwrap(),
        );

        let mut worker = Answers::new(test_keys(&home));
        worker.install_shared(shared);
        worker.look_at(&files);
        assert_eq!(worker.calls(), 0);
        worker.next_phase();
        worker.look_at(&files);
        assert_eq!(cargo.ask(&worker), cargo.answer);
        assert_eq!(
            worker.calls(),
            1,
            "post-run check in an imported worker must refresh cargo metadata, never reuse shared_stamps"
        );
    }

    #[test]
    fn s3_forbidden_path_entry_and_linked_parent_are_rejected_before_stat() {
        let dir = tempfile::tempdir().unwrap();
        let forbidden_dir = dir.path().join(".env");
        let real_bin = dir.path().join("bin");
        fs::create_dir_all(&forbidden_dir).unwrap();
        fs::create_dir_all(&real_bin).unwrap();
        make_compiled_executable(&real_bin.join("cargo"));

        let mut env = BTreeMap::new();
        env.insert(
            "PATH".into(),
            format!("{}:{}", forbidden_dir.display(), real_bin.display()),
        );
        let query = ToolQuery::new("cargo", ["-vV"], dir.path());
        assert!(
            resolve_tool(&query, &env).is_none(),
            "forbidden PATH entry ahead of real tool must decline sharing before stating it"
        );

        let secret_parent = dir.path().join(".env.local");
        fs::create_dir_all(&secret_parent).unwrap();
        fs::write(secret_parent.join("settings.toml"), "default = 'x'\n").unwrap();
        let link_parent = dir.path().join("rustup-link");
        fastgate_base::fs::link::symlink(&secret_parent, &link_parent).unwrap();
        assert!(
            state::stamp_optional(&link_parent.join("settings.toml")).is_none(),
            "symlinked parent pointing into a forbidden path must be rejected"
        );
    }

    #[test]
    fn r1_compiled_mise_which_and_mise_delegated_rustc_are_never_shared_across_phases() {
        let dir = tempfile::tempdir().unwrap();
        let keys = test_keys(&dir.path().join("home"));
        let bin = dir.path().join("bin");
        let installs = dir.path().join("installs");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&installs).unwrap();
        let mise = bin.join("mise");
        make_compiled_executable(&mise);
        let rustc_shim = bin.join("rustc");
        fastgate_base::fs::link::symlink(&mise, &rustc_shim).unwrap();
        let node_a = installs.join("node-20.1.0");
        make_executable(&node_a, "#!/bin/sh\nexit 1\n");

        let mut env = BTreeMap::new();
        env.insert("PATH".into(), bin.to_string_lossy().into_owned());
        env.insert("HOME".into(), dir.path().to_string_lossy().into_owned());
        let eff = effective(&env);

        let mise_q = ToolQuery::new(mise.to_string_lossy(), ["which", "node"], dir.path());
        let rustc_q = ToolQuery::new("rustc", ["-vV"], dir.path());
        let mut shared = SharedMetadata::default();
        shared.record(
            &keys,
            &mise_q,
            &eff,
            &env,
            &ok(&format!("{}\n", node_a.display())),
        );
        shared.record(&keys, &rustc_q, &eff, &env, &ok("rustc 1.88.0\n"));
        assert!(
            shared.is_empty(),
            "compiled mise which and mise-delegated rustc must never be shared or stamped across phases"
        );
        assert!(blocks_before_handoff(&mise_q));
        assert!(blocks_before_handoff(&rustc_q));
    }
}
