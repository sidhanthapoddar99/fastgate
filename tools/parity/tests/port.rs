//! Studio's fast-gate.toml on its own: it passes the committed schema and the tree check, and a change
//! to a crate the harness imports reaches the gate's parity row.

use fast_gate_parity::side;
use fast_gate_parity::studio::Studio;
use fast_gate_process::process::tree::with_parallel_children;
use std::fs;
use std::path::Path;
use std::process::Command;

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
owner() { local line; line=$(changed_owner "$1"); printf '%s' "${line%%|*}"; }
for path in apps/fast-gate/crates/{config,findings}/src/lib.rs \
            apps/fast-gate/rust-toolchain.toml apps/fast-gate/schemas/fast-gate.schema.json
do
  [[ $(owner "$path") == everything ]]
done
[[ $(owner tools/parity/src/oracle.rs) == parity ]]
[[ $(owner apps/fast-gate/crates/queue/src/lib.rs) == fast-gate ]]
cargo() { return 1; }
source scripts/gate/_changed.sh
[[ $(owner apps/fast-gate/crates/queue/src/lib.rs) == everything ]]
"#,
    );
}

#[test]
fn parity_gate_exempts_only_the_workspace_version_fields() {
    run_gate_rules(
        r#"
rules=$CTL_ROOT/scripts/gate
CTL_ROOT=$(mktemp -d)
trap 'rm -rf -- "$CTL_ROOT"' EXIT
cd "$CTL_ROOT"
mkdir -p apps/fast-gate/crates/dep/src tools/parity/src
cat > apps/fast-gate/Cargo.toml <<'TOML'
[workspace]
members = ["crates/dep"]
resolver = "3"
[workspace.package]
version = "1.2.3"
TOML
cat > apps/fast-gate/crates/dep/Cargo.toml <<'TOML'
[package]
name = "fast-gate-fixture"
version.workspace = true
edition = "2024"
TOML
cat > tools/parity/Cargo.toml <<'TOML'
[package]
name = "fast-gate-parity-fixture"
version = "1.2.3"
edition = "2024"
[workspace]
[dependencies]
fast-gate-fixture = { path = "../../apps/fast-gate/crates/dep" }
TOML
touch apps/fast-gate/crates/dep/src/lib.rs tools/parity/src/lib.rs
cat > apps/fast-gate/Cargo.lock <<'LOCK'
version = 4

[[package]]
name = "fast-gate-fixture"
version = "1.2.3"
LOCK
cat apps/fast-gate/Cargo.lock > tools/parity/Cargo.lock
cat >> tools/parity/Cargo.lock <<'LOCK'

[[package]]
name = "fast-gate-parity-fixture"
version = "1.2.3"
dependencies = [
 "fast-gate-fixture",
]
LOCK
git init -q
git add apps tools
git -c user.name=fixture -c user.email=fixture@example.test -c core.hooksPath=/dev/null \
  -c commit.gpgsign=false commit -qm version
CHANGED_BASE=$(git rev-parse HEAD)
files=(apps/fast-gate/Cargo.toml apps/fast-gate/Cargo.lock tools/parity/Cargo.lock)
sed -i 's/1\.2\.3/1.2.4/' "${files[@]:0:2}"
sed -i '/^name = "fast-gate-fixture"$/{n;s/1\.2\.3/1.2.4/;}' tools/parity/Cargo.lock
source "$rules/_targets.sh"
source "$rules/_changed.sh"
if ! python3 -c 'import tomllib' >/dev/null 2>&1; then
  [[ $(changed_owner "${files[0]}") == everything\|* ]]
  [[ $(changed_owner "${files[2]}") == parity\|* ]]
  exit
fi
for file in "${files[@]}"; do
  [[ $(changed_owner "$file") == 'fast-gate|only the workspace version changed' ]]
done
for file in "${files[@]}"; do
  cp "$file" keep
  printf '\n' >> "$file"
  case $(changed_owner "$file") in
    everything\|*|parity\|*) ;;
    *) exit 1 ;;
  esac
  mv keep "$file"
done
(
  python3() { return 1; }
  [[ $(changed_owner "${files[0]}") == everything\|* ]]
  [[ $(changed_owner "${files[2]}") == parity\|* ]]
)
sed -i '/^name = "fast-gate-parity-fixture"$/{n;s/1\.2\.3/1.2.4/;}' tools/parity/Cargo.lock
[[ $(changed_owner tools/parity/Cargo.lock) == parity\|* ]]
"#,
    );
}
