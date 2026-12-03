use super::*;

mod memo;
mod reset;
use fastgate_observe::Trace;
use std::{
    fs,
    process::{Command, Stdio},
    time::Instant,
};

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
        let located = fastgate_home::Located {
            path: temp.path().into(),
            source: fastgate_home::Source::Default,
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

    fn run(&self, script: &str) -> Result<Vec<InputStamp>, fastgate_observe::Unkeyable> {
        let root = self.root.path().to_owned();
        let trace = Trace::ordinary(root.clone(), root.clone(), None).unwrap();
        let argv = trace.prefix();
        let status = Command::new(&argv[0])
            .args(&argv[1..])
            .args(["/bin/sh", "-c", script])
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{status}");
        trace.finish_ordinary(status.code(), Instant::now() + Duration::from_secs(2))
    }

    fn save(&self, selector: &str, script: &str) {
        let attempt = self.attempt();
        let trace = self.run(script).unwrap();
        self.results
            .remember(self.root.path(), &attempt, selector, "first", trace)
            .unwrap();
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
fn a_pass_hits_then_misses_for_content_a_missing_name_tool_or_environment() {
    if !fastgate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let fixture = Fixture::new();
    let key = fixture.selector("tool 1", "before");
    let input = fixture.root.path().join("input");
    fs::write(&input, "first data").unwrap();
    let script = "/usr/bin/cat input; test ! -e missing";
    fixture.save(&key, script);
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Hit(id) if id == "first"));
    assert!(matches!(
        fixture.lookup(&fixture.selector("tool 2", "before"), 0),
        Lookup::Miss(_)
    ));
    assert!(matches!(
        fixture.lookup(&fixture.selector("tool 1", "after"), 0),
        Lookup::Miss(_)
    ));
    fs::write(&input, "later data").unwrap();
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Miss(_)));
    fixture.save(&key, script);
    fs::write(fixture.root.path().join("missing"), "").unwrap();
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Miss(_)));
}

#[test]
fn a_run_that_writes_an_input_cannot_supply_a_pass() {
    if !fastgate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let fixture = Fixture::new();
    let input = fixture.root.path().join("input");
    fs::write(&input, "before").unwrap();
    let input = input.canonicalize().unwrap();
    let input_key = (input.as_path(), fastgate_observe::InputKind::Content);
    let stable = fixture
        .run("/usr/bin/cat input")
        .expect("the unchanged input can be fingerprinted");
    assert!(
        stable.iter().any(|stamp| stamp.key() == input_key),
        "the trace omitted the unchanged input"
    );

    let error = fixture
        .run("/usr/bin/cat input && printf after > input")
        .unwrap_err();
    // A write during fingerprinting can invalidate the sample before it can be compared.
    assert!(
        matches!(
            &error,
            fastgate_observe::Unkeyable::UnsupportedOperation(reason)
                if matches!(reason.as_str(),
                    "a traced input changed while the command ran"
                        | "a traced input could not be fingerprinted")
        ),
        "{error:?}"
    );
}

#[test]
fn sampled_disagreement_disables_the_target_across_recipes() {
    if !fastgate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let fixture = Fixture::new();
    let key = fixture.selector("tool 1", "before");
    fixture.save(&key, "true");
    assert!(matches!(fixture.lookup(&key, 10_000), Lookup::Sample(id) if id == "first"));
    fixture
        .results
        .disable(&fixture.attempt(), "sampled verdict disagreed")
        .unwrap();
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Disabled));
    assert!(matches!(
        fixture.lookup(&fixture.selector("tool 2", "before"), 0),
        Lookup::Disabled
    ));
}

// Two checkouts holding the same input files, and a selector that names each one's own paths.
fn two_checkouts(fixture: &Fixture) -> tempfile::TempDir {
    let other = tempfile::tempdir().unwrap();
    for root in [fixture.root.path(), other.path()] {
        fs::write(root.join("input"), "first data").unwrap();
        std::os::unix::fs::symlink("input", root.join("link")).unwrap();
    }
    other
}

fn checkout_selector(fixture: &Fixture, root: &Path) -> String {
    fixture.results.selector(
        root,
        "",
        "t",
        [root.join("script").into_os_string()],
        [(
            "PATH".into(),
            std::env::join_paths([root.join("bin"), "/usr/bin".into()]).unwrap(),
        )],
    )
}

const READS_THE_CHECKOUT: &str = "/usr/bin/cat link; /usr/bin/test -f input; test ! -e missing";

#[test]
fn a_traced_pass_checks_the_consuming_checkout() {
    if !fastgate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let fixture = Fixture::new();
    let other = two_checkouts(&fixture);
    let selector = |root: &Path| checkout_selector(&fixture, root);
    fixture.save(&selector(fixture.root.path()), READS_THE_CHECKOUT);
    let lookup = || {
        fixture
            .results
            .lookup(other.path(), "t", &selector(other.path()), SampleRate(0))
            .decision()
    };
    assert!(matches!(lookup(), Lookup::Hit(id) if id == "first"));
    fs::write(other.path().join("input"), "later data").unwrap();
    assert!(matches!(lookup(), Lookup::Miss(_)));
    fs::write(other.path().join("input"), "first data").unwrap();
    assert!(matches!(lookup(), Lookup::Hit(_)));
    fs::write(other.path().join("missing"), "").unwrap();
    assert!(matches!(lookup(), Lookup::Miss(_)));
}

#[test]
fn a_hit_keeps_the_stat_memo_of_its_own_checkout_once_the_inputs_are_quiet() {
    if !fastgate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let mut fixture = Fixture::new();
    let other = two_checkouts(&fixture);
    fixture.save(
        &checkout_selector(&fixture, fixture.root.path()),
        READS_THE_CHECKOUT,
    );
    let selector = checkout_selector(&fixture, other.path());
    let memo = fixture.results.memo_path(other.path(), &selector);
    let lookup = |fixture: &Fixture| {
        fixture
            .results
            .lookup(other.path(), "t", &selector, SampleRate(0))
            .decision()
    };

    // Inputs written moments ago are hashed on every check and leave no memo behind.
    assert!(matches!(lookup(&fixture), Lookup::Hit(_)));
    assert!(!memo.is_file());

    // A check made long after the writes keeps a memo, under the consuming checkout only.
    fixture.results.clock = || SystemTime::now() + Duration::from_secs(60);
    assert!(matches!(lookup(&fixture), Lookup::Hit(_)));
    assert!(memo.is_file());
    assert!(
        !fixture
            .results
            .memo_path(fixture.root.path(), &selector)
            .is_file()
    );
    fs::write(other.path().join("input"), "changed size").unwrap();
    assert!(matches!(lookup(&fixture), Lookup::Miss(_)));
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
    use fastgate_observe::{InputKind, ordinary::declared_input};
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
    use fastgate_observe::{InputKind, ordinary::declared_input};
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
    use fastgate_observe::{InputKind, ordinary::declared_input};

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
    let input: InputStamp = serde_json::from_value(serde_json::json!({
        "path": "fixture",
        "kind": "content",
        "digest": vec![0; 32],
    }))
    .unwrap();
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
