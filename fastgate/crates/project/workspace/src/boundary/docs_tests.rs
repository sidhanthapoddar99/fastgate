//! `docs`: set once in `[boundaries]`, overridden per boundary, and never hiding a named doc.

use super::Tracking::{self, Tracked, Untracked};
use crate::config::{Find, LoadOptions, Loaded, load};
use crate::select::{Changes, Outcome, select};

fn project(text: &str) -> Result<Loaded, Vec<fastgate_diag::Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    crate::config::migrate::write_test_project(&file, text).unwrap();
    load(&LoadOptions::files_only(Find::File(file)))
}

/// Two boundaries, `spec` and `code`, with one target each; `global` and `own` are the lines
/// that set docs in `[boundaries]` and in `[boundary.spec]`.
fn lanes(global: &str, own: &str) -> Loaded {
    project(&format!(
        r#"
[boundaries]
{global}
[boundary.spec]
paths = ["spec/**"]
{own}
[boundary.code]
paths = ["code/**"]
[target.spec-t]
boundary = "spec"
runner = "command"
command = ["true"]
[target.code-t]
boundary = "code"
runner = "command"
command = ["true"]
"#
    ))
    .unwrap_or_else(|faults| panic!("{faults:?}"))
}

const DOCS: [&str; 4] = [
    "README.md",
    "docs/guide.txt",
    "notes/CHANGELOG",
    "LICENSE-MIT",
];

/// Whether `target`'s key counts `path` as a file Git does not track, which the whole built-in
/// list applies to.
fn counts(loaded: &Loaded, target: &str, path: &str) -> bool {
    counts_as(loaded, target, path, Untracked)
}

fn counts_as(loaded: &Loaded, target: &str, path: &str, tracking: Tracking) -> bool {
    super::Scope::new(&loaded.project, target)
        .unwrap()
        .matches(path, tracking)
}

#[test]
fn without_a_docs_key_every_boundary_leaves_docs_out() {
    let loaded = lanes("", "");
    for doc in DOCS {
        assert!(!counts(&loaded, "spec-t", &format!("spec/{doc}")), "{doc}");
    }
    assert!(counts(&loaded, "spec-t", "spec/main.rs"));
}

#[test]
fn every_boundary_inherits_the_docs_of_the_global_block() {
    let loaded = lanes(r#"docs = "include""#, "");
    for doc in DOCS {
        assert!(counts(&loaded, "spec-t", &format!("spec/{doc}")), "{doc}");
        assert!(counts(&loaded, "code-t", &format!("code/{doc}")), "{doc}");
    }
}

#[test]
fn a_boundary_overrides_the_docs_of_the_global_block_in_both_directions() {
    let loaded = lanes(r#"docs = "include""#, r#"docs = "exclude""#);
    assert!(!counts(&loaded, "spec-t", "spec/README.md"));
    assert!(counts(&loaded, "code-t", "code/README.md"));
    let loaded = lanes(r#"docs = "exclude""#, r#"docs = "include""#);
    assert!(counts(&loaded, "spec-t", "spec/README.md"));
    assert!(counts(&loaded, "spec-t", "spec/docs/a/b.txt"));
    assert!(!counts(&loaded, "code-t", "code/README.md"));
}

/// Including docs lifts only the doc rule: a README inside a build output stays out, and the
/// boundary's own ignore list still applies.
#[test]
fn including_docs_keeps_every_other_rule() {
    let mut loaded = lanes(r#"docs = "include""#, r#"ignore = ["spec/private/**"]"#);
    assert!(!counts(&loaded, "spec-t", "spec/target/README.md"));
    assert!(!counts(&loaded, "spec-t", "spec/node_modules/x/README.md"));
    assert!(!counts(&loaded, "spec-t", "spec/private/README.md"));
    let scope = super::Scope::new(&loaded.project, "spec-t").unwrap();
    assert!(scope.may_contain("spec/docs"));
    assert!(!scope.may_contain("spec/target"));
    // Code may lie there, so a walk goes in where docs are left out too.
    loaded = lanes("", "");
    let scope = super::Scope::new(&loaded.project, "spec-t").unwrap();
    assert!(scope.may_contain("spec/docs"));
    assert!(!scope.may_contain("spec/docs/node_modules"));
}

/// A folder `docs` leaves out its documents, and no code or project file, tracked or not.
#[test]
fn excluding_docs_leaves_no_code_out() {
    let loaded = lanes("", "");
    for tracking in [Tracked, Untracked] {
        for path in ["spec/docs/page.tsx", "spec/docs/package.json"] {
            assert!(counts_as(&loaded, "spec-t", path, tracking), "{path}");
        }
        for path in ["spec/docs/shot.png", "spec/docs/page.md"] {
            assert!(!counts_as(&loaded, "spec-t", path, tracking), "{path}");
        }
    }
}

/// With docs left out, a file Git tracks is left out only as a doc: a tracked file under
/// `vendor/` counts, the same file untracked stays out, and a tracked doc stays out.
#[test]
fn excluding_docs_leaves_a_tracked_file_out_only_as_a_doc() {
    let loaded = lanes("", "");
    assert!(counts_as(&loaded, "spec-t", "spec/vendor/a.js", Tracked));
    assert!(!counts_as(&loaded, "spec-t", "spec/vendor/a.js", Untracked));
    assert!(!counts_as(&loaded, "spec-t", "spec/README.md", Tracked));
    assert!(!counts_as(&loaded, "spec-t", "spec/docs/a.txt", Tracked));
}

/// With docs counted, no built-in rule leaves a tracked file out, a doc included, wherever it
/// sits.
#[test]
fn including_docs_leaves_no_tracked_file_out() {
    let loaded = lanes(r#"docs = "include""#, "");
    for path in ["spec/README.md", "spec/docs/a.txt", "spec/vendor/README.md"] {
        assert!(counts_as(&loaded, "spec-t", path, Tracked), "{path}");
    }
}

/// With docs counted, a file Git does not track keeps the built-in list without its doc rules:
/// an untracked doc counts, and a file under `node_modules/` stays out, a doc there included.
#[test]
fn including_docs_keeps_the_list_without_its_doc_rules_for_untracked_files() {
    let loaded = lanes(r#"docs = "include""#, "");
    assert!(counts_as(&loaded, "spec-t", "spec/README.md", Untracked));
    assert!(counts_as(&loaded, "spec-t", "spec/docs/a.txt", Untracked));
    for path in [
        "spec/node_modules/x/index.js",
        "spec/node_modules/x/README.md",
    ] {
        assert!(!counts_as(&loaded, "spec-t", path, Untracked), "{path}");
    }
}

/// `exclude` never hides a doc an include names: a test that reads it keeps it counted.
#[test]
fn excluding_docs_never_hides_a_doc_an_include_names() {
    let loaded = lanes(r#"docs = "exclude""#, r#"include = ["spec/fixture.md"]"#);
    for tracking in [Tracked, Untracked] {
        assert!(counts_as(&loaded, "spec-t", "spec/fixture.md", tracking));
        assert!(!counts_as(&loaded, "spec-t", "spec/other.md", tracking));
    }
}

/// Selection takes the same setting as the key: an edited README selects the target of a
/// boundary that counts docs, and nothing where docs are left out.
#[test]
fn selection_follows_the_docs_setting_of_each_boundary() {
    let loaded = lanes("", r#"docs = "include""#);
    let changes = |path: &str| Changes {
        paths: vec![path.into()],
        ..Changes::default()
    };
    let plan = select(&loaded.compiled, &changes("spec/README.md")).unwrap();
    assert_eq!(plan.outcome, Outcome::Selected);
    let names: Vec<_> = plan.run.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["spec-t"]);
    let plan = select(&loaded.compiled, &changes("code/README.md")).unwrap();
    assert_eq!(plan.outcome, Outcome::AllIgnored);
}

#[test]
fn an_unknown_docs_value_and_paths_in_the_global_block_are_refused() {
    let faults = |text: &str| -> Vec<(String, Option<String>)> {
        project(text)
            .unwrap_err()
            .into_iter()
            .map(|d| (d.code.id.to_owned(), d.location.and_then(|l| l.key)))
            .collect()
    };
    let lane = "[boundary.a]\npaths = ['a/**']\n";
    assert_eq!(
        faults(&format!("[boundaries]\ndocs = 'some'\n{lane}")),
        [("FG2013".to_owned(), Some("boundaries.docs".to_owned()))]
    );
    assert_eq!(
        faults(&format!("{lane}docs = 'yes'\n")),
        [("FG2013".to_owned(), Some("boundary.a.docs".to_owned()))]
    );
    let refused = project(&format!("[boundaries]\npaths = ['**']\n{lane}")).unwrap_err();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].code.id, "FG2047");
    let key = refused[0].location.as_ref().and_then(|l| l.key.as_deref());
    assert_eq!(key, Some("boundaries.paths"));
    assert!(
        refused[0]
            .cause
            .contains("`.fastgate/boundaries/<name>.toml`"),
        "{refused:?}"
    );
}
