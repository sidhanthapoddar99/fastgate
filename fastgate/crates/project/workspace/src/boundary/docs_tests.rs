//! `docs`: set once in `[boundaries]`, overridden per boundary, and never hiding a named doc.

use crate::config::{Find, LoadOptions, Loaded, load};
use crate::select::{Changes, Outcome, select};

fn project(text: &str) -> Result<Loaded, Vec<fastgate_diag::Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    std::fs::write(&file, text).unwrap();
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

fn counts(loaded: &Loaded, target: &str, path: &str) -> bool {
    super::Scope::new(&loaded.project, target)
        .unwrap()
        .matches(path)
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
    loaded = lanes("", "");
    let scope = super::Scope::new(&loaded.project, "spec-t").unwrap();
    assert!(!scope.may_contain("spec/docs"));
}

/// `exclude` never hides a doc an include names: a test that reads it keeps it counted.
#[test]
fn excluding_docs_never_hides_a_doc_an_include_names() {
    let loaded = lanes(r#"docs = "exclude""#, r#"include = ["spec/fixture.md"]"#);
    assert!(counts(&loaded, "spec-t", "spec/fixture.md"));
    assert!(!counts(&loaded, "spec-t", "spec/other.md"));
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
        refused[0].cause.contains("[boundary.<name>]"),
        "{refused:?}"
    );
}
