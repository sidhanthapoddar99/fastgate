//! What comes out of the files of one boundary.

use super::{Project, names};
use fastgate_workspace::boundary::{Owners, Scope, Tracking};

const CARGO: (&str, &str) = (
    "Cargo.toml",
    "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
);

#[test]
fn a_boundary_of_three_lines_has_its_lint_and_its_tests() {
    let project = Project::new(&[
        CARGO,
        ("src/lib.rs", "#[test]\nfn works() {}\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths:\n  - src/**\n  - Cargo.toml\n",
        ),
    ]);
    let loaded = project.loaded();
    let checks = ["api.format", "api.lint", "api.unit"];
    assert_eq!(names(&loaded), checks);
}

#[test]
fn the_last_line_of_paths_that_matches_a_file_decides() {
    let paths = "paths: [api/**, \"!api/gen/**\", api/gen/kept/**]\n";
    let project = Project::new(&[(".fastgate/boundaries/api.yaml", paths)]);
    let loaded = project.loaded();
    let owners = Owners::new(&loaded.project).expect("the globs are read");
    for (path, owns) in [
        ("api/a.rs", true),
        ("api/gen/b.rs", false),
        ("api/gen/kept/c.rs", true),
    ] {
        assert_eq!(owners.owns(path), owns, "{path}");
        let rules = loaded.compiled.rules().hits(path);
        assert_eq!(rules.is_empty(), !owns, "{path} by the rules");
    }
}

/// A document is no source of a boundary, and `reads` is a word for the tests alone.
#[test]
fn reads_of_a_boundary_count_documents_for_its_tests_and_give_it_no_file() {
    let project = Project::new(&[
        CARGO,
        ("src/lib.rs", ""),
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [src/**, Cargo.toml]\nreads: [docs/**, notes.md]\n",
        ),
    ]);
    let loaded = project.loaded();
    let scope = Scope::new(&loaded.project, "api.unit").expect("the boundary is there");
    for path in ["docs/a.md", "notes.md"] {
        assert!(!scope.matches(path, Tracking::Tracked), "{path}");
        let readers = loaded.compiled.read_hits(path).map(|(name, _)| name);
        assert_eq!(readers.collect::<Vec<_>>(), ["api.unit"], "{path}");
    }
    assert!(loaded.project.boundary["api"].value.include.is_empty());
}

/// What a boundary or the project says for all its checks holds for those that can have it.
#[test]
fn a_wide_variable_is_left_out_of_a_check_without_the_service_that_it_names() {
    const SERVICE: &str = "\
services:
  server:
    run: [sh, start.sh]
    cleanup: [sh, end.sh]
    env: { DATABASE_URL: 'db://127.0.0.1' }
    export: [DATABASE_URL]
";
    let load = |main: &str, wide: &str, own: &str| {
        let boundary = format!(
            "paths: [src/**]\nenv: {{ {wide} }}\ncustom:\n  \
             with: {{ type: test, run: [make], reads: [], resources: [database] }}\n  \
             without: {{ type: test, run: [make], reads: [], env: {{ {own} }} }}\n"
        );
        Project::new(&[
            (".fastgate/fastgate.yaml", main),
            (".fastgate/resources/database.yaml", SERVICE),
            (".fastgate/boundaries/api.yaml", &boundary),
        ])
    };
    let url = "TEST_URL: '{DATABASE_URL}?x={{y}}'";
    let main = "checks: { env: { ALL_URL: '{DATABASE_URL}', PLAIN: '1' } }\n";
    let loaded = load(main, url, "").loaded();
    let env = |name: &str| {
        let run = &loaded.config.runs[name];
        let served = run
            .resource_env
            .iter()
            .map(|(name, text)| format!("{name}={text}"));
        (served.collect::<Vec<_>>(), run.env.contains_key("PLAIN"))
    };
    let served = ["ALL_URL={DATABASE_URL}", "TEST_URL={DATABASE_URL}?x={{y}}"];
    assert_eq!(env("api.with"), (served.map(str::to_owned).to_vec(), true));
    assert_eq!(env("api.without"), (vec![], true));

    // A check that names it itself wants it, and a name that nothing gives is a mistake.
    for (wide, own) in [("", url), ("TEST_URL: '{DATABASE}'", "")] {
        let faults = load("", wide, own).faults();
        assert!(
            faults
                .iter()
                .any(|why| why.contains("nothing gives `{DATABASE")),
            "{faults:?}"
        );
    }
}
