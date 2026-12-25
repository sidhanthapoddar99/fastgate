//! `reuse`: which earlier passes count for one check, whatever the project says.

use super::{Project, lock, package};

const LIB: &str = "#[test]\nfn one() {\n    use std::io::Write;\n    \
                   let log = std::fs::OpenOptions::new().create(true).append(true).open(\"NOTES/log\");\n    \
                   log.unwrap().write_all(b\"one\\n\").unwrap();\n}\n#[test]\nfn two() {}\n";

#[test]
fn a_check_reuses_the_passes_that_its_own_line_allows() {
    for (project, own, whole, part) in [
        ("", "", 1, 1),
        ("", "reuse: whole", 1, 2),
        ("", "reuse: false", 2, 2),
        ("checks: { reuse: whole }\n", "", 1, 2),
        ("checks: { reuse: whole }\n", "reuse: true", 1, 1),
        ("checks: { reuse: false }\n", "reuse: true", 2, 2),
    ] {
        let boundary = format!(
            "language: rust\npaths: [app/**]\nlint: false\nformat: false\ntypecheck: false\n\
             case-limit: 2m\ntest:\n  unit: {{ {own} }}\n"
        );
        let all = Project::new(&[
            ("app/Cargo.toml", &package("app")),
            ("app/Cargo.lock", &lock("app")),
            ("app/src/lib.rs", LIB),
            (".fastgate/fastgate.yaml", project),
            (".fastgate/boundaries/app.yaml", &boundary),
        ]);
        let twice = |more: &[&str]| {
            let words = [&["run", "app.unit"], more].concat();
            for _ in 0..2 {
                let (report, exit) = all.ask(&words);
                assert_eq!(exit, 0, "{report:#}");
            }
            all.noted().len()
        };
        // A pass of the whole check would answer the part of it too, so the part comes first.
        let runs = (twice(&["--filter", "one"]), twice(&[]));
        assert_eq!(runs, (part, whole), "{project:?} with {own:?}");
    }
}
