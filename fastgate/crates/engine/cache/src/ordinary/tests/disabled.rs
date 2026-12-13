//! A sampled disagreement's marker refuses every later lookup, pass and sample of its target.

use super::*;
use crate::declared::Listing;
use crate::input::compare_inputs;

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
    fn decision(&self, key: &VerdictKey, inputs: &[InputStamp]) -> Lookup<VerdictPass> {
        self.fixture
            .store
            .lookup_verdict(
                &self.root,
                "t",
                key,
                inputs,
                &Listing::default(),
                SampleRate(0),
            )
            .decision()
    }

    /// Sample the saved pass for `key`, which must exist and verify.
    fn sample(&self, key: &VerdictKey, inputs: &[InputStamp], origin: &str) -> Attempt {
        let (attempt, sampled) = self
            .fixture
            .store
            .lookup_verdict(
                &self.root,
                "t",
                key,
                inputs,
                &Listing::default(),
                SampleRate(10_000),
            )
            .into_attempt()
            .unwrap();
        assert!(matches!(sampled, Lookup::Sample(pass) if pass.origin == origin));
        attempt
    }

    /// A disabled target refuses reuse and refuses to publish a pass from its last attempt.
    fn assert_disabled(&self, key: &VerdictKey, inputs: &[InputStamp], last: &Attempt) {
        assert!(matches!(self.decision(key, inputs), Lookup::Disabled));
        assert!(
            self.fixture
                .store
                .lookup_verdict(
                    &self.root,
                    "t",
                    key,
                    inputs,
                    &Listing::default(),
                    SampleRate(0)
                )
                .into_attempt()
                .is_err(),
            "a disabled target bound an attempt"
        );
        assert!(!self.fixture.store.confirm_verdict(last));
        assert_eq!(
            self.remember(last, key, "after-disable", inputs),
            Err(Unkeyable("the target's results cache is disabled".into())),
        );
        assert!(!self.fixture.store.entry(&key.selector).exists());
    }

    fn remember(
        &self,
        attempt: &Attempt,
        key: &VerdictKey,
        origin: &str,
        inputs: &[InputStamp],
    ) -> Result<(), Unkeyable> {
        self.fixture.store.remember_verdict(
            &self.root,
            attempt,
            key,
            VerdictPass {
                origin: origin.into(),
                counts: counts(),
                cases: self.fixture.store.verdict_cases(["case"]),
            },
            inputs.to_vec(),
            vec![self.report.clone()],
        )
    }

    fn lookup(&self, key: &VerdictKey, inputs: &[InputStamp], rate: u16) -> Lookup<VerdictPass> {
        self.fixture
            .store
            .lookup_verdict(
                &self.root,
                "t",
                key,
                inputs,
                &Listing::default(),
                SampleRate(rate),
            )
            .into_attempt()
            .unwrap()
            .1
    }

    /// The steps of `lookup_verdict`, with `during` run while the saved inputs are compared.
    fn lookup_while_checking(
        &self,
        key: &VerdictKey,
        inputs: &[InputStamp],
        during: impl FnOnce(),
    ) -> Lookup {
        let saved = self.fixture.store.receipt(&key.selector);
        let candidate = lookup::verified_receipt(saved, &self.root, &Listing::default(), |prior| {
            during();
            compare_inputs(&prior, inputs)
        });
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
        v.remember(
            &attempt(&v.fixture.store, &v.root, "t", key),
            key,
            "first",
            &inputs,
        )
        .unwrap();
    }
    let beside = v.target_key("beside", &[], &inputs);
    let bound = attempt(&v.fixture.store, &v.root, "beside", &beside);
    v.remember(&bound, &beside, "first", &inputs).unwrap();
    let sampled = v.sample(&key, &inputs, "first");
    assert!(v.fixture.store.confirm_verdict(&sampled));

    v.fixture
        .store
        .disable_verdict(&sampled, "the sampled run disagreed")
        .unwrap();

    assert!(v.fixture.store.disabled("t").exists());
    v.assert_disabled(&key, &inputs, &sampled);
    v.assert_disabled(&other, &inputs, &sampled);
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
        &inputs,
    )
    .unwrap();
    let sampled = v.sample(&other, &inputs, "sampled");

    v.fixture
        .store
        .disable_verdict(&sampled, "the sampled run disagreed")
        .unwrap();

    assert!(!v.fixture.store.confirm_verdict(&in_flight));
    assert_eq!(
        v.remember(&in_flight, &key, "in-flight", &inputs),
        Err(Unkeyable("the target's results cache is disabled".into())),
    );
    assert!(!v.fixture.store.entry(&key.selector).exists());
    assert!(matches!(v.decision(&key, &inputs), Lookup::Disabled));
}

#[test]
fn a_second_disagreeing_sample_keeps_the_first_reason() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    v.remember(
        &attempt(&v.fixture.store, &v.root, "t", &key),
        &key,
        "sampled",
        &inputs,
    )
    .unwrap();
    let first = v.sample(&key, &inputs, "sampled");
    let second = v.sample(&key, &inputs, "sampled");

    v.fixture
        .store
        .disable_verdict(&first, "first disagreement")
        .unwrap();
    v.fixture
        .store
        .disable_verdict(&second, "second disagreement")
        .unwrap();

    let marker: serde_json::Value =
        serde_json::from_slice(&fs::read(v.fixture.store.disabled("t")).unwrap()).unwrap();
    assert_eq!(
        marker,
        serde_json::json!({ "name": "t", "reason": "first disagreement" })
    );
    v.assert_disabled(&key, &inputs, &second);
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
        &inputs,
    )
    .unwrap();
    let sampled = v.sample(&key, &inputs, "first");

    let raced = v.lookup_while_checking(&key, &inputs, || {
        v.fixture
            .store
            .disable_verdict(&sampled, "the sampled run disagreed")
            .unwrap();
    });

    assert!(matches!(raced, Lookup::Disabled));
    v.assert_disabled(&key, &inputs, &sampled);
}

/// The names are the ones every stored record has, so an older build's pass still reads.
#[test]
fn a_record_is_reused_only_with_the_fields_every_pass_has() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let bound = attempt(&v.fixture.store, &v.root, "t", &key);
    v.remember(&bound, &key, "first", &inputs).unwrap();
    let entry = v.fixture.store.entry(&key.selector);
    let written: serde_json::Value = read(&entry).unwrap();
    let digest = |stamp: &InputStamp| serde_json::json!(stamp.digest());
    let saved = serde_json::json!({
        "selector": key.selector,
        "run_id": "first",
        "saved": written["saved"],
        "inputs": [{"path": "input", "kind": "content", "digest": digest(&inputs[0])}],
        "artifacts": [{"path": "report.xml", "kind": "native-content", "digest": digest(&v.report)}],
        "counts": {"passed": 1, "skipped": 0},
        "verdict": {"target": "t", "cases": v.fixture.store.verdict_cases(["case"])},
    });
    assert_eq!(written, saved);

    let decide = |record: &serde_json::Value| {
        fs::write(&entry, sealed::seal(&serde_json::to_vec(record).unwrap())).unwrap();
        v.lookup(&key, &inputs, 0)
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
        &inputs,
    )
    .unwrap();

    std::thread::scope(|thread| {
        let (opened, wait) = sync_channel(0);
        let (resume, pruned) = sync_channel(0);
        let (v, key, inputs) = (&v, &key, &inputs);
        let lookup = thread.spawn(move || {
            v.lookup_while_checking(key, inputs, move || {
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
    assert!(matches!(v.lookup(&key, &inputs, 0), Lookup::Miss(_)));
}

#[test]
fn a_declared_miss_names_the_first_changed_input_and_both_fingerprints() {
    let v = Verdict::new();
    let old = v.inputs(&["first", "second"], "before");
    let key = v.key(&old);
    v.remember(
        &attempt(&v.fixture.store, &v.root, "t", &key),
        &key,
        "first",
        &old,
    )
    .unwrap();
    let new = v.inputs(&["first", "second"], "after");

    let Lookup::Miss(why) = v.lookup(&key, &new, 0) else {
        panic!("changed declared files must miss");
    };
    assert_eq!(
        why,
        format!(
            "input \"first\" (Content) changed (old fingerprint {}, new fingerprint {})",
            hex::encode(old[0].digest()),
            hex::encode(new[0].digest()),
        ),
    );
}
