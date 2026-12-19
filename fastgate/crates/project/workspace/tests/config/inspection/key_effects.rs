//! What each key of the tool tables changes, against the keys the project file's schema offers.

use fastgate_workspace::config::schema;

/// Every key of the category tables and of the TypeScript, Python and Go tables, with the one
/// thing it changes. None names a rule, a strictness flag, a test filter or a warning level. A new
/// key must be added here with its effect, so nobody adds one of those by accident.
const EFFECTS: &[(&str, &str)] = &[
    ("format.threads", "how many threads a formatter may use"),
    (
        "go.test.budget",
        "how long one case may take before it fails",
    ),
    ("go.test.threads", "-p, -parallel and GOMAXPROCS"),
    ("go.threads", "-p, -parallel and GOMAXPROCS"),
    ("lint.threads", "how many threads a linter may use"),
    ("python.lint.threads", "RAYON_NUM_THREADS"),
    (
        "python.test.budget",
        "how long one case may take before it fails",
    ),
    ("python.test.threads", "how many pytest groups run at once"),
    (
        "python.threads",
        "RAYON_NUM_THREADS, TY_MAX_PARALLELISM and how many pytest groups run at once",
    ),
    (
        "python.typecheck.mypy.incremental",
        "--incremental and a cache folder in place of --no-incremental and a null one",
    ),
    ("python.typecheck.threads", "TY_MAX_PARALLELISM"),
    (
        "typecheck.threads",
        "how many threads a type checker may use",
    ),
    ("typescript.format.threads", "oxfmt --threads"),
    ("typescript.lint.threads", "oxlint --threads"),
    (
        "typescript.test.budget",
        "how long one case may take before it fails",
    ),
    (
        "typescript.test.threads",
        "how many workers Vitest, Jest and Bun start",
    ),
    (
        "typescript.threads",
        "--threads, --checkers and how many workers Vitest, Jest and Bun start",
    ),
    (
        "typescript.typecheck.checker",
        "which program checks a tsc target, bun check or tsc",
    ),
    ("typescript.typecheck.threads", "tsc --checkers"),
];

/// The keys under `node` in the project file's own schema.
fn schema_keys(
    root: &serde_json::Value,
    node: &serde_json::Value,
    path: &str,
    out: &mut Vec<String>,
) {
    let node = node["$ref"]
        .as_str()
        .map_or(node, |name| root.pointer(&name[1..]).expect("a definition"));
    match node["properties"].as_object() {
        Some(fields) => {
            for (name, field) in fields {
                schema_keys(root, field, &format!("{path}.{name}"), out);
            }
        }
        None if node["type"] == "object" => {}
        None => out.push(path.to_owned()),
    }
}

#[test]
fn every_key_of_these_tables_changes_only_speed_or_a_limit() {
    let schema = schema::merged();
    let mut found = Vec::new();
    for table in ["lint", "format", "typecheck", "typescript", "python", "go"] {
        schema_keys(&schema, &schema["properties"][table], table, &mut found);
    }
    found.sort();
    let listed: Vec<_> = EFFECTS.iter().map(|(key, _)| (*key).to_owned()).collect();
    assert_eq!(found, listed);
}
