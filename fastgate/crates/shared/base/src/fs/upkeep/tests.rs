use super::*;
use crate::time::now_ms;
use std::time::Instant;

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
        self.look(how, now_ms(), &mut Notes::default())
    }

    /// Cleans at the time `now` of the clock, with the `notes` of the looks before.
    fn look(&self, how: How, now: u64, notes: &mut Notes) -> Pruned {
        let mut look = Look::new(&self.at("all"), how, notes.clone(), (now, KEPT));
        let pruned = clean(folders(&self.at("all")), &Rule::OWNED, &mut look);
        *notes = look.into_notes();
        pruned
    }

    /// Says that the last use of `name` was at the time `at`.
    fn used(&self, name: &str, at: SystemTime) {
        let lock = self.at("all").join(name).join(LOCK);
        let lock = File::options().append(true).open(lock).expect("its lock");
        lock.set_modified(at).expect("a time");
    }

    /// Changes the line `line` of the note about the checkout of `name`.
    fn note(&self, name: &str, line: usize, to: &str) {
        let path = self.at("all").join(name).join(CHECKOUT);
        let note = fs::read_to_string(&path).expect("the note");
        let mut lines: Vec<&str> = note.split('\n').collect();
        assert_ne!(lines[line], to);
        lines[line] = to;
        fs::write(path, lines.join("\n")).expect("another note");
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
    case.note("one", 0, "12345");
    assert!(ids(&case.clean(How::Whole)).is_empty());
    assert_eq!(case.left(), ["one", "two"]);
    // Without a note nobody knows the checkout.
    fs::remove_file(case.at("all/one").join(CHECKOUT)).expect("no note");
    assert!(ids(&case.clean(How::Whole)).is_empty());
}

/// A network share that is away can hold up whoever looks there, and no two of them can be told
/// apart.
#[test]
fn a_checkout_on_a_file_system_that_is_not_told_is_never_looked_for() {
    let case = Case::new();
    case.build("one");
    case.remove("one");
    case.note("one", 0, "0");
    assert!(ids(&case.clean(How::Whole)).is_empty());
}

#[test]
fn another_container_or_machine_calls_no_checkout_gone() {
    let case = Case::new();
    case.build("one");
    case.remove("one");
    let of_ours = fs::read_to_string(case.at("all/one").join(CHECKOUT)).expect("the note");
    // Its path is on the same disk, and nothing is at that path here.
    for other in ["0123456789abcdef0123456789abcdef", ""] {
        case.note("one", 1, other);
        assert!(ids(&case.clean(How::Whole)).is_empty(), "{other}");
    }
    let shown = list(folders(&case.at("all")));
    let root = case.at("work/one").display().to_string();
    assert_eq!(shown[0].checkout, root, "a person still sees it");
    // Without a use it goes after the days, whoever made it.
    let (mut notes, day) = (Notes::default(), DAY_MS);
    let later = now_ms() + 31 * day;
    assert!(ids(&case.look(How::Whole, later, &mut notes)).is_empty());
    assert_eq!(
        ids(&case.look(How::Whole, later + day, &mut notes)),
        ["one"]
    );
    // The machine that made it knows.
    case.build("two");
    case.remove("two");
    let of_two = fs::read_to_string(case.at("all/two").join(CHECKOUT)).expect("the note");
    assert_eq!(of_two.lines().nth(1), of_ours.lines().nth(1));
    assert_eq!(ids(&case.clean(How::Whole)), ["two"]);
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
    // A cleanup was killed after the folder got its new name.
    set_aside(&case.at("all/one")).expect("a new name");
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
        case.used(name, SystemTime::now() - ago);
    };
    let day = Duration::from_millis(DAY_MS);
    used("one", KEPT + Duration::from_secs(60));
    used("two", KEPT - 2 * day);
    let shown = list(folders(&case.at("all")));
    let shown: Vec<_> = shown.iter().map(|row| (&*row.id, row.busy)).collect();
    assert_eq!(shown, [("one", false), ("two", false)], "the oldest first");
    let (mut notes, now) = (Notes::default(), now_ms());
    assert!(ids(&case.look(How::Whole, now, &mut notes)).is_empty());
    let tomorrow = now + DAY_MS;
    assert_eq!(ids(&case.look(How::Preview, tomorrow, &mut notes)), ["one"]);
    assert_eq!(ids(&case.look(How::Whole, tomorrow, &mut notes)), ["one"]);
    assert_eq!(case.left(), ["two"]);
}

#[test]
fn a_clock_that_jumps_removes_nothing() {
    let case = Case::new();
    case.build("one");
    case.build("two");
    let (mut notes, now) = (Notes::default(), now_ms());
    let mut at = |now: u64| ids(&case.look(How::Whole, now, &mut notes)).len();
    assert_eq!(at(now), 0);
    // A year ahead, for less than a day.
    let ahead = now + 365 * DAY_MS;
    assert_eq!((at(ahead), at(ahead + DAY_MS / 2)), (0, 0));
    // Right again, and ahead once more, now by more. That is another first look.
    assert_eq!((at(now + DAY_MS), at(ahead + 9 * DAY_MS)), (0, 0));
    // A note from the future says nothing.
    assert_eq!(at(now + 99 * DAY_MS), 0);
    // A use between two looks begins the days anew.
    case.used("one", SystemTime::now() + Duration::from_secs(1));
    let gone = case.look(How::Whole, now + 100 * DAY_MS, &mut notes);
    assert_eq!(ids(&gone), ["two"]);
}

/// The file of the notes holds text only, so one such name would leave no note of any folder.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_whose_name_is_no_text_costs_no_other_note() {
    use std::os::unix::ffi::OsStrExt;
    let case = Case::new();
    case.build("one");
    let odd = case.at("all").join(std::ffi::OsStr::from_bytes(b"odd\xff"));
    drop(share(&odd, &case.at("work/two")).expect("a folder"));
    let mut notes = Notes::default();
    assert!(ids(&case.look(How::Whole, now_ms(), &mut notes)).is_empty());
    let noted = serde_json::to_string(&notes).expect("notes that can be written");
    assert!(noted.contains("one") && !noted.contains("odd"), "{noted}");
}

#[test]
fn a_look_whose_time_is_over_counts_only_what_went() {
    let case = Case::new();
    case.build("one");
    case.build("two");
    case.remove("one");
    let over = case.clean(How::Until(Instant::now()));
    assert!(over.unfinished && over.folders.is_empty(), "{over:?}");
    assert_eq!(
        (over.of_parts, case.left()),
        (0, vec!["one".into(), "two".into()])
    );
}

#[cfg(target_os = "linux")]
#[test]
fn an_open_file_below_a_folder_is_seen() {
    let case = Case::new();
    case.build("one");
    let dir = case.at("all/one");
    assert!(!opened::below(&dir));
    let open = File::open(dir.join("a/b/object")).expect("a file");
    assert!(opened::below(&dir) && !opened::below(&case.at("work")));
    drop(open);
    assert!(!opened::below(&dir));
}

/// A program that runs from a folder, or works in it, has no file there open.
#[cfg(target_os = "linux")]
#[test]
fn a_program_that_runs_from_a_folder_or_works_in_it_is_seen() {
    use std::process::{Command, Stdio};
    let case = Case::new();
    case.build("one");
    let dir = case.at("all/one");
    let cat = dir.join("a/cat");
    // Copied by a program of its own. A child that another test starts during a copy made here would
    // hold the new file open for writing, and Linux starts no program that is open for writing.
    let copied = Command::new("cp").arg("/bin/cat").arg(&cat).status();
    assert!(copied.expect("cp").success());
    let started = |command: &mut Command| {
        let command = command.stdin(Stdio::piped()).stdout(Stdio::null());
        command.spawn().expect("a program that waits")
    };
    let from = started(Command::new(&cat).current_dir("/"));
    let within = started(Command::new("/bin/cat").current_dir(dir.join("a")));
    for mut program in [from, within] {
        // The other one is not there, or has ended.
        assert!(opened::below(&dir));
        program.kill().expect("its end");
        program.wait().expect("its end");
    }
    assert!(!opened::below(&dir));
}

#[cfg(target_os = "linux")]
#[test]
fn a_library_that_a_program_loaded_from_a_folder_is_seen() {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let maps = fs::read_to_string("/proc/self/maps").expect("the maps");
    let library = |line: &str| line.find('/').map(|at| line[at..].to_owned());
    let library = maps
        .lines()
        .filter_map(library)
        .find(|path| path.contains("libgcc_s"));
    let Some(library) = library else { return };
    let case = Case::new();
    case.build("one");
    let dir = case.at("all/one");
    let copy = dir.join("a/library.so");
    fs::copy(library, &copy).expect("a library");
    let mut program = Command::new("/bin/cat")
        .env("LD_PRELOAD", &copy)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("a program that waits");
    // Once it answers, it has loaded everything.
    let (mut to, mut from) = (program.stdin.take(), program.stdout.take());
    to.as_mut()
        .expect("its input")
        .write_all(b"x")
        .expect("a byte");
    from.as_mut()
        .expect("its output")
        .read_exact(&mut [0])
        .expect("a byte");
    assert!(opened::below(&dir));
    program.kill().expect("its end");
    program.wait().expect("its end");
    assert!(!opened::below(&dir));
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
