//! What each call lets through and what it refuses.

mod aged;
mod blocks;
mod disabled;
mod files_of_an_older_version;
mod marks;
mod numbers;
#[cfg(unix)]
mod withdrawn;

use super::super::tests::{Fixture, attempt, counts};
use super::super::{KeyedRun, VerdictScope, read, sealed};
use super::*;
use crate::input::{InputKind, declared_input};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

/// One verdict target over a single declared file, with a report that stays unchanged.
struct Verdict {
    fixture: Fixture,
    root: PathBuf,
    report: InputStamp,
}

impl Verdict {
    fn new() -> Self {
        let fixture = Fixture::new();
        let root = fastgate_base::path::canonical(fixture.root.path()).unwrap();
        let report = root.join("report.xml");
        fs::write(&report, "<testsuites/>").unwrap();
        let report = declared_input(&root, report, InputKind::NativeContent).unwrap();
        Self {
            fixture,
            root,
            report,
        }
    }

    /// Write each named file and stamp it relative to the root, as a collected inventory is.
    fn inputs(&self, names: &[&str], text: &str) -> Vec<InputStamp> {
        names
            .iter()
            .map(|name| {
                let path = self.root.join(name);
                fs::write(&path, text).unwrap();
                declared_input(&self.root, path, InputKind::Content)
                    .unwrap()
                    .relative_to(&self.root)
            })
            .collect()
    }

    fn key(&self, inputs: &[InputStamp]) -> VerdictKey {
        self.target_key("t", &[], inputs)
    }

    fn target_key(
        &self,
        target: &str,
        action: &[std::ffi::OsString],
        inputs: &[InputStamp],
    ) -> VerdictKey {
        let git = self.root.join(".git");
        let scope = VerdictScope {
            root: &self.root,
            common_git_dir: &git,
            project_prefix: "",
        };
        let run = KeyedRun {
            action,
            inputs,
            ..Default::default()
        };
        self.fixture.store.verdict_key(scope, target, run)
    }

    /// The lookup's decision even when it binds no attempt, as for a disabled target.
    fn decision(&self, key: &VerdictKey) -> Lookup<VerdictPass> {
        self.look_up(key, 0).decision()
    }

    /// Sample the saved pass for `key`, which must exist and verify.
    fn sample(&self, key: &VerdictKey, origin: &str) -> Attempt {
        let (attempt, sampled) = self.look_up(key, 10_000).into_attempt().unwrap();
        assert!(matches!(sampled, Lookup::Sample(pass) if pass.origin == origin));
        attempt
    }

    /// Two wrong passes turn the target's reuse off.
    fn disable(&self) {
        for _ in 0..2 {
            let why = disagreed("the sampled run disagreed");
            self.fixture.store.take_back("t", why).unwrap();
        }
    }

    /// A disabled target refuses reuse and refuses to publish a pass from its last attempt.
    fn assert_disabled(&self, key: &VerdictKey, last: &Attempt) {
        assert!(matches!(self.decision(key), Lookup::Disabled));
        assert!(
            self.look_up(key, 0).into_attempt().is_err(),
            "a disabled target bound an attempt"
        );
        assert!(!self.enabled(last, key));
        assert_eq!(self.remember(last, key, "after-disable"), Err(reuse_off()));
        assert!(!self.fixture.store.entry(&key.selector).exists());
    }

    /// Whether the target of `attempt`, which has no mark for `key`, still keeps passes.
    fn enabled(&self, attempt: &Attempt, key: &VerdictKey) -> bool {
        self.passes("a look")
            .may_store(attempt, keys(key, key))
            .is_ok()
    }

    /// Stores a pass of a target that has no mark.
    fn remember(&self, attempt: &Attempt, key: &VerdictKey, origin: &str) -> Result<(), NotStored> {
        self.store(attempt, keys(key, key), origin)
    }

    fn store(&self, attempt: &Attempt, keys: PassKeys<'_>, run: &str) -> Result<(), NotStored> {
        let artifacts = vec![self.report.clone()];
        let passes = self.passes(run);
        passes.store(attempt, keys, self.pass(run), artifacts)
    }

    /// Stores a pass as a writer does that was held after it asked for the marks.
    fn store_late(&self, key: &VerdictKey, run: &str) {
        let (passes, attempt) = (self.passes(run), self.attempt(key));
        let artifacts = vec![self.report.clone()];
        let receipt = passes.receipt_of(&attempt, key, self.pass(run), artifacts);
        let path = self.fixture.store.entry(&key.selector);
        record::publish(&path, receipt.unwrap()).unwrap();
    }

    /// The mark of the red end of `run`, as the file has it, for a test that holds the store itself.
    fn red_by_hand(&self, failed: &VerdictKey, run: &str) {
        let mark = format!("{} failed", failed.selector);
        let mark = self.fixture.store.entry(&mark);
        fs::write(mark, sealed::seal(format!("\"{run}-1-1-red\"").as_bytes())).unwrap();
    }

    fn pass(&self, origin: &str) -> VerdictPass {
        let cases = self.fixture.store.verdict_cases(["case"]);
        VerdictPass::new(origin, counts(), cases)
    }

    fn attempt(&self, key: &VerdictKey) -> Attempt {
        attempt(&self.fixture.store, &self.root, key)
    }

    fn passes<'a>(&'a self, run: &'a str) -> Passes<'a> {
        self.fixture.store.passes(&self.root, run)
    }

    fn look_up(&self, key: &VerdictKey, rate: u16) -> BoundLookup<VerdictPass> {
        self.passes("a look")
            .look_up(key, Within::Project, &Stamps::default(), SampleRate(rate))
    }

    fn lookup(&self, key: &VerdictKey, rate: u16) -> Lookup<VerdictPass> {
        self.look_up(key, rate).into_attempt().unwrap().1
    }

    /// The key that a look at the files of `failed` makes now.
    fn look(&self, failed: &VerdictKey) -> VerdictKey {
        let mut key = failed.clone();
        self.passes("a look").since_failure([&mut key], failed);
        key
    }

    /// The steps of [`Passes::look_up`], with `during` run after the record was read and checked.
    fn lookup_while_checking(&self, key: &VerdictKey, during: impl FnOnce()) -> Lookup {
        let saved = self.fixture.store.receipt(&key.selector);
        let candidate = lookup::verified_receipt(saved, &self.root, &Stamps::default());
        during();
        self.fixture
            .store
            .bind_lookup("t", candidate, |row| Lookup::Hit(row.run_id))
            .decision()
    }
}

/// What a run says that found a pass wrong.
fn disagreed(text: &str) -> Why<'_> {
    Why::Disagreed { text, run: "check" }
}

/// A pass lies under a key that holds the marks of its moment, and they are asked of `failed`.
fn keys<'k>(pass: &'k VerdictKey, failed: &'k VerdictKey) -> PassKeys<'k> {
    PassKeys { pass, failed }
}

/// Whatever ends the pass of a run after its look, the store refuses it by itself, however the
/// caller came there.
#[test]
fn a_pass_that_a_mark_ended_is_neither_stored_nor_accepted() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let red_here = || v.passes("run").fail(&failed, None).unwrap();
    let red = || v.passes("another").fail(&failed, None).unwrap();
    let started = || {
        v.passes("another")
            .start([], &failed, Within::Checkout)
            .unwrap()
    };
    let shared = || {
        v.passes("another")
            .start([], &failed, Within::Project)
            .unwrap()
    };
    let all = || assert!(store.end_all("t", "another").is_ok());
    let ends: [(&str, &dyn Fn(), NotStored); 5] = [
        ("red in the same run", &red_here, NotStored::RedHere),
        ("red in another run", &red, NotStored::Ended),
        ("a start in this checkout", &started, NotStored::Ended),
        ("a start in any checkout", &shared, NotStored::Ended),
        ("an end of all passes", &all, NotStored::Ended),
    ];
    for (what, end, why) in ends {
        // The start of a later run stands in the place of the failure from the round before.
        v.passes("before")
            .start([], &failed, Within::Project)
            .unwrap();
        let key = v.look(&failed);
        let of = keys(&key, &failed);
        let attempt = v.attempt(&key);
        let passes = v.passes("run");
        assert_eq!(passes.may_store(&attempt, of), Ok(()), "{what}");
        assert_eq!(v.store(&attempt, of, "run"), Ok(()), "{what}");
        let accept = || passes.accept(&v.attempt(&key), of, Within::Project, &Stamps::default());
        assert_eq!(accept(), Ok(Vec::new()), "{what}");

        end();
        assert_eq!(passes.may_store(&attempt, of), Err(why.clone()), "{what}");
        let path = store.entry(&key.selector);
        let _ = fs::remove_file(&path);
        assert_eq!(v.store(&attempt, of, "run"), Err(why), "{what}");
        assert!(!path.exists(), "{what}");
        v.store_late(&key, "run");
        let ended = "a failure ended the pass during lookup";
        assert_eq!(accept(), Err(ended.into()), "{what}");
        let next = v.lookup(&v.look(&failed), 0);
        assert!(matches!(next, Lookup::Miss(_)), "{what}");
    }
}

/// A plan, and a build folder that decides, both ask for what this checkout made.
#[test]
fn a_look_within_the_checkout_finds_and_takes_no_pass_of_another_one() {
    let v = Verdict::new();
    let key = v.key(&v.inputs(&["input"], "same"));
    v.remember(&v.attempt(&key), &key, "here").unwrap();
    let attempt = v.attempt(&key);
    let elsewhere = tempfile::tempdir().unwrap();
    let report = |root: &Path| root.join("report.xml");
    fs::copy(report(&v.root), report(elsewhere.path())).unwrap();
    for (root, made, found) in [
        (v.root.as_path(), Within::Checkout, true),
        (v.root.as_path(), Within::Project, true),
        (elsewhere.path(), Within::Checkout, false),
        (elsewhere.path(), Within::Project, true),
    ] {
        let passes = v.fixture.store.passes(root, "a look");
        let stamps = Stamps::default();
        let look = passes.look_up(&key, made, &stamps, SampleRate(0));
        assert_eq!(look.saved().is_some(), found, "{root:?} {made:?}");
        assert_eq!(matches!(look.decision(), Lookup::Hit(_)), found);
        let taken = passes.accept(&attempt, keys(&key, &key), made, &stamps);
        assert_eq!(taken.is_ok(), found, "{root:?} {made:?}");
    }
}

/// A start, a red end and the clean-up hold the store for a moment. Whoever reads or notes a pass
/// meanwhile waits for them, because a refusal would cost the target its pass.
#[test]
fn a_hold_of_the_store_delays_a_lookup_and_refuses_nothing() {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let v = Verdict::new();
    let store = &v.fixture.store;
    let key = v.key(&v.inputs(&["input"], "same"));
    let bound = v.attempt(&key);
    v.remember(&bound, &key, "a").unwrap();
    let hit = || matches!(v.decision(&key), Lookup::Hit(_));
    let confirms = || v.enabled(&bound, &key);
    let warns = || store.claim_input_warning(&v.root);
    let asks: [(&str, &(dyn Fn() -> bool + Sync)); 3] = [
        ("a lookup", &hit),
        ("its confirmation", &confirms),
        ("a warning", &warns),
    ];
    std::thread::scope(|scope| {
        let (done, answers) = channel();
        with_ordinary(&store.disabled("t"), LockMode::Exclusive, |_| {
            for (what, ask) in asks {
                let done = done.clone();
                scope.spawn(move || done.send((what, ask())));
            }
            let early = answers.recv_timeout(Duration::from_millis(200));
            assert_eq!(early, Err(RecvTimeoutError::Timeout));
        })
        .unwrap();
        for _ in asks {
            let (what, kept) = answers.recv().unwrap();
            assert!(kept, "{what}");
        }
    });
}

/// A person who reads why a target ran can act on it, so a store that cannot be asked is not
/// called one whose reuse is off.
#[test]
fn a_refused_lookup_says_whether_reuse_is_off_or_the_store_cannot_be_read() {
    let v = Verdict::new();
    let key = v.key(&v.inputs(&["input"], "same"));
    let why = || {
        let found = v.look_up(&key, 0);
        found.into_attempt().err().expect("no attempt")
    };
    v.disable();
    assert_eq!(why(), lookup::REUSE_OFF);
    let folder = v.fixture.store.folder();
    fs::rename(folder, folder.with_file_name("elsewhere")).unwrap();
    let why = why();
    assert!(
        why.starts_with("the store of passes could not be read: "),
        "{why}"
    );
}

/// The names are the ones every stored record has, so an older build's pass still reads.
#[test]
fn a_record_is_reused_only_with_the_fields_every_pass_has() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let bound = v.attempt(&key);
    v.remember(&bound, &key, "first").unwrap();
    let entry = v.fixture.store.entry(&key.selector);
    let written: serde_json::Value = read(&entry).hint().unwrap();
    let digest = |stamp: &InputStamp| serde_json::json!(stamp.digest());
    let saved = serde_json::json!({
        "selector": key.selector,
        "run_id": "first",
        "saved": written["saved"],
        "artifacts": [{"path": "report.xml", "kind": "native-content", "digest": digest(&v.report)}],
        "counts": {"passed": 1, "skipped": 0},
        "checkout": written["checkout"],
        "verdict": {"target": "t", "cases": v.fixture.store.verdict_cases(["case"]).exact},
    });
    assert_eq!(written, saved);

    let decide = |record: &serde_json::Value| {
        fs::write(&entry, sealed::seal(&serde_json::to_vec(record).unwrap())).unwrap();
        v.lookup(&key, 0)
    };
    assert!(matches!(decide(&saved), Lookup::Hit(pass) if pass.origin == "first"));
    let mut reset = saved.clone();
    reset["reset"] = serde_json::json!([49, 50]);
    let without = |field: &str| {
        let mut record = saved.clone();
        record.as_object_mut().unwrap().remove(field);
        record
    };
    for record in [reset, without("verdict"), without("counts")] {
        let Lookup::Miss(why) = decide(&record) else {
            panic!("{record} was reused");
        };
        assert_eq!(
            why,
            "no previous pass for this command, tools and environment"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn lookup_during_prune_uses_the_whole_open_receipt_or_misses() {
    use crate::maintenance::{Policy, prune};
    use std::sync::mpsc::sync_channel;

    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    v.remember(&v.attempt(&key), &key, "verified-pass").unwrap();

    std::thread::scope(|thread| {
        let (opened, wait) = sync_channel(0);
        let (resume, pruned) = sync_channel(0);
        let (v, key) = (&v, &key);
        let lookup = thread.spawn(move || {
            v.lookup_while_checking(key, move || {
                opened.send(()).unwrap();
                pruned.recv().unwrap();
            })
        });
        wait.recv().unwrap();
        let policy = Policy {
            max_pass_bytes: 0,
            max_trace_bytes: 0,
        };
        let removed = prune(&v.fixture.home, Some(&v.fixture.project), policy, true).unwrap();
        assert_eq!(removed[v.fixture.project.as_str()].passes, 1);
        resume.send(()).unwrap();
        assert!(matches!(lookup.join().unwrap(), Lookup::Hit(id) if id == "verified-pass"));
    });
    assert!(matches!(v.lookup(&key, 0), Lookup::Miss(_)));
}

#[test]
fn a_replacement_counts_only_its_growth_and_a_purge_subtracts_the_receipt() {
    use crate::maintenance::trim_passes;
    use fastgate_base::fs::size;
    let v = Verdict::new();
    let store = &v.fixture.store;
    let key = v.key(&v.inputs(&["input"], "same"));
    let counter = store.folder().join(".passes");
    let check = || {
        trim_passes(&v.fixture.home, &v.fixture.project, u64::MAX).unwrap();
        let actual: u64 = fs::read_dir(store.folder())
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.file_name().to_string_lossy().starts_with("pass-"))
            .map(|entry| entry.metadata().unwrap().len())
            .sum();
        assert_eq!(size::read(&counter), Some(actual));
    };
    check();
    for origin in ["original", "a longer replacement", "short"] {
        v.remember(&v.attempt(&key), &key, origin).unwrap();
        check();
    }
    v.passes("failed").fail(&key, None).unwrap();
    check();
    store.take_back("t", Why::Moved).unwrap();
    check();
    #[cfg(target_os = "linux")]
    {
        use crate::maintenance::{Policy, prune};
        let policy = Policy {
            max_pass_bytes: 0,
            max_trace_bytes: u64::MAX,
        };
        let pruned = prune(&v.fixture.home, Some(&v.fixture.project), policy, true).unwrap();
        assert_eq!(pruned[v.fixture.project.as_str()].passes, 1);
        check();
    }
}

/// The passes are read before the lock is taken, so one that another run stored meanwhile is read
/// under it.
#[test]
fn a_purge_deletes_the_passes_that_came_after_its_first_look() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let inputs = v.inputs(&["input"], "same");
    let keep = |target: &str, action: &str| {
        let key = v.target_key(target, &[action.into()], &inputs);
        v.remember(&v.attempt(&key), &key, "a").unwrap();
        store.entry(&key.selector)
    };
    let (gone, other) = (keep("t", "one"), keep("u", "one"));
    let known = record::owned(store.folder(), "t", &Default::default()).unwrap();
    assert_eq!(known.len(), 2);
    let later = [keep("t", "two"), keep("u", "two")];
    record::purge(store.folder(), "t", &known).unwrap();
    assert!(!gone.exists() && !later[0].exists());
    assert!(other.exists() && later[1].exists());
}

/// Bytes that a power cut left are no pass, and the next run stores a new one over them.
#[test]
fn a_pass_a_power_cut_tore_is_no_pass() {
    let v = Verdict::new();
    let key = v.key(&v.inputs(&["input"], "same"));
    let remember = || v.remember(&v.attempt(&key), &key, "first").unwrap();
    let hit = || matches!(v.lookup(&key, 0), Lookup::Hit(_));
    remember();
    assert!(hit());
    let path = v.fixture.store.entry(&key.selector);
    let whole = fs::read(&path).unwrap();
    let mut other_run = whole.clone();
    let at = other_run
        .windows(5)
        .position(|w| w == b"first")
        .expect("the origin");
    other_run[at..at + 5].copy_from_slice(b"other");
    for torn in [
        &whole[..0],
        &whole[..whole.len() / 2],
        &whole[sealed::HEAD..],
        &vec![0; whole.len()],
        &other_run,
    ] {
        fs::write(&path, torn).unwrap();
        assert!(!hit(), "{} bytes", torn.len());
    }
    remember();
    assert!(hit());
}
