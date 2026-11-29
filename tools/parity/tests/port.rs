//! Studio's fast-gate.toml on its own: it passes the committed schema and the tree check, and a change
//! to a crate the harness imports reaches the gate's parity row.

use fast_gate_parity::side;
use fast_gate_parity::studio::{Studio, isolated};
use std::fs;
use std::path::Path;

fn schema_faults(text: &str) -> Vec<String> {
    let file = repo_root().join("apps/fast-gate/schemas/fast-gate.schema.json");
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
    let text = fs::read_to_string(studio.root.join("fast-gate.toml")).expect("fast-gate.toml");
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
    let found = fast_gate_select::check_tree(&compiled, &studio.tracked());
    let lines: Vec<String> = found.iter().map(ToString::to_string).collect();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    fs::create_dir_all(&dir).expect("the report folder");
    fs::write(dir.join("tree-check.txt"), lines.join("\n") + "\n").expect("the report");
    println!("{}", lines.join("\n"));
    assert_eq!(fast_gate_diag::exit_code(&found), 0, "only warnings");
}

// ── the harness in the gate ──────────────────────────────────────────────────────────────────

/// The repo's root, two folders above this package.
fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repo root")
}

#[test]
fn a_change_to_an_imported_crate_reaches_the_parity_row_of_the_gate() {
    let root = repo_root();
    let manifest = fs::read_to_string(root.join("tools/parity/Cargo.toml")).expect("Cargo.toml");
    let imported: Vec<&str> = manifest
        .lines()
        .filter_map(|l| l.split_once("path = \"../../")?.1.split_once('"'))
        .map(|(path, _)| path)
        .collect();
    assert!(imported.len() >= 4, "{imported:?}");
    assert!(
        imported.iter().all(|p| p.starts_with("apps/fast-gate/")),
        "{imported:?}"
    );
    let script = "source scripts/gate/_changed.sh; echo \"${GATE_REACHES[fast-gate]:-}\"";
    let out = isolated("bash", &root)
        .current_dir(&root)
        .args(["-c", script])
        .output()
        .expect("bash runs");
    let reached = String::from_utf8_lossy(&out.stdout);
    assert!(
        reached.split_whitespace().any(|t| t == "parity"),
        "a change under apps/fast-gate/ must reach the parity row: GATE_REACHES[fast-gate] is `{}`",
        reached.trim()
    );
}
