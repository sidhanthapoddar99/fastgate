use super::coverage::coverage_rows;
use super::*;
use fastgate_lint::{Cost, Record, Unit};
use fastgate_observe::QuestionLog;
use fastgate_tree::{Ask, Check, Label, Root, Shape, ShapeBuilder};
use std::time::Duration;

#[test]
fn only_reported_sources_receive_coverage_in_both_identical_clippy_rungs() {
    let root = config_fixture();
    let loaded = load(&root);
    let lint = &loaded.config.checks["clippy-lint"];
    let types = &loaded.config.checks["clippy-types"];
    let other = &loaded.config.checks["other-types"];
    let lint_job = full(&lint.unit, lint.timeout);
    let type_job = full(&types.unit, types.timeout);
    let other_job = full(&other.unit, other.timeout);
    let paths = BTreeSet::from(["main.rs".into()]);
    let bound = shape([("main.rs", Ask::READ), ("only-read.rs", Ask::READ)]);
    let coverage = coverage(&loaded, &lint_job, &paths, &bound).unwrap();
    for id in ["lint", "typecheck"] {
        let check = Check::new("clippy", "check", id).unwrap();
        assert_eq!(
            coverage.labels(&check),
            Some(&BTreeSet::from([label("main.rs")]))
        );
    }
    let lint_key = subject_key(&loaded, &lint_job);
    assert_eq!(lint_key, subject_key(&loaded, &type_job));
    assert_ne!(lint_key, subject_key(&loaded, &other_job));
    assert_eq!(
        Subjects::of(&loaded, &other_job).unwrap().rungs,
        BTreeSet::from([Rung::Typecheck])
    );
}

#[test]
fn stat_only_links_and_unplaced_sources_refuse_the_coverage() {
    let rungs = BTreeSet::from([Rung::Typecheck]);
    let bound = shape([("file.rs", Ask::STAT), ("link.rs", Ask::LINK)]);
    for path in [
        "file.rs",
        "link.rs",
        "/outside.rs",
        "../escape.rs",
        "",
        ".env",
    ] {
        let paths = BTreeSet::from([path.into()]);
        assert!(
            coverage_rows(Tool::Clippy, &rungs, &paths, &bound).is_err(),
            "{path}"
        );
    }
}

#[test]
fn operand_sets_and_an_empty_changed_scope_have_distinct_recipes() {
    let unit = config_fixture();
    let loaded = load(&unit);
    let check = &loaded.config.checks["clippy-lint"];
    let key = |scope| {
        subject_key(
            &loaded,
            &Job {
                unit: &check.unit,
                scope,
                limit: check.timeout,
            },
        )
    };
    let empty = BTreeSet::new();
    let main = BTreeSet::from(["main.rs".into()]);
    let aux = BTreeSet::from(["aux.rs".into()]);
    let keys = [
        Scope::Full,
        Scope::Changed(&empty),
        Scope::Changed(&main),
        Scope::Changed(&aux),
    ]
    .map(key)
    .into_iter()
    .collect::<BTreeSet<_>>();
    assert_eq!(keys.len(), 4);
}

#[test]
fn checkout_tokens_are_portable_and_unambiguous() {
    let name = |s| normalized(OsStr::new(s), Path::new("/first"));
    let other = normalized(
        OsStr::new("--project=/second/src/tsconfig.json"),
        Path::new("/second"),
    );
    assert_eq!(name("--project=/first/src/tsconfig.json"), other);
    assert_ne!(
        name("--project=/first/src/tsconfig.json"),
        name("--project=<checkout>/src/tsconfig.json")
    );
    assert_ne!(name("/first/src"), name("/first-extra/src"));
}

#[test]
fn clippy_sharing_requires_every_alias_to_declare_path_independence() {
    let root = config_fixture();
    let dir = root.path();
    let project = dir.join("fastgate.toml");
    let original = std::fs::read_to_string(&project).unwrap();
    std::fs::write(
        &project,
        original.replace(
            "[target.clippy-lint]",
            "[target.clippy-lint]\npath-independent = true",
        ),
    )
    .unwrap();
    let local = load(&root);
    let local_key = clippy_subject_key(&local, "clippy-lint");
    assert_eq!(local_key, clippy_subject_key(&local, "clippy-types"));

    std::fs::write(
        &project,
        original.replace(
            "args = [\"--package=one\"]",
            "args = [\"--package=one\"]\npath-independent = true",
        ),
    )
    .unwrap();
    let shared = load(&root);
    let shared_key = clippy_subject_key(&shared, "clippy-lint");
    assert_eq!(shared_key, clippy_subject_key(&shared, "clippy-types"));
    assert_ne!(local_key, shared_key);
}

fn clippy_subject_key(loaded: &Loaded, target: &str) -> Digest {
    let check = &loaded.config.checks[target];
    subject_key(loaded, &full(&check.unit, check.timeout))
}

#[test]
fn local_cargo_launches_bind_the_build_owner() {
    let first = config_fixture();
    let second = config_fixture();
    let a = Checkout::of(first.path()).unwrap();
    let b = Checkout::of(second.path()).unwrap();
    let make = |local_cargo| Prepared {
        weak: Recipe::new().weak(),
        resets: ResetStamps::default(),
        launch: Vec::new(),
        operands: Vec::new(),
        launch_facts: [0; 32],
        local_cargo,
        portable_cargo: false,
    };
    let facts = |local_cargo, checkout| make(local_cargo).facts(checkout).unwrap().digest();
    assert_ne!(facts(true, &a), facts(true, &b));
    assert_eq!(facts(false, &a), facts(false, &b));
}

#[test]
fn each_child_must_prove_the_recipe_chose_its_launcher() {
    let recipe = Prepared {
        weak: Recipe::new().weak(),
        resets: ResetStamps::default(),
        operands: Vec::new(),
        launch_facts: [7; 32],
        local_cargo: false,
        portable_cargo: false,
        launch: vec!["/tools/rustfmt".into(), "/tools/cargo".into()],
    };
    let probe = || recorded(&["/tools/rustfmt"], 1);
    let record = |check| UnitRecord {
        probe: probe(),
        version: None,
        check,
        cargo: None,
    };
    assert!(
        recipe
            .verify_launches(&record(recorded(&["/tools/cargo", "/tools/rustfmt"], 2)))
            .is_ok()
    );
    assert!(
        recipe
            .verify_launches(&record(recorded(&["/earlier-bin/rustfmt"], 1)))
            .is_err()
    );
    assert!(
        recipe
            .verify_launches(&record(recorded(&["/tools/rustfmt"], 2)))
            .is_err()
    );
    let mut different = recorded(&["/tools/rustfmt", "/tools/cargo"], 2);
    let Log::Recorded(log) = different.log else {
        unreachable!()
    };
    different.log = Log::Recorded(Box::new(log.with_launch_evidence(
        Some(vec![[7; 32], [8; 32]]),
        vec![],
        vec![],
    )));
    assert!(
        recipe
            .verify_launches(&record(different))
            .unwrap_err()
            .contains("launch facts")
    );
}

fn recorded(paths: &[&str], children: usize) -> Record {
    Record {
        initial_execs: paths.iter().map(PathBuf::from).collect(),
        cost: Cost {
            children,
            ..Cost::default()
        },
        log: Log::Recorded(Box::new(
            QuestionLog::from_parts("/worktree".into(), "/worktree".into(), vec![], vec![], 0)
                .with_launch_evidence(Some(vec![[7; 32]; children]), vec![], vec![]),
        )),
    }
}

fn subject_key(loaded: &Loaded, job: &Job<'_>) -> Digest {
    identity(&Subjects::of(loaded, job).unwrap(), job)
        .unwrap()
        .weak()
}

fn label(path: &str) -> Label {
    Label::new(Root::Checkout, path.as_bytes()).unwrap()
}

fn shape(asks: impl IntoIterator<Item = (&'static str, Ask)>) -> Shape {
    let mut shape = ShapeBuilder::new();
    for (path, ask) in asks {
        shape.ask(&label(path), ask).unwrap();
    }
    shape.finish().unwrap()
}

fn full(unit: &Unit, limit: Duration) -> Job<'_> {
    Job {
        unit,
        scope: Scope::Full,
        limit,
    }
}

fn load(dir: &tempfile::TempDir) -> Loaded {
    use fastgate_config::{Find, LoadOptions};
    fastgate_config::load(&LoadOptions::files_only(Find::File(
        dir.path().join("fastgate.toml"),
    )))
    .unwrap()
}

fn config_fixture() -> tempfile::TempDir {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).unwrap();
    let dir = tempfile::tempdir_in(target).unwrap();
    std::fs::write(
        dir.path().join("fastgate.toml"),
        r#"
[target.clippy-lint]
runner = "clippy"
rung = "lint"
version = "0.1.100"
args = ["--package=one"]
reads = ["**/*.rs"]

[target.clippy-types]
runner = "clippy"
rung = "typecheck"
version = "0.1.100"
args = ["--package=one"]
reads = ["**/*.rs"]

[target.other-types]
runner = "clippy"
rung = "typecheck"
version = "0.1.100"
args = ["--package=two"]
reads = ["**/*.rs"]
"#,
    )
    .unwrap();
    dir
}
