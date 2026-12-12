//! nix is built with only the modules this workspace calls. Each extra feature compiles another
//! module, such as sockets or ptrace, that nothing here uses.

/// kqueue, fcntl and stat, wait and prctl, getrusage, kill, and the user database.
const CALLED: [&str; 6] = ["event", "fs", "process", "resource", "signal", "user"];

#[test]
fn nix_builds_only_the_modules_the_workspace_calls() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Cargo.toml");
    let text = std::fs::read_to_string(&manifest).expect("the workspace manifest");
    let doc: toml::Table = toml::from_str(&text).expect("a TOML manifest");
    let nix = &doc["workspace"]["dependencies"]["nix"];
    assert_eq!(
        nix.get("default-features").and_then(toml::Value::as_bool),
        Some(false)
    );
    let features: Vec<&str> = nix["features"]
        .as_array()
        .expect("nix features")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    assert_eq!(features, CALLED, "{}", manifest.display());
}
