use super::*;

fn stat(order: u64, path: &Path) -> Question {
    Question {
        act: Act::Stat,
        ..change(order, "statx", path)
    }
}

fn remove_directory(order: u64, path: &Path) -> Question {
    let mut call = change(order, "unlinkat", path);
    call.flags = "AT_REMOVEDIR".into();
    call
}

#[test]
fn lifetime_metadata_of_a_retired_rustc_directory_belongs_to_its_output() {
    let build = Build::new();
    let directory = build.dir.join("rmeta");
    let mkdir = change(2, "mkdirat", &directory);
    let stat = stat(3, &directory);
    let remove = remove_directory(4, &directory);
    let proof = build.prove(&[build.mkdir(), mkdir, stat.clone(), remove]);
    assert!(proof.replayed_lookup(&stat));
}

#[test]
fn lifetime_directory_open_and_listing_belong_to_verified_lineage() {
    let build = Build::new();
    let mut opened = open(2, &build.dir, "O_RDONLY|O_DIRECTORY");
    opened.pid = 102;
    let list = Question {
        act: Act::List,
        pid: 102,
        base: Base::Descriptor(build.dir.clone()),
        ..change(3, "getdents64", Path::new(""))
    };
    let calls = [build.mkdir(), opened.clone(), list.clone()];
    let proof = build.prove_in_lineage(&calls, &[101, 102]);
    assert!(proof.replayed_lookup(&opened));
    assert!(proof.proves(&opened));
    assert!(proof.replayed_lookup(&list));
    let foreign = build.prove(&calls);
    assert!(!foreign.replayed_lookup(&opened));
    assert!(!foreign.replayed_lookup(&list));
}

#[test]
fn lifetime_metadata_does_not_excuse_unexplained_directory_absence() {
    let build = Build::new();
    let directory = build.dir.join("rmeta");
    let mkdir = change(2, "mkdirat", &directory);
    let stat = stat(3, &directory);
    let mut foreign_remove = remove_directory(4, &directory);
    foreign_remove.pid = 103;
    let proof = build.prove(&[build.mkdir(), mkdir.clone(), stat.clone(), foreign_remove]);
    assert!(!proof.replayed_lookup(&stat));
    let proof = build.prove(&[build.mkdir(), mkdir, stat.clone()]);
    assert!(!proof.replayed_lookup(&stat));
}

#[test]
fn lifetime_regular_file_metadata_survives_verified_cross_task_removal() {
    let build = Build::new();
    let create = build.create();
    let stat = stat(3, &build.entry);
    let mut delete = change(4, "unlinkat", &build.entry);
    delete.pid = 102;
    let calls = [build.mkdir(), create.clone(), stat.clone(), delete];
    let proof = build.prove_in_lineage(&calls, &[101, 102]);
    assert!(proof.replayed_lookup(&stat));
    assert!(proof.proves(&create));
    assert!(!build.prove(&calls).replayed_lookup(&stat));
}

#[test]
fn lifetime_regular_file_opens_keep_foreign_readers_in_the_proof() {
    let build = Build::new();
    fs::write(&build.entry, "generated").unwrap();
    let create = build.create();
    let mut read = open(3, &build.entry, "O_RDONLY");
    read.pid = 102;
    let proof = build.prove(&[build.mkdir(), create.clone(), read.clone()]);
    assert!(proof.proves(&create));
    assert!(!proof.proves(&read));
}

#[test]
fn lifetime_listing_keeps_the_effect_of_a_foreign_child_mutation() {
    let build = Build::new();
    fs::write(&build.entry, "foreign entry").unwrap();
    let mut create = open(2, &build.entry, "O_RDWR|O_CREAT|O_EXCL");
    create.pid = 102;
    let list = Question {
        act: Act::List,
        base: Base::Descriptor(build.dir.clone()),
        ..change(3, "getdents64", Path::new(""))
    };
    let proof = build.prove(&[build.mkdir(), create, list.clone()]);
    assert!(!proof.replayed_lookup(&list));
}
