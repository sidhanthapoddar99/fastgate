//! A record that every checkout shares, as test files of a tool that runs many in one process use
//! it.

use super::*;
use crate::declared::tests::whole::Checkout as Sample;
use crate::declared::{RunInputs, Sees};
use crate::ordinary::tests::Fixture;
use crate::ordinary::{KeyedRun, VerdictKey, VerdictScope};
use std::ffi::OsString;

const GROUP: Group<'_> = Group {
    name: "",
    identity: "",
};

/// A checkout with a target whose test files are `a`, `b` and so on, and the store of its records.
struct Target {
    sample: Sample,
    fixture: Fixture,
    /// Part of the target's key, which is no file.
    action: OsString,
}

/// What a test file read, as a recorder tells it.
#[derive(Debug, Clone, Default)]
struct Reads {
    files: Vec<&'static str>,
    folders: Vec<&'static str>,
    trees: Vec<&'static str>,
    names: Vec<&'static str>,
    always: Option<&'static str>,
}

fn reads(files: &[&'static str]) -> Reads {
    Reads {
        files: files.to_vec(),
        ..Reads::default()
    }
}

/// The names that configure the target's tools.
fn settings(name: &str) -> bool {
    name == "settings"
}

impl Reads {
    /// The places of all that it read, with the test file `own`.
    fn places(&self, gathered: &mut Gathered, own: Option<&str>) -> Vec<u32> {
        let path = |text: &str| Thing::Path(text.to_owned());
        let file = self.files.iter().copied().chain(own);
        let mut all: BTreeSet<Thing> = file.clone().map(path).collect();
        all.extend(self.folders.iter().map(|text| Thing::Names((*text).into())));
        all.extend(self.trees.iter().map(|text| Thing::Tree((*text).into())));
        all.extend(self.names.iter().copied().chain(file).flat_map(asked));
        let saw = |thing| Saw {
            thing,
            missing: None,
        };
        all.into_iter()
            .map(|thing| gathered.thing(saw(thing)))
            .collect()
    }
}

impl Target {
    /// `a` reads `lib/one` and `b` reads `lib/two`.
    fn new() -> Self {
        Self::with("")
    }

    fn with(config: &str) -> Self {
        let sample = Sample::new(config);
        for path in ["a", "b", "lib/one", "lib/two"] {
            sample.write(path, "");
        }
        Self {
            sample,
            fixture: Fixture::new(),
            action: "run".into(),
        }
    }

    fn inputs(&self) -> RunInputs {
        self.sample.inputs(Sees::Everything, &[]).unwrap()
    }

    fn key(&self, target: &str) -> VerdictKey {
        let root = self.sample.root();
        let scope = VerdictScope {
            root,
            common_git_dir: &root.join(".git"),
            project_prefix: "",
        };
        let run = KeyedRun {
            action: std::slice::from_ref(&self.action),
            ..KeyedRun::default()
        };
        self.fixture.store.verdict_key(scope, target, run)
    }

    fn records(&self, target: &str, look: &Look<'_>) -> Records {
        let base = look.base(&self.key(target), &settings);
        let base = [("base", base.as_str())];
        self.fixture.store.opened(target, Place::Shared, &base)
    }

    /// Stores a run of the test files `ran`, of which those in `passed` passed, with `shared`
    /// counting for each.
    fn keep(&self, shared: Reads, ran: &[(&str, Reads)], passed: &[&str]) -> Result<(), String> {
        self.keep_from(SystemTime::now(), shared, ran, passed)
    }

    fn keep_from(
        &self,
        saved: SystemTime,
        shared: Reads,
        ran: &[(&str, Reads)],
        passed: &[&str],
    ) -> Result<(), String> {
        let inputs = self.inputs();
        let look = Look::shared(inputs.whole().unwrap());
        let records = self.records("t", &look);
        let mut gathered = Gathered::default();
        let saw = shared.places(&mut gathered, None);
        gathered.shared(GROUP, saw);
        for (file, reads) in ran {
            let ended = match (passed.contains(file), reads.always) {
                (false, _) => Ended::Failed,
                (true, Some(why)) => Ended::Every(why.into()),
                (true, None) => Ended::Passed {
                    saw: reads.places(&mut gathered, Some(file)),
                    start: None,
                    cases: Vec::new(),
                },
            };
            gathered.ended(GROUP, file, ended);
        }
        let kept = records.keep(gathered, "first", &look, &|_| true);
        kept.map_err(|why| why.0)?;
        if saved < SystemTime::now() - Duration::from_secs(60) {
            self.age(saved);
        }
        Ok(())
    }

    /// Makes every run of the record as old as `saved`.
    fn age(&self, saved: SystemTime) {
        let path = opened_path(&self.fixture.store.folder, "t");
        let mut record: Record = read(&path).unwrap();
        for run in &mut record.runs {
            run.1 = saved;
        }
        write_ordinary(&path, &serde_json::to_vec(&record).unwrap()).unwrap();
    }

    /// The test files that keep their result now, or why none does.
    fn kept(&self) -> Result<Vec<String>, String> {
        let inputs = self.inputs();
        let look = Look::shared(inputs.whole().unwrap());
        let kept = self.records("t", &look).holding(&look, GROUP);
        kept.map(|kept| kept.into_keys().collect())
    }

    /// A first green run of both test files.
    fn ran(shared: Reads, a: Reads, b: Reads) -> Self {
        let target = Self::new();
        target
            .keep(shared, &[("a", a), ("b", b)], &["a", "b"])
            .unwrap();
        assert_eq!(target.kept().unwrap(), ["a", "b"]);
        target
    }

    fn plain() -> Self {
        Self::ran(Reads::default(), reads(&["lib/one"]), reads(&["lib/two"]))
    }
}

#[test]
fn a_test_file_keeps_its_result_until_something_it_opened_changes() {
    let target = Target::plain();
    for (path, left) in [("lib/one", "b"), ("a", "b"), ("lib/two", "a")] {
        target.sample.write(path, "changed");
        assert_eq!(target.kept().unwrap(), [left], "{path}");
        target.sample.write(path, "");
        assert_eq!(target.kept().unwrap(), ["a", "b"], "{path} is as it was");
    }
    target.sample.remove("lib/one");
    assert_eq!(target.kept().unwrap(), ["b"]);
    target.sample.write("lib/one/inside", "");
    assert_eq!(target.kept().unwrap(), ["b"], "a folder took its place");
}

#[test]
fn a_new_file_counts_where_it_changes_a_lookup_or_a_list() {
    let looked = reads(&["lib/absent"]);
    let listed = Reads {
        folders: vec!["lib"],
        ..Reads::default()
    };
    let walked = Reads {
        trees: vec!["lib"],
        ..Reads::default()
    };
    let asked = Reads {
        names: vec!["./more.js"],
        ..Reads::default()
    };
    for (own, path, left) in [
        (&looked, "lib/absent", &["b"][..]),
        (&looked, "lib/other", &["a", "b"]),
        (&listed, "lib/other", &["b"]),
        (&listed, "lib/deep/other", &["b"]),
        (&listed, "other", &["a", "b"]),
        (&walked, "lib/deep/other", &["b"]),
        (&walked, "other", &["a", "b"]),
        (&asked, "far/away/more.ts", &["b"]),
        (&asked, "far/more/index.js", &["b"]),
        (&asked, "more.test.js", &["a", "b"]),
    ] {
        let target = Target::ran(Reads::default(), own.clone(), reads(&["lib/two"]));
        target.sample.write(path, "");
        assert_eq!(target.kept().unwrap(), left, "{own:?} and {path}");
        target.sample.remove(path);
        assert_eq!(target.kept().unwrap(), ["a", "b"], "{path} is gone again");
    }
    // A file in a folder that was there changes what lies below it, and not the folder's own list.
    for (own, left) in [(&listed, &["a", "b"][..]), (&walked, &["b"])] {
        let target = Target::new();
        target.sample.write("lib/deep/one", "");
        let tests = [("a", own.clone()), ("b", reads(&["lib/two"]))];
        target.keep(Reads::default(), &tests, &["a", "b"]).unwrap();
        target.sample.write("lib/deep/more", "");
        assert_eq!(target.kept().unwrap(), left, "{own:?}");
    }
}

#[test]
fn what_counts_for_every_test_file_is_named() {
    let target = Target::ran(reads(&["lib/one"]), reads(&[]), reads(&["lib/two"]));
    target.sample.write("lib/one", "changed");
    let why = target.kept().unwrap_err();
    assert_eq!(why, "`lib/one` changed, and every test depends on it");
    target.sample.write("lib/one", "");

    target.sample.write("deep/settings", "");
    let why = target.kept().unwrap_err();
    assert!(why.contains("a config file or a link changed"), "{why}");
    target.sample.remove("deep/settings");
    assert!(target.kept().is_ok());
}

#[test]
fn another_key_and_another_target_keep_nothing() {
    let mut target = Target::plain();
    let inputs = target.inputs();
    let look = Look::shared(inputs.whole().unwrap());
    let why = target.records("other", &look).holding(&look, GROUP);
    assert!(why.unwrap_err().contains("no earlier run"));
    target.action = "run --other".into();
    assert!(target.kept().unwrap_err().starts_with("the settings"));
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_elsewhere_counts_for_every_test_file() {
    let target = Target::new();
    let link = target.sample.root().join("link");
    std::os::unix::fs::symlink("lib/one", &link).unwrap();
    target
        .keep(Reads::default(), &[("a", reads(&[]))], &["a"])
        .unwrap();
    assert_eq!(target.kept().unwrap(), ["a"]);
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("lib/two", &link).unwrap();
    assert!(target.kept().is_err());
}

#[test]
fn a_later_run_keeps_what_did_not_run_and_drops_the_failed_one() {
    let target = Target::plain();
    target.sample.write("lib/one", "changed");
    let again = || [("a", reads(&["lib/one", "lib/three"]))];
    target.keep(Reads::default(), &again(), &["a"]).unwrap();
    assert_eq!(target.kept().unwrap(), ["a", "b"]);
    target.sample.write("lib/three", "");
    assert_eq!(target.kept().unwrap(), ["b"], "`a` has its new record");

    // `a` failed, so it has none, and `b` keeps its own.
    target.keep(Reads::default(), &again(), &[]).unwrap();
    assert_eq!(target.kept().unwrap(), ["b"]);
    target.sample.write("lib/two", "changed");
    assert!(target.kept().unwrap().is_empty());
    target.sample.write("lib/two", "");
    target.sample.remove("lib/three");
    assert_eq!(
        target.kept().unwrap(),
        ["b"],
        "the edit was undone, and `a` failed"
    );
}

#[test]
fn a_file_that_nothing_can_stand_for_keeps_its_test_file_out() {
    // Git ignores them, and the project says that two of them are part of no key.
    let target = Target::with("[cache]\nexclude = [\"secret\", \"hidden\"]\n");
    let ignored = "/secret\n/hidden/\n/held/\n";
    target.sample.write(".git/info/exclude", ignored);
    target.sample.write("held/one", "");
    target.sample.write("secret", "");
    target.sample.write("hidden/one", "");
    let hidden = Reads {
        folders: vec!["hidden"],
        ..Reads::default()
    };
    let always = Reads {
        always: Some("it starts `sh`"),
        ..Reads::default()
    };
    let tests = [
        ("a", reads(&["secret"])),
        ("b", reads(&["lib/two", "held/one"])),
        ("lib/one", hidden),
        ("lib/two", always),
    ];
    let all = ["a", "b", "lib/one", "lib/two"];
    target.keep(Reads::default(), &tests, &all).unwrap();
    assert_eq!(target.kept().unwrap(), ["b"]);

    // The same for what counts for each of them.
    let why = target.keep(reads(&["secret"]), &tests, &["b"]).unwrap_err();
    assert!(why.contains("`secret`"), "{why}");
    assert_eq!(target.kept().unwrap(), ["b"], "the earlier record stays");
    let inputs = target.inputs();
    let look = Look::shared(inputs.whole().unwrap());
    target.records("t", &look).forget();
    assert!(target.kept().unwrap_err().contains("no earlier run"));
}

#[test]
fn an_old_result_and_a_distrusted_target_keep_nothing() {
    let target = Target::plain();
    let month = Duration::from_secs(31 * 24 * 60 * 60);
    let tests = [("a", reads(&[])), ("b", reads(&[]))];
    let saved = SystemTime::now() - month;
    target
        .keep_from(saved, Reads::default(), &tests, &["a", "b"])
        .unwrap();
    assert!(target.kept().unwrap().is_empty());

    let target = Target::plain();
    super::super::verdict::purge(&target.fixture.store.folder, "other").unwrap();
    assert!(target.kept().is_ok());
    super::super::verdict::purge(&target.fixture.store.folder, "t").unwrap();
    assert!(target.kept().unwrap_err().contains("no earlier run"));
}

#[test]
fn what_the_tool_read_for_a_test_that_kept_its_result_still_counts() {
    let target = Target::ran(reads(&["lib/one"]), reads(&[]), reads(&["lib/two"]));
    // Only `a` ran, so the tool did not read again what it read for `b`.
    let only_a = [("a", reads(&[]))];
    target.keep(Reads::default(), &only_a, &["a"]).unwrap();
    target.sample.write("lib/one", "changed");
    assert!(target.kept().unwrap_err().contains("`lib/one` changed"));
    target.sample.write("lib/one", "");
    let both = [("a", reads(&[])), ("b", reads(&["lib/two"]))];
    target.keep(Reads::default(), &both, &["a", "b"]).unwrap();
    target.sample.write("lib/one", "changed");
    assert_eq!(
        target.kept().unwrap(),
        ["a", "b"],
        "each test ran without it"
    );
}
