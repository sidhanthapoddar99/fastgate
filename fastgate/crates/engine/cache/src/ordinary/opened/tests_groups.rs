//! A record of one checkout, as cases that each run in a process of their own use it.

use super::*;
use crate::files::Files;
use crate::ordinary::tests::Fixture;
use fastgate_workspace::git::Repo;
use std::fs;
use std::thread::sleep;
use std::time::Instant;

const PROGRAM: Group<'_> = Group {
    name: "/",
    identity: "one",
};
const TOOK: Duration = Duration::from_millis(5);

fn passed(case: &str) -> PassedCase {
    PassedCase {
        id: case.into(),
        skipped: false,
        took: Some(TOOK),
    }
}

struct Checkout {
    fixture: Fixture,
    root: PathBuf,
}

impl Checkout {
    fn new(files: &[&str]) -> Self {
        let fixture = Fixture::new();
        let root = fastgate_base::path::canonical(fixture.root.path()).unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .output();
        assert!(git.unwrap().status.success());
        for file in files {
            fs::write(root.join(file), file).unwrap();
        }
        Self { fixture, root }
    }

    fn files(&self) -> Files {
        let repo = Repo::open(&self.root).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let index = self.fixture.store.folder();
        Files::look(&repo, index, &BTreeSet::new(), until).unwrap()
    }

    fn records(&self, base: &str) -> Records {
        let base = [("environment", base)];
        let place = Place::Checkout(&self.root);
        self.fixture.store.opened("t", place, &base)
    }

    fn saw(&self, path: &str, missing: bool) -> Saw {
        let path = self.root.join(path).to_str().unwrap().into();
        let thing = Thing::Path(path);
        Saw {
            thing,
            missing: Some(missing),
        }
    }

    /// Keeps that `case` passed at `start` and saw `paths`, those that begin with `!` as missing.
    fn pass_at(&self, start: SystemTime, case: &str, paths: &[&str]) {
        let mut gathered = Gathered::default();
        let saw = paths.iter().map(|path| {
            let missing = path.starts_with('!');
            gathered.thing(self.saw(path.trim_start_matches('!'), missing))
        });
        let saw = saw.collect();
        let start = Some(start);
        let cases = vec![passed(case)];
        gathered.ended(PROGRAM, case, Ended::Passed { saw, start, cases });
        self.keep(gathered);
    }

    fn pass(&self, case: &str, paths: &[&str]) {
        let later = SystemTime::now() + Duration::from_secs(10);
        self.pass_at(later, case, paths);
    }

    fn end(&self, case: &str, ended: Ended) {
        let mut gathered = Gathered::default();
        gathered.ended(PROGRAM, case, ended);
        self.keep(gathered);
    }

    fn keep(&self, gathered: Gathered) {
        let records = self.records("e");
        let files = self.files();
        let look = Look::local(&files);
        records.keep(gathered, "r1", &look, &|_| true).unwrap();
    }

    fn ask(&self, case: &str) -> Known {
        let files = self.files();
        self.records("e").ask(&Look::local(&files), PROGRAM, case)
    }

    /// Why `case` has to run, or nothing when it keeps its result.
    fn open(&self, case: &str) -> String {
        match self.ask(case) {
            Known::Open(why) => why,
            Known::Passed(Passed { origin, cases, .. }) => {
                assert_eq!((origin.as_str(), cases), ("r1", vec![passed(case)]));
                String::new()
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_case_keeps_its_pass_until_something_that_it_saw_changes() {
    let checkout = Checkout::new(&["a", "b", "c"]);
    checkout.pass("one", &["a", "b", "!none"]);
    checkout.pass("two", &["a", "c"]);
    assert_eq!(checkout.open("one"), "");
    assert_eq!(checkout.open("two"), "");
    assert_eq!(checkout.open("new"), "it has no record yet");
    fs::write(checkout.root.join("b"), "other").unwrap();
    assert_eq!(checkout.open("one"), "`b` changed");
    assert_eq!(checkout.open("two"), "");
    fs::write(checkout.root.join("b"), "b").unwrap();
    assert_eq!(checkout.open("one"), "", "the edit was undone");
    fs::write(checkout.root.join("none"), "").unwrap();
    assert_eq!(checkout.open("one"), "`none` changed");
    fs::remove_file(checkout.root.join("a")).unwrap();
    assert_eq!(checkout.open("two"), "`a` changed");
}

#[test]
fn another_program_environment_or_wrong_pass_ends_the_record() {
    let checkout = Checkout::new(&["a"]);
    checkout.pass("one", &["a"]);
    let files = checkout.files();
    let look = Look::local(&files);
    let built = Group {
        identity: "two",
        ..PROGRAM
    };
    let records = checkout.records("e");
    let changed = Known::Open("its test program changed".into());
    assert_eq!(records.ask(&look, built, "one"), changed);
    let other = checkout.records("other");
    assert!(matches!(other.ask(&look, PROGRAM, "one"), Known::Open(_)));
    let mark = fs::read_dir(checkout.fixture.store.folder()).unwrap();
    assert!(mark.count() > 0);
    let disabled = checkout.fixture.store.disabled("t");
    let name = disabled.file_name().unwrap().to_str().unwrap();
    let doubt = disabled.with_file_name(name.replacen("disabled-", "doubted-", 1));
    fs::write(doubt, "").unwrap();
    assert_eq!(checkout.open("one"), "it has no record yet");
}

#[test]
fn a_path_that_changed_after_the_start_leaves_no_new_entry() {
    let checkout = Checkout::new(&["a", "b"]);
    checkout.pass_at(SystemTime::now() - Duration::from_secs(1), "one", &["a"]);
    assert_eq!(checkout.open("one"), "`a` changed while it was recorded");
    checkout.pass("two", &["b", "!gone"]);
    sleep(Duration::from_millis(30));
    let start = SystemTime::now();
    fs::write(checkout.root.join("b"), "b").unwrap();
    checkout.pass_at(start, "two", &["b"]);
    assert_eq!(checkout.open("two"), "", "the older entry still holds");
    // The case made the file after it had looked for it.
    checkout.pass("three", &["!a"]);
    assert_eq!(checkout.open("three"), "`a` changed");
    fs::remove_file(checkout.root.join("a")).unwrap();
    assert_eq!(checkout.open("three"), "");
}

#[test]
fn a_case_that_no_record_fits_says_so_until_its_program_changes() {
    let checkout = Checkout::new(&["a"]);
    checkout.end("net", Ended::Every("it uses the network".into()));
    checkout.end("odd", Ended::Unfit);
    checkout.pass("one", &["a"]);
    let every = Known::Every("it uses the network".into());
    assert_eq!(checkout.ask("net"), every);
    assert_eq!(checkout.ask("odd"), Known::Unfit);
    let built = Group {
        identity: "two",
        ..PROGRAM
    };
    let mut gathered = Gathered::default();
    let start = Some(SystemTime::now() + Duration::from_secs(10));
    let (saw, cases) = (Vec::new(), vec![passed("one")]);
    gathered.ended(built, "one", Ended::Passed { saw, start, cases });
    checkout.keep(gathered);
    let (records, files) = (checkout.records("e"), checkout.files());
    let look = Look::local(&files);
    let ask = |case| records.ask(&look, built, case);
    assert!(matches!(ask("one"), Known::Passed(_)));
    assert!(matches!(ask("net"), Known::Open(_)));
    assert!(matches!(ask("odd"), Known::Open(_)));
}

#[test]
fn a_case_that_failed_against_its_record_loses_it() {
    let checkout = Checkout::new(&["a"]);
    checkout.pass("one", &["a"]);
    checkout.pass("two", &["a"]);
    checkout.end("one", Ended::Failed);
    assert_eq!(checkout.open("one"), "it has no record yet");
    assert_eq!(checkout.open("two"), "");
}

#[test]
fn a_program_that_is_gone_or_was_built_again_meanwhile_keeps_nothing() {
    let checkout = Checkout::new(&["a"]);
    checkout.pass("one", &["a"]);
    let mut gathered = Gathered::default();
    gathered.ended(PROGRAM, "two", Ended::Unfit);
    let (records, files) = (checkout.records("e"), checkout.files());
    records
        .keep(gathered, "r2", &Look::local(&files), &|_| false)
        .unwrap();
    assert_eq!(checkout.open("two"), "it has no record yet");
    assert_eq!(checkout.open("one"), "it has no record yet");
}
