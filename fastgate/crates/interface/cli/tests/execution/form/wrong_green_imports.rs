//! Tests that import code which doesn't count for them. No run can tell an edit to it, so `check`
//! names the line that is missing.

use super::Project;
use serde_json::Value;

const QUIET: &str = "lint: false\nformat: false\ntypecheck: false\n";

fn files(uses: &str) -> Vec<(&'static str, String)> {
    let boundary = |name: &str, language: &str, more: &str| {
        format!("paths: [{name}/**]\nlanguage: {language}\n{QUIET}{more}")
    };
    let packages = "{ \"devDependencies\": { \"vitest\": \"*\" } }\n";
    vec![
        (".fastgate/fastgate.yaml", String::new()),
        (
            ".fastgate/boundaries/api.yaml",
            boundary("api", "python", uses),
        ),
        (
            ".fastgate/boundaries/web.yaml",
            boundary("web", "typescript", uses),
        ),
        (".fastgate/boundaries/lib.yaml", "paths: [lib/**]\n".into()),
        (
            ".fastgate/boundaries/data.yaml",
            "paths: [data/**]\n".into(),
        ),
        ("pyproject.toml", "[tool.pytest.ini_options]\n".into()),
        ("package.json", packages.into()),
        (
            "api/test_a.py",
            "import json\nimport lib.a\nimport lib.b\nimport free.c\n".into(),
        ),
        (
            "web/a.test.ts",
            "import '../lib/a';\nimport '../free/c';\nimport '../data/a.json';\n".into(),
        ),
        ("lib/a.py", String::new()),
        ("lib/b.py", String::new()),
        ("lib/a.ts", String::new()),
        ("free/c.py", String::new()),
        ("free/c.ts", String::new()),
        ("data/a.json", "1\n".into()),
    ]
}

fn project(uses: &str) -> Project {
    let files = files(uses);
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (*path, text.as_str()))
        .collect();
    Project::new(&files)
}

/// What the report says of imports, wherever it holds it.
fn told(doc: &Value) -> Vec<&str> {
    match doc {
        Value::Object(fields) if doc["code"] == "FG2068" => {
            fields["cause"].as_str().into_iter().collect()
        }
        Value::Object(fields) => fields.values().flat_map(told).collect(),
        Value::Array(items) => items.iter().flat_map(told).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn check_names_the_line_for_each_boundary_that_tests_import_without_using_it() {
    let project = project("uses: [data]\n");
    let (doc, exit) = project.ask(&["check"]);
    let told = told(&doc);
    assert_eq!((exit, told.len()), (0, 4), "{told:#?}");
    for (at, line) in [
        (
            "`api/test_a.py:2` imports `lib/a.py`",
            "Write `uses: [data, lib]` in .fastgate/boundaries/api.yaml",
        ),
        (
            "`api/test_a.py:4` imports `free/c.py`",
            "`reads: [free/**]` in .fastgate/boundaries/api.yaml",
        ),
        (
            "`web/a.test.ts:1` imports `lib/a.ts`",
            "Write `uses: [data, lib]` in .fastgate/boundaries/web.yaml",
        ),
        (
            "`web/a.test.ts:2` imports `free/c.ts`",
            "`reads: [free/**]` in .fastgate/boundaries/web.yaml",
        ),
    ] {
        let named = told
            .iter()
            .any(|text| text.starts_with(at) && text.ends_with(line));
        assert!(named, "{at}: {told:#?}");
    }
}

#[test]
fn the_lines_that_check_asks_for_silence_it() {
    let project = project("uses: [data, lib]\nreads: [free/**]\n");
    let (doc, exit) = project.ask(&["check"]);
    assert_eq!((exit, told(&doc).len()), (0, 0), "{doc:#}");
}
