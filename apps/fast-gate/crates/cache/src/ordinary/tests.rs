use super::*;
use fast_gate_observe::Trace;
use std::{
    fs,
    process::{Command, Stdio},
};

struct Fixture {
    root: tempfile::TempDir,
    _home: tempfile::TempDir,
    results: Results,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let located = fast_gate_home::Located {
            path: temp.path().into(),
            source: fast_gate_home::Source::Default,
        };
        let home = Home::open(&located).unwrap();
        let project = ProjectId::explicit("ordinary-tests").unwrap();
        let results = Results::open(&home, &project).unwrap();
        Self {
            root,
            _home: temp,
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

    fn run(&self, script: &str) -> Result<Vec<InputStamp>, fast_gate_observe::Unkeyable> {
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
        let trace = self.run(script).unwrap();
        self.results
            .remember(self.root.path(), "t", selector, "first", trace)
            .unwrap();
    }

    fn lookup(&self, key: &str, sample: u16) -> Lookup {
        self.results
            .lookup(self.root.path(), "t", key, SampleRate(sample))
    }
}

#[test]
fn a_pass_hits_then_misses_for_content_a_missing_name_tool_or_environment() {
    if !fast_gate_observe::tracer_supported().unwrap_or(false) {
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
    if !fast_gate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let fixture = Fixture::new();
    fs::write(fixture.root.path().join("input"), "before").unwrap();
    let error = fixture
        .run("/usr/bin/cat input; printf after > input")
        .unwrap_err();
    assert!(
        matches!(error, fast_gate_observe::Unkeyable::UnsupportedOperation(ref why)
        if why.contains("changed")),
        "{error:?}"
    );
}

#[test]
fn sampled_disagreement_disables_the_target_across_recipes() {
    if !fast_gate_observe::tracer_supported().unwrap_or(false) {
        return;
    }
    let fixture = Fixture::new();
    let key = fixture.selector("tool 1", "before");
    fixture.save(&key, "true");
    assert!(matches!(fixture.lookup(&key, 10_000), Lookup::Sample(id) if id == "first"));
    fixture.results.disable("t").unwrap();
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
    if !fast_gate_observe::tracer_supported().unwrap_or(false) {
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
    if !fast_gate_observe::tracer_supported().unwrap_or(false) {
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
    use fast_gate_observe::{InputKind, ordinary::declared_input};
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
            "t",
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
    };
    assert!(matches!(lookup(&root), Lookup::Hit(_)));
    assert!(matches!(lookup(other.path()), Lookup::Miss(_)));

    let mtime = executable.metadata().unwrap().modified().unwrap();
    let file = fs::File::options().write(true).open(&executable).unwrap();
    fs::write(&executable, b"amber").unwrap();
    file.set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    assert!(matches!(lookup(&root), Lookup::Miss(_)));
}
