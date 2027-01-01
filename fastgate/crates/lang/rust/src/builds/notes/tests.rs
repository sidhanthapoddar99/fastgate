use super::*;
use std::fs;

/// A home share and a build folder that Cargo has built in.
struct Fixture {
    home: tempfile::TempDir,
    checkout: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let checkout = tempfile::tempdir().expect("a checkout");
        fs::create_dir_all(checkout.path().join("target/debug")).expect("a build");
        Self {
            home: tempfile::tempdir().expect("a home"),
            checkout,
        }
    }

    fn build(&self) -> PathBuf {
        self.checkout.path().join("target")
    }

    fn share(&self) -> PathBuf {
        self.home.path().join("builds")
    }
}

/// The home's notes as a new run finds them.
fn of(share: fastgate_run::language::Folder<'_>) -> Builds<'_> {
    Builds::new(share)
}

fn given(path: PathBuf) -> impl Fn() -> fastgate_diag::Result<PathBuf> + Sync {
    move || Ok(path.clone())
}

#[test]
fn a_note_is_found_again_by_the_next_run_and_lies_in_the_home_alone() {
    let fixture = Fixture::new();
    let share = given(fixture.share());
    let build = fixture.build();
    assert!(
        of(&share).found(&build).is_none(),
        "no build made a token yet"
    );
    of(&share)
        .made(&build)
        .expect("notes")
        .keep("held", "abc", b"/the/checkout");
    let next = of(&share).found(&build).expect("the token");
    assert_eq!(
        next.read("held", "abc").as_deref(),
        Some(&b"/the/checkout"[..])
    );
    assert_eq!(next.read("held", "other"), None);
    next.forget("held", "abc");
    assert_eq!(next.read("held", "abc"), None);
    let in_build: Vec<_> = fs::read_dir(crate::stale_guard::store_dir(&build))
        .expect("the guard's folder")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    assert_eq!(
        in_build,
        ["generation"],
        "only the token is in the build folder"
    );
}

#[test]
fn a_clean_build_folder_or_a_moved_checkout_finds_no_note() {
    let fixture = Fixture::new();
    let share = given(fixture.share());
    let build = fixture.build();
    of(&share)
        .made(&build)
        .expect("notes")
        .keep("doctests", "all", b"1\n1\nbeside");
    fs::remove_dir_all(&build).expect("cargo clean");
    fs::create_dir_all(build.join("debug")).expect("a new build");
    assert!(of(&share).found(&build).is_none());
    let made = of(&share).made(&build).expect("a new token");
    assert_eq!(
        made.read("doctests", "all"),
        None,
        "the old token's note is none"
    );

    made.keep("doctests", "all", b"2\n2\nbeside");
    let moved = fixture.checkout.path().with_extension("moved");
    fs::rename(fixture.checkout.path(), &moved).expect("moved");
    let found = of(&share)
        .found(&moved.join("target"))
        .expect("the token moved");
    assert_eq!(
        found.read("doctests", "all"),
        None,
        "another path has other notes"
    );
    fs::rename(&moved, fixture.checkout.path()).expect("moved back");
}

#[test]
fn refresh_rereads_a_build_folder_token_after_cargo_clean() {
    let fixture = Fixture::new();
    let share = given(fixture.share());
    let build = fixture.build();
    let builds = of(&share);
    builds
        .made(&build)
        .expect("notes")
        .keep("held", "abc", b"/the/checkout");
    assert!(builds.found(&build).is_some());
    fs::remove_dir_all(&build).expect("cargo clean");
    fs::create_dir_all(build.join("debug")).expect("empty target");
    // Cached before refresh; cleared after refresh so a confirmation look sees the clean folder.
    assert!(builds.found(&build).is_some());
    builds.refresh();
    assert!(builds.found(&build).is_none());
}

#[test]
fn two_workers_agree_on_one_token() {
    let fixture = Fixture::new();
    let share = given(fixture.share());
    let build = fixture.build();
    let first = of(&share).made(&build).expect("notes");
    let second = of(&share).made(&build).expect("notes");
    assert_eq!(first.token, second.token);
    first.keep("held", "x", b"one");
    assert_eq!(second.read("held", "x").as_deref(), Some(&b"one"[..]));
}

#[test]
fn the_home_s_pruning_removes_the_notes_of_a_build_that_is_gone() {
    let fixture = Fixture::new();
    let share = given(fixture.share());
    let (kept, gone) = (fixture.build(), fixture.checkout.path().join("other"));
    fs::create_dir_all(&gone).expect("a second build folder");
    for build in [&kept, &gone] {
        let notes = of(&share).made(build).expect("notes");
        notes.keep("held", "x", b"one");
    }
    let own = SlotNote {
        path: fixture.share().join("example.own-slots"),
        settings: [1; 32],
    };
    own.save(100).unwrap();
    fs::remove_dir_all(&gone).expect("cargo clean");
    let stale = prune(&fixture.share(), false);
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(stale[0].exists(), "a dry run removes nothing");
    assert_eq!(prune(&fixture.share(), true), stale);
    assert!(!stale[0].exists());
    assert!(own.active(101).is_some());
    let notes = of(&share).found(&kept).expect("the kept build");
    assert_eq!(notes.read("held", "x").as_deref(), Some(&b"one"[..]));
}

#[test]
fn a_group_can_try_again_after_seven_days_or_a_settings_change() {
    let fixture = Fixture::new();
    let mut note = SlotNote {
        path: fixture.home.path().join("test.own-slots"),
        settings: [1; 32],
    };
    let start = 1_700_000_000_000;
    let end = start + 7 * 86_400_000;
    assert_eq!(note.active(start), None);
    note.save(start).unwrap();
    assert_eq!(note.active(start), Some((start, end)));
    assert_eq!(note.active(end - 1), Some((start, end)));
    assert_eq!(note.active(end), None);
    note.settings[0] += 1;
    assert_eq!(note.active(start + 1), None);
    note.save(end).unwrap();
    assert!(note.active(end + 1).is_some());
}

#[test]
fn a_restriction_that_is_still_needed_lives_on_in_the_same_small_file() {
    let day = 86_400_000;
    let fixture = Fixture::new();
    let path = fixture.home.path().join("test.own-slots");
    let note = SlotNote {
        path: path.clone(),
        settings: [1; 32],
    };
    let start = 1_700_000_000_000;
    assert!(!note.renewable(start), "no restriction");
    note.save(start).unwrap();
    assert!(!note.renewable(start + day - 1), "at most one write a day");
    assert!(note.renewable(start + day));
    assert!(note.renewable(start + 7 * day - 1));
    assert!(!note.renewable(start + 7 * day), "it ended");
    note.save(start + 6 * day).unwrap();
    assert!(note.active(start + 12 * day).is_some());
    assert_eq!(fs::metadata(&path).unwrap().len(), 40);
}
