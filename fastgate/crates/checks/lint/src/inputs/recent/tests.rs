use super::*;
use std::fs::{self, File, Permissions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};

/// The later of a stat's change and write times.
fn stamp(stat: &Stat) -> (i64, i64) {
    (stat.st_mtime, stat.st_mtime_nsec as i64).max((stat.st_ctime, stat.st_ctime_nsec as i64))
}

/// A window start just after every stamp `paths` carry. A file's stamp can be later than a coarse
/// clock reading taken after the change, so the stamps themselves set the start.
fn after_the_stamps_of(paths: &[&Path]) -> (i64, i64) {
    let latest = paths
        .iter()
        .map(|path| stamp(&statat(CWD, *path, AtFlags::SYMLINK_NOFOLLOW).unwrap()))
        .max()
        .unwrap();
    match latest {
        (seconds, 999_999_999) => (seconds + 1, 0),
        (seconds, nanos) => (seconds, nanos + 1),
    }
}

/// A window from `not_before` that leaves out `left_out`.
fn window(not_before: (i64, i64), left_out: LeftOut) -> Window {
    Window {
        not_before,
        threads: 2,
        reader: Reader::current().unwrap(),
        left_out,
    }
}

fn declared(project: &Path, files: &[(&str, &str)]) -> LeftOut {
    let files = files
        .iter()
        .map(|&(path, text)| (path.to_owned(), text.to_owned()))
        .collect();
    let rules = fastgate_workspace::config::FastIgnore::parse(files).unwrap();
    LeftOut::new(project, rules).unwrap()
}

#[test]
fn the_scan_keeps_anchored_exclusions_and_ordered_exceptions_across_handoff() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let mut roots = Roots::default();
    roots.tree(root.clone());
    let sees_fifo = |files: &[(&str, &str)]| {
        let sent = serde_json::to_vec(&declared(&root, files)).unwrap();
        let received = serde_json::from_slice(&sent).unwrap();
        window((i64::MAX, 0), received)
            .verify(&roots, &Trees::of(&roots))
            .unwrap()
    };
    let pipe = root.join("logs/keep");
    fs::create_dir(root.join("logs")).unwrap();
    rustix::fs::mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    assert!(!sees_fifo(&[(".fastignore", "/logs/")]));
    assert!(sees_fifo(&[(".fastignore", "/logs/*\n!/logs/keep")]));
    assert!(!sees_fifo(&[(".fastignore", "!/logs/keep\n/logs/*")]));
    fs::create_dir_all(root.join("bench/logs")).unwrap();
    fs::rename(pipe, root.join("bench/logs/keep")).unwrap();
    assert!(sees_fifo(&[(".fastignore", "/logs")]));
    assert!(!sees_fifo(&[(".fastignore", "logs")]));
    assert!(!sees_fifo(&[("bench/.fastignore", "/logs")]));
}

#[test]
fn a_declared_folder_is_left_out_while_a_file_in_it_changes_unless_a_later_rule_restores_it() {
    let project = tempfile::tempdir().unwrap();
    let project = project.path().canonicalize().unwrap();
    let volume = project.join("pgdata");
    fs::create_dir_all(volume.join("base")).unwrap();
    let file = volume.join("base/data");
    let mut data = File::create(&file).unwrap();
    let not_before = after_the_stamps_of(&[&project, &volume, &volume.join("base"), &file]);
    // The database writes until its file's stamp falls inside the window.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut written = false;
    while !written && std::time::Instant::now() < deadline {
        data.write_all(b"rows").unwrap();
        written = stamp(&fstat(&data).unwrap()) >= not_before;
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(written, "the file changed inside the window");
    let mut roots = Roots::default();
    roots.tree(project.clone());
    let left_out = declared(&project, &[(".fastignore", "pgdata")]);
    assert!(
        !window(not_before, left_out)
            .verify(&roots, &Trees::of(&roots))
            .unwrap()
    );
    let restored = declared(&project, &[(".fastignore", "pgdata\n!/pgdata")]);
    let error = window(not_before, restored)
        .verify(&roots, &Trees::of(&roots))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(failed_at(&error), Some(file.as_path()));
}

#[test]
fn a_declared_name_cannot_hide_a_direct_or_linked_input() {
    let project = tempfile::tempdir().unwrap();
    let closed = project.path().join("volumes/private");
    fs::create_dir_all(&closed).unwrap();
    let directory = File::open(&closed).unwrap();
    let original = directory.metadata().unwrap().permissions();
    directory
        .set_permissions(Permissions::from_mode(0o000))
        .unwrap();
    if open_directory(CWD, &closed).is_ok() {
        // This user has permission to read through the closed mode.
        directory.set_permissions(original).unwrap();
        return;
    }
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    let undeclared = window((i64::MAX, 0), LeftOut::default()).verify(&roots, &Trees::of(&roots));
    let left_out = window(
        (i64::MAX, 0),
        declared(project.path(), &[(".fastignore", "private")]),
    );
    let incidental = left_out.verify(&roots, &Trees::of(&roots));
    let link = project.path().join("input-link");
    symlink(&closed, link).unwrap();
    let linked = left_out.verify(&roots, &Trees::of(&roots));
    roots.tree(closed);
    let direct = left_out.verify(&roots, &Trees::of(&roots));
    directory.set_permissions(original).unwrap();

    assert!(!incidental.unwrap());
    for error in [
        undeclared.unwrap_err(),
        linked.unwrap_err(),
        direct.unwrap_err(),
    ] {
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("volumes/private"));
    }
}

#[test]
fn closed_cargo_scratch_cannot_hide_a_direct_or_linked_input() {
    let project = tempfile::tempdir().unwrap();
    let scratch = project.path().join("target/tmp");
    let closed = scratch.join("private");
    fs::create_dir_all(&closed).unwrap();
    let directory = File::open(&closed).unwrap();
    let original = directory.metadata().unwrap().permissions();
    directory
        .set_permissions(Permissions::from_mode(0o000))
        .unwrap();
    if open_directory(CWD, &closed).is_ok() {
        // This user has permission to read through the closed mode.
        directory.set_permissions(original).unwrap();
        return;
    }
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.closed_scratch.insert(scratch);
    let window = Window {
        not_before: (i64::MAX, 0),
        threads: 2,
        reader: Reader::current().unwrap(),
        left_out: LeftOut::default(),
    };
    let incidental = window.verify(&roots, &Trees::of(&roots));
    let link = project.path().join("input-link");
    symlink(&closed, link).unwrap();
    let linked = window.verify(&roots, &Trees::of(&roots));
    roots.tree(closed);
    let direct = window.verify(&roots, &Trees::of(&roots));
    directory.set_permissions(original).unwrap();

    assert!(!incidental.unwrap());
    for error in [linked.unwrap_err(), direct.unwrap_err()] {
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("target/tmp/private"));
    }
}

#[test]
fn searchable_cargo_scratch_can_hide_a_named_input() {
    let project = tempfile::tempdir().unwrap();
    let scratch = project.path().join("target/tmp");
    let hidden = scratch.join("private");
    fs::create_dir_all(&hidden).unwrap();
    let input = hidden.join("fixture");
    fs::write(&input, b"input").unwrap();
    let directory = File::open(&hidden).unwrap();
    let original = directory.metadata().unwrap().permissions();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.closed_scratch.insert(scratch);
    let window = Window {
        not_before: (i64::MAX, 0),
        threads: 2,
        reader: Reader::current().unwrap(),
        left_out: LeftOut::default(),
    };

    directory
        .set_permissions(Permissions::from_mode(0o300))
        .unwrap();
    let listing = open_directory(CWD, &hidden);
    let known_child = fs::read(&input);
    let scanned = window.verify(&roots, &Trees::of(&roots));
    directory.set_permissions(original).unwrap();

    assert_eq!(known_child.unwrap(), b"input");
    match listing {
        // A reader using an effective DAC override can still verify the full directory.
        Ok(_) => assert!(!scanned.unwrap()),
        Err(why) => {
            assert_eq!(why, rustix::io::Errno::ACCESS);
            let error = scanned.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("target/tmp/private"));
        }
    }
}

#[test]
fn closed_cargo_scratch_directories_still_observe_the_window() {
    let project = tempfile::tempdir().unwrap();
    let scratch = project.path().join("target/tmp");
    let closed = scratch.join("private");
    fs::create_dir_all(&closed).unwrap();
    let directory = File::open(&closed).unwrap();
    let original = directory.metadata().unwrap().permissions();
    directory
        .set_permissions(Permissions::from_mode(0o000))
        .unwrap();
    let now = std::time::SystemTime::now();
    let deadline = now + std::time::Duration::from_secs(10);
    directory.set_modified(deadline).unwrap();
    let cutoff = deadline.duration_since(std::time::UNIX_EPOCH).unwrap();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.closed_scratch.insert(scratch);
    let window = Window {
        not_before: (cutoff.as_secs().try_into().unwrap(), 0),
        threads: 2,
        reader: Reader::current().unwrap(),
        left_out: LeftOut::default(),
    };
    let result = window.verify(&roots, &Trees::of(&roots));
    directory.set_permissions(original).unwrap();
    let changed = result.unwrap_err();
    assert_eq!(changed.kind(), io::ErrorKind::InvalidData);
    assert!(changed.to_string().contains("target/tmp/private"));
}

#[test]
fn a_stable_dangling_link_supplies_no_input_but_a_missing_root_is_an_error() {
    let project = tempfile::tempdir().unwrap();
    let link = project.path().join("linked");
    std::os::unix::fs::symlink("missing", &link).unwrap();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    let window = Window {
        not_before: (i64::MAX, 0),
        threads: 2,
        reader: Reader::current().unwrap(),
        left_out: LeftOut::default(),
    };
    window.verify(&roots, &Trees::of(&roots)).unwrap();
    roots.tree(link);
    assert!(window.verify(&roots, &Trees::of(&roots)).is_err());
}

#[test]
fn a_temporary_creation_beside_a_dangling_link_changes_its_scanned_namespace() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("missing");
    std::os::unix::fs::symlink(&target, project.path().join("linked")).unwrap();
    // The rest of the fixture must be older than the change being detected.
    let clock = ClockId::RealtimeCoarse;
    let old = clock_gettime(clock);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let threshold = loop {
        let now = clock_gettime(clock);
        if (now.tv_sec, now.tv_nsec) > (old.tv_sec, old.tv_nsec) {
            break (now.tv_sec, now.tv_nsec);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the kernel clock stalled"
        );
        std::thread::yield_now();
    };
    std::fs::write(&target, "").unwrap();
    std::fs::remove_file(&target).unwrap();
    let mut roots = Roots::default();
    roots.tree(project.path().to_owned());
    roots.tree(outside.path().to_owned());
    let window = Window {
        not_before: threshold,
        threads: 2,
        reader: Reader::current().unwrap(),
        left_out: LeftOut::default(),
    };
    assert!(window.verify(&roots, &Trees::of(&roots)).is_err());
}

/// A project and, beside it, the folder of another checkout, with the start of a window that
/// comes after every stamp the project carries.
struct Linked {
    _dir: tempfile::TempDir,
    project: PathBuf,
    elsewhere: PathBuf,
    not_before: (i64, i64),
}

impl Linked {
    /// `project/package/index.d.ts` and what `more` adds.
    fn new(more: impl FnOnce(&Path, &Path)) -> (Self, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (project, elsewhere) = (root.join("project"), root.join("elsewhere"));
        let file = project.join("package/index.d.ts");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        fs::write(&file, "one").unwrap();
        more(&project, &elsewhere);
        let mut stamped = vec![root.clone(), elsewhere.clone()];
        let mut todo = vec![project.clone(), elsewhere.clone()];
        while let Some(folder) = todo.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    todo.push(entry.path());
                }
                stamped.push(entry.path());
            }
            stamped.push(folder);
        }
        let stamped: Vec<_> = stamped.iter().map(PathBuf::as_path).collect();
        let linked = Self {
            not_before: after_the_stamps_of(&stamped),
            _dir: dir,
            project,
            elsewhere,
        };
        (linked, file)
    }

    /// Repeats `change` until `file` carries a stamp inside the window, because a coarse clock
    /// can still show the time before it.
    fn until_it_shows(&self, file: &Path, mut change: impl FnMut(usize)) {
        for round in 0..5_000 {
            change(round);
            if stamp(&statat(CWD, file, AtFlags::empty()).unwrap()) >= self.not_before {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the change never showed in the window");
    }

    /// Another checkout's install links `file` into its own folder.
    fn link(&self, file: &Path) {
        self.until_it_shows(file, |round| {
            fs::hard_link(file, self.elsewhere.join(format!("copy-{round}"))).unwrap();
        });
    }

    fn verify(&self) -> io::Result<bool> {
        let mut roots = Roots::default();
        roots.tree(self.project.clone());
        window(self.not_before, LeftOut::default()).verify(&roots, &Trees::of(&roots))
    }

    #[track_caller]
    fn refused(&self, file: &Path) {
        let error = self.verify().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
        assert_eq!(failed_at(&error), Some(file));
    }
}

#[test]
fn a_link_another_checkout_makes_to_a_scanned_file_is_no_change() {
    let (linked, file) = Linked::new(|project, _| {
        symlink("package/index.d.ts", project.join("bin")).unwrap();
    });
    linked.link(&file);
    linked.verify().unwrap();
}

#[test]
fn a_linked_file_edited_in_place_is_still_a_change() {
    let (linked, file) = Linked::new(|_, _| ());
    linked.link(&file);
    linked.until_it_shows(&file, |_| fs::write(&file, "two").unwrap());
    let written = fs::metadata(&file).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert!((written.mtime(), written.mtime_nsec()) >= linked.not_before);
    linked.refused(&file);
}

#[test]
fn a_moved_change_time_on_a_file_with_one_name_is_still_a_change() {
    let (linked, file) = Linked::new(|_, _| ());
    linked.until_it_shows(&file, |_| {
        fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    });
    linked.refused(&file);
}

#[test]
fn a_moved_change_time_on_a_folder_is_still_a_change() {
    let (linked, file) = Linked::new(|_, _| ());
    let folder = file.parent().unwrap();
    linked.until_it_shows(folder, |_| {
        fs::set_permissions(folder, Permissions::from_mode(0o755)).unwrap();
    });
    linked.refused(folder);
}

/// The target of a link can lie in a folder no scan lists, so nothing else would see it replaced.
#[test]
fn an_older_linked_file_put_in_the_place_of_a_links_target_is_still_a_change() {
    let (linked, _) = Linked::new(|project, elsewhere| {
        fs::write(elsewhere.join("used"), "one").unwrap();
        fs::write(elsewhere.join("older"), "two").unwrap();
        fs::hard_link(elsewhere.join("older"), elsewhere.join("older-too")).unwrap();
        symlink(elsewhere.join("used"), project.join("outside")).unwrap();
    });
    let used = linked.elsewhere.join("used");
    linked.until_it_shows(&used, |round| {
        let next = linked.elsewhere.join(format!("next-{round}"));
        fs::hard_link(linked.elsewhere.join("older"), &next).unwrap();
        fs::remove_file(&used).unwrap();
        fs::rename(&next, &used).unwrap();
    });
    linked.refused(&used);
}

/// Puts `next`, whose file another checkout links at that moment, in the place of `current`. The
/// file's own folder does not change.
fn swap_an_outer_folder(linked: &Linked, folder: &Path) -> PathBuf {
    let file = |at: &str| folder.join(at).join("lib/index.js");
    linked.link(&file("next"));
    fs::rename(folder.join("current"), folder.join("retired")).unwrap();
    fs::rename(folder.join("next"), folder.join("current")).unwrap();
    file("current")
}

fn two_packages(folder: &Path) {
    for name in ["current", "next"] {
        fs::create_dir_all(folder.join(name).join("lib")).unwrap();
        fs::write(folder.join(name).join("lib/index.js"), name).unwrap();
    }
}

#[test]
fn an_outer_folder_put_in_the_place_of_a_links_target_is_still_a_change() {
    let (linked, _) = Linked::new(|project, elsewhere| {
        two_packages(elsewhere);
        symlink(elsewhere.join("current/lib/index.js"), project.join("bin")).unwrap();
    });
    let used = swap_an_outer_folder(&linked, &linked.elsewhere);
    linked.refused(&used);
}

/// The scan does not list a folder that is left out, so it cannot see one put in its place.
#[test]
fn a_links_target_in_a_folder_left_out_passes_only_while_every_folder_above_it_holds() {
    let left_out = |linked: &Linked| {
        let mut roots = Roots::default();
        roots.tree(linked.project.clone());
        let left_out = declared(&linked.project, &[(".fastignore", "/store")]);
        window(linked.not_before, left_out).verify(&roots, &Trees::of(&roots))
    };
    let store = |project: &Path, _: &Path| {
        two_packages(&project.join("store"));
        symlink("store/current/lib/index.js", project.join("bin")).unwrap();
    };
    let (linked, _) = Linked::new(store);
    let used = linked.project.join("store/current/lib/index.js");
    linked.link(&used);
    left_out(&linked).unwrap();

    let (linked, _) = Linked::new(store);
    let used = swap_an_outer_folder(&linked, &linked.project.join("store"));
    let error = left_out(&linked).unwrap_err();
    assert_eq!(failed_at(&error), Some(used.as_path()));
}

/// A link outside the trees can lead back into one, so the file it ends at proves nothing about
/// the folders it went through.
#[test]
fn a_swapped_folder_that_holds_a_link_back_into_the_tree_is_still_a_change() {
    let selectors = |project: &Path, folder: &Path| {
        fs::create_dir(project.join("lib")).unwrap();
        for (name, file) in [("current", "a"), ("next", "b")] {
            let file = project.join("lib").join(file);
            fs::write(&file, name).unwrap();
            fs::create_dir_all(folder.join(name)).unwrap();
            symlink(file, folder.join(name).join("selector")).unwrap();
        }
        symlink(folder.join("current/selector"), project.join("bin")).unwrap();
    };
    let swap = |folder: &Path| {
        fs::rename(folder.join("current"), folder.join("retired")).unwrap();
        fs::rename(folder.join("next"), folder.join("current")).unwrap();
    };
    let verify = |linked: &Linked| {
        let mut roots = Roots::default();
        roots.tree(linked.project.clone());
        let left_out = declared(&linked.project, &[(".fastignore", "/store")]);
        window(linked.not_before, left_out).verify(&roots, &Trees::of(&roots))
    };

    let (linked, _) = Linked::new(|project, elsewhere| selectors(project, elsewhere));
    let used = linked.project.join("lib/b");
    linked.link(&used);
    swap(&linked.elsewhere);
    assert_eq!(failed_at(&verify(&linked).unwrap_err()), Some(&*used));

    let store = |project: &Path, _: &Path| selectors(project, &project.join("store"));
    let (linked, _) = Linked::new(store);
    linked.link(&linked.project.join("lib/a"));
    verify(&linked).unwrap();

    let (linked, _) = Linked::new(store);
    let used = linked.project.join("lib/b");
    linked.link(&used);
    swap(&linked.project.join("store"));
    assert_eq!(failed_at(&verify(&linked).unwrap_err()), Some(&*used));
}
