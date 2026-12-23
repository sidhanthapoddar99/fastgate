//! A sampled disagreement's marker refuses every later lookup, pass and sample of its target.

use super::*;
use crate::declared::Stamps;
use crate::maintenance::{LockMode, with_ordinary};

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
        self.fixture
            .store
            .lookup_verdict(&self.root, "t", key, &Stamps::default(), SampleRate(0))
            .decision()
    }

    /// Sample the saved pass for `key`, which must exist and verify.
    fn sample(&self, key: &VerdictKey, origin: &str) -> Attempt {
        let (attempt, sampled) = self
            .fixture
            .store
            .lookup_verdict(&self.root, "t", key, &Stamps::default(), SampleRate(10_000))
            .into_attempt()
            .unwrap();
        assert!(matches!(sampled, Lookup::Sample(pass) if pass.origin == origin));
        attempt
    }

    /// Two wrong passes turn the target's reuse off.
    fn disable(&self, attempt: &Attempt) {
        for _ in 0..2 {
            let store = &self.fixture.store;
            store
                .distrust_verdict(attempt, "the sampled run disagreed")
                .unwrap();
        }
    }

    /// A disabled target refuses reuse and refuses to publish a pass from its last attempt.
    fn assert_disabled(&self, key: &VerdictKey, last: &Attempt) {
        assert!(matches!(self.decision(key), Lookup::Disabled));
        assert!(
            self.fixture
                .store
                .lookup_verdict(&self.root, "t", key, &Stamps::default(), SampleRate(0))
                .into_attempt()
                .is_err(),
            "a disabled target bound an attempt"
        );
        assert!(!self.fixture.store.confirm_verdict(last));
        assert_eq!(
            self.remember(last, key, "after-disable"),
            Err(Unkeyable::new(
                "the target's results cache is disabled".into()
            )),
        );
        assert!(!self.fixture.store.entry(&key.selector).exists());
    }

    fn remember(&self, attempt: &Attempt, key: &VerdictKey, origin: &str) -> Result<(), Unkeyable> {
        self.fixture.store.remember_verdict(
            &self.root,
            attempt,
            key,
            VerdictPass {
                origin: origin.into(),
                counts: counts(),
                cases: self.fixture.store.verdict_cases(["case"]),
            },
            vec![self.report.clone()],
        )
    }

    fn lookup(&self, key: &VerdictKey, rate: u16) -> Lookup<VerdictPass> {
        self.fixture
            .store
            .lookup_verdict(&self.root, "t", key, &Stamps::default(), SampleRate(rate))
            .into_attempt()
            .unwrap()
            .1
    }

    /// The steps of `lookup_verdict`, with `during` run after the record was read and checked.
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

#[test]
fn sampled_disagreement_disables_the_target_across_recipes() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let other = v.target_key("t", &["another recipe".into()], &inputs);
    for key in [&key, &other] {
        v.remember(&attempt(&v.fixture.store, &v.root, "t", key), key, "first")
            .unwrap();
    }
    let beside = v.target_key("beside", &[], &inputs);
    let bound = attempt(&v.fixture.store, &v.root, "beside", &beside);
    v.remember(&bound, &beside, "first").unwrap();
    let sampled = v.sample(&key, "first");
    assert!(v.fixture.store.confirm_verdict(&sampled));

    v.disable(&sampled);

    assert!(v.fixture.store.disabled("t").exists());
    v.assert_disabled(&key, &sampled);
    v.assert_disabled(&other, &sampled);
    assert!(v.fixture.store.confirm_verdict(&bound));
    assert!(v.fixture.store.entry(&beside.selector).exists());
}

#[test]
fn a_disable_refuses_an_in_flight_pass() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let other = v.target_key("t", &["another recipe".into()], &inputs);
    let in_flight = attempt(&v.fixture.store, &v.root, "t", &key);
    v.remember(
        &attempt(&v.fixture.store, &v.root, "t", &other),
        &other,
        "sampled",
    )
    .unwrap();
    let sampled = v.sample(&other, "sampled");

    v.disable(&sampled);

    assert!(!v.fixture.store.confirm_verdict(&in_flight));
    assert_eq!(
        v.remember(&in_flight, &key, "in-flight"),
        Err(Unkeyable::new(
            "the target's results cache is disabled".into()
        )),
    );
    assert!(!v.fixture.store.entry(&key.selector).exists());
    assert!(matches!(v.decision(&key), Lookup::Disabled));
}

/// One red run can be a flaky test, so the first one costs the target only the passes it has.
#[test]
fn the_first_wrong_pass_deletes_them_all_and_the_second_turns_reuse_off_for_a_month() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let bound = attempt(&v.fixture.store, &v.root, "t", &key);
    let distrust = |why: &str| v.fixture.store.distrust_verdict(&bound, why);
    let keep = || v.remember(&bound, &key, "kept");

    keep().unwrap();
    assert_eq!(distrust("first"), Ok(Distrust::Dropped));
    assert!(matches!(v.decision(&key), Lookup::Miss(_)));
    keep().unwrap();
    assert!(matches!(v.decision(&key), Lookup::Hit(_)));

    // Passes whose files moved go too, and that says nothing against them.
    assert!(!v.fixture.store.files_move("t"));
    v.fixture.store.forget_verdicts("t").unwrap();
    assert!(v.fixture.store.files_move("t"));
    assert!(matches!(v.decision(&key), Lookup::Miss(_)));

    // A first time that is long ago is forgotten.
    let old = |path: PathBuf| {
        let month = std::time::Duration::from_secs(31 * 86_400);
        let file = fs::File::open(path).unwrap();
        file.set_modified(std::time::SystemTime::now() - month)
            .unwrap();
    };
    let disabled = v.fixture.store.disabled("t");
    let name = disabled.file_name().unwrap().to_str().unwrap();
    old(disabled.with_file_name(name.replace("disabled-", "doubted-")));
    assert_eq!(distrust("another first"), Ok(Distrust::Dropped));

    assert_eq!(distrust("second"), Ok(Distrust::Off));
    let marker: serde_json::Value = serde_json::from_slice(&fs::read(&disabled).unwrap()).unwrap();
    assert_eq!(
        marker,
        serde_json::json!({ "name": "t", "reason": "second" })
    );
    v.assert_disabled(&key, &bound);

    old(disabled);
    keep().unwrap();
    assert!(matches!(v.decision(&key), Lookup::Hit(_)));
}

#[test]
fn a_disable_while_inputs_are_checked_refuses_the_receipt() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    v.remember(
        &attempt(&v.fixture.store, &v.root, "t", &key),
        &key,
        "first",
    )
    .unwrap();
    let sampled = v.sample(&key, "first");

    let raced = v.lookup_while_checking(&key, || {
        v.disable(&sampled);
    });

    assert!(matches!(raced, Lookup::Disabled));
    v.assert_disabled(&key, &sampled);
}

/// The names are the ones every stored record has, so an older build's pass still reads.
#[test]
fn a_record_is_reused_only_with_the_fields_every_pass_has() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let bound = attempt(&v.fixture.store, &v.root, "t", &key);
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
        "verdict": {"target": "t", "cases": v.fixture.store.verdict_cases(["case"])},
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
    v.remember(
        &attempt(&v.fixture.store, &v.root, "t", &key),
        &key,
        "verified-pass",
    )
    .unwrap();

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
        v.remember(&attempt(store, &v.root, "t", &key), &key, origin)
            .unwrap();
        check();
    }
    store.remember_failure(&key, "failed");
    check();
    store.forget_verdicts("t").unwrap();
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

/// The pass stands between two marks of one run, and the marks of another run between them ended it.
#[test]
fn no_later_mark_brings_back_a_pass_that_an_earlier_one_ended() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let of = (&failed, v.root.as_path());
    let fail = |id: &str| store.remember_failure(&failed, id);
    let start = |id: &str| store.remember_start([], of, id);
    for mark in [&fail as &dyn Fn(&str), &start] {
        let look = || {
            let mut key = failed.clone();
            store.since_failure([&mut key], &failed, &v.root);
            assert!(store.same_failure(&key, &failed, &v.root));
            key
        };
        mark("a");
        let stored = look();
        v.remember(&attempt(store, &v.root, "t", &stored), &stored, "a")
            .unwrap();
        assert!(matches!(v.lookup(&look(), 0), Lookup::Hit(_)));
        for id in ["c", "a"] {
            mark(id);
            assert!(matches!(v.lookup(&look(), 0), Lookup::Miss(_)), "{id}");
            assert!(!store.same_failure(&stored, &failed, &v.root), "{id}");
        }
    }
}

/// A run keeps the pass of its own start alone, and not when the target failed since its look.
#[test]
fn a_start_moves_the_key_of_its_own_run_and_forgets_no_failure() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let of = (&failed, v.root.as_path());
    let same = |key: &VerdictKey| store.same_failure(key, &failed, &v.root);
    store.remember_failure(&failed, "red");
    let mut key = failed.clone();
    store.since_failure([&mut key], &failed, &v.root);
    for run in ["one", "two"] {
        store.remember_start([&mut key], of, run);
        assert!(same(&key), "{run}: {}", key.selector);
    }
    let elsewhere = v.root.join("another checkout");
    store.remember_start([], (&failed, &elsewhere), "three");
    assert!(same(&key), "a start in another checkout");
    store.remember_failure(&failed, "red again");
    store.remember_start([&mut key], of, "four");
    assert!(!same(&key), "a failure from before the start");
}

/// Nobody knows which files the failure was over, so it reaches the pass of a run under way too. It
/// does not say that the target's files move.
#[test]
fn an_end_of_all_passes_reaches_a_pass_that_is_stored_after_it() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let look = || {
        let mut key = failed.clone();
        store.since_failure([&mut key], &failed, &v.root);
        key
    };
    let under_way = look();
    let store_pass = |key: &VerdictKey| {
        v.remember(&attempt(store, &v.root, "t", key), key, "a")
            .unwrap();
    };
    store_pass(&under_way);
    store.end_verdicts("t", "red").unwrap();
    assert!(!store.files_move("t"));
    assert!(!store.same_failure(&under_way, &failed, &v.root));
    store_pass(&under_way);
    let key = look();
    assert!(matches!(v.lookup(&key, 0), Lookup::Miss(_)));
    assert!(store.same_failure(&key, &failed, &v.root));
    store_pass(&key);
    assert!(matches!(v.lookup(&look(), 0), Lookup::Hit(_)));
    // The marks of a later failure and start stand behind it, and each keeps it.
    store.remember_failure(&failed, "red");
    let mut later = look();
    assert!(!store.knows_marks(&key, &later));
    assert!(store.knows_marks(&later, &key));
    store.remember_shared_start([&mut later], &failed, "start");
    assert!(store.same_failure(&later, &failed, &v.root));
}

/// Two targets of a run have one part, each in a worker of its own, and an older pass matched for
/// both. The second worker starts the part after it was red in the first.
#[test]
fn a_start_keeps_the_failure_of_its_own_run() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let mut second = failed.clone();
    store.since_failure([&mut second], &failed, &v.root);
    store.remember_shared_start([], &failed, "run");
    store.remember_failure(&failed, "run");
    store.remember_shared_start([&mut second], &failed, "run");
    assert!(store.failed_in(&failed, "run"));
    assert!(!store.same_failure(&second, &failed, &v.root));
    // The next run starts it anew, and its pass counts.
    store.remember_shared_start([&mut second], &failed, "next");
    assert!(!store.failed_in(&failed, "next"));
    assert!(store.same_failure(&second, &failed, &v.root));
}

/// The pass that was there at the look rests on a file beside the key that moved. One whose file is
/// back when the failure ends, or that came after the look, is over the files that the failure was
/// over, and one that another failure or start ended meanwhile does not come back.
#[test]
fn a_failure_keeps_the_pass_of_a_moved_file_and_brings_no_ended_one_back() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let failed = v.key(&v.inputs(&["input"], "same"));
    let look = || {
        let mut key = failed.clone();
        store.since_failure([&mut key], &failed, &v.root);
        key
    };
    let pass = || {
        let key = look();
        v.remember(&attempt(store, &v.root, "t", &key), &key, "a")
            .unwrap();
        (store.saved(&key).expect("a pass"), key)
    };
    let fail = |key: &VerdictKey, looked| {
        let at = (v.root.as_path(), looked);
        store.remember_failure_beside(std::slice::from_ref(key), &failed, at, "red");
        assert!(!store.same_failure(key, &failed, &v.root));
    };
    let beside = v.root.join(v.report.key().0);
    let text = fs::read(&beside).unwrap();
    let away = || fs::write(&beside, "another text").unwrap();
    let back = || fs::write(&beside, &text).unwrap();
    let tick = Duration::from_nanos(1);
    let (saved, _) = pass();
    for round in ["once", "twice"] {
        away();
        fail(&look(), saved + tick);
        back();
        assert!(matches!(v.lookup(&look(), 0), Lookup::Hit(_)), "{round}");
    }
    fail(&look(), saved + tick);
    let found = v.lookup(&look(), 0);
    assert!(matches!(found, Lookup::Miss(_)), "the file was back");
    let (saved, key) = pass();
    away();
    fail(&key, saved);
    back();
    assert!(
        matches!(v.lookup(&look(), 0), Lookup::Miss(_)),
        "stored later"
    );
    let again = || store.remember_failure(&failed, "another");
    let start = || store.remember_start([], (&failed, &v.root), "another");
    let all = || store.end_verdicts("t", "another").unwrap();
    for meanwhile in [&again as &dyn Fn(), &start, &all] {
        let (saved, key) = pass();
        meanwhile();
        away();
        fail(&key, saved + tick);
        back();
        assert!(matches!(v.lookup(&look(), 0), Lookup::Miss(_)), "ended");
    }
}

/// Only a pass that is there, with a file beside its key that is another one, rests on other files.
#[test]
fn a_lookup_says_when_a_file_beside_the_key_moved() {
    let v = Verdict::new();
    let store = &v.fixture.store;
    let key = v.key(&v.inputs(&["input"], "same"));
    let moved = || {
        let found = store.lookup_verdict(&v.root, "t", &key, &Stamps::default(), SampleRate(0));
        let moved = found.moved();
        (moved, matches!(found.decision(), Lookup::Miss(_)))
    };
    assert_eq!(moved(), (false, true), "no pass");
    v.remember(&attempt(store, &v.root, "t", &key), &key, "a")
        .unwrap();
    assert_eq!(moved(), (false, false), "a match");
    let file = v.root.join(v.report.key().0);
    fs::write(&file, "another text").unwrap();
    assert_eq!(moved(), (true, true), "another text");
}

/// A start, a red end and the clean-up hold the store for a moment. Whoever reads or notes a pass
/// meanwhile waits for them, because a refusal would cost the target its pass.
#[test]
fn a_hold_of_the_store_delays_a_lookup_and_refuses_nothing() {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let v = Verdict::new();
    let store = &v.fixture.store;
    let key = v.key(&v.inputs(&["input"], "same"));
    let bound = attempt(store, &v.root, "t", &key);
    v.remember(&bound, &key, "a").unwrap();
    let hit = || matches!(v.decision(&key), Lookup::Hit(_));
    let confirms = || store.confirm_verdict(&bound);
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
    let bound = attempt(&v.fixture.store, &v.root, "t", &key);
    let why = || {
        let store = &v.fixture.store;
        let found = store.lookup_verdict(&v.root, "t", &key, &Stamps::default(), SampleRate(0));
        found.into_attempt().err().expect("no attempt")
    };
    v.disable(&bound);
    assert_eq!(why(), lookup::REUSE_OFF);
    let folder = v.fixture.store.folder();
    fs::rename(folder, folder.with_file_name("elsewhere")).unwrap();
    let why = why();
    assert!(
        why.starts_with("the store of passes could not be read: "),
        "{why}"
    );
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
        v.remember(&attempt(store, &v.root, target, &key), &key, "a")
            .unwrap();
        store.entry(&key.selector)
    };
    let (gone, other) = (keep("t", "one"), keep("u", "one"));
    let known = verdict::owned(store.folder(), "t", &Default::default()).unwrap();
    assert_eq!(known.len(), 2);
    let later = [keep("t", "two"), keep("u", "two")];
    verdict::purge(store.folder(), "t", &known).unwrap();
    assert!(!gone.exists() && !later[0].exists());
    assert!(other.exists() && later[1].exists());
}
