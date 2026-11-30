use super::*;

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

fn with_run(test: impl FnOnce(&RunCtx<'_>)) {
    owned::install().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    make_project(&root);
    let config = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let folder = Folder::claim(&dir.path().join("reports")).unwrap();
    let scratch = Scratch::start(
        &dir.path().join("home"),
        "retained-preparation",
        &mut Vec::new(),
    )
    .unwrap();
    let launcher =
        Launcher::new(&root, &[], &BTreeMap::new(), &folder, "prepare.log", None).unwrap();
    test(&RunCtx {
        root: &root,
        target: "test",
        run: &config.config.runs["test"],
        folder: &folder,
        scratch: &scratch,
        width: 1,
        priorities: &[],
        launcher: &launcher,
        cargo_placement: None,
    });
}
