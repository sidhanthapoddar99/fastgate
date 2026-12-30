mod fixtures;

use super::Act::{Raise, Remove, Update, Wait};
use crate::language::Language::{Dotnet, Go, Npm, Python, Rust};
use crate::list::Kind::{Malware, Vulnerability};
use crate::report::Policy;
use crate::severity::Severity::{Critical, High, Low};
use crate::version;
use fixtures::{file, found, judge, only, with_exceptions};

#[test]
fn a_near_fix_keeps_the_first_nonzero_release_number() {
    for (language, from, to, near) in [
        (Rust, "1.2.0", "1.4.1", true),
        (Npm, "0.3.1", "0.3.2", true),
        (Rust, "0.3.1", "0.4.0", false),
        (Npm, "0.0.3", "0.0.4", false),
        (Rust, "0.0.0", "0.0.1", false),
        (Dotnet, "0.0.3.0", "0.0.3.1", true),
        (Python, "1!0.3rc1", "1!0.3.post1", true),
        (Python, "0.3.1", "0.4", false),
        (Python, "1.2", "1!1.3", false),
        (Go, "v0.3.1", "1.0.0", true),
        (Go, "unknown", "1.0.0", false),
        (Rust, "1.0.0", "unknown", false),
    ] {
        assert_eq!(version::near(language, from, to), near, "{from} to {to}");
    }
}

#[test]
fn the_kind_and_the_fix_choose_the_act() {
    for (kind, fixed, act) in [
        (Malware, None, Remove),
        (Malware, Some("1.2.1"), Remove),
        (Vulnerability, None, Wait),
        (Vulnerability, Some("1.2.1"), Update),
        (Vulnerability, Some("2.0.0"), Raise),
    ] {
        let mut hit = found("web", "1.2.0", fixed);
        hit.kind = kind;
        hit.by = Some("app".to_owned());
        let step = only("Cargo.lock", vec![hit]);
        assert_eq!(step.act, act);
        assert_eq!(step.command.is_some(), act == Update);
        assert_eq!(step.parent.as_deref(), (act == Raise).then_some("app"));
        assert_eq!(step.packages[0].by.as_deref(), Some("app"));
        assert_eq!(step.packages[0].to.as_deref(), fixed);
    }
}

#[test]
fn one_update_per_lockfile_keeps_the_worst_first_and_the_latest_fix() {
    let mut low = found("a", "1.0.0", Some("1.1.0"));
    low.severity = Some(Low);
    low.development = true;
    let web = found("web", "1.2.0", Some("1.9.0"));
    let mut later = found("web", "1.2.0", Some("1.10.0"));
    later.severity = None;
    let files = vec![
        file("a/Cargo.lock", vec![low.clone()]),
        file("z/Cargo.lock", vec![low, later, web]),
    ];
    let policy = Policy {
        fail_on: Some(High),
        ..Policy::default()
    };
    let steps = judge(files, &policy).steps;
    assert_eq!(steps.len(), 2);
    let step = &steps[0];
    assert_eq!(step.lockfile, "z/Cargo.lock");
    assert!(step.red && !step.development);
    assert_eq!((step.severity, step.findings), (Some(High), 3));
    assert_eq!(step.packages.len(), 2);
    assert_eq!(step.packages[0].package, "web");
    assert_eq!(step.packages[0].to.as_deref(), Some("1.10.0"));
    let command = "cargo update web@1.2.0 a@1.0.0";
    assert_eq!(step.command.as_deref(), Some(command));
    assert!(steps[1].development && !steps[1].red);
}

#[test]
fn raises_share_a_parent_or_fall_back_to_the_package() {
    let mut matches = Vec::new();
    for (package, version, parent) in [
        ("a", "1.0", Some("app")),
        ("b", "1.0", Some("app")),
        ("c", "1.0", Some("other")),
        ("d", "1.0", None),
        ("d", "1.1", None),
        ("e", "1.0", None),
    ] {
        let mut hit = found(package, version, Some("2.0"));
        hit.by = parent.map(str::to_owned);
        matches.push(hit);
    }
    let steps = judge(vec![file("bun.lock", matches)], &Policy::default()).steps;
    let groups: Vec<_> = steps
        .iter()
        .map(|s| (s.parent.as_deref(), s.packages.len()))
        .collect();
    let expected = [(Some("app"), 2), (None, 2), (None, 1), (Some("other"), 1)];
    assert_eq!(groups, expected);
}

#[test]
fn remove_and_wait_group_only_one_package_version_at_a_time() {
    for (kind, act) in [(Malware, Remove), (Vulnerability, Wait)] {
        let mut matches = Vec::new();
        for (name, version) in [("a", "1"), ("a", "1"), ("a", "2"), ("b", "1")] {
            let mut hit = found(name, version, None);
            hit.kind = kind;
            matches.push(hit);
        }
        let steps = judge(vec![file("Cargo.lock", matches)], &Policy::default()).steps;
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].findings, 2);
        assert!(steps.iter().all(|s| s.act == act && s.packages.len() == 1));
    }
}

#[test]
fn one_version_can_need_an_update_and_still_have_a_finding_to_wait_for() {
    let update = found("web", "1.0", Some("1.1"));
    let wait = found("web", "1.0", None);
    let files = vec![file("Cargo.lock", vec![wait, update])];
    let steps = judge(files, &Policy::default()).steps;
    assert_eq!(steps.len(), 2);
    for (step, act, to) in [(&steps[0], Update, Some("1.1")), (&steps[1], Wait, None)] {
        assert_eq!((step.act, step.findings), (act, 1));
        assert_eq!(step.packages[0].to.as_deref(), to);
    }
}

#[test]
fn steps_put_what_stops_the_gate_first_and_break_ties_by_path_and_name() {
    let mut matches = Vec::new();
    for (name, severity, development, fixed) in [
        ("dev", Some(Critical), true, Some("2")),
        ("unrated", None, false, Some("2")),
        ("low", Some(Low), false, Some("2")),
        ("a-wait", Some(High), false, None),
        ("b", Some(High), false, Some("2")),
        ("a", Some(High), false, Some("2")),
        ("many", Some(High), false, Some("2")),
        ("many", Some(High), false, Some("2")),
        ("red", Some(Critical), false, Some("2")),
    ] {
        let mut hit = found(name, "1", fixed);
        hit.severity = severity;
        hit.development = development;
        matches.push(hit);
    }
    let mut harmful = found("harmful", "1", None);
    harmful.kind = Malware;
    harmful.development = true;
    matches.push(harmful);
    let files = vec![
        file("b/Cargo.lock", matches),
        file("a/Cargo.lock", vec![found("z", "1", Some("2"))]),
    ];
    let policy = Policy {
        fail_on: Some(Critical),
        development: false,
        ..Policy::default()
    };
    let steps = judge(files, &policy).steps;
    let names = steps.iter().map(|s| s.packages[0].package.as_str());
    let expected = "red harmful many z a b a-wait low unrated dev";
    assert_eq!(names.collect::<Vec<_>>().join(" "), expected);
}

#[test]
fn the_lockfile_chooses_one_command_or_none() {
    let uv = "uv lock --upgrade-package a --upgrade-package b";
    for (path, expected) in [
        ("sub/Cargo.lock", Some("cargo update a@1.2.0 b@2.0.0")),
        ("bun.lock", Some("bun update a b")),
        ("package-lock.json", Some("npm update a b")),
        ("npm-shrinkwrap.json", Some("npm update a b")),
        ("pnpm-lock.yaml", Some("pnpm update a b --no-save")),
        ("uv.lock", Some(uv)),
        ("poetry.lock", Some("poetry update a b")),
        ("go.mod", Some("go get a@v1.2.3 b@v2.0.1")),
        ("yarn.lock", None),
        ("requirements-dev.txt", None),
        ("packages.lock.json", None),
        ("bun.lockb", None),
    ] {
        let a = found("a", "1.2.0", Some("1.2.3"));
        let b = found("b", "2.0.0", Some("2.0.1"));
        let step = only(path, vec![a, b]);
        assert_eq!(step.act, Update, "{path}");
        assert_eq!(step.command.as_deref(), expected, "{path}");
    }
}

#[test]
fn two_versions_need_two_cargo_arguments_but_one_name_or_go_target() {
    for (path, expected) in [
        ("Cargo.lock", "cargo update a@1.0.0 a@1.1.0"),
        ("package-lock.json", "npm update a"),
        ("uv.lock", "uv lock --upgrade-package a"),
        ("go.mod", "go get a@v1.10.0"),
    ] {
        let a = found("a", "1.0.0", Some("1.10.0"));
        let b = found("a", "1.1.0", Some("1.9.0"));
        let step = only(path, vec![a, b]);
        assert_eq!(step.packages.len(), 2);
        assert_eq!(step.command.as_deref(), Some(expected), "{path}");
    }
}

#[test]
fn one_odd_word_withholds_the_whole_command() {
    for (path, name, version, fixed) in [
        ("bun.lock", "a;b", "1", "1.3"),
        ("package-lock.json", "--help", "1", "1.3"),
        ("package-lock.json", "~/web", "1", "1.3"),
        ("pnpm-lock.yaml", "two words", "1", "1.3"),
        ("uv.lock", "café", "1", "1.3"),
        ("Cargo.lock", "web", "1.2.0-a;b", "1.3"),
        ("go.mod", "example.com/web", "v1.2.0", "1.3.0-a;b"),
    ] {
        let other = found("other", "1", Some("1.2"));
        let step = only(path, vec![other, found(name, version, Some(fixed))]);
        assert_eq!((step.act, step.findings), (Update, 2));
        assert_eq!(step.command, None, "{path}");
    }
    let scoped = found("@org/a-b_c.1+~", "1", Some("1.1"));
    let step = only("bun.lock", vec![scoped]);
    assert_eq!(step.command.as_deref(), Some("bun update @org/a-b_c.1+~"));
}

#[test]
fn accepted_findings_notices_and_uncertain_findings_have_no_step() {
    let report = with_exceptions(Vec::new());
    assert_eq!(report.findings.len(), 3);
    assert_eq!(report.unknown.len(), 1);
    assert!(report.steps.is_empty());
    let json = serde_json::to_value(report).expect("a report");
    assert_eq!(json["steps"], serde_json::json!([]));
}

#[test]
fn the_steps_count_every_open_certain_finding_once() {
    let mut harmful = found("bad", "1", None);
    harmful.kind = Malware;
    let report = with_exceptions(vec![
        harmful,
        found("web", "1", Some("1.1")),
        found("web", "1", Some("1.2")),
        found("web", "1", Some("2")),
        found("web", "1", None),
    ]);
    let certain = report.open().filter(|f| f.found.certain).count();
    let total: usize = report.steps.iter().map(|s| s.findings).sum();
    assert_eq!((certain, report.steps.len()), (5, 4));
    assert_eq!(total, certain);
}
