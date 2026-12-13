//! A Rust target's pass is proved by its own judged cases: every case passed or skipped with no
//! retry, the target passed, and nothing of it was itself reused.

use super::proof::judged_pass;
use crate::session::{ReusedPass, TargetReport};
use crate::{CaseId, CaseResult, CaseStatus, Reported, TargetStatus};
use std::time::Duration;

fn case(name: &str) -> crate::verdict::Judged {
    let mut result = CaseResult::new(CaseId(name.into()), Reported::Passed, None);
    result.retries = Some(0);
    crate::verdict::Judged {
        case_key: None,
        result,
        status: CaseStatus::Passed,
        why: None,
    }
}

fn passed(cases: Vec<crate::verdict::Judged>) -> TargetReport {
    TargetReport {
        name: "rust".into(),
        status: TargetStatus::Passed,
        cases,
        reused: None,
        skipped: 1,
        diagnostics: Vec::new(),
        filter_missed: false,
        tool: None,
        filterable: true,
        wall: Duration::ZERO,
        peak_bytes: None,
        build_placement: crate::placement::Placement::Disk("fixture".into()),
        writes: Err("fixture"),
        peak_scope: "none",
        busy: None,
        log: "rust.log".into(),
        parts: Vec::new(),
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
        stale_guard: None,
        compiled_inputs: None,
        phases: Default::default(),
    }
}

#[test]
fn a_complete_zero_retry_pass_is_proved_with_its_cases() {
    let (counts, names) = judged_pass(&passed(vec![case("a one"), case("a two")])).unwrap();
    assert_eq!(counts.passed.get(), 2);
    assert_eq!(counts.skipped, 1);
    assert_eq!(names, ["Passed:a one", "Passed:a two"]);
}

#[test]
fn a_pass_with_a_retry_is_never_proved() {
    let mut retried = case("a flaky");
    retried.result.earlier.push(None);
    assert!(judged_pass(&passed(vec![case("a one"), retried])).is_none());
    let mut counted = case("a counted");
    counted.result.retries = Some(1);
    assert!(judged_pass(&passed(vec![counted])).is_none());
    let mut unknown = case("a unknown");
    unknown.result.retries = None;
    assert!(judged_pass(&passed(vec![unknown])).is_none());
}

#[test]
fn a_failed_empty_or_reused_target_is_never_proved() {
    let mut failed = passed(vec![case("a one")]);
    failed.status = TargetStatus::Failed;
    assert!(judged_pass(&failed).is_none());
    assert!(judged_pass(&passed(Vec::new())).is_none());
    let mut reused = passed(vec![case("a one")]);
    reused.reused = Some(ReusedPass {
        origin: "earlier".into(),
        passed: 1,
    });
    assert!(judged_pass(&reused).is_none());
}

fn rust_run(group: bool) -> fastgate_workspace::config::Run {
    use fastgate_workspace::config::keys::target::RunIgnored;
    use fastgate_workspace::config::{
        DEFAULT_TIMEOUT, Run, RunKind, RustBuild, RustGroup, RustTargets, RustTest,
    };
    Run {
        kind: RunKind::Rust(RustTest {
            build: RustBuild {
                manifest: "Cargo.toml".into(),
                manifest_declared: "Cargo.toml".into(),
                packages: vec!["a".into()],
                features: Vec::new(),
                target_dir: None,
                profile: None,
                settings: Default::default(),
                targets: RustTargets::default(),
                group: group.then(|| {
                    Box::new(RustGroup {
                        members: vec!["a".into(), "b".into()],
                        packages: vec!["a".into(), "b".into()],
                        features: Vec::new(),
                        targets: RustTargets::default(),
                        shares: Vec::new(),
                        build_settings: Default::default(),
                    })
                }),
            },
            doc_only: false,
            case_wrap: Vec::new(),
            filter: None,
            run_ignored: RunIgnored::Default,
            threads: None,
        }),
        cwd: None,
        wrap: Vec::new(),
        env: std::collections::BTreeMap::new(),
        budget: None,
        needs: Vec::new(),
        timeout: DEFAULT_TIMEOUT,
        settings: Default::default(),
        strict_profile_packages: Default::default(),
        explicit_profile_debug: false,
        rust_manifests: Default::default(),
    }
}

/// A target keyed by its planned group whose group build failed elsewhere builds alone, so its
/// pass is never stored under the group's key; a group-built or a lone target's pass is.
#[test]
fn a_pass_built_alone_is_never_stored_under_its_group_key() {
    use super::proof::built_other_than_keyed;
    let grouped = rust_run(true);
    let lone = rust_run(false);
    assert!(built_other_than_keyed(Some(&grouped), Some("alone")));
    assert!(built_other_than_keyed(Some(&grouped), None));
    assert!(!built_other_than_keyed(Some(&grouped), Some("group")));
    assert!(!built_other_than_keyed(Some(&lone), Some("alone")));
    assert!(!built_other_than_keyed(None, None));
}

pub(super) fn snapshot_fixture(rustc: &str, dir: &std::path::Path) -> super::Snapshot {
    use fastgate_cache::declared::{Request, collect_verdict};
    use fastgate_workspace::config::load::{Find, LoadOptions, load};
    use std::time::{Duration, Instant};

    let loaded = load(&LoadOptions::files_only(Find::File(
        dir.join("fastgate.toml"),
    )))
    .unwrap();
    let repo = fastgate_workspace::git::Repo::open(&loaded.root).unwrap();
    let req = Request {
        root: &loaded.root,
        cwd: &loaded.root,
        protected_dirs: &[],
        compiled: &loaded.compiled,
        targets: ["a"].into(),
        tools: &[],
        configs: &[],
        search: std::ffi::OsStr::new(""),
        project: &loaded.project,
        repo: Some(&repo),
    };
    let inputs = collect_verdict(&req, &[], Instant::now() + Duration::from_secs(4)).unwrap();
    super::Snapshot {
        inputs,
        facts: vec![("rustc".into(), rustc.into())],
    }
}

fn assert_shared_refused(
    shared: &crate::contract::SharedBuild,
    before: &super::Snapshot,
    coord: Option<&str>,
    expected: Option<super::SharedChange>,
    must_hold: &str,
    must_not_hold: Option<&str>,
) {
    let (why, change) = super::proof::shared_build_check(shared, before, coord).expect("refused");
    assert_eq!(change, expected, "{why}");
    assert!(why.contains(must_hold), "{why}");
    if let Some(banned) = must_not_hold {
        assert!(!why.contains(banned), "{why}");
    }
}

#[test]
fn shared_build_check_requires_matching_coordinator_digest_and_compiler() {
    use super::SharedChange;
    use super::proof::shared_build_check;
    use crate::contract::SharedBuild;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fastgate.toml"),
        "[target.a]\nrunner = 'command'\ncommand = ['true']\ncache-inputs = 'declared'\nreads = ['in.txt']\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@e.invalid",
            "commit",
            "-qm",
            "init",
        ],
    ] {
        let out = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    let snap1 = snapshot_fixture("rustc 1.100.1", dir.path());
    let digest1 = snap1.digest();
    assert_eq!(digest1.len(), 129);

    std::thread::sleep(Duration::from_millis(25));
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    let snap2 = snapshot_fixture("rustc 1.100.1", dir.path());
    let snap2_other_rustc = snapshot_fixture("rustc 1.100.2", dir.path());
    assert_ne!(digest1, snap2.digest());
    assert_eq!(snap2.inputs_digest(), snap2_other_rustc.inputs_digest());
    assert_ne!(snap2.digest(), snap2_other_rustc.digest());

    let same = SharedBuild {
        compiler: Some("rustc 1.100.1".into()),
    };
    let other = SharedBuild {
        compiler: Some("rustc 1.100.2".into()),
    };
    let unknown = SharedBuild { compiler: None };

    assert_shared_refused(&same, &snap2, None, None, "starting snapshot", None);
    assert_shared_refused(
        &same,
        &snap2,
        Some(&digest1),
        Some(SharedChange::Files),
        "files changed",
        Some("compiler"),
    );
    assert_shared_refused(
        &other,
        &snap2_other_rustc,
        Some(&snap2.digest()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(&snap2.digest()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &unknown,
        &snap2,
        Some(&snap2.digest()),
        Some(SharedChange::Compiler),
        "compiler changed",
        Some("files"),
    );
    assert_shared_refused(
        &other,
        &snap2,
        Some(&digest1),
        Some(SharedChange::Both),
        "files and compiler changed",
        None,
    );
    assert_eq!(
        shared_build_check(&same, &snap2, Some(&snap2.digest())),
        None
    );
}
