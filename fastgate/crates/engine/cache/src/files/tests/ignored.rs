use super::*;
use crate::files::ignored::{Ignored, Wanted, Where};
use crate::globs::tests::globs;

pub(super) fn all() -> Wanted {
    Wanted {
        node: true,
        python: true,
        vendor: true,
        programs: true,
        seen: Where::All,
        ..Wanted::default()
    }
}

pub(super) fn ignoring(rules: &str) -> Fixture {
    let fixture = Fixture::new(&["src/a", "web/b"]);
    fixture.write(".gitignore", rules);
    fixture
}

pub(super) fn ignored(fixture: &Fixture, wanted: &Wanted) -> Ignored {
    of(&fixture.look(), wanted).expect("read")
}

pub(super) fn of(files: &Files, wanted: &Wanted) -> Result<Ignored, Unkeyable> {
    files.ignored(&files.ignored_entries(until())?, wanted, until())
}

#[test]
fn a_rebuilt_folder_counts_by_content_up_to_5000_files_and_by_time_above() {
    let fixture = ignoring("dist\n");
    for n in 0..5000 {
        fs::create_dir_all(fixture.root.join("web/dist")).expect("a folder");
        fs::write(fixture.root.join(format!("web/dist/{n}")), "x").expect("written");
    }
    let files = || ignored(&fixture, &all()).files();
    let was = files();
    sleep(Duration::from_millis(10));
    fixture.write("web/dist/7", "x");
    assert_eq!(files(), was, "the same bytes");
    fixture.write("web/dist/7", "y");
    assert_ne!(files(), was);
    fixture.write("web/dist/more", "x");
    let many = files();
    assert_eq!(files(), many);
    sleep(Duration::from_millis(10));
    fixture.write("web/dist/4999", "x");
    assert_ne!(
        files(),
        many,
        "above the limit the time counts, and no file is left out"
    );
}

#[test]
fn more_than_50000_ignored_entries_mean_a_fresh_run_that_names_the_folder() {
    let mut fixture = ignoring("dist\n.other\n");
    fixture.write(".other/a", "x");
    for n in 0..=50_000 {
        let path = fixture.root.join(format!("dist/{}/{n}", n % 100));
        if n < 100 {
            fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        }
        File::create(path).expect("made");
    }
    let files = fixture.look();
    let why = of(&files, &all()).err().expect("no key").0;
    let folder = why.split('`').nth(1).expect("the exhausting folder");
    let _name = folder.strip_prefix("dist/").expect("its nested listing");
    assert!(why.contains("50,000"), "{why}");
    assert!(
        why.contains(&format!("add `/{folder}` to `.fastignore`")),
        "{why}"
    );
    let small = Wanted::default();
    let found = of(&files, &small).expect("a Rust target does not look there");
    assert_eq!(found.unwatched, names(&[".other", "dist"]));
    fixture.exclude = [format!("/{folder}")].into();
    of(&fixture.look(), &all()).expect("the line that the reason names helps");
}

#[test]
fn a_runner_sees_only_what_it_asked_for() {
    let fixture = ignoring("node_modules\ndist\n*.so\n*.log\ndata/\n");
    let rust = Wanted {
        seen: Where::Within(vec!["src".into()]),
        ..Wanted::default()
    };
    let was = ignored(&fixture, &rust);
    for path in [
        "node_modules/.package-lock.json",
        "dist/a",
        "data/a",
        "web/b.so",
        "src/x.log",
    ] {
        fixture.write(path, "x");
    }
    let now = ignored(&fixture, &rust);
    assert_eq!(
        (now.installed(), now.files()),
        (was.installed(), was.files())
    );
    let unwatched = names(&["data", "dist", "node_modules", "web/b.so"]);
    assert_eq!(now.unwatched, unwatched, "and it says which it skipped");
    assert_eq!(ignored(&fixture, &all()).unwatched, names(&[]));
    fixture.write("src/c.so", "x");
    let beside = ignored(&fixture, &rust).files();
    assert_ne!(beside, was.files());
    fixture.write("src/dist/a", "x");
    assert_ne!(ignored(&fixture, &rust).files(), beside);
    let also = Wanted {
        also: globs(&["data"]),
        ..rust
    };
    let was = ignored(&fixture, &also);
    assert_eq!(was.unwatched, names(&["dist", "node_modules", "web/b.so"]));
    fixture.write("data/a", "y");
    assert_ne!(ignored(&fixture, &also).files(), was.files());
}

/// A test that writes into a folder fails in a checkout without it, whatever the folder holds.
#[test]
fn a_folder_without_a_file_that_counts_is_there_or_not() {
    let fixture = ignoring("dist/\n__pycache__/\n*.log\n");
    let rust = Wanted {
        seen: Where::Within(vec!["src".into()]),
        ..Wanted::default()
    };
    let files = |wanted: &Wanted| ignored(&fixture, wanted).files();
    let folder = |path: &str| fs::create_dir_all(fixture.root.join(path)).expect("a folder");
    let none = (files(&all()), files(&rust));
    fixture.write("gone/deep/__pycache__/a.pyc", "x");
    folder("web/__pycache__");
    assert_eq!((files(&all()), files(&rust)), none, "what a cache left");
    for path in ["web/dist", "web/new"] {
        folder(path);
        assert_ne!(files(&all()), none.0, "{path}");
        assert_eq!(files(&rust), none.1, "{path} is in no package of its own");
        fs::remove_dir(fixture.root.join(path)).expect("removed");
        assert_eq!(files(&all()), none.0, "{path} is gone");
    }
    for path in ["src/dist/deep", "src/new"] {
        folder(path);
        assert_ne!(files(&rust), none.1, "{path}");
        fs::remove_dir(fixture.root.join(path)).expect("removed");
    }
    let empty = files(&rust);
    fixture.write("src/dist/run.log", "x");
    assert_eq!(files(&rust), empty, "a folder with only noise is a folder");
}

/// Such as a folder that a plugin makes and leaves empty, under a name that is on no list of caches:
/// the name to exclude is its own.
#[test]
fn an_empty_folder_a_run_made_is_left_out_by_the_name_it_is_told_by() {
    let mut fixture = ignoring("dist/\n");
    let files = fixture.look();
    let was = of(&files, &all()).expect("read");
    fs::create_dir_all(fixture.root.join("web/.made")).expect("a folder");
    let (after, _) = files
        .later(until())
        .unwrap()
        .expect("the empty folder appeared");
    let now = of(&after, &all()).expect("read");
    let moved = was.moved(&now);
    assert_eq!(moved, names(&["web/.made/"]));
    let line = "/web/.made".to_owned();
    assert!(fixture.exclude.hint(&moved[0]).unwrap().contains(&line));
    fixture.exclude = [line].into();
    let left_out = || ignored(&fixture, &all()).files();
    let with = left_out();
    fs::remove_dir(fixture.root.join("web/.made")).expect("removed");
    assert_eq!(
        left_out(),
        with,
        "the name it was told leaves the folder out"
    );
}

#[test]
fn an_ignored_credential_file_counts_unopened_until_its_name_is_excluded() {
    let mut fixture = ignoring(".env\n");
    let was = ignored(&fixture, &all()).files();
    fixture.write(".env", "PORT=1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sealed = fs::Permissions::from_mode(0o0);
        fs::set_permissions(fixture.root.join(".env"), sealed).expect("sealed");
    }
    let now = ignored(&fixture, &all());
    assert_eq!(now.unopened, names(&[".env"]));
    assert_ne!(now.files(), was);
    fixture.exclude = [".env".into()].into();
    let lifted = ignored(&fixture, &all());
    assert_eq!((lifted.unopened.len(), lifted.files()), (0, was));
}

#[test]
fn an_ignored_file_that_a_run_writes_is_named_also_with_the_same_content() {
    let fixture = ignoring("dist\nreport.xml\n");
    fixture.write("dist/a", "one");
    let files = fixture.look();
    let was = of(&files, &all()).expect("read");
    let moved = || was.moved(&of(&files, &all()).expect("read"));
    assert_eq!(moved(), names(&[]));
    sleep(Duration::from_millis(10));
    fixture.write("dist/a", "one");
    assert_eq!(moved(), names(&["dist/a"]), "written again");
    fixture.write("dist/a", "two");
    fixture.write("report.xml", "x");
    assert_eq!(moved(), names(&["dist/a", "report.xml"]));
    assert_eq!(files.again(until()), Ok(()), "Git lists neither");
}

#[test]
fn discarded_children_do_not_spend_the_ignored_input_budget() {
    let fixture = ignoring("/out/\n/build/\n");
    fixture.write("out/input", "first");
    fixture.write("build/.rustc_info.json", "{}");
    fixture.write("build/debug/app.wasm", "first");
    let before = ignored(&fixture, &all()).files();
    for folder in ["out", "build/debug"] {
        let path = fixture.root.join(folder);
        for n in 0..25_001 {
            File::create(path.join(format!("{n}.log"))).unwrap();
        }
    }
    if cfg!(windows) {
        let why = of(&fixture.look(), &all()).err().expect("no change time").0;
        assert!(why.contains("Windows"), "{why}");
    } else {
        assert_eq!(ignored(&fixture, &all()).files(), before);
        fixture.write("out/input", "second");
        let changed = ignored(&fixture, &all()).files();
        assert_ne!(changed, before);
        fixture.write("build/debug/app.wasm", "second");
        assert_ne!(ignored(&fixture, &all()).files(), changed);
    }
    let named = Wanted {
        also: globs(&["out", "build/debug"]),
        ..all()
    };
    let why = of(&fixture.look(), &named)
        .err()
        .expect("the named files count")
        .0;
    assert!(why.contains("50,000"), "{why}");
}

#[test]
fn loose_ignored_files_beside_tracked_source_spend_the_same_budget() {
    let fixture = ignoring("*.dat\n");
    let dir = fixture.root.join("src");
    for i in 0..50_001 {
        File::create(dir.join(format!("{i}.dat"))).unwrap();
    }
    let files = fixture.look();
    let entries = files.ignored_entries(until()).unwrap();
    assert_eq!(entries.iter().filter(|(_, folder)| !folder).count(), 50_001);
    let why = files
        .ignored(&entries, &all(), until())
        .err()
        .expect("no key")
        .0;
    assert!(why.contains("50,000") && why.contains("`src`"), "{why}");
    of(&files, &Wanted::default()).expect("unselected loose files are free");
}

#[test]
fn a_single_wide_listing_has_a_separate_memory_bound() {
    let fixture = ignoring("/out/\n");
    let dir = fixture.root.join("out");
    fs::create_dir(&dir).unwrap();
    for n in 0..=65_536 {
        File::create(dir.join(format!("{n}.log"))).unwrap();
    }
    let why = of(&fixture.look(), &all())
        .err()
        .expect("the buffer is bounded")
        .0;
    assert!(why.contains("out") && why.contains("buffer"), "{why}");
    assert!(!why.contains("50,000"), "logs are not kept inputs: {why}");
}
