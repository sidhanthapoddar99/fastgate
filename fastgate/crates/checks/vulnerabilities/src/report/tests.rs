use super::*;
use crate::check::Lockfile;
use crate::list::ListState;

const NOW: u64 = 100 * 24 * 60 * 60 * 1000;

fn found(id: &str, severity: Option<Severity>) -> Match {
    Match {
        package: "web".to_owned(),
        version: "1.0.0".to_owned(),
        kind: Kind::Vulnerability,
        severity,
        ids: vec![id.to_owned(), "CVE-1".to_owned()],
        title: String::new(),
        fixed: None,
        development: false,
        by: None,
        certain: true,
    }
}

fn checked(matches: Vec<Match>) -> Checked {
    let state = ListState {
        refreshed_ms: Some(NOW),
        ..ListState::default()
    };
    Checked {
        lockfiles: vec![Lockfile {
            path: "Cargo.lock".to_owned(),
            language: Language::Rust,
            key: None,
            outcome: Outcome::Read {
                packages: 9,
                elsewhere: 0,
                matches,
            },
        }],
        without_lockfile: Vec::new(),
        lists: vec![(Language::Rust, state)],
        excluded: Vec::new(),
        of_others: 0,
        unread: Vec::new(),
    }
}

fn fail_on(severity: Severity) -> Policy {
    Policy {
        fail_on: Some(severity),
        ..Policy::default()
    }
}

fn judge(checked: Checked, policy: &Policy) -> Report {
    Report::new(checked, policy, NOW)
}

#[test]
fn a_finding_is_red_only_from_the_severity_the_project_names() {
    let of = || checked(vec![found("GHSA-1", Some(Severity::High))]);
    assert_eq!(judge(of(), &Policy::default()).verdict, Verdict::Passed);
    assert_eq!(
        judge(of(), &fail_on(Severity::Critical)).verdict,
        Verdict::Passed
    );
    let red = judge(of(), &fail_on(Severity::High));
    assert_eq!(red.verdict, Verdict::Red);
    assert_eq!(red.counts(), [(Some(Severity::High), 1)]);
    let mut development = found("GHSA-1", Some(Severity::High));
    development.development = true;
    let policy = Policy {
        development: false,
        ..fail_on(Severity::Low)
    };
    assert_eq!(
        judge(checked(vec![development]), &policy).verdict,
        Verdict::Passed
    );
    let mut notice = found("RUSTSEC-1", Some(Severity::High));
    notice.kind = Kind::Notice;
    let report = judge(checked(vec![notice]), &fail_on(Severity::Low));
    assert_eq!(
        (report.verdict, report.open().count()),
        (Verdict::Passed, 0)
    );
}

#[test]
fn an_accepted_finding_stays_visible_and_counts_again_when_its_day_comes() {
    let accept = |id: &str, package: Option<&str>, over| Accept {
        id: id.to_owned(),
        package: package.map(str::to_owned),
        reason: "not reached".to_owned(),
        until: "2027-01-01".to_owned(),
        over,
    };
    let judge = |accept: Vec<Accept>| {
        let policy = Policy {
            accept,
            ..fail_on(Severity::Low)
        };
        judge(
            checked(vec![found("GHSA-1", Some(Severity::High))]),
            &policy,
        )
    };
    let accepted = judge(vec![accept("cve-1", None, false)]);
    assert_eq!(accepted.verdict, Verdict::Passed);
    assert!(accepted.findings[0].accepted.is_some() && accepted.counts().is_empty());
    assert_eq!(
        judge(vec![accept("GHSA-1", Some("web"), false)]).verdict,
        Verdict::Passed
    );
    assert_eq!(
        judge(vec![accept("GHSA-1", Some("other"), false)]).verdict,
        Verdict::Red
    );
    let over = judge(vec![accept("GHSA-1", None, true)]);
    assert_eq!(over.verdict, Verdict::Red);
    assert!(
        over.findings[0].accepted.is_some(),
        "it says that the day has come"
    );
}

#[test]
fn a_loose_version_is_named_and_stops_no_gate_unless_all_it_can_mean_is_affected() {
    let step = |version: &str, certain| {
        let mut found = found("GHSA-1", Some(Severity::High));
        found.version = version.to_owned();
        found.certain = certain;
        let mut checked = checked(vec![found]);
        checked.lockfiles[0].language = Language::GithubActions;
        judge(checked, &fail_on(Severity::High))
    };
    let some = step("v4", false);
    assert_eq!(some.verdict, Verdict::Passed);
    assert_eq!(
        (some.unknown.len(), some.counts().len(), some.steps.len()),
        (0, 0, 0)
    );
    assert_eq!(Vec::from_iter(some.loose()), ["web v4 (every 4.x)"]);
    let said = "web v4 (every 4.x): only some of these versions are affected";
    assert_eq!(some.not_checked, [said]);
    let every = step("v4", true);
    assert_eq!(every.verdict, Verdict::Red);
    assert!(every.loose().is_empty() && every.not_checked.is_empty());
    // A whole version that cannot be compared still stops it.
    assert_eq!(step("v4.1.2", false).verdict, Verdict::Unknown);
}

#[test]
fn a_form_that_nothing_reads_is_said_and_stops_no_gate() {
    let mut checked = checked(Vec::new());
    checked.unread = vec!["11 images".to_owned()];
    let report = judge(checked, &fail_on(Severity::Low));
    assert_eq!(report.verdict, Verdict::Passed);
    assert_eq!(report.not_checked, ["11 images"]);
}

#[test]
fn whatever_was_not_checked_is_unknown_and_names_its_way_out() {
    let unknown = |checked, policy: &Policy| {
        let report = judge(checked, policy);
        assert_eq!(report.verdict, Verdict::Unknown, "{report:?}");
        let [unknown] = &report.unknown[..] else {
            panic!("{report:?}")
        };
        (unknown.why.clone(), unknown.settle.clone())
    };
    let plain = Policy::default();
    let mut never = checked(Vec::new());
    never.lists[0].1.refreshed_ms = None;
    never.lockfiles[0].outcome = Outcome::NoList;
    assert!(unknown(never, &plain).1.contains(REFRESH));
    let mut old = checked(Vec::new());
    old.lists[0].1.refreshed_ms = Some(NOW - 9 * 24 * 60 * 60 * 1000);
    assert!(unknown(old, &plain).0.contains("9 days old"));
    let mut broken = checked(Vec::new());
    broken.lockfiles[0].outcome = Outcome::Unknown("it is not TOML".to_owned());
    assert!(unknown(broken, &plain).1.contains("exclude"));
    let mut alone = checked(Vec::new());
    alone
        .without_lockfile
        .push(("tool/pyproject.toml".to_owned(), Language::Python));
    assert!(unknown(alone, &plain).1.contains("tool/pyproject.toml"));
    // A missing severity matters only to a project that has a rule about it.
    let unrated = || checked(vec![found("GHSA-1", None)]);
    assert_eq!(judge(unrated(), &plain).verdict, Verdict::Passed);
    assert!(
        unknown(unrated(), &fail_on(Severity::Critical))
            .1
            .contains("accept GHSA-1")
    );
    let mut odd = found("GHSA-1", Some(Severity::Low));
    odd.certain = false;
    for policy in [plain, fail_on(Severity::Low)] {
        let (why, _) = unknown(checked(vec![odd.clone()]), &policy);
        assert!(why.contains("affected"), "{why}");
    }
}

#[test]
fn a_red_finding_wins_over_what_is_unknown() {
    let mut both = checked(vec![found("GHSA-1", Some(Severity::High))]);
    both.without_lockfile
        .push(("a/package.json".to_owned(), Language::Npm));
    let report = judge(both, &fail_on(Severity::High));
    assert_eq!((report.verdict, report.unknown.len()), (Verdict::Red, 1));
}
