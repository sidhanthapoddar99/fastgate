//! Studio's fastgate.toml on its own: it passes the committed schema and the tree check, and a change
//! to a crate the harness imports reaches the gate's parity row.

use fastgate_parity::side;
use fastgate_parity::studio::Studio;
use fastgate_process::process::tree::with_parallel_children;
use std::fs;
use std::path::Path;
use std::process::Command;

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

// ── the harness in the gate ──────────────────────────────────────────────────────────────────

/// The repo's root, two folders above this package.
fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repo root")
}

fn run_gate_rules(script: &str) {
    let root = repo_root();
    let out = with_parallel_children(|| {
        Command::new("bash")
            .current_dir(&root)
            .env("CTL_ROOT", &root)
            .args(["-euo", "pipefail", "-c", script])
            .output()
            .expect("bash runs")
    })
    .expect("the fixture can launch");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn parity_gate_follows_cargo_inputs_and_widens_when_resolution_fails() {
    run_gate_rules(
        r#"
source scripts/gate/_targets.sh
source scripts/gate/_changed.sh
parity_paths=$(parity_path_dependencies)
owner() { local line; line=$(changed_owner "$1"); printf '%s' "${line%%|*}"; }
for path in apps/fastgate/crates/{config,findings}/src/lib.rs \
            rust-toolchain.toml apps/fastgate/schemas/fastgate.schema.json
do
  [[ $(owner "$path") == everything ]]
done
[[ $(owner tools/parity/src/oracle.rs) == parity ]]
[[ $(owner apps/fastgate/crates/queue/src/lib.rs) == fastgate ]]
cargo() { return 1; }
parity_paths=$(parity_path_dependencies) || parity_paths=
[[ $(owner apps/fastgate/crates/queue/src/lib.rs) == everything ]]
"#,
    );
}

#[test]
fn parity_gate_exempts_only_the_product_version_file() {
    run_gate_rules(
        r#"
source scripts/gate/_targets.sh
proof=$(mktemp -d)
trap 'rm -rf -- "$proof"' EXIT
cargo() { touch "$proof/cargo"; return 1; }
source scripts/gate/_changed.sh
[[ ! -e $proof/cargo ]]
[[ $(changed_owner apps/fastgate/VERSION) == check\|* ]]
[[ $(changed_owner apps/fastgate/Cargo.toml) == everything\|* ]]
[[ $(changed_owner apps/fastgate/Cargo.lock) == everything\|* ]]
[[ $(changed_owner tools/parity/Cargo.lock) == parity\|* ]]
"#,
    );
}
