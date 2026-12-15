use super::*;
use crate::declared::tests::whole::Checkout as Sample;
use crate::declared::{RunInputs, Sees};
use crate::ordinary::tests::Fixture;
use crate::ordinary::{KeyedRun, VerdictScope};
use std::ffi::OsString;
use std::time::Duration;

/// A checkout with a target whose test files are `a`, `b` and so on, and the store of its records.
struct Target {
    sample: Sample,
    fixture: Fixture,
    /// Part of the target's key, which is no file.
    action: OsString,
}

fn strings(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn reads(files: &[&str]) -> Opened {
    Opened {
        files: strings(files),
        ..Opened::default()
    }
}

fn recorded(shared: Opened, tests: &[(&str, Opened)]) -> Recorded {
    let tests = tests.iter().cloned();
    Recorded {
        v: 1,
        why: None,
        shared,
        tests: tests.map(|(file, own)| (file.to_owned(), own)).collect(),
    }
}

/// The names that configure the target's tools.
fn settings(name: &str) -> bool {
    name == "settings"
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

    /// Stores a run that `passed` some of the recorded test files and kept `kept`.
    fn keep(&self, recorded: Recorded, passed: &[&str], kept: &[&str]) -> Result<(), String> {
        let saved = SystemTime::now();
        self.keep_from(saved, recorded, passed, kept)
    }

    fn keep_from(
        &self,
        saved: SystemTime,
        recorded: Recorded,
        passed: &[&str],
        kept: &[&str],
    ) -> Result<(), String> {
        let result = PassedFile {
            origin: "first".into(),
            saved,
            cases: Vec::new(),
        };
        let passed = passed.iter().map(|file| ((*file).into(), result.clone()));
        let proved = Proved {
            recorded,
            passed: passed.collect(),
            kept: &strings(kept),
            configures: &settings,
        };
        let inputs = self.inputs();
        let store = &self.fixture.store;
        let stored = store.keep_files("t", &self.key("t"), inputs.whole().unwrap(), proved);
        stored.map_err(|why| why.0)
    }

    /// The test files that keep their result now, or why none does.
    fn kept(&self) -> Result<Vec<String>, String> {
        let inputs = self.inputs();
        let store = &self.fixture.store;
        let kept = store.kept_files("t", &self.key("t"), inputs.whole().unwrap(), &settings);
        kept.map(|kept| kept.into_keys().collect())
    }

    /// A first green run of both test files.
    fn ran(shared: Opened, a: Opened, b: Opened) -> Self {
        let target = Self::new();
        target
            .keep(recorded(shared, &[("a", a), ("b", b)]), &["a", "b"], &[])
            .unwrap();
        assert_eq!(target.kept().unwrap(), ["a", "b"]);
        target
    }

    fn plain() -> Self {
        Self::ran(Opened::default(), reads(&["lib/one"]), reads(&["lib/two"]))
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
    let listed = Opened {
        folders: strings(&["lib"]),
        ..Opened::default()
    };
    let walked = Opened {
        trees: strings(&["lib"]),
        ..Opened::default()
    };
    let asked = Opened {
        names: strings(&["./more.js"]),
        ..Opened::default()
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
        let target = Target::ran(Opened::default(), own.clone(), reads(&["lib/two"]));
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
        target
            .keep(recorded(Opened::default(), &tests), &["a", "b"], &[])
            .unwrap();
        target.sample.write("lib/deep/more", "");
        assert_eq!(target.kept().unwrap(), left, "{own:?}");
    }
}

#[test]
fn what_counts_for_every_test_file_is_named() {
    let target = Target::ran(reads(&["lib/one"]), reads(&[]), reads(&["lib/two"]));
    target.sample.write("lib/one", "changed");
    let why = target.kept().unwrap_err();
    assert_eq!(why, "`lib/one` changed, and every test file depends on it");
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
    let (store, whole) = (&target.fixture.store, inputs.whole().unwrap());
    let why = store.kept_files("other", &target.key("other"), whole, &settings);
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
    let tests = recorded(Opened::default(), &[("a", reads(&[]))]);
    target.keep(tests, &["a"], &[]).unwrap();
    assert_eq!(target.kept().unwrap(), ["a"]);
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("lib/two", &link).unwrap();
    assert!(target.kept().is_err());
}

#[test]
fn a_later_run_takes_over_the_kept_files_and_drops_the_failed_one() {
    let target = Target::plain();
    target.sample.write("lib/one", "changed");
    let again = || {
        recorded(
            Opened::default(),
            &[("a", reads(&["lib/one", "lib/three"]))],
        )
    };
    target.keep(again(), &["a"], &["b"]).unwrap();
    assert_eq!(target.kept().unwrap(), ["a", "b"]);
    target.sample.write("lib/three", "");
    assert_eq!(target.kept().unwrap(), ["b"], "`a` has its new record");

    // `a` failed, so it has none, and `b` keeps its own.
    target.keep(again(), &[], &["b"]).unwrap();
    assert_eq!(target.kept().unwrap(), ["b"]);
    target.sample.write("lib/two", "changed");
    assert!(target.kept().unwrap().is_empty());
}

#[test]
fn kept_files_need_the_record_that_kept_them() {
    let target = Target::plain();
    target.sample.write("settings", "");
    let tests = || recorded(Opened::default(), &[("a", reads(&[]))]);
    let why = target.keep(tests(), &["a"], &["b"]).unwrap_err();
    assert!(why.contains("another run replaced the record"), "{why}");
    target.sample.remove("settings");
    // What `b` opened changed after it was kept.
    target.sample.write("lib/two", "changed");
    target.keep(tests(), &["a"], &["b"]).unwrap();
    assert_eq!(target.kept().unwrap(), ["a"]);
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
    let hidden = Opened {
        folders: strings(&["hidden"]),
        ..Opened::default()
    };
    let always = Opened {
        always: strings(&["it starts `sh`"]),
        ..Opened::default()
    };
    let tests = [
        ("a", reads(&["secret"])),
        ("b", reads(&["lib/two", "held/one"])),
        ("lib/one", hidden),
        ("lib/two", always.clone()),
    ];
    let all = recorded(Opened::default(), &tests);
    assert_eq!(all.always(), 1);
    target
        .keep(all, &["a", "b", "lib/one", "lib/two"], &[])
        .unwrap();
    assert_eq!(target.kept().unwrap(), ["b"]);

    // The same for what counts for each of them, and then the earlier record is of no use.
    let shared = recorded(reads(&["secret"]), &tests);
    assert!(
        target
            .keep(shared, &["b"], &[])
            .unwrap_err()
            .contains("`secret`")
    );
    let why = target
        .keep(recorded(always, &tests), &["b"], &[])
        .unwrap_err();
    assert!(why.contains("it starts `sh`"), "{why}");
    assert!(target.kept().unwrap_err().contains("no earlier run"));
}

#[test]
fn an_old_result_and_a_distrusted_target_keep_nothing() {
    let target = Target::plain();
    let month = Duration::from_secs(31 * 24 * 60 * 60);
    let tests = recorded(Opened::default(), &[("a", reads(&[])), ("b", reads(&[]))]);
    let saved = SystemTime::now() - month;
    target.keep_from(saved, tests, &["a", "b"], &[]).unwrap();
    assert!(target.kept().unwrap().is_empty());

    let target = Target::plain();
    super::super::verdict::purge(&target.fixture.store.folder, "other").unwrap();
    assert!(target.kept().is_ok());
    super::super::verdict::purge(&target.fixture.store.folder, "t").unwrap();
    assert!(target.kept().unwrap_err().contains("no earlier run"));
}

#[test]
fn a_record_of_another_shape_is_refused() {
    let parse = |text: &str| Recorded::parse(text).map(|_| ());
    assert_eq!(
        parse(r#"{"v":1,"why":null,"shared":{},"tests":{}}"#),
        Ok(())
    );
    for text in [
        "",
        r#"{"v":2,"why":null,"shared":{},"tests":{}}"#,
        r#"{"v":1,"why":null,"shared":{},"tests":{},"more":1}"#,
        r#"{"v":1,"why":null,"tests":{}}"#,
    ] {
        assert!(parse(text).is_err(), "{text}");
    }
}
