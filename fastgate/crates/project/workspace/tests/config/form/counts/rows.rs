//! The rows: each key with another value, and whether that ends a pass.

use serde_json::{Value, json};

/// The value counts for the pass.
const COUNTS: bool = true;
/// It only says when a check runs, how long it may take, or which passes answer it.
const NEVER: bool = false;

/// One key: the type that has it, the kind of project, the key and another value.
type Row = (&'static str, &'static str, &'static str, Value, bool);

fn groups() -> Vec<Row> {
    vec![
        ("Group", "rust", "description", json!("text"), NEVER),
        ("Group", "rust", "when", json!("asked"), NEVER),
        ("Group", "rust", "packages", json!(["more"]), COUNTS),
        ("Group", "python", "files", json!(["api/test_a.py"]), COUNTS),
        ("Group", "rust", "features", json!(["extra"]), COUNTS),
        ("Group", "rust", "programs", json!(["lib"]), COUNTS),
        ("Group", "rust", "only", json!(["one", "two"]), COUNTS),
        ("Group", "rust", "except", json!(["one"]), COUNTS),
        ("Group", "rust", "ignored", json!("all"), COUNTS),
        ("Group", "web", "tool", json!("jest"), COUNTS),
        ("Group", "rust", "recipes", json!(["make"]), COUNTS),
        ("Group", "rust", "resources", json!(["data.other"]), COUNTS),
        ("Group", "rust", "after", json!(["api.own"]), NEVER),
        ("Group", "rust", "reads", json!(["notes"]), COUNTS),
        ("Group", "rust", "looks", json!(["notes"]), COUNTS),
        ("Group", "rust", "writes", json!(["api/made"]), COUNTS),
        (
            "Group",
            "rust",
            "data-readers",
            json!({ "notes": ["api"] }),
            COUNTS,
        ),
        (
            "Group",
            "rust",
            "request",
            json!({ "PORT": "port" }),
            COUNTS,
        ),
        ("Group", "rust", "env", json!({ "A": "b" }), COUNTS),
        ("Group", "rust", "args", json!({ "word": "b" }), COUNTS),
        ("Group", "rust", "flags", json!(["--test"]), COUNTS),
        (
            "Group",
            "rust",
            "container-images",
            json!(["redis:8"]),
            COUNTS,
        ),
        ("Group", "rust", "root", json!("."), COUNTS),
        ("Group", "rust", "wrap", json!(["nice"]), COUNTS),
        ("Group", "rust", "limit", json!("9m"), NEVER),
        ("Group", "rust", "case-limit", json!("9s"), NEVER),
        ("Group", "rust", "parallel", json!(false), NEVER),
        ("Group", "rust", "reuse", json!("whole"), NEVER),
        ("Group", "rust", "build-type", json!("release"), COUNTS),
        ("Group", "rust", "target-dir", json!("built"), COUNTS),
        ("Group", "csharp", "project", json!("api/a.csproj"), COUNTS),
        ("Group", "web", "runtime", json!("bun"), COUNTS),
        ("Group", "bun", "bunfig", json!("b.toml"), COUNTS),
        ("Group", "bun", "isolate", json!(false), COUNTS),
        ("Group", "python", "split", json!(false), COUNTS),
        ("ResourceOptions", "rust", "refresh", json!(true), COUNTS),
        (
            "ResourceOptions",
            "rust",
            "args",
            json!({ "size": "big" }),
            COUNTS,
        ),
        ("ResourceOptions", "rust", "at-once", json!(2), COUNTS),
    ]
}

fn customs() -> Vec<Row> {
    vec![
        ("Custom", "rust", "type", json!("check"), COUNTS),
        ("Custom", "rust", "run", json!(["other", "{word}"]), COUNTS),
        (
            "Custom",
            "rust each",
            "each",
            json!(["api/src/*.rs"]),
            COUNTS,
        ),
        ("Custom", "rust", "report", json!("junit"), COUNTS),
        ("Custom", "rust", "description", json!("text"), NEVER),
        ("Custom", "rust", "when", json!("asked"), NEVER),
        ("Custom", "rust", "recipes", json!(["make"]), COUNTS),
        ("Custom", "rust", "resources", json!(["data.other"]), COUNTS),
        ("Custom", "rust", "after", json!(["api.unit"]), NEVER),
        ("Custom", "rust", "reads", json!(["notes"]), COUNTS),
        ("Custom", "rust", "looks", json!(["notes"]), COUNTS),
        ("Custom", "rust", "writes", json!(["api/made"]), COUNTS),
        (
            "Custom",
            "rust",
            "request",
            json!({ "PORT": "port" }),
            COUNTS,
        ),
        ("Custom", "rust", "env", json!({ "A": "b" }), COUNTS),
        ("Custom", "rust", "args", json!({ "word": "b" }), COUNTS),
        (
            "Custom",
            "rust",
            "container-images",
            json!(["redis:8"]),
            COUNTS,
        ),
        ("Custom", "rust", "root", json!("api"), COUNTS),
        ("Custom", "rust", "wrap", json!(["nice"]), COUNTS),
        ("Custom", "rust", "limit", json!("9m"), NEVER),
        ("Custom", "rust", "case-limit", json!("9s"), NEVER),
        ("Custom", "rust", "parallel", json!(true), NEVER),
        ("Custom", "rust", "reuse", json!("whole"), NEVER),
    ]
}

fn boundaries() -> Vec<Row> {
    vec![
        ("Boundary", "rust", "description", json!("text"), NEVER),
        (
            "Boundary",
            "rust",
            "paths",
            json!(["api/**", "more/**"]),
            COUNTS,
        ),
        ("Boundary", "rust", "uses", json!(["core"]), COUNTS),
        ("Boundary", "rust", "language", Value::Null, COUNTS),
        (
            "Boundary",
            "rust",
            "platform",
            json!("wasm32-wasip1"),
            COUNTS,
        ),
        ("Boundary", "python", "root", json!("."), COUNTS),
        ("Boundary", "rust", "recipes", json!(["make"]), COUNTS),
        (
            "Boundary",
            "rust",
            "resources",
            json!(["data.other"]),
            COUNTS,
        ),
        ("Boundary", "rust", "reads", json!(["notes"]), COUNTS),
        ("Boundary", "rust", "env", json!({ "A": "b" }), COUNTS),
        ("Boundary", "rust", "wrap", json!(["nice"]), COUNTS),
        ("Boundary", "rust", "when", json!("asked"), NEVER),
        ("Boundary", "rust", "limit", json!("9m"), NEVER),
        ("Boundary", "rust", "case-limit", json!("9s"), NEVER),
        ("Boundary", "rust", "parallel", json!(false), NEVER),
        ("Boundary", "rust", "reuse", json!("whole"), NEVER),
        ("Boundary", "rust", "target-dir", json!("built"), COUNTS),
        ("Kept", "rust", "keep", json!(["HOME"]), COUNTS),
        ("Kept", "rust", "remove", json!(["TERM"]), COUNTS),
    ]
}

fn own_checks() -> Vec<Row> {
    let of_rust = |of: &'static str| {
        [
            // Clippy looks at whole packages, so this is for the gate alone.
            (of, "rust", "except", json!(["api/gen/**"]), NEVER),
            (
                of,
                "rust",
                "flags",
                json!(["--no-default-features"]),
                COUNTS,
            ),
            (of, "rust", "platform", json!("wasm32-wasip1"), COUNTS),
            (of, "rust", "features", json!(["extra"]), COUNTS),
            (of, "rust", "all-targets", json!(false), COUNTS),
            (of, "rust", "no-deps", json!(false), COUNTS),
            (of, "rust", "alone", json!(true), NEVER),
            (
                of,
                "rust",
                "also",
                json!({ "more": { "flags": ["--no-default-features"] } }),
                COUNTS,
            ),
        ]
    };
    let mut rows: Vec<Row> = ["Lint", "Typecheck"]
        .into_iter()
        .flat_map(of_rust)
        .collect();
    rows.extend([
        ("Typecheck", "web", "project", json!("other.json"), COUNTS),
        ("Typecheck", "python", "recipes", json!(["make"]), COUNTS),
        ("Lint", "python", "except", json!(["api/gen/**"]), COUNTS),
        ("Format", "web", "except", json!(["api/gen/**"]), COUNTS),
        ("Format", "web", "alone", json!(true), NEVER),
        (
            "Format",
            "web",
            "flags",
            json!(["--no-error-on-unmatched-pattern"]),
            COUNTS,
        ),
        (
            "More",
            "rust",
            "flags",
            json!(["--no-default-features"]),
            COUNTS,
        ),
        ("More", "rust", "platform", json!("wasm32-wasip1"), COUNTS),
        ("More", "rust", "features", json!(["extra"]), COUNTS),
        ("More", "rust", "alone", json!(true), COUNTS),
    ]);
    rows
}

fn languages() -> Vec<Row> {
    vec![
        ("rust", "rust", "case-limit", json!("9s"), NEVER),
        ("rust", "rust", "all-targets", json!(false), COUNTS),
        ("rust", "rust", "no-deps", json!(false), COUNTS),
        ("rust", "rust", "target-dir", json!("built"), COUNTS),
        ("rust", "rust", "build-type", json!("release"), COUNTS),
        ("rust", "rust", "share-builds", json!(false), COUNTS),
        ("rust", "rust", "ram-test-programs", json!(true), COUNTS),
        ("rust", "rust", "profile", json!({ "debug": true }), COUNTS),
        ("python", "python", "case-limit", json!("9s"), NEVER),
        ("python", "python", "mypy-incremental", json!(true), COUNTS),
        ("python", "python", "split", json!(false), COUNTS),
        ("typescript", "web", "case-limit", json!("9s"), NEVER),
        ("typescript", "web", "runtime", json!("bun"), COUNTS),
        ("typescript", "bun", "bunfig", json!("b.toml"), COUNTS),
        ("typescript", "bun", "isolate", json!(false), COUNTS),
        ("javascript", "script", "case-limit", json!("9s"), NEVER),
        ("javascript", "script", "runtime", json!("bun"), COUNTS),
        (
            "javascript",
            "script bun",
            "bunfig",
            json!("b.toml"),
            COUNTS,
        ),
        ("javascript", "script bun", "isolate", json!(false), COUNTS),
        ("go", "go", "case-limit", json!("9s"), NEVER),
        ("go", "go", "trimpath", json!(false), COUNTS),
        ("c", "c", "case-limit", json!("9s"), NEVER),
        ("c", "c", "preset", json!("fast"), COUNTS),
        ("c", "c", "build-type", json!("Release"), COUNTS),
        ("c", "c", "share-compiles", json!(false), COUNTS),
        ("Configure", "c", "flags", json!(["-DA=1"]), COUNTS),
        ("Configure", "c", "reads", json!(["notes"]), COUNTS),
        ("Configure", "c", "looks", json!(["notes"]), COUNTS),
        ("csharp", "csharp", "case-limit", json!("9s"), NEVER),
        ("csharp", "csharp", "build-type", json!("Release"), COUNTS),
        ("Tools", "python", "lint", json!("ruff@0.14.1"), COUNTS),
        ("Tools", "web", "format", json!("oxfmt@0.20.0"), COUNTS),
        ("Tools", "python", "typecheck", json!("ty"), COUNTS),
        ("Tools", "web", "test", json!("jest"), COUNTS),
        (
            "UntypedTools",
            "script",
            "lint",
            json!("oxlint@1.30.0"),
            COUNTS,
        ),
        (
            "UntypedTools",
            "script",
            "format",
            json!("oxfmt@0.20.0"),
            COUNTS,
        ),
        ("UntypedTools", "script", "test", json!("jest"), COUNTS),
    ]
}

fn wide() -> Vec<Row> {
    vec![
        ("Checks", "rust", "limit", json!("9m"), NEVER),
        ("Checks", "rust", "case-limit", json!("9s"), NEVER),
        ("Checks", "rust", "parallel", json!(false), NEVER),
        ("Checks", "rust", "fail-fast", json!(false), NEVER),
        ("Checks", "rust", "reuse", json!("whole"), NEVER),
        ("Checks", "rust", "wrap", json!(["nice"]), COUNTS),
        ("Checks", "rust", "env", json!({ "A": "b" }), COUNTS),
        (
            "Checks",
            "rust",
            "data-names",
            json!({ "notes": ["make"] }),
            COUNTS,
        ),
        (
            "SearchPath",
            "rust",
            "remove",
            json!([if cfg!(windows) {
                "C:/extra"
            } else {
                "/opt/extra"
            }]),
            COUNTS,
        ),
        ("Variables", "rust", "mode", json!("strict"), COUNTS),
        ("Variables", "rust", "keep", json!(["HOME"]), COUNTS),
        ("Variables", "rust", "remove", json!(["A"]), COUNTS),
        ("Service", "rust", "description", json!("text"), NEVER),
        ("Service", "rust", "depends-on", json!(["other"]), COUNTS),
        ("Service", "rust", "args", json!({ "size": "big" }), COUNTS),
        (
            "Service",
            "rust",
            "request",
            json!({ "PORT": "port" }),
            COUNTS,
        ),
        ("Service", "rust", "env", json!({ "URL": "there" }), COUNTS),
        ("Service", "rust", "run", json!(["store", "again"]), COUNTS),
        ("Service", "rust", "ready", json!(["ask"]), COUNTS),
        ("Service", "rust", "refresh", json!(["copy"]), COUNTS),
        ("Service", "rust", "reads", json!(["notes"]), COUNTS),
        ("Service", "rust", "writes", json!(["stored"]), COUNTS),
        ("Service", "rust", "at-once", json!(2), COUNTS),
        ("RefreshSteps", "rust", "run", json!([["copy"]]), COUNTS),
        ("RefreshSteps", "rust", "several", json!(true), COUNTS),
        ("RefreshSteps", "rust", "cleanup", json!(["drop"]), COUNTS),
        ("Service", "rust", "cleanup", json!(["drop"]), COUNTS),
        ("Service", "rust", "export", json!(["URL", "MORE"]), COUNTS),
        ("Service", "rust", "limit", json!("9s"), COUNTS),
        ("Service", "rust", "reuse", json!(false), COUNTS),
    ]
}

pub(super) fn rows() -> Vec<Row> {
    [
        groups(),
        customs(),
        boundaries(),
        own_checks(),
        languages(),
        wide(),
    ]
    .concat()
}
