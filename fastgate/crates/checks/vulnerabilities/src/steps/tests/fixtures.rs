use crate::check::{Checked, Lockfile, Match, Outcome};
use crate::list::Kind;
use crate::lockfile;
use crate::report::{Accept, Policy, Report};
use crate::severity::Severity;
use crate::steps::Step;

pub(super) fn found(package: &str, version: &str, fixed: Option<&str>) -> Match {
    Match {
        package: package.to_owned(),
        version: version.to_owned(),
        kind: Kind::Vulnerability,
        severity: Some(Severity::High),
        ids: vec![format!("id-{package}")],
        title: String::new(),
        fixed: fixed.map(str::to_owned),
        development: false,
        by: None,
        certain: true,
    }
}

pub(super) fn file(path: &str, matches: Vec<Match>) -> Lockfile {
    let name = path.rsplit('/').next().expect("a file name");
    Lockfile {
        path: path.to_owned(),
        language: lockfile::kind(name).expect("a lockfile").0,
        key: None,
        outcome: Outcome::Read {
            packages: matches.len(),
            elsewhere: 0,
            matches,
        },
    }
}

pub(super) fn judge(lockfiles: Vec<Lockfile>, policy: &Policy) -> Report {
    let checked = Checked {
        lockfiles,
        ..Checked::default()
    };
    Report::new(checked, policy, 0)
}

pub(super) fn only(path: &str, matches: Vec<Match>) -> Step {
    let mut steps = judge(vec![file(path, matches)], &Policy::default()).steps;
    assert_eq!(steps.len(), 1, "{path}: {steps:?}");
    steps.remove(0)
}

/// Add one of each kind of finding that should stay out of the steps.
pub(super) fn with_exceptions(mut matches: Vec<Match>) -> Report {
    let mut notice = found("notice", "1", None);
    notice.kind = Kind::Notice;
    let mut uncertain = found("unknown", "1", None);
    uncertain.certain = false;
    matches.extend([notice, uncertain, found("accepted", "1", Some("1.1"))]);
    let policy = Policy {
        accept: vec![Accept {
            id: "id-accepted".to_owned(),
            package: None,
            reason: "not reached".to_owned(),
            until: "2027-01-01".to_owned(),
            over: false,
        }],
        ..Policy::default()
    };
    judge(vec![file("Cargo.lock", matches)], &policy)
}
