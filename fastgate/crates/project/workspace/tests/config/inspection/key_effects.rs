//! What each key of the tool tables changes, against the keys the project file's schema offers.

use fastgate_workspace::config::schema;

/// Every key of the category tables and of the TypeScript, Python and Go tables, with the one
/// thing it changes. None names a rule, a strictness flag, a test filter or a warning level. A new
/// key must be added here with its effect, so nobody adds one of those by accident.
const EFFECTS: &[(&str, &str)] = &[
    (
        "format.parallel",
        "whether a formatter may use more than one thread",
    ),
    ("go.parallel", "-p, -parallel and GOMAXPROCS"),
    (
        "go.test.budget",
        "how long one case may take before it fails",
    ),
    ("go.test.parallel", "-p, -parallel and GOMAXPROCS"),
    (
        "lint.parallel",
        "whether a linter may use more than one thread",
    ),
    ("python.lint.parallel", "RAYON_NUM_THREADS"),
    (
        "python.parallel",
        "RAYON_NUM_THREADS, TY_MAX_PARALLELISM and whether pytest groups run side by side",
    ),
    (
        "python.test.budget",
        "how long one case may take before it fails",
    ),
    (
        "python.test.parallel",
        "whether pytest groups run side by side",
    ),
    (
        "python.typecheck.mypy.incremental",
        "--incremental and a cache folder in place of --no-incremental and a null one",
    ),
    ("python.typecheck.parallel", "TY_MAX_PARALLELISM"),
    (
        "typecheck.parallel",
        "whether a type checker may use more than one thread",
    ),
    ("typescript.format.parallel", "oxfmt --threads"),
    ("typescript.lint.parallel", "oxlint --threads"),
    (
        "typescript.parallel",
        "--threads, --checkers and whether Vitest, Jest and Bun start more than one worker",
    ),
    (
        "typescript.test.budget",
        "how long one case may take before it fails",
    ),
    (
        "typescript.test.parallel",
        "whether Vitest, Jest and Bun start more than one worker",
    ),
    (
        "typescript.typecheck.checker",
        "which program checks a tsc target, bun check or tsc",
    ),
    ("typescript.typecheck.parallel", "tsc --checkers"),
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
