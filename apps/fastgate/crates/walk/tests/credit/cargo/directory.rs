use super::*;

#[test]
fn metadata_of_a_cargo_written_folder_keeps_identity_and_leaves_listings_ordinary() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let target = root.join("target");
    let profile = target.join("debug");
    std::fs::create_dir_all(&profile).unwrap();
    let output = profile.join("artifact");
    std::fs::write(&output, b"new artifact").unwrap();
    let mut create = create_output(0, &output);
    create.flags = "O_WRONLY|O_CREAT|O_EXCL".into();
    let metadata = question(1, &profile, Act::Stat, "statx");
    let mut readlink = question(2, &profile, Act::ReadLink, "readlink");
    readlink.follow = Follow::NoFollow;
    readlink.outcome = Outcome::Error("EINVAL".into());
    let list = question(3, &profile, Act::List, "getdents64");
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let walk = |calls: Vec<Question>| {
        let lineage = calls.iter().map(|call| (call.order, call.pid)).collect();
        walk_with_scratch(
            &[log(root, calls).with_verified_cargo_calls(lineage)],
            &roots,
            CERTIFIED,
            Some(CargoScratch {
                workspace: root,
                artifacts: &BTreeMap::new(),
            }),
        )
        .unwrap()
    };
    let scoped = Root::artifact("cargo").unwrap();
    let walked = walk(vec![create.clone(), metadata.clone(), readlink.clone()]);
    crate::walk::asked(
        walked.shape(),
        scoped.clone(),
        b"debug",
        Ask::EXISTS | Ask::STABLE_DIRECTORY,
    );
    let label = Label::new(scoped.clone(), b"debug").unwrap();
    assert!(
        walked
            .shape()
            .ask(walked.shape().find(&label).unwrap())
            .stable_directory_only()
    );
    let listed = walk(vec![create, metadata, readlink, list]);
    crate::walk::asked(listed.shape(), scoped, b"debug", Ask::LIST);
    assert!(
        !listed
            .shape()
            .ask(listed.shape().find(&label).unwrap())
            .stable_directory_only()
    );
}

#[test]
fn proved_cold_outputs_leave_no_implicit_artifact_parents_in_the_shape() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("source");
    std::fs::write(&input, b"source").unwrap();
    let target = root.join("target");
    let output_dir = target.join("debug/out");
    std::fs::create_dir_all(&output_dir).unwrap();
    let rmeta = output_dir.join("lib.rmeta");
    std::fs::write(&rmeta, b"metadata").unwrap();
    let mut readlink = question(4, &rmeta, Act::ReadLink, "readlink");
    readlink.follow = Follow::NoFollow;
    readlink.outcome = Outcome::Error("EINVAL".into());
    let mut missing = question(5, &output_dir.join("lib.rlib"), Act::Stat, "statx");
    missing.outcome = Outcome::Error("ENOENT".into());
    let calls = vec![
        read(&input),
        question(2, &output_dir, Act::Change, "mkdir"),
        create_output(3, &rmeta),
        readlink,
        missing,
    ];
    let lineage = calls.iter().map(|call| (call.order, call.pid)).collect();
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &target)
        .unwrap();
    let walked = walk_with_scratch(
        &[log(root, calls).with_verified_cargo_calls(lineage)],
        &roots,
        CERTIFIED,
        Some(CargoScratch {
            workspace: root,
            artifacts: &BTreeMap::new(),
        }),
    )
    .unwrap();
    crate::walk::asked(walked.shape(), Root::Checkout, b"source", Ask::READ);
    assert!(
        walked
            .shape()
            .labels()
            .all(|id| !matches!(walked.shape().label(id).root(), Root::Artifact(_)))
    );
}
