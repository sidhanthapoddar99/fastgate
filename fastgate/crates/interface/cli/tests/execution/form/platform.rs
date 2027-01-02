//! `platform` of a Rust boundary: another system for lint and type check, this one for the tests.

use super::{Project, lock, package};

/// Clippy takes one exact release only, and it installs this other system too.
const PIN: &str = include_str!("../../../../../../rust-toolchain.toml");
const CODE: &str = "#[cfg(windows)]\npub fn only_there(on: bool) -> bool {\n    \
                    if on == true { true } else { false }\n}\n#[test]\nfn here() {}\n";

#[test]
fn the_lint_looks_at_the_platform_and_the_tests_stay_on_this_computer() {
    let boundary = |more: &str| format!("language: rust\npaths: [app/**]\nformat: false\n{more}");
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/app.yaml", &boundary("")),
        ("app/src/lib.rs", "#[test]\nfn here() {}\n"),
        ("app/Cargo.toml", &package("app")),
        ("app/Cargo.lock", &lock("app")),
        ("rust-toolchain.toml", PIN),
        (".gitignore", "target\n"),
    ]);
    // A check looks at a change.
    project.write("app/src/lib.rs", CODE);
    let here = i32::from(cfg!(windows));
    for (more, exit) in [("", here), ("platform: x86_64-pc-windows-msvc\n", 1)] {
        project.write(".fastgate/boundaries/app.yaml", &boundary(more));
        let (report, code) = project.ask(&["run", "--only", "lint", "--delta", "HEAD"]);
        assert_eq!(code, exit, "{more}: {report:#}");
        assert_eq!(
            report.to_string().contains("equality checks against true"),
            exit == 1,
            "{report:#}"
        );
        let (report, code) = project.ask(&["run", "app.unit"]);
        assert_eq!(code, 0, "{more}: {report:#}");
    }
}
