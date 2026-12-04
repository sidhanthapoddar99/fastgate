use super::*;
use fastgate_home::{Located, Source};
use fastgate_lint::{Tool, Unit as Check};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

#[test]
fn ordinary_units_and_multiple_artifact_directories_share_the_cut() {
    let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&scratch).unwrap();
    let fixture = tempfile::tempdir_in(scratch.canonicalize().unwrap()).unwrap();
    let checkout = fixture.path().join("checkout");
    for dir in ["a", "b"] {
        std::fs::create_dir_all(checkout.join(dir)).unwrap();
    }
    let home = Home::open(&Located {
        path: fixture.path().join("home"),
        source: Source::Variable,
    })
    .unwrap();
    let project = ProjectId::explicit("artifact-cut").unwrap();
    let first = check("first", Tool::Clippy, "a");
    let same = check("same", Tool::Clippy, "a");
    let other = check("other", Tool::Clippy, "b");
    let ordinary = check("ordinary", Tool::Rustfmt, "");
    let _ = home
        .cache_dir(fastgate_home::CacheShare::Lint, &project)
        .unwrap();
    for unit in [&first, &other] {
        let target = fastgate_lint::run::clippy_target_dir(&home, &project, &unit.cwd(&checkout));
        attest(&home, &project, &target);
    }
    let roots = Roots::new(&checkout).unwrap();
    let jobs = [&ordinary, &first, &other, &same].map(|unit| Job {
        unit,
        scope: Scope::Full,
        limit: Duration::from_secs(1),
    });
    let candidates = jobs
        .iter()
        .map(|job| Candidate {
            job,
            weak: Digest::of(job.unit.name.as_bytes()),
            resets: ResetStamps::default(),
            facts: Facts::new(),
            required: None,
            portable_cargo: false,
            cargo: None,
        })
        .collect();
    let mut plan = Plan {
        entries: BTreeMap::new(),
        generation: None,
        validate: Duration::ZERO,
        timing: BatchTiming::default(),
        coverage_time: Duration::ZERO,
    };
    let (roots, candidates) = plan.one_cut(&roots, &home, &project, candidates);
    for unit in [&first, &other] {
        let target = fastgate_lint::run::clippy_target_dir(&home, &project, &unit.cwd(&checkout));
        assert_eq!(
            roots.place(&record::cargo_class(&target)),
            Some(target.as_path())
        );
    }
    assert_eq!(
        candidates
            .iter()
            .map(|c| c.job.unit.name.as_str())
            .collect::<Vec<_>>(),
        ["ordinary", "first", "other", "same"]
    );
    assert!(plan.entries.is_empty());
}

#[test]
fn a_private_cargo_directory_requires_a_creation_record_for_warm_lookup() {
    let case = CacheFixture::new();
    let _ = fastgate_home::entry_dir(&case.target).unwrap();
    let cut = || {
        record::cargo_lookup_roots(&case.roots, &case.home, &case.project, &case.unit, false)
            .unwrap()
    };
    let kind = record::cargo_class(&case.target);
    let (without, guard) = cut();
    assert!(without.place(&kind).is_none());
    assert!(guard.is_none());

    fs::rename(&case.target, case.target.with_extension("prior")).unwrap();
    attest(&case.home, &case.project, &case.target);
    let (with, guard) = cut();
    assert_eq!(with.place(&kind), Some(case.target.as_path()));
    let guard = guard.expect("the authenticated warm lookup has a guard");
    guard.recheck().unwrap();
    fs::set_permissions(&case.target, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(guard.recheck().is_err());
    assert!(cut().0.place(&kind).is_none());
}

fn attest(home: &Home, project: &ProjectId, target: &std::path::Path) {
    let guard = fastgate_observe::ColdCargoMount::create(target, "debug").unwrap();
    let stamp = guard.creation_identity();
    let _ = home
        .record_cargo_root_creation(
            project,
            target,
            fastgate_home::CargoRootIdentity {
                mount: stamp.mount,
                device: stamp.device,
                inode: stamp.inode,
                born: stamp.born,
                uid: stamp.uid,
                gid: stamp.gid,
                mode: stamp.mode,
            },
            "fixture-creation",
        )
        .unwrap();
}

#[test]
fn a_link_in_the_build_cache_cannot_prove_a_vacant_artifact_root() {
    let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let fixture = tempfile::tempdir_in(scratch.canonicalize().unwrap()).unwrap();
    let checkout = fixture.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let home = Home::open(&Located {
        path: fixture.path().join("home"),
        source: Source::Variable,
    })
    .unwrap();
    let project = ProjectId::explicit("artifact-cut").unwrap();
    let unit = check("clippy", Tool::Clippy, "");
    let target = fastgate_lint::run::clippy_target_dir(&home, &project, &checkout);
    let lint = target.parent().unwrap();
    std::fs::create_dir_all(lint.parent().unwrap()).unwrap();
    let elsewhere = fixture.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(elsewhere, lint).unwrap();

    let roots = Roots::new(&checkout).unwrap();
    assert!(record::cargo_lookup_roots(&roots, &home, &project, &unit, true).is_err());
}

#[test]
fn the_cold_cargo_cut_checks_the_root_and_preserves_a_vacancy() {
    let case = CacheFixture::new();
    let first = case.cut().unwrap();
    first.recheck().unwrap();
    assert!(!case.target.exists());

    let elsewhere = case.checkout.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, &case.target).unwrap();
    assert!(case.cut().is_err());
    assert!(first.recheck().is_err());

    fs::remove_file(&case.target).unwrap();
    fs::create_dir(&case.target).unwrap();
    fs::set_permissions(&case.target, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(case.cut().is_err());
}

#[test]
fn the_cold_cargo_cut_ignores_contents_but_detects_a_new_directory() {
    let case = CacheFixture::new();
    let _written = fastgate_home::entry_dir(&case.target).unwrap();
    let before = case.cut().unwrap();
    symlink("/nowhere", case.target.join("debug")).unwrap();
    fs::write(case.target.join(".cargo-build-lock"), b"old").unwrap();
    before.recheck().unwrap();
    case.cut().unwrap();

    fs::rename(&case.target, case.target.with_extension("old")).unwrap();
    let _written = fastgate_home::entry_dir(&case.target).unwrap();
    assert!(before.recheck().is_err());
}

struct CacheFixture {
    _fixture: tempfile::TempDir,
    checkout: PathBuf,
    home: Home,
    project: ProjectId,
    target: PathBuf,
    unit: Check,
    roots: Roots,
}

impl CacheFixture {
    fn new() -> Self {
        let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let fixture = tempfile::tempdir_in(scratch.canonicalize().unwrap()).unwrap();
        let checkout = fixture.path().join("checkout");
        fs::create_dir(&checkout).unwrap();
        let home = Home::open(&Located {
            path: fixture.path().join("home"),
            source: Source::Variable,
        })
        .unwrap();
        let project = ProjectId::explicit("artifact-cut").unwrap();
        let unit = check("clippy", Tool::Clippy, "");
        let target = fastgate_lint::run::clippy_target_dir(&home, &project, &checkout);
        let (_lint, _written) = home
            .cache_dir(fastgate_home::CacheShare::Lint, &project)
            .unwrap();
        let roots = Roots::new(&checkout).unwrap();
        Self {
            _fixture: fixture,
            checkout,
            home,
            project,
            target,
            unit,
            roots,
        }
    }

    fn cut(&self) -> Result<record::CargoCut, fastgate_walk::Refusal> {
        let (_, cut) =
            record::cargo_lookup_roots(&self.roots, &self.home, &self.project, &self.unit, true)?;
        Ok(cut.expect("the portable lookup has a recipient check"))
    }
}

fn check(name: &str, tool: Tool, root: &str) -> Check {
    Check {
        name: name.into(),
        tool,
        root: root.into(),
        paths: Vec::new(),
        launcher: Vec::new(),
        executable: None,
        version: String::new(),
        project_file: None,
        args: Vec::new(),
    }
}

#[test]
fn an_alias_reset_after_the_live_lookup_refuses_native_landing_credit() {
    let case = CacheFixture::new();
    let config = case.checkout.join("fastgate.toml");
    fs::write(
        &config,
        r#"
[target.lint]
runner = "clippy"
rung = "lint"
version = "0.1.100"
reads = ["**/*.rs"]

[target.types]
runner = "clippy"
rung = "typecheck"
version = "0.1.100"
reads = ["**/*.rs"]
"#,
    )
    .unwrap();
    let loaded = fastgate_config::load(&fastgate_config::LoadOptions::files_only(
        fastgate_config::Find::File(config),
    ))
    .unwrap();
    let store = fastgate_reuse::open_store(&case.home, &case.project).unwrap();
    let job = Job {
        unit: &loaded.config.checks["lint"].unit,
        scope: Scope::Full,
        limit: loaded.config.checks["lint"].timeout,
    };
    let names = super::super::Subjects::of(&loaded, &job).unwrap().targets;
    assert_eq!(names, ["lint", "types"]);
    let resets = ResetStamps::capture(&store, names).unwrap();
    let weak = resets.derive(&mut fastgate_tree::Recipe::new()).unwrap();
    let candidate = Candidate {
        job: &job,
        weak,
        resets,
        facts: Facts::new(),
        required: None,
        portable_cargo: false,
        cargo: None,
    };
    let mut plan = Plan {
        entries: BTreeMap::new(),
        generation: Some(store.generation()),
        validate: Duration::ZERO,
        timing: BatchTiming::default(),
        coverage_time: Duration::ZERO,
    };
    plan.accept(
        &loaded,
        &candidate,
        passing_native_lookup(&candidate, &store),
        &store,
        true,
    );
    assert!(matches!(plan.take(&job), Choice::Hit(_)));
    store.reset_target("types").unwrap();
    plan.accept(
        &loaded,
        &candidate,
        passing_native_lookup(&candidate, &store),
        &store,
        true,
    );
    assert!(matches!(plan.take(&job), Choice::Fresh { why, .. } if why.contains("reset")));
}

fn passing_native_lookup(candidate: &Candidate<'_>, store: &Store) -> Lookup {
    use fastgate_tree::{Check, Counts, Coverage, Label, Lane, PassRecord, Root};
    let mut coverage = Coverage::new();
    coverage
        .cover(
            &Check::new("clippy", "check", "lint").unwrap(),
            Label::new(Root::Checkout, b"src/lib.rs").unwrap(),
        )
        .unwrap();
    let lane = Lane::operational("no read lease").unwrap();
    Lookup::Hit(Box::new(Hit {
        record: PassRecord {
            key: Digest::of(b"key"),
            weak: candidate.weak,
            shape: Digest::of(b"shape"),
            answers: Digest::of(b"answers"),
            coverage: coverage.digest(),
            counts: Counts {
                files: 1,
                checked: 1,
                ..Counts::default()
            },
            lane: lane.clone(),
            run: "native-reset-fixture".into(),
            started_ms: 1,
            finished_ms: 2,
            version: Some(candidate.job.unit.version.clone()),
            producer_checkout: None,
        },
        coverage,
        producer_checkout: fastgate_reuse::ProducerCheckout::Same,
        needs_cross_hedge: false,
        landing_calibrated: false,
        generation: store.generation(),
        lane,
        validate_time: Duration::ZERO,
        rehashed_nodes: 0,
        inputs: None,
    }))
}
