//! A sampled disagreement's marker refuses every later lookup, pass and sample of its target.

use super::*;
use crate::declared::Listing;
use crate::input::compare_inputs;

/// One verdict target over a single declared file, with a report that stays unchanged.
struct Verdict {
    /// Owns the temporary folders; only the Linux prune test reads it.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(dead_code, reason = "held to keep the fixture's folders alive")
    )]
    fixture: Fixture,
    store: Results,
    root: PathBuf,
    report: InputStamp,
}

impl Verdict {
    fn new() -> Self {
        let fixture = Fixture::new();
        let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
        let root = fastgate_base::path::canonical(fixture.root.path()).unwrap();
        let report = root.join("report.xml");
        fs::write(&report, "<testsuites/>").unwrap();
        let report = declared_input(&root, report, InputKind::NativeContent).unwrap();
        Self {
            fixture,
            store,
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
        self.recipe_key(&[], inputs)
    }

    fn recipe_key(&self, action: &[std::ffi::OsString], inputs: &[InputStamp]) -> VerdictKey {
        let git = self.root.join(".git");
        let scope = VerdictScope {
            root: &self.root,
            common_git_dir: &git,
            project_prefix: "",
        };
        self.store.verdict_key(scope, "t", action, &[], &[], inputs)
    }

    /// The lookup's decision even when it binds no attempt, as for a disabled target.
    fn decision(&self, key: &VerdictKey, inputs: &[InputStamp]) -> Lookup<VerdictPass> {
        self.store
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
            self.store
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
        assert!(!self.store.confirm_verdict(last));
        assert_eq!(
            self.remember(last, key, "after-disable", inputs),
            Err(Unkeyable("the target's results cache is disabled".into())),
        );
        assert!(!self.store.entry(&key.selector).exists());
    }

    fn remember(
        &self,
        attempt: &Attempt,
        key: &VerdictKey,
        origin: &str,
        inputs: &[InputStamp],
    ) -> Result<(), Unkeyable> {
        self.store.remember_verdict(
            &self.root,
            attempt,
            key,
            VerdictPass {
                origin: origin.into(),
                counts: counts(),
                cases: self.store.verdict_cases(["case"]),
            },
            inputs.to_vec(),
            Some(self.report.clone()),
        )
    }

    fn lookup(&self, key: &VerdictKey, inputs: &[InputStamp], rate: u16) -> Lookup<VerdictPass> {
        self.store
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
        let saved = self.store.receipt(&key.selector);
        let candidate = lookup::verified_receipt(saved, &self.root, &Listing::default(), |prior| {
            during();
            compare_inputs(&prior, inputs)
        });
        self.store
            .bind_lookup("t", candidate, |row| Lookup::Hit(row.run_id))
            .decision()
    }
}

#[test]
fn sampled_disagreement_disables_the_target_across_recipes() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let other = v.recipe_key(&["another recipe".into()], &inputs);
    for key in [&key, &other] {
        v.remember(&attempt(&v.store, &v.root, "t", key), key, "first", &inputs)
            .unwrap();
    }
    let sampled = v.sample(&key, &inputs, "first");

    v.store
        .disable_verdict(&sampled, "the sampled run disagreed")
        .unwrap();

    assert!(v.store.disabled("t").exists());
    v.assert_disabled(&key, &inputs, &sampled);
    v.assert_disabled(&other, &inputs, &sampled);
}

#[test]
fn a_disable_refuses_an_in_flight_pass() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    let other = v.recipe_key(&["another recipe".into()], &inputs);
    let in_flight = attempt(&v.store, &v.root, "t", &key);
    v.remember(
        &attempt(&v.store, &v.root, "t", &other),
        &other,
        "sampled",
        &inputs,
    )
    .unwrap();
    let sampled = v.sample(&other, &inputs, "sampled");

    v.store
        .disable_verdict(&sampled, "the sampled run disagreed")
        .unwrap();

    assert!(!v.store.confirm_verdict(&in_flight));
    assert_eq!(
        v.remember(&in_flight, &key, "in-flight", &inputs),
        Err(Unkeyable("the target's results cache is disabled".into())),
    );
    assert!(!v.store.entry(&key.selector).exists());
    assert!(matches!(v.decision(&key, &inputs), Lookup::Disabled));
}

#[test]
fn a_second_disagreeing_sample_keeps_the_first_reason() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    v.remember(
        &attempt(&v.store, &v.root, "t", &key),
        &key,
        "sampled",
        &inputs,
    )
    .unwrap();
    let first = v.sample(&key, &inputs, "sampled");
    let second = v.sample(&key, &inputs, "sampled");

    v.store
        .disable_verdict(&first, "first disagreement")
        .unwrap();
    v.store
        .disable_verdict(&second, "second disagreement")
        .unwrap();

    let marker: serde_json::Value =
        serde_json::from_slice(&fs::read(v.store.disabled("t")).unwrap()).unwrap();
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
        &attempt(&v.store, &v.root, "t", &key),
        &key,
        "first",
        &inputs,
    )
    .unwrap();
    let sampled = v.sample(&key, &inputs, "first");

    let raced = v.lookup_while_checking(&key, &inputs, || {
        v.store
            .disable_verdict(&sampled, "the sampled run disagreed")
            .unwrap();
    });

    assert!(matches!(raced, Lookup::Disabled));
    v.assert_disabled(&key, &inputs, &sampled);
}

#[test]
fn a_receipt_with_a_reset_key_is_not_reused() {
    let v = Verdict::new();
    let inputs = v.inputs(&["input"], "unchanged");
    let key = v.key(&inputs);
    v.remember(
        &attempt(&v.store, &v.root, "t", &key),
        &key,
        "first",
        &inputs,
    )
    .unwrap();
    let entry = v.store.entry(&key.selector);
    let saved: serde_json::Value = read(&entry).unwrap();
    assert!(
        saved.get("reset").is_none(),
        "a new receipt wrote a reset key"
    );
    assert!(matches!(v.lookup(&key, &inputs, 0), Lookup::Hit(pass) if pass.origin == "first"));

    let mut older = saved;
    older["reset"] = serde_json::json!([49, 50]);
    fs::write(&entry, sealed::seal(&serde_json::to_vec(&older).unwrap())).unwrap();

    let Lookup::Miss(why) = v.lookup(&key, &inputs, 0) else {
        panic!("a receipt with a reset key was reused");
    };
    assert_eq!(
        why,
        "no previous pass for this command, tools and environment"
    );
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
        &attempt(&v.store, &v.root, "t", &key),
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
    v.remember(&attempt(&v.store, &v.root, "t", &key), &key, "first", &old)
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
