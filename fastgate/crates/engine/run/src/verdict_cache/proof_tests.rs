//! A Rust target's pass is proved by its own judged cases: every case passed or skipped with no
//! retry, the target passed, and nothing of it was itself reused.

use super::proof;
use crate::session::{ReusedPass, TargetReport};
use crate::{CaseId, CaseResult, CaseStatus, Reported, TargetStatus};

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

fn judged_pass(
    target: &TargetReport,
) -> Option<(fastgate_cache::ordinary::PassCounts, Vec<String>)> {
    proof::judged_pass(target, CaseResult::retry_free)
}

fn passed(cases: Vec<crate::verdict::Judged>) -> TargetReport {
    TargetReport {
        cases,
        skipped: 1,
        ..TargetReport::unmeasured("rust", TargetStatus::Passed, "rust.log".into(), "fixture")
    }
}

#[test]
fn a_complete_zero_retry_pass_is_proved_with_its_cases() {
    let (counts, names) = judged_pass(&passed(vec![case("a one"), case("a two")])).unwrap();
    assert_eq!(counts.passed.get(), 2);
    assert_eq!(counts.skipped, 1);
    assert_eq!(names, ["a one", "a two"]);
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

/// A JUnit report without a word of retries is a pass like a command's exit code, but one that
/// shows a retry never is.
#[test]
fn a_report_that_says_nothing_of_retries_is_kept_and_one_that_shows_one_is_not() {
    let kept = |case: crate::verdict::Judged| {
        proof::judged_pass(&passed(vec![case]), CaseResult::shows_no_retry).is_some()
    };
    let mut silent = case("a silent");
    silent.result.retries = None;
    assert!(kept(silent));
    let mut marked = case("a marked");
    marked.result.retry_count_unknown = true;
    assert!(!kept(marked));
    let mut counted = case("a counted");
    counted.result.retries = Some(1);
    assert!(!kept(counted));
    let mut retried = case("a retried");
    retried.result.retries = None;
    retried.result.earlier.push(None);
    assert!(!kept(retried));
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
        after_steps: None,
        chosen: None,
    });
    assert!(judged_pass(&reused).is_none());
}

fn rust_run(group: bool) -> fastgate_workspace::config::Run {
    use fastgate_workspace::config::keys::target::RunIgnored;
    use fastgate_workspace::config::{
        DEFAULT_TIMEOUT, Run, RunKind, RustBuild, RustGroup, RustTargets, RustTest,
    };
    Run {
        resource_env: Default::default(),
        requests: Default::default(),
        skips: Vec::new(),
        database: None,
        resources: Vec::new(),
        connections_per_case: None,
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
                        guests: Vec::new(),
                        build_settings: Default::default(),
                        only_held: false,
                        guest: false,
                    })
                }),
            },
            doc_only: false,
            case_wrap: Vec::new(),
            filter: None,
            case_prefixes: Vec::new(),
            names: Default::default(),
            flags: Vec::new(),
            run_ignored: RunIgnored::Default,
            parallel: true,
            data_readers: None,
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
    let mut either = rust_run(true);
    if let fastgate_workspace::config::RunKind::Rust(rust) = &mut either.kind {
        rust.build.group.as_mut().expect("a group").guest = true;
    }
    assert!(!built_other_than_keyed(Some(&either), Some("alone")));
    assert!(!built_other_than_keyed(Some(&either), Some("group")));
    assert!(built_other_than_keyed(Some(&either), None));
    assert!(!built_other_than_keyed(None, None));
}
