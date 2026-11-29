//! A wrong port must fail: each test changes Studio's fast-gate.toml or a plan in one place and
//! checks that the harness reports it.

use fast_gate_parity::compare::{case, compare};
use fast_gate_parity::studio::Studio;
use fast_gate_parity::{arms, explained, side};
use std::fs;

#[test]
fn a_wrong_port_of_an_arm_whose_file_is_gone_is_caught() {
    let studio = Studio::locate();
    let wrong = mutated(
        &studio,
        "[group.editor-shortcuts-contract]\nreaches = [\"platform-api\", \"shared\", \"jacquard-frontend\"]",
        "[group.editor-shortcuts-contract]\nreaches = [\"shared\", \"jacquard-frontend\"]",
    );
    let path = "apps/packages/contracts/editor-shortcuts.json";
    let report = compare(
        "mutation-gone-arm",
        &studio,
        &wrong,
        &[case(path, vec![path.into()])],
    );
    assert!(
        !report.passes(),
        "dropping the reach to platform-api must fail"
    );
}

/// Studio's fast-gate.toml with one edit, loaded from a temporary file.
fn mutated(studio: &Studio, from: &str, to: &str) -> fast_gate_select::Compiled {
    let text = fs::read_to_string(studio.root.join("fast-gate.toml")).expect("fast-gate.toml");
    let wrong = text.replacen(from, to, 1);
    assert_ne!(wrong, text, "the mutation `{from}` applies");
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let file = tmp.path().join("fast-gate.toml");
    fs::write(&file, wrong).expect("the mutated file");
    side::load_file(&file)
}

#[test]
fn a_wrong_owner_is_caught_as_a_missing_target() {
    let studio = Studio::locate();
    let wrong = mutated(
        &studio,
        "paths = [\"apps/web-admin/**\"]\nowner = \"web-admin\"",
        "paths = [\"apps/web-admin/**\"]\nowner = \"web-workspace\"",
    );
    let cases = [case(
        "web-admin",
        vec!["apps/web-admin/src/main.tsx".into()],
    )];
    let report = compare("mutation-owner", &studio, &wrong, &cases);
    assert!(report.missing.iter().any(|m| m.target == "web-admin"));
    assert!(report.unexplained().any(|e| e.target == "web-workspace"));
}

#[test]
fn a_star_ported_as_one_folder_is_caught_by_a_nested_path() {
    let studio = Studio::locate();
    let wrong = mutated(
        &studio,
        "paths = [\"apps/platform-api/**\"]",
        "paths = [\"apps/platform-api/*\"]",
    );
    let path = arms::nested_path("apps/platform-api/*");
    let report = compare(
        "mutation-star",
        &studio,
        &wrong,
        &[case("nested", vec![path])],
    );
    // The nested path is unowned in the wrong port, so fast-gate runs every default target: the
    // check sees the status change, and the extras have no accepted explanation.
    assert_eq!(report.unexplained_status().count(), 1);
    assert!(report.unexplained().next().is_some());
}

#[test]
fn dropping_the_nested_native_glob_or_the_vendor_read_fails_its_own_case() {
    let studio = Studio::locate();
    let chosen = |pattern: &str| arms::arm_path(pattern);
    let mutations = [
        (
            "\n  \"apps/packages/documents/jacquard-design/web/**/*.native.test.*/**\",",
            "",
            chosen("apps/packages/documents/jacquard-design/web/*.native.test.*"),
        ),
        (
            ", \"apps/packages/documents/**/vendor/**\"",
            "",
            chosen("apps/packages/documents/*/vendor/*"),
        ),
    ];
    for (from, to, path) in mutations {
        let wrong = mutated(&studio, from, to);
        let right = side::load(&studio.root);
        let cases = [case(path.clone(), vec![path.clone()])];
        assert!(
            compare("mutation-arm", &studio, &right, &cases).passes(),
            "`{path}` passes with the port as it is"
        );
        assert!(
            !compare("mutation-arm", &studio, &wrong, &cases).passes(),
            "`{path}` must fail once `{}` is gone",
            from.trim()
        );
    }
}

#[test]
fn a_document_in_a_vendor_folder_selects_ctl_through_the_vendor_read() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let path = "apps/packages/documents/vector/vendor/acme/README.md";
    let report = compare(
        "vendor-readme",
        &studio,
        &compiled,
        &[case(path, vec![path.into()])],
    );
    let extras: Vec<(&str, Option<&str>)> = report
        .extras
        .iter()
        .map(|e| (e.target.as_str(), e.explanation))
        .collect();
    assert_eq!(
        extras,
        [("ctl", Some(explained::VENDOR_DOC_SELECTS_CTL))],
        "Studio runs no suite; fast-gate runs ctl, for the vendor read alone"
    );
    assert!(report.status_differences.iter().all(|d| d.explained));
    report.assert_passes();
}

/// The faults the committed project schema on main finds in a fast-gate.toml, as an editor would.
#[test]
fn both_review_edges_are_in_the_port() {
    let studio = Studio::locate();
    let missing = explained::missing_edges(&side::load(&studio.root));
    assert!(missing.is_empty(), "{missing:#?}");
}

#[test]
fn dropping_either_review_edge_is_caught() {
    let studio = Studio::locate();
    let no_db = mutated(
        &studio,
        "reaches = [\"document-service-db\"]\n# Review edge: the API's tests",
        "reaches = []\n# Review edge: the API's tests",
    );
    assert_eq!(
        explained::missing_edges(&no_db),
        [explained::API_REACHES_SERVICE_DB]
    );
    let wide = mutated(
        &studio,
        "reads = [\"apps/packages/web-shared/api/fixtures/project-events.json\"]",
        "reads = [\"apps/packages/web-shared/api/fixtures/*.json\"]",
    );
    assert_eq!(
        explained::missing_edges(&wide),
        [explained::PROJECT_EVENTS_SELECTS_API],
        "a read wider than the one fixture is not the reviewed edge"
    );
}

#[test]
fn two_empty_plans_with_different_run_exits_are_a_failure() {
    use fast_gate_parity::compare::Report;
    use fast_gate_parity::oracle::{Answer, Status};
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let c = case("docs only", vec!["README.md".into()]);
    let (answer, plan) = side::answer(&compiled, &c.changes);
    assert_eq!(answer.status, Status::Docs);
    // An oracle that said "nothing changed" selects the same empty set, but a run exits 3, not 0.
    let swapped = Answer {
        status: Status::Empty,
        targets: answer.targets.clone(),
    };
    let mut report = Report::new("mutation-status", &studio);
    report.add(&c, &swapped, &answer, &plan);
    assert_eq!(report.unexplained_status().count(), 1);
    let passed = std::panic::catch_unwind(|| report.assert_passes()).is_ok();
    assert!(!passed, "a status difference fails the check");
}
