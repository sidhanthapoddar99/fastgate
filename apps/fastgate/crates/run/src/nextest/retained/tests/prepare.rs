use super::*;

const FIXTURE_PROCESS: &str = "FG_TEST_RETAINED_PREP";

#[test]
fn valid_metadata_from_a_zero_exit_with_leftovers_is_refused() {
    with_run(|ctx| {
        let producer = Producer::create(ctx.scratch, ctx.launcher).unwrap();
        let files = script::Files::in_folder(&producer.folder).unwrap();
        let why = metadata_step(
            ctx,
            &files,
            "printf '{\"packages\":[]}' > retained.json\nsleep 60 &\nexit 0\n",
        )
        .expect_err("a forced cleanup cannot supply retained metadata");
        assert!(why.cause.contains("retire"), "{why:?}");
        let output = fs::read_to_string(ctx.root.join("retained.json")).unwrap();
        assert_eq!(output, r#"{"packages":[]}"#);
        let log = fs::read_to_string(ctx.launcher.log_path()).unwrap();
        assert!(log.contains("exit Some(0)"), "{log}");
    });
}

#[test]
fn retained_metadata_refuses_missing_and_stale_lockfiles_without_restoring_them() {
    with_run(|ctx| {
        let lock = ctx.root.join("Cargo.lock");
        fs::remove_file(&lock).unwrap();
        assert!(BuiltNextest::build(ctx).is_err());
        assert!(!lock.exists());

        let stale =
            b"version = 4\n\n[[package]]\nname = \"retained_fixture\"\nversion = \"0.0.1\"\n";
        fs::write(&lock, stale).unwrap();
        assert!(BuiltNextest::build(ctx).is_err());
        assert_eq!(fs::read(&lock).unwrap(), stale);
        let log = fs::read_to_string(ctx.launcher.log_path()).unwrap();
        assert!(
            log.contains("lock file") && log.contains("--locked"),
            "{log}"
        );
    });
}

fn with_run(test: impl FnOnce(&RunCtx<'_>)) {
    if std::env::var_os(FIXTURE_PROCESS).is_none() {
        with_fixture_runtime();
        return;
    }
    let _reaper = fastgate_process::process::reaper::Reaper::start().expect("own fixture orphans");
    owned::install().unwrap();
    let dir = tempfile::Builder::new()
        .prefix("retained-prep-")
        .tempdir()
        .unwrap();
    let root = dir.path().join("project");
    make_project(&root);
    let config = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let folder = Folder::claim(&dir.path().join("reports")).unwrap();
    let scratch = Scratch::start(
        &dir.path().join("home"),
        dir.path().file_name().unwrap().to_str().unwrap(),
        &mut Vec::new(),
    )
    .unwrap();
    let launcher = Launcher::new(&root, &[], &BTreeMap::new(), &folder, "prepare.log", None)
        .unwrap()
        .with_short_fixture_grace();
    let _retirement = FinishLauncher(&launcher);
    test(&RunCtx {
        root: &root,
        target: "test",
        run: &config.config.runs["test"],
        folder: &folder,
        scratch: &scratch,
        width: 1,
        priorities: &[],
        case_order: &[],
        subset: None,
        launcher: &launcher,
        cargo_placement: None,
    });
}

struct FinishLauncher<'a>(&'a Launcher);

impl Drop for FinishLauncher<'_> {
    fn drop(&mut self) {
        let finished = self.0.finish();
        if !std::thread::panicking() {
            assert_ne!(
                finished.retire,
                crate::process::Retire::Unknown,
                "fixture retirement was not proved: {finished:?}"
            );
            assert_eq!(
                crate::process::tree::no_children(),
                Ok(true),
                "fixture left a child"
            );
        }
    }
}

fn with_fixture_runtime() {
    let runtime = tempfile::tempdir().unwrap();
    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let test = std::thread::current();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test.name().unwrap(), "--nocapture"])
        .env(FIXTURE_PROCESS, "1")
        .env("FG_TEST_RUNTIME", runtime.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
