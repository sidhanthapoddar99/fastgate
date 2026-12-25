//! What of the config a pass counts, and whose files say which files it counts.

use super::Project;
use std::path::Path;

const API: &str = "language: rust\npaths: [api/**]\nuses: [core]\n";
const CARGO: &str = "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

/// The project with one of its files in place of the usual one.
fn with(file: &str, text: &str) -> Project {
    let mut files = vec![
        ("api/Cargo.toml", CARGO),
        ("api/src/lib.rs", ""),
        (".fastgate/boundaries/api.yaml", API),
        (".fastgate/boundaries/core.yaml", "paths: [core/**]\n"),
        (".fastgate/boundaries/docs.yaml", "paths: [site/**]\n"),
    ];
    files.push((file, text));
    Project::new(&files)
}

#[test]
fn a_pass_counts_the_values_that_its_check_uses() {
    let counted = |project: &Project| project.loaded().counted("api.unit").expect("it counts");
    let usual = counted(&with(".fastgate/fastgate.yaml", ""));
    let main = ".fastgate/fastgate.yaml";
    let api = ".fastgate/boundaries/api.yaml";
    let own = |more: &str| format!("{API}{more}");
    for (file, text, ends) in [
        (main, "merge: { into: next }\n".to_owned(), false),
        (main, "gate: { without: [typecheck] }\n".into(), false),
        (
            main,
            "checks: { limit: 5m, case-limit: 3s }\n".into(),
            false,
        ),
        (
            main,
            "checks: { fail-fast: true, parallel: false }\n".into(),
            false,
        ),
        (main, "# a word\nmin-version: 0.9.0\n".into(), false),
        (main, "checks: { env: { A: b } }\n".into(), true),
        (main, "checks: { variables: { keep: [A] } }\n".into(), true),
        (main, "checks: { wrap: [nice] }\n".into(), true),
        (api, own("description: The API.\nlimit: 4m\n"), false),
        (
            api,
            own("test:\n  unit: {}\n  more: { env: { A: b } }\n"),
            false,
        ),
        (
            api,
            own("test:\n  unit: { after: [more] }\n  more: {}\n"),
            false,
        ),
        (api, own("env: { A: b }\n"), true),
        (api, own("reads: [notes.md]\n"), true),
        (
            ".fastgate/boundaries/docs.yaml",
            "paths: [site/**, web/**]\n".into(),
            false,
        ),
        (
            ".fastgate/boundaries/core.yaml",
            "paths: [core/**, kernel/**]\n".into(),
            true,
        ),
        (
            ".fastgate/languages/python.yaml",
            "split: true\n".into(),
            false,
        ),
        (
            ".fastgate/languages/rust.yaml",
            "build-type: release\n".into(),
            true,
        ),
    ] {
        let now = counted(&with(file, &text));
        assert_eq!(now != usual, ends, "{file}: {text}");
    }
}

#[test]
fn the_files_that_say_what_a_pass_counts_are_those_of_its_boundaries() {
    let loaded = with(".fastgate/fastgate.yaml", "merge: { into: next }\n").loaded();
    let found = loaded.declaring("api.unit").expect("it declares");
    let files = ["api", "core"].map(|name| format!(".fastgate/boundaries/{name}.yaml"));
    let expected = files.iter().map(|file| Some(Path::new(file.as_str())));
    assert_eq!(found, expected.collect());
}
