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
    let line = "add `dist` to `[cache] exclude`";
    assert!(
        why.starts_with("`dist` ") && why.contains("50,000"),
        "{why}"
    );
    assert!(why.contains(line), "{why}");
    let small = Wanted::default();
    let found = of(&files, &small).expect("a Rust target does not look there");
    assert_eq!(found.unwatched, names(&[".other", "dist"]));
    fixture.exclude = ["dist".into()].into();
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
    assert_eq!(now.unwatched, names(&["data", "dist", "node_modules"]));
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
    assert_eq!(was.unwatched, names(&["dist", "node_modules"]));
    fixture.write("data/a", "y");
    assert_ne!(ignored(&fixture, &also).files(), was.files());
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
