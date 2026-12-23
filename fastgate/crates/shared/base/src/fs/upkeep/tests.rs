use super::*;

/// A home's folder of builds beside two checkouts.
struct Case(tempfile::TempDir);

impl Case {
    fn new() -> Self {
        let case = Self(tempfile::tempdir().expect("a folder"));
        for dir in ["all", "work/one", "work/two"] {
            fs::create_dir_all(case.at(dir)).expect("a folder");
        }
        case
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    /// Builds for the checkout `name` in a folder of the same name.
    fn build(&self, name: &str) {
        let dir = self.at("all").join(name);
        let held = share(&dir, &self.at("work").join(name)).expect("a folder");
        fs::create_dir_all(dir.join("a/b")).expect("a build");
        fs::write(dir.join("a/b/object"), "12345").expect("an object");
        drop(held);
    }

    fn clean(&self, how: How) -> Pruned {
        clean(folders(&self.at("all")), &Rule::OWNED, how)
    }

    fn left(&self) -> Vec<String> {
        let names = folders(&self.at("all"));
        let names = names.iter().map(|dir| info(dir).id);
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    fn remove(&self, name: &str) {
        fs::remove_dir_all(self.at("work").join(name)).expect("a checkout that goes");
    }
}

fn ids(pruned: &Pruned) -> Vec<&str> {
    pruned.folders.iter().map(|row| &*row.id).collect()
}

#[test]
fn the_folder_of_a_checkout_that_is_gone_goes_at_once() {
    let case = Case::new();
    case.build("one");
    case.build("two");
    assert!(ids(&case.clean(How::Whole)).is_empty());
    case.remove("one");
    let shown = case.clean(How::Preview);
    let [row] = &*shown.folders else {
        panic!("{shown:?}")
    };
    assert_eq!(row.checkout, case.at("work/one").display().to_string());
    assert!(row.bytes > 5, "{row:?}");
    assert_eq!(case.left(), ["one", "two"], "a preview removes nothing");
    let gone = case.clean(How::Whole);
    assert_eq!(ids(&gone), ["one"]);
    assert_eq!(gone.folders[0].bytes, row.bytes);
    assert_eq!(case.left(), ["two"]);
}

#[test]
fn a_moved_checkout_leaves_the_folder_of_its_old_path() {
    let case = Case::new();
    case.build("one");
    fs::rename(case.at("work/one"), case.at("work/three")).expect("a move");
    case.build("three");
    assert_eq!(ids(&case.clean(How::Whole)), ["one"]);
    assert_eq!(case.left(), ["three"]);
}

#[test]
fn a_checkout_on_a_drive_that_is_not_there_now_keeps_its_folder() {
    let case = Case::new();
    case.build("one");
    case.build("two");
    case.remove("one");
    let note = case.at("all/one").join(CHECKOUT);
    let text = fs::read_to_string(&note).expect("the note");
    let (disk, root) = text.split_once('\n').expect("two lines");
    let other = disk.parse::<u64>().expect("a file system") ^ 1;
    fs::write(&note, format!("{other}\n{root}")).expect("another file system");
    assert!(ids(&case.clean(How::Whole)).is_empty());
    assert_eq!(case.left(), ["one", "two"]);
    // Without a note nobody knows the checkout.
    fs::remove_file(note).expect("no note");
    assert!(ids(&case.clean(How::Whole)).is_empty());
}

#[cfg(unix)]
#[test]
fn a_checkout_that_cannot_be_looked_at_keeps_its_folder() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new();
    case.build("one");
    case.remove("one");
    let close = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(case.at("work"), mode).expect("the parent's mode");
    };
    close(0);
    // Nothing is closed to root.
    let closed = fs::read_dir(case.at("work")).is_err();
    let looked = case.clean(How::Whole);
    close(0o700);
    assert!(!closed || ids(&looked).is_empty(), "{looked:?}");
    assert!(!closed || ids(&case.clean(How::Whole)) == ["one"]);
}

#[test]
fn a_folder_that_a_run_has_stays_until_the_run_ends() {
    let case = Case::new();
    case.build("one");
    let dir = case.at("all/one");
    let first = share(&dir, &case.at("work/one")).expect("one check");
    let second = share(&dir, &case.at("work/one")).expect("another beside it");
    case.remove("one");
    drop(first);
    assert!(locked(&dir).expect("a look").is_none());
    let looked = case.clean(How::Whole);
    assert!(looked.busy && looked.folders.is_empty(), "{looked:?}");
    drop(second);
    assert_eq!(ids(&case.clean(How::Whole)), ["one"]);
}

#[test]
fn a_cleanup_that_was_stopped_leaves_a_name_that_the_next_one_finishes() {
    let case = Case::new();
    case.build("one");
    case.remove("one");
    let stopped = case.clean(How::Until(Instant::now()));
    assert!(stopped.unfinished, "{stopped:?}");
    let left = case.left();
    assert!(left.len() == 1 && left[0].starts_with(REMOVED), "{left:?}");
    // A checkout made again at that path gets a new folder at once.
    fs::create_dir(case.at("work/one")).expect("the checkout again");
    case.build("one");
    let shown = case.clean(How::Preview);
    assert_eq!(ids(&shown), left);
    let ended = case.clean(How::Until(Instant::now() + Duration::from_secs(60)));
    assert!(!ended.unfinished && ended.folders[0].bytes == shown.folders[0].bytes);
    assert_eq!(case.left(), ["one"]);
}

#[test]
fn a_folder_that_nobody_used_for_long_goes_whoever_it_is_for() {
    let case = Case::new();
    let used = |name: &str, ago: Duration| {
        case.build(name);
        let lock = File::options()
            .append(true)
            .open(case.at("all").join(name).join(LOCK))
            .expect("its lock");
        lock.set_modified(SystemTime::now() - ago).expect("a time");
    };
    used("one", KEPT + Duration::from_secs(60));
    used("two", KEPT - Duration::from_secs(60));
    let shown = list(folders(&case.at("all")));
    let shown: Vec<_> = shown.iter().map(|row| (&*row.id, row.busy)).collect();
    assert_eq!(shown, [("one", false), ("two", false)], "the oldest first");
    assert_eq!(ids(&case.clean(How::Whole)), ["one"]);
}

#[cfg(unix)]
#[test]
fn a_removal_opens_closed_folders_and_follows_no_link() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let case = Case::new();
    case.build("one");
    let dir = case.at("all/one");
    symlink(case.at("work/two"), dir.join("link")).expect("a link");
    fs::write(case.at("work/two/source"), "").expect("a source");
    for (path, mode) in [("a/b", 0), ("a", 0o500)] {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(dir.join(path), mode).expect("a closed folder");
    }
    case.remove("one");
    let gone = case.clean(How::Whole);
    assert!(gone.failed.is_empty() && case.left().is_empty(), "{gone:?}");
    assert!(case.at("work/two/source").exists());
}

/// Nothing can be made behind such a link, and a run says so instead of trying for ever.
#[cfg(unix)]
#[test]
fn a_link_to_a_drive_that_is_not_there_is_an_error() {
    let case = Case::new();
    let dir = case.at("all/one");
    std::os::unix::fs::symlink(case.at("drive/one"), &dir).expect("a link");
    assert!(share(&dir, &case.at("work/one")).is_err());
}
