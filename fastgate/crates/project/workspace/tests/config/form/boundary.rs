//! What comes out of the files of one boundary.

use super::{Project, names};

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
    let checks = ["api.format", "api.lint", "api.typecheck", "api.unit"];
    assert_eq!(names(&loaded), checks);
}
