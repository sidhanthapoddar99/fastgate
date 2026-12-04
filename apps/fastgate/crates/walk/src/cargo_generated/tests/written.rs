use super::*;

fn stat(order: u64, path: &Path) -> Question {
    Question {
        act: Act::Stat,
        ..change(order, "statx", path)
    }
}

#[test]
fn a_verified_child_creation_supplies_a_written_directory_witness() {
    let build = Build::new();
    fs::write(&build.entry, "generated").unwrap();
    let stat = stat(1, &build.dir);
    let create = open(2, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    let opened = open(3, &build.dir, "O_RDONLY|O_DIRECTORY");
    let calls = [stat.clone(), create.clone(), opened.clone()];
    let proof = build.prove(&calls);
    assert!(proof.written_directory(&stat, &build.dir).is_some());
    assert!(proof.written_directory(&opened, &build.dir).is_some());
    assert!(proof.written_directory(&create, &build.dir).is_some());
    assert!(proof.written_directory(&create, &build.target).is_none());
}

#[test]
fn a_foreign_child_write_or_foreign_reader_never_supplies_the_witness() {
    let build = Build::new();
    fs::write(&build.entry, "generated").unwrap();
    let mut write = open(2, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    let mut query = stat(3, &build.dir);
    assert!(
        build
            .prove(&[write.clone(), query.clone()])
            .written_directory(&query, &build.dir)
            .is_some()
    );
    write.pid = 102;
    assert!(
        build
            .prove(&[write.clone(), query.clone()])
            .written_directory(&query, &build.dir)
            .is_none()
    );
    write.pid = 101;
    query.pid = 102;
    assert!(
        build
            .prove(&[write, query.clone()])
            .written_directory(&query, &build.dir)
            .is_none()
    );
}

#[test]
fn a_successful_listing_keeps_ordinary_directory_evidence_after_an_owned_write() {
    let build = Build::new();
    fs::write(&build.entry, "generated").unwrap();
    let write = open(2, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    let query = stat(3, &build.dir);
    let listing = Question {
        act: Act::List,
        base: Base::Descriptor(build.dir.clone()),
        ..change(4, "getdents64", Path::new(""))
    };
    let proof = build.prove(&[write, query.clone(), listing.clone()]);
    assert!(proof.written_directory(&query, &build.dir).is_some());
    assert!(proof.written_directory(&listing, &build.dir).is_none());
}

#[test]
fn a_retired_directory_alias_cannot_anchor_a_written_directory() {
    let build = Build::new();
    let other = build.target.join("other");
    fs::rename(&build.dir, &other).unwrap();
    std::os::unix::fs::symlink(&other, &build.dir).unwrap();
    fs::write(other.join("dep-lib"), "generated").unwrap();
    let write = open(2, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    let query = stat(3, &build.dir);
    let proof = build.prove(&[write, query.clone()]);
    assert!(proof.written_directory(&query, &build.dir).is_none());
}

#[test]
fn a_foreign_write_vetoes_a_directory_with_its_own_child_creation() {
    let build = Build::new();
    let own = build.dir.join("own");
    fs::create_dir(&own).unwrap();
    fs::write(&build.entry, "foreign").unwrap();
    let mkdir = change(1, "mkdirat", &own);
    let query = stat(2, &build.dir);
    let mut foreign = open(3, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    foreign.pid = 102;
    assert!(
        build
            .prove(&[mkdir.clone(), query.clone()])
            .written_directory(&query, &build.dir)
            .is_some()
    );
    let proof = build.prove(&[mkdir, query.clone(), foreign]);
    assert!(proof.written_directory(&query, &build.dir).is_none());
}

#[test]
fn a_replaced_directory_never_supplies_a_written_directory_witness() {
    let build = Build::new();
    fs::write(&build.entry, "generated").unwrap();
    let remove = change(1, "rmdir", &build.dir);
    let remake = change(2, "mkdirat", &build.dir);
    let write = open(3, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    let query = stat(4, &build.dir);
    let proof = build.prove(&[remove, remake, write, query.clone()]);
    assert!(proof.written_directory(&query, &build.dir).is_none());
}

#[test]
fn the_artifact_root_needs_a_direct_child_write_for_a_retired_witness() {
    let build = Build::new();
    let entry = build.target.join("profile");
    fs::create_dir(&entry).unwrap();
    let write = change(1, "mkdir", &entry);
    let root_query = stat(2, &build.target);
    let outer = build.target.parent().unwrap();
    let outer_query = stat(3, outer);
    let proof = build.prove(&[write, root_query.clone(), outer_query.clone()]);
    assert!(
        proof
            .written_directory(&root_query, &build.target)
            .is_some()
    );
    assert!(proof.written_directory(&outer_query, outer).is_none());
}
