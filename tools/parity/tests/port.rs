//! Validate Studio's fastgate.toml against the committed schema and tree checks.

use fastgate_parity::side;
use fastgate_parity::studio::Studio;
use std::fs;
use std::path::Path;

fn schema_faults(text: &str) -> Vec<String> {
    let file = repo_root().join("apps/fastgate/schemas/fastgate.schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(file).expect("the schema")).expect("JSON");
    let doc: toml::Value = toml::from_str(text).expect("TOML");
    let doc = serde_json::to_value(doc).expect("JSON");
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    validator
        .iter_errors(&doc)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect()
}

#[test]
fn studios_file_passes_the_committed_schema() {
    let studio = Studio::locate();
    let text = fs::read_to_string(studio.root.join("fastgate.toml")).expect("fastgate.toml");
    assert!(
        !text.contains("include") || !text.lines().any(|l| l.trim_start().starts_with("include")),
        "Studio's file includes others, so the merged document is not this one file"
    );
    assert_eq!(schema_faults(&text), Vec::<String>::new());
    let wrong = text.replacen(
        "[target.platform-api]\n",
        "[target.platform-api]\nbudgte = \"5s\"\n",
        1,
    );
    assert_ne!(wrong, text);
    assert_eq!(
        schema_faults(&wrong).len(),
        1,
        "an unknown key fails the schema"
    );
}

#[test]
fn the_tree_check_on_studio_has_no_errors() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let found = fastgate_select::check_tree(&compiled, &studio.tracked());
    let lines: Vec<String> = found.iter().map(ToString::to_string).collect();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    fs::create_dir_all(&dir).expect("the report folder");
    fs::write(dir.join("tree-check.txt"), lines.join("\n") + "\n").expect("the report");
    println!("{}", lines.join("\n"));
    assert_eq!(fastgate_diag::exit_code(&found), 0, "only warnings");
}

/// The repo's root, two folders above this package.
fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repo root")
}
