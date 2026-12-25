//! Documents: they count for no boundary, but for those that a `!` line of `.fastignore` takes back.

use super::Tracking::{self, Tracked, Untracked};
use super::tests::project;
use crate::config::Loaded;
use crate::select::{Changes, Outcome, select};

/// Two boundaries, `spec` and `code`, with one check each, and these lines in `.fastignore`.
fn lanes(ignore: &str) -> Loaded {
    let boundary = |name: &str| {
        format!("paths: [{name}/**]\ncustom:\n  t: {{ type: test, run: [look], reads: [] }}\n")
    };
    project(&[
        ("boundaries/spec.yaml", &boundary("spec")),
        ("boundaries/code.yaml", &boundary("code")),
        (".fastignore", ignore),
    ])
    .unwrap_or_else(|faults| panic!("{faults:?}"))
}

const DOCS: [&str; 4] = [
    "README.md",
    "docs/guide.txt",
    "notes/CHANGELOG",
    "LICENSE-MIT",
];

/// Whether the key of `check` counts `path` as a file Git does not track, which the whole built-in
/// list applies to.
fn counts(loaded: &Loaded, check: &str, path: &str) -> bool {
    counts_as(loaded, check, path, Untracked)
}

fn counts_as(loaded: &Loaded, check: &str, path: &str, tracking: Tracking) -> bool {
    super::Scope::new(&loaded.project, check)
        .unwrap()
        .matches(path, tracking)
}

#[test]
fn every_boundary_leaves_documents_out() {
    let loaded = lanes("");
    for doc in DOCS {
        assert!(!counts(&loaded, "spec.t", &format!("spec/{doc}")), "{doc}");
    }
    assert!(counts(&loaded, "spec.t", "spec/main.rs"));
}

#[test]
fn a_line_takes_documents_back_for_each_boundary_that_has_them() {
    let loaded = lanes("!README.md\n!docs/\n!CHANGELOG\n!LICENSE-*\n");
    for doc in DOCS {
        assert!(counts(&loaded, "spec.t", &format!("spec/{doc}")), "{doc}");
        assert!(counts(&loaded, "code.t", &format!("code/{doc}")), "{doc}");
    }
}

#[test]
fn the_last_line_that_names_a_document_decides() {
    let loaded = lanes("!*.md\n/code/**/*.md\n");
    assert!(counts(&loaded, "spec.t", "spec/README.md"));
    assert!(counts(&loaded, "spec.t", "spec/docs/a/b.md"));
    assert!(!counts(&loaded, "code.t", "code/README.md"));
}

/// Code may lie in a folder `docs`, so a walk goes in there, but not into a folder that a tool fills.
#[test]
fn a_walk_goes_into_a_folder_of_documents() {
    let loaded = lanes("");
    let scope = super::Scope::new(&loaded.project, "spec.t").unwrap();
    assert!(scope.may_contain("spec/docs"));
    assert!(!scope.may_contain("spec/docs/node_modules"));
    assert!(!scope.may_contain("spec/target"));
}

/// A folder `docs` leaves out its documents, and no code or project file, tracked or not.
#[test]
fn a_folder_of_documents_leaves_no_code_out() {
    let loaded = lanes("");
    for tracking in [Tracked, Untracked] {
        for path in ["spec/docs/page.tsx", "spec/docs/package.json"] {
            assert!(counts_as(&loaded, "spec.t", path, tracking), "{path}");
        }
        for path in ["spec/docs/shot.png", "spec/docs/page.md"] {
            assert!(!counts_as(&loaded, "spec.t", path, tracking), "{path}");
        }
    }
}

/// A file Git tracks is left out only as a document: a tracked file under `vendor/` counts, the same
/// file untracked stays out, and a tracked document stays out.
#[test]
fn a_tracked_file_is_left_out_only_as_a_document() {
    let loaded = lanes("");
    assert!(counts_as(&loaded, "spec.t", "spec/vendor/a.js", Tracked));
    assert!(!counts_as(&loaded, "spec.t", "spec/vendor/a.js", Untracked));
    assert!(!counts_as(&loaded, "spec.t", "spec/README.md", Tracked));
    assert!(!counts_as(&loaded, "spec.t", "spec/docs/a.txt", Tracked));
}

/// One document that a test reads counts, tracked or not, and its neighbours stay out.
#[test]
fn a_line_takes_one_document_back() {
    let loaded = lanes("!/spec/fixture.md\n");
    for tracking in [Tracked, Untracked] {
        assert!(counts_as(&loaded, "spec.t", "spec/fixture.md", tracking));
        assert!(!counts_as(&loaded, "spec.t", "spec/other.md", tracking));
    }
}

/// Selection takes the same lines as the key: an edited README selects the check whose boundary
/// counts it, and nothing where it is left out.
#[test]
fn selection_follows_the_lines_that_take_documents_back() {
    let loaded = lanes("!/spec/README.md\n");
    let changes = |path: &str| Changes {
        paths: vec![path.into()],
        ..Changes::default()
    };
    let plan = select(&loaded.compiled, &changes("spec/README.md")).unwrap();
    assert_eq!(plan.outcome, Outcome::Selected);
    let names: Vec<_> = plan.run.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["spec.t"]);
    let plan = select(&loaded.compiled, &changes("code/README.md")).unwrap();
    assert_eq!(plan.outcome, Outcome::AllIgnored);
}
