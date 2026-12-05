use super::*;

mod memo;
mod reset;
use std::fs;

struct Fixture {
    root: tempfile::TempDir,
    _home: tempfile::TempDir,
    home: Home,
    project: ProjectId,
    results: Results,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let located = fastgate_store::Located {
            path: temp.path().into(),
            source: fastgate_store::Source::Default,
        };
        let home = Home::open(&located).unwrap();
        let project = ProjectId::explicit("ordinary-tests").unwrap();
        let results = Results::open(&home, &project).unwrap();
        Self {
            root,
            _home: temp,
            home,
            project,
            results,
        }
    }

    fn selector(&self, tool: &str, environment: &str) -> String {
        self.results.selector(
            self.root.path(),
            "",
            "t",
            ["/bin/sh", tool],
            [("FLAG".into(), environment.into())],
        )
    }

    fn attempt(&self) -> Attempt {
        self.results.begin("t").unwrap()
    }

    fn lookup(&self, key: &str, sample: u16) -> Lookup {
        self.results
            .lookup(self.root.path(), "t", key, SampleRate(sample))
            .decision()
    }
}

#[test]
fn sampled_disagreement_disables_the_target_across_recipes() {
    let fixture = Fixture::new();
    let key = fixture.selector("tool", "environment");
    remember_fixture(&fixture, &key, "first");
    let bound = fixture
        .results
        .lookup(fixture.root.path(), "t", &key, SampleRate(10_000));
    let (attempt, Lookup::Sample(origin)) = bound.into_attempt().unwrap() else {
        panic!("the saved pass must be sampled");
    };
    assert_eq!(origin, "first");
    assert!(
        fixture
            .results
            .disable(&attempt, "the sampled rerun failed")
            .unwrap()
    );
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Disabled));
    let changed = fixture.selector("new tool", "environment");
    assert!(matches!(fixture.lookup(&changed, 0), Lookup::Disabled));
}

#[test]
fn sampled_verdict_agreement_is_bound_to_its_generation_and_target() {
    use crate::input::{InputKind, declared_input};
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let root = fixture.root.path();
    let git = root.join(".git");
    let scope = VerdictScope {
        root,
        common_git_dir: &git,
        project_prefix: "",
    };
    let input = root.join("one");
    fs::write(&input, "evidence").unwrap();
    let stamp = declared_input(root, input, InputKind::NativeContent).unwrap();
    let mut selectors = Vec::new();
    for (target, action) in [("t", "one"), ("t", "two"), ("other", "one")] {
        let attempt = store.begin(target).unwrap();
        let key = store.verdict_key(
            scope,
            target,
            &[action.into()],
            &[],
            &[],
            &[stamp.clone().relative_to(root)],
        );
        store
            .remember_verdict(
                root,
                &attempt,
                &key,
                VerdictPass {
                    origin: "first".into(),
                    counts: PassCounts {
                        passed: 1.try_into().unwrap(),
                        skipped: 0,
                    },
                    cases: store.verdict_cases(["case"]),
                },
                vec![stamp.clone()],
                stamp.clone(),
            )
            .unwrap();
        selectors.push(key);
    }
    let (attempt, Lookup::Sample(pass)) = store
        .lookup_verdict(
            root,
            "t",
            &selectors[0],
            &[stamp.relative_to(root)],
            SampleRate(10_000),
        )
        .into_attempt()
        .unwrap()
    else {
        panic!("a verified pass must be sampled")
    };
    assert_eq!(pass.origin, "first");
    assert!(store.confirm_verdict(&attempt));
    assert!(
        store
            .disable_verdict(&attempt, "the sampled run disagreed")
            .unwrap()
    );
    assert!(!store.confirm_verdict(&attempt));
    assert!(!store.entry(&selectors[0].selector).exists());
    assert!(!store.entry(&selectors[1].selector).exists());
    assert!(store.entry(&selectors[2].selector).exists());
}

#[test]
fn verdict_keys_bind_the_shared_git_directory_and_the_projects_place_in_it() {
    let fixture = Fixture::new();
    let store = Results::open_verdict(&fixture.home, &fixture.project).unwrap();
    let key = |root, common_git_dir, project_prefix| {
        store
            .verdict_key(
                VerdictScope {
                    root,
                    common_git_dir,
                    project_prefix,
                },
                "t",
                &[],
                &[],
                &[],
                &[],
            )
            .selector
    };
    let root = fixture.root.path();
    let repo = root.join(".git");
    let other = root.join("unrelated/.git");
    let linked = root.join("linked");
    let original = key(root, &repo, "app/");
    assert_eq!(original, key(&linked, &repo, "app/"));
    assert_ne!(original, key(root, &other, "app/"));
    assert_ne!(original, key(root, &repo, "other/"));
}

#[test]
fn sibling_project_namespaces_and_external_path_operands_are_distinct() {
    let fixture = Fixture::new();
    let root = fixture.root.path();
    let similar = OsString::from(format!("{}-outside/bin", root.display()));
    let key = |project, path: &OsStr| fixture.results.selector(root, project, "t", [path], []);
    assert_ne!(key("web/", &similar), key("api/", &similar));
    assert_ne!(
        key("web/", &similar),
        key("web/", root.join("bin").as_os_str())
    );
}

#[test]
fn a_checkout_cannot_reuse_another_checkouts_external_test_program() {
    use crate::input::{InputKind, declared_input};
    let fixture = Fixture::new();
    let other = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let executable = external.path().join("program");
    fs::write(&executable, b"green").unwrap();
    let root = fixture.root.path().canonicalize().unwrap();
    let key = fixture.selector("compiled", "stable");
    let source = root.join("source");
    fs::write(&source, b"unchanged").unwrap();
    let inputs = vec![
        declared_input(&root, source, InputKind::Content)
            .unwrap()
            .relative_to(&root),
    ];
    fixture
        .results
        .remember_run(
            &root,
            &fixture.attempt(),
            &key,
            "first",
            inputs.clone(),
            (
                vec![declared_input(&root, executable.clone(), InputKind::FileBytes).unwrap()],
                PassCounts {
                    passed: 1.try_into().unwrap(),
                    skipped: 0,
                },
            ),
        )
        .unwrap();
    let lookup = |root: &Path| {
        fixture
            .results
            .lookup_declared(root, "t", &key, SampleRate(0), &inputs)
            .decision()
    };
    assert!(matches!(lookup(&root), Lookup::Hit(_)));
    assert!(matches!(lookup(other.path()), Lookup::Miss(_)));

    let mtime = executable.metadata().unwrap().modified().unwrap();
    let file = fs::File::options().write(true).open(&executable).unwrap();
    fs::write(&executable, b"amber").unwrap();
    file.set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    let Lookup::Miss(why) = lookup(&root) else {
        panic!("a rewritten program must miss");
    };
    assert!(
        why.contains(&format!("{executable:?} (FileBytes)")),
        "{why}"
    );
    assert!(
        why.contains("old fingerprint") && why.contains("new fingerprint"),
        "{why}"
    );

    fs::remove_file(&executable).unwrap();
    let Lookup::Miss(why) = lookup(&root) else {
        panic!("a removed program must miss");
    };
    assert!(
        why.contains(&format!("{executable:?} (FileBytes)")),
        "{why}"
    );
    assert!(
        why.contains("old fingerprint") && why.contains("new missing"),
        "{why}"
    );
}

#[test]
fn a_declared_miss_names_the_first_changed_input_and_both_fingerprints() {
    use crate::input::{InputKind, declared_input};
    let fixture = Fixture::new();
    let root = fixture.root.path().canonicalize().unwrap();
    let key = fixture.selector("tool", "stable");
    let stamps = |bytes| {
        ["first", "second"]
            .into_iter()
            .map(|name| {
                let path = root.join(name);
                fs::write(&path, bytes).unwrap();
                declared_input(&root, path, InputKind::Content)
                    .unwrap()
                    .relative_to(&root)
            })
            .collect::<Vec<_>>()
    };
    let old = stamps("before");
    fixture
        .results
        .remember(&root, &fixture.attempt(), &key, "first", old.clone())
        .unwrap();
    let new = stamps("after");
    let lookup = fixture
        .results
        .lookup_declared(&root, "t", &key, SampleRate(0), &new);
    let Lookup::Miss(why) = lookup.decision() else {
        panic!("changed declared files must miss");
    };
    assert_eq!(
        why,
        format!(
            "input \"first\" (Content) changed (old fingerprint {}, new fingerprint {})",
            hex(old[0].digest()),
            hex(new[0].digest()),
        ),
    );
}

#[test]
fn lookup_during_prune_uses_the_whole_open_receipt_or_misses() {
    use crate::maintenance::{Policy, prune};
    use std::sync::mpsc::sync_channel;

    let f = Fixture::new();
    let key = f.selector("tool", "value");
    let entry = f.results.entry(&key);
    let receipt = Receipt {
        saved: SystemTime::now(),
        reset: None,
        run_id: "verified-pass".into(),
        selector: key.clone(),
        inputs: vec![],
        artifacts: vec![],
        counts: None,
        artifact_checkout: None,
        coverage: None,
        verdict: None,
    };
    fs::write(entry, serde_json::to_vec(&receipt).unwrap()).unwrap();

    std::thread::scope(|thread| {
        let (opened, wait) = sync_channel(0);
        let (resume, pruned) = sync_channel(0);
        let lookup = thread.spawn(|| {
            f.results
                .lookup_verified(f.root.path(), "t", &key, SampleRate(0), move |_| {
                    opened.send(()).unwrap();
                    pruned.recv().unwrap();
                    Ok(())
                })
                .decision()
        });
        wait.recv().unwrap();
        let policy = Policy {
            keep_days: 30,
            max_pass_bytes: 0,
            max_trace_bytes: 0,
        };
        let removed = prune(&f.home, Some(&f.project), policy, true, SystemTime::now()).unwrap();
        assert_eq!(removed[f.project.as_str()].passes, 1);
        resume.send(()).unwrap();
        assert!(matches!(lookup.join().unwrap(), Lookup::Hit(id) if id == "verified-pass"));
    });
    assert!(matches!(f.lookup(&key, 0), Lookup::Miss(_)));
}

#[test]
fn enabling_requires_a_new_pass_for_the_target() {
    let f = Fixture::new();
    let key = f.selector("tool", "value");
    let lookup = || {
        f.results
            .lookup_verified(f.root.path(), "t", &key, SampleRate(0), |_| Ok(()))
            .decision()
    };

    remember_fixture(&f, &key, "disputed");
    let legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(f.results.entry(&key)).unwrap()).unwrap();
    assert!(legacy.get("reset").is_none());
    assert!(matches!(lookup(), Lookup::Hit(id) if id == "disputed"));

    reenable(&f);
    assert!(matches!(lookup(), Lookup::Miss(_)));
    remember_fixture(&f, &key, "fresh");
    let generation = reset_generation(&f.results.disabled("t")).unwrap();
    assert!(generation.is_some());
    assert_eq!(f.results.receipt(&key).unwrap().reset, generation);
    assert!(matches!(lookup(), Lookup::Hit(id) if id == "fresh"));
}

#[test]
fn enabling_again_invalidates_a_receipt_while_its_inputs_are_being_checked() {
    let f = Fixture::new();
    let key = f.selector("tool", "value");
    reenable(&f);
    remember_fixture(&f, &key, "first-reset");
    let raced = f
        .results
        .lookup_verified(f.root.path(), "t", &key, SampleRate(0), |_| {
            reenable(&f);
            Ok(())
        })
        .decision();
    assert!(matches!(raced, Lookup::Miss(_)));
    assert!(matches!(
        f.results
            .lookup_verified(f.root.path(), "t", &key, SampleRate(0), |_| Ok(()))
            .decision(),
        Lookup::Miss(_)
    ));
}

#[test]
fn runner_evidence_respects_each_reset_generation() {
    use crate::input::{InputKind, declared_input};

    let f = Fixture::new();
    let root = f.root.path();
    let key = f.selector("runner", "value");
    let path = root.join("input");
    fs::write(&path, b"unchanged").unwrap();
    let inputs = vec![
        declared_input(root, path, InputKind::Content)
            .unwrap()
            .relative_to(root),
    ];
    let program = root.join("program");
    fs::write(&program, b"compiled").unwrap();
    let artifacts = vec![declared_input(root, program, InputKind::FileBytes).unwrap()];
    let counts = PassCounts {
        passed: 2.try_into().unwrap(),
        skipped: 1,
    };
    let save = |id| {
        let attempt = f.results.begin("t")?;
        f.results.remember_run(
            root,
            &attempt,
            &key,
            id,
            inputs.clone(),
            (artifacts.clone(), counts),
        )
    };
    let lookup = || {
        f.results
            .lookup_declared(root, "t", &key, SampleRate(0), &inputs)
            .decision()
    };

    save("before-reset").unwrap();
    assert!(matches!(lookup(), Lookup::Hit(id) if id == "before-reset"));
    f.results
        .disable(&f.attempt(), "sampled verdict disagreed")
        .unwrap();
    assert!(save("disabled").is_err());
    assert!(matches!(lookup(), Lookup::Disabled));

    for id in ["first-reset", "second-reset"] {
        reenable(&f);
        assert!(matches!(lookup(), Lookup::Miss(_)));
        save(id).unwrap();
        assert!(matches!(lookup(), Lookup::Hit(origin) if origin == id));
        let saved = f.results.pass_counts(&key, id).unwrap();
        assert_eq!(
            (saved.passed, saved.skipped),
            (counts.passed, counts.skipped)
        );
    }
}

fn remember_fixture(f: &Fixture, key: &str, id: &str) {
    let root = f.root.path().canonicalize().unwrap();
    let path = root.join("fixture");
    fs::write(&path, b"stable fixture").unwrap();
    let input = crate::input::declared_input(&root, path, crate::input::InputKind::Content)
        .unwrap()
        .relative_to(&root);
    f.results
        .remember(f.root.path(), &f.attempt(), key, id, vec![input])
        .unwrap();
}

fn reenable(f: &Fixture) {
    use crate::maintenance::{Enable, enable, record_disable};

    record_disable(
        &f.results.disabled("t"),
        Some("t"),
        "sampled verdict disagreed",
    )
    .unwrap();
    assert!(matches!(
        enable(&f.home, &f.project, "t").unwrap(),
        Enable::Cleared { .. }
    ));
}
