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
