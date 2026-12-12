//! Every cache input is hashed with both SHA-1 and SHA-256, so a test that builds an inventory
//! spends its time in those two crates. Unoptimised, SHA-1 hashes about ten times slower.

/// The hash crates `Blob` feeds every input byte through.
const HASHES: [&str; 2] = ["sha1", "sha2"];

#[test]
fn dev_and_test_builds_optimise_both_input_hashes() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Cargo.toml");
    let text = std::fs::read_to_string(&manifest).expect("the workspace manifest");
    let doc: toml::Table = toml::from_str(&text).expect("a TOML manifest");
    let packages = doc
        .get("profile")
        .and_then(|p| p.get("dev"))
        .and_then(|p| p.get("package"));
    for hash in HASHES {
        let level = packages
            .and_then(|p| p.get(hash))
            .and_then(|p| p.get("opt-level"))
            .and_then(toml::Value::as_integer);
        assert_eq!(
            level,
            Some(3),
            "{} must set [profile.dev.package.{hash}] opt-level = 3",
            manifest.display()
        );
    }
}
