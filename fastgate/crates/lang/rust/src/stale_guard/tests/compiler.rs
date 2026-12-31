//! Which compiler built a unit, as Cargo names it in `.rustc_info.json`.

use super::*;
use crate::metadata::runner::Package;
use crate::toolchain::CompilerStamp;

/// Cargo names its compiler only as it ends. What was recorded while it ran falls when that is
/// another compiler than the one the run asked, and stays when it is the same.
#[test]
fn a_unit_recorded_while_cargo_ran_falls_when_cargo_names_another_compiler() {
    let asked = "rustc 1.2.3\ncommit-hash: a\n";
    for (named, kept) in [(asked, true), ("rustc 1.2.3\ncommit-hash: b\n", false)] {
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        let target = root.join("target");
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let manifest = root.join("Cargo.toml");
        let package = "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n[workspace]\n";
        fs::write(&manifest, package).unwrap();
        let mut metadata = no_packages(&root);
        metadata.packages.push(Package {
            id: format!("path+file://{}#app@0.1.0", root.display()),
            name: "app".into(),
            version: "0.1.0".into(),
            manifest_path: manifest,
            links: None,
            dependencies: Vec::new(),
            targets: Vec::new(),
        });
        let mut session = Session::begin(&metadata, (&target, &target), "", true);
        session.compiler = CompilerStamp {
            version: Some(asked.into()),
            wrappers: Some(String::new()),
        };
        let cargo = std::env::var_os("CARGO").unwrap_or("cargo".into());
        let built = std::process::Command::new(cargo)
            .current_dir(&root)
            .args(["build", "--offline", "--message-format=json"])
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_CACHE_RUSTC_INFO", "0")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .env_remove("CARGO_BUILD_TARGET")
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        session.observe_piece(&built.stdout);
        assert_eq!(session.recorded.len(), 1, "recorded before Cargo ended");

        let answer = serde_json::json!({ "success": true, "stdout": named });
        let info = serde_json::json!({ "outputs": { "1": answer } });
        fs::write(target.join(".rustc_info.json"), info.to_string()).unwrap();
        session.record_after_cargo_exit();
        session.record();
        assert_eq!(session.recorded.len(), usize::from(kept), "{named}");
        let refusals = (session.observed.values())
            .filter_map(|(_, read)| read.refusal.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(refusals.is_empty(), kept, "{refusals:?}");
        let key = session
            .all_compiled
            .keys()
            .chain(session.call_compiled.keys())
            .next()
            .unwrap();
        assert_eq!(state::load_unit(&target, key).is_some(), kept, "{named}");
    }
}
