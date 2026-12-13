use super::*;

fn take(all: &Path, root: &Path) -> Result<Folder, String> {
    Folder::take(all, "one", root, Instant::now(), &|| {})
}

#[test]
fn one_run_has_the_folder_at_a_time() {
    let all = tempfile::tempdir().expect("a folder");
    let first = take(all.path(), all.path()).expect("a free folder");
    let why = take(all.path(), all.path()).err().expect("a taken folder");
    assert!(why.contains("busy"), "{why}");
    drop(first);
    take(all.path(), all.path()).expect("a free folder again");
}

#[test]
fn a_record_that_cannot_be_read_is_none() {
    let all = tempfile::tempdir().expect("a folder");
    let folder = take(all.path(), all.path()).expect("a folder");
    assert!(folder.record().is_none());
    let record = Record {
        configured: true,
        ..Record::default()
    };
    folder.write(&record).expect("a record");
    assert!(folder.record().expect("a record").configured);
    fs::create_dir_all(folder.build()).expect("a build");
    folder.empty().expect("an empty folder");
    assert!(folder.record().is_none() && !folder.build().exists());
    fs::write(folder.dir.join(RECORD), "{").expect("a torn record");
    assert!(folder.record().is_none());
}

#[test]
fn only_a_folder_nobody_uses_goes() {
    let all = tempfile::tempdir().expect("a folder");
    let checkout = tempfile::tempdir().expect("a checkout");
    let gone = checkout.path().join("gone");
    let limit = Instant::now();
    let make = |id: &str, root: &Path| Folder::take(all.path(), id, root, limit, &|| {});
    drop(make("used", checkout.path()).expect("a folder"));
    drop(make("gone", &gone).expect("a folder"));
    let held = make("held", &gone).expect("a folder");
    drop(make("old", checkout.path()).expect("a folder"));
    let lock = File::options()
        .append(true)
        .open(all.path().join("old").join(LOCK))
        .expect("its lock");
    let long_ago = std::time::SystemTime::now() - KEPT - Duration::from_secs(60);
    lock.set_modified(long_ago).expect("an old time");
    expire(all.path());
    let left = |id: &str| all.path().join(id).exists();
    assert_eq!(
        ["used", "held", "gone", "old"].map(left),
        [true, true, false, false]
    );
    drop(held);
}
