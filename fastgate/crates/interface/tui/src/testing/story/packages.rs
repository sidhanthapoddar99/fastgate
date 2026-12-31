//! What the lists say of the story's packages. Every package, advisory and version is made up.

use super::{AGENT_KS, CSWAP, DOCS, FASTGATE, HARBOR, NOW, at, tree};
use fastgate_status::{
    AcceptedFinding, AffectedPackage, CheckedKeys, FindingKind, KnownVulnerability, NotKnown,
    PackageAction, PackageVerdict, ProjectVulnerabilities, SecretChecks, Severity, Vulnerabilities,
    VersionNamed, VulnerabilityList, WhatToDo,
};

const API: &str = "services/api/uv.lock";
const WEB: &str = "web/bun.lock";

pub(super) fn secrets() -> SecretChecks {
    SecretChecks {
        checkouts: vec![CheckedKeys {
            project: HARBOR.into(),
            root: tree(HARBOR, "slot-1"),
            at_ms: at(0, "14:27") as u64,
            fail: true,
            findings: Vec::new(),
            more: 0,
            less_sure: 0,
            excluded: 0,
            binary: 0,
            large: 0,
            left_out: 0,
            closed: 0,
            unknown: None,
        }],
        read_at_ms: NOW as u64 - 400,
    }
}

pub(super) fn vulnerabilities() -> Vulnerabilities {
    let list = |language: &str, refreshed_ms: Option<i64>, error: Option<&str>| VulnerabilityList {
        language: language.into(),
        refreshed_ms: refreshed_ms.map(|ms| ms as u64),
        error: error.map(Into::into),
    };
    Vulnerabilities {
        projects: vec![fastgate(), harbor(), notebook(), lumen(), docs()],
        lists: vec![
            list("Rust", Some(at(0, "09:14")), None),
            list("npm", Some(at(0, "09:14")), None),
            list("Python", Some(at(0, "09:15")), None),
            list("Go", None, Some("the server answered 503")),
        ],
        refresh_days: 1,
        read_at_ms: NOW as u64 - 400,
    }
}

fn checked(project: &str, slot: &str, when: i64) -> ProjectVulnerabilities {
    ProjectVulnerabilities {
        project: project.into(),
        root: tree(project, slot),
        checked_ms: when as u64,
        verdict: PackageVerdict::Passed,
        fail_on: None,
        findings: Vec::new(),
        steps: Vec::new(),
        unknown: Vec::new(),
        lockfiles: 1,
        packages: 0,
        ci_files: 0,
        ci_steps: 0,
        excluded: Vec::new(),
        not_checked: Vec::new(),
    }
}

/// A finding of a package in one lockfile: `name version`, its ID and the version that fixes it.
fn found(
    package: &str,
    severity: Option<Severity>,
    id: &str,
    fixed: Option<&str>,
    title: &str,
) -> KnownVulnerability {
    let (name, version) = package.split_once(' ').expect("a name and a version");
    KnownVulnerability {
        package: name.into(),
        version: version.into(),
        kind: FindingKind::Vulnerability,
        severity,
        ids: vec![id.into()],
        title: title.into(),
        fixed: fixed.map(Into::into),
        development: false,
        by: Some(name.into()),
        certain: true,
        loose: false,
        named: VersionNamed::default(),
        language: "npm".into(),
        lockfile: WEB.into(),
        red: false,
        accepted: None,
    }
}

/// The story gives one finding per package, the worst first.
fn step(act: PackageAction, findings: &[&KnownVulnerability], command: Option<&str>) -> WhatToDo {
    let first = findings[0];
    let packages = findings.iter().map(|f| AffectedPackage {
        package: f.package.clone(),
        version: f.version.clone(),
        to: f.fixed.clone(),
        by: f.by.clone(),
        named: f.named.clone(),
    });
    WhatToDo {
        act,
        language: first.language.clone(),
        lockfile: first.lockfile.clone(),
        command: command.map(Into::into),
        parent: match act {
            PackageAction::Raise => first.by.clone(),
            _ => None,
        },
        packages: packages.collect(),
        findings: findings.len(),
        severity: first.severity,
        development: findings.iter().all(|f| f.development),
        red: findings.iter().any(|f| f.red),
    }
}

fn harbor_open() -> [KnownVulnerability; 4] {
    use Severity::{Critical, High, Medium};
    let mut parser = found(
        "tinyxml-reader 2.4.1",
        Some(Critical),
        "GHSA-aaaa-2222-bbbb",
        Some("2.4.3"),
        "A crafted document runs code while it is read",
    );
    parser.red = true;
    parser.ids.push("CVE-2026-90001".into());
    parser.by = Some("feed-import".into());
    let mut route = found(
        "pathmatch 6.2.0",
        Some(High),
        "GHSA-cccc-3333-dddd",
        Some("6.3.0"),
        "A long address keeps one processor core busy for minutes",
    );
    (route.red, route.by) = (true, Some("router-core".into()));
    let mut date = found(
        "datewords 1.9.0",
        Some(Medium),
        "GHSA-eeee-4444-ffff",
        None,
        "A date from outside can change shared settings",
    );
    (date.lockfile, date.language, date.development) = (API.into(), "Python".into(), true);
    let mut unrated = found(
        "inkblot 0.7.2",
        None,
        "GHSA-gggg-5555-hhhh",
        Some("0.8.0"),
        "A picture can read past the end of its buffer",
    );
    unrated.by = Some("canvas-ink".into());
    [parser, route, date, unrated]
}

fn harbor_aside() -> [KnownVulnerability; 2] {
    let mut accepted = found(
        "argsplit 1.2.5",
        Some(Severity::High),
        "GHSA-jjjj-6666-kkkk",
        Some("1.2.6"),
        "An option name can change shared settings",
    );
    accepted.accepted = Some(AcceptedFinding {
        reason: "only the build script reads it, with our own arguments".into(),
        until: "2027-03-01".into(),
        over: false,
    });
    let mut notice = found(
        "leftfill 1.3.0",
        Some(Severity::Low),
        "GHSA-mmmm-7777-nnnn",
        None,
        "Nobody maintains it any more",
    );
    notice.kind = FindingKind::Notice;
    [accepted, notice]
}

fn harbor() -> ProjectVulnerabilities {
    use PackageAction::{Raise, Update, Wait};
    let [parser, route, date, unrated] = harbor_open();
    let [accepted, notice] = harbor_aside();
    let command = "bun update tinyxml-reader pathmatch";
    ProjectVulnerabilities {
        verdict: PackageVerdict::Red,
        fail_on: Some(Severity::High),
        steps: vec![
            step(Update, &[&parser, &route], Some(command)),
            step(Raise, &[&unrated], None),
            step(Wait, &[&date], None),
        ],
        findings: vec![parser, route, date, unrated, accepted, notice],
        unknown: vec![NotKnown {
            path: Some("tools/report/package.json".into()),
            why: "no lockfile beside it says which versions it installs".into(),
            settle: "commit its lockfile, or leave it out with `exclude`".into(),
        }],
        lockfiles: 3,
        packages: 1_214,
        excluded: vec!["examples/old/package-lock.json".into()],
        not_checked: vec!["npm's history of malicious packages, which is off by default".into()],
        ..checked(HARBOR, "slot-1", at(0, "14:27"))
    }
}

fn fastgate() -> ProjectVulnerabilities {
    ProjectVulnerabilities {
        fail_on: Some(Severity::High),
        packages: 312,
        ..checked(FASTGATE, "slot-3", at(0, "14:31"))
    }
}

fn notebook() -> ProjectVulnerabilities {
    let mut server = found(
        "smallserve 5.1.0",
        Some(Severity::Medium),
        "GHSA-pppp-8888-qqqq",
        Some("5.1.4"),
        "A folder outside the site can be listed",
    );
    server.lockfile = "bun.lock".into();
    ProjectVulnerabilities {
        steps: vec![step(
            PackageAction::Update,
            &[&server],
            Some("bun update smallserve"),
        )],
        findings: vec![server],
        packages: 846,
        ..checked(AGENT_KS, "main", at(0, "11:02"))
    }
}

fn lumen() -> ProjectVulnerabilities {
    ProjectVulnerabilities {
        verdict: PackageVerdict::Unknown,
        fail_on: Some(Severity::Critical),
        unknown: vec![NotKnown {
            path: None,
            why: "the list for Go was never read here; the last refresh failed: the server \
                  answered 503"
                .into(),
            settle: "run `fastgate vulnerabilities refresh`".into(),
        }],
        packages: 41,
        not_checked: vec![
            "Go's standard library, because go.mod does not name the Go that builds".into(),
        ],
        ..checked(CSWAP, "main", at(1, "17:40"))
    }
}

fn docs() -> ProjectVulnerabilities {
    ProjectVulnerabilities {
        packages: 97,
        ..checked(DOCS, "main", at(6, "10:20"))
    }
}
