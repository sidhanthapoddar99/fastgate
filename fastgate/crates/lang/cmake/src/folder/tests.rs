use super::upkeep::{self, Shared, list, shared};
use super::*;
use fastgate_base::fs::upkeep::{DAY_MS, How, KEPT, Look, Notes, Pruned};
use fastgate_base::time::now_ms;
use std::fs::File;

fn take(all: &Path, root: &Path) -> Result<Folder, String> {
    Folder::take(all, "one", root, Instant::now(), &|| {})
}

/// Cleans after a look on the day before.
fn clean(all: &Path, how: How) -> (Pruned, Option<Shared>) {
    let mut first = Look::new(
        all,
        How::Preview,
        Notes::default(),
        (now_ms() - DAY_MS, KEPT),
    );
    upkeep::clean(all, &mut first);
    upkeep::clean(
        all,
        &mut Look::new(all, how, first.into_notes(), (now_ms(), KEPT)),
    )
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
    fs::create_dir(&gone).expect("a checkout");
    let limit = Instant::now();
    let make = |id: &str, root: &Path| Folder::take(all.path(), id, root, limit, &|| {});
    // Such a name is how a cleanup knows a build folder.
    let id = |digit: &str| digit.repeat(2 * DIGEST);
    let [used, went, held_id, old] = ["a", "b", "c", "d"].map(id);
    drop(make(&used, checkout.path()).expect("a folder"));
    drop(make(&went, &gone).expect("a folder"));
    let held = make(&held_id, &gone).expect("a folder");
    drop(make(&old, checkout.path()).expect("a folder"));
    fs::remove_dir(&gone).expect("a checkout that goes");
    let lock = File::options()
        .append(true)
        .open(all.path().join(&old).join("lock"))
        .expect("its lock");
    let long_ago = std::time::SystemTime::now() - KEPT - 2 * Duration::from_millis(DAY_MS);
    lock.set_modified(long_ago).expect("an old time");
    fs::write(all.path().join(&old).join("object"), "12345").expect("a file");
    // Nobody but a person can have made this one.
    let other = all.path().join("notes");
    fs::create_dir(&other).expect("a folder");
    File::open(&other)
        .and_then(|other| other.set_modified(long_ago))
        .expect("an old time");
    let left = |id: &str| all.path().join(id).exists();
    let shown = list(all.path());
    let shown: Vec<_> = shown.iter().map(|row| (&*row.id, row.busy)).collect();
    assert_eq!(shown.len(), 4);
    assert_eq!(
        shown[0],
        (&*old, false),
        "the one used longest ago is first"
    );
    assert!(shown.contains(&(&*held_id, true)), "{shown:?}");
    let (asked, _) = clean(all.path(), How::Preview);
    let mut ids: Vec<_> = asked.folders.iter().map(|row| &*row.id).collect();
    ids.sort_unstable();
    assert_eq!((ids, asked.busy), (vec![&*went, &old], true));
    let row = asked.folders.iter().find(|row| row.id == old);
    let root = checkout.path().display().to_string();
    let row = row.map(|row| (&*row.checkout, row.bytes > 5));
    assert_eq!(row, Some((&*root, true)));
    assert!(left(&went) && left(&old), "a preview removes nothing");
    clean(all.path(), How::Whole);
    assert_eq!(
        [&used, &held_id, &went, &old].map(|id| left(id)),
        [true, true, false, false]
    );
    let inside = fs::read_dir(&other).expect("the folder").count();
    assert_eq!(inside, 0, "nothing is made in it");
    drop(held);
}

#[test]
fn the_shared_compiled_files_are_no_build_folder_and_go_when_nobody_uses_them() {
    let all = tempfile::tempdir().expect("a folder");
    assert_eq!(shared(all.path()), None);
    let objects = all.path().join(OBJECTS);
    fastgate_base::fs::size::set(&objects, 12).unwrap();
    clean(all.path(), How::Preview);
    assert_eq!(
        fastgate_base::fs::size::read(&objects),
        Some(12),
        "a status preview keeps even an orphan counter"
    );
    fs::create_dir_all(objects.join("files")).expect("a folder");
    fs::write(objects.join("files/object"), "12345").expect("an object");
    let used = File::create(objects.join(USED)).expect("the time of use");
    assert!(list(all.path()).is_empty());
    assert_eq!(shared(all.path()).map(|shared| shared.bytes), Some(5));
    assert!(clean(all.path(), How::Whole).1.is_none() && objects.exists());
    let long_ago = std::time::SystemTime::now() - KEPT - 2 * Duration::from_millis(DAY_MS);
    used.set_modified(long_ago).expect("an old time");
    let (_, asked) = clean(all.path(), How::Preview);
    assert_eq!(asked.map(|shared| shared.bytes), Some(5));
    assert!(objects.exists(), "a preview removes nothing");
    let (_, gone) = clean(all.path(), How::Whole);
    assert_eq!(gone.map(|shared| shared.bytes), Some(5));
    assert!(!objects.exists());
}

/// Earlier versions kept passes of single test programs beside the build folders. The first
/// cleanup takes them whatever their age, and each folder that is no build and not theirs stays.
#[test]
fn the_passes_that_earlier_versions_kept_go_at_the_first_cleanup() {
    let all = tempfile::tempdir().expect("a folder");
    for name in ["program-passes", "passes", "notes"] {
        fs::create_dir(all.path().join(name)).expect("a folder");
        fs::write(all.path().join(name).join("one"), "12345").expect("a pass");
    }
    let left = || ["program-passes", "passes", "notes"].map(|name| all.path().join(name).exists());
    let (asked, _) = clean(all.path(), How::Preview);
    assert_eq!((asked.folders.len(), asked.of_parts), (0, 10));
    assert_eq!(left(), [true; 3], "a preview removes nothing");
    let (gone, _) = clean(all.path(), How::Whole);
    assert_eq!((gone.folders.len(), gone.of_parts), (0, 10));
    assert_eq!(left(), [false, false, true]);
    assert_eq!(clean(all.path(), How::Whole).0.of_parts, 0, "once");
}
