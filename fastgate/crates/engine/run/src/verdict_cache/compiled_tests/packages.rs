//! Which files of the key a build names, by the packages that it compiled.

use super::*;

/// Cargo's graph leads from the packages that the build compiled to those that depend on them, and
/// from nothing else that the key holds. The manifest of one of them says nothing of the others.
#[test]
fn a_file_of_the_key_needs_the_list_where_no_dependency_leads_from_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    std::fs::create_dir(root.join("crate")).unwrap();
    for name in ["in.txt", "crate/Cargo.toml"] {
        std::fs::write(root.join(name), "x").unwrap();
    }
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), CONFIG)
        .unwrap();
    committed_checkout(&root);
    let snap = snapshot_fixture("rustc 1.100.1", &root);
    let digest = CompiledDigest::File(Sha256::digest(b"x").into());
    let own = BTreeMap::new();
    let all = &["", "crate"][..];
    for (packages, is_borrowed, expected) in [
        (&[][..], false, (false, false)),
        (all, false, (false, false)),
        (&["crate"], false, (false, true)),
        (all, true, (true, false)),
    ] {
        let read = root.join("in.txt");
        let compiled = CompiledInputs {
            files: ["in.txt", "crate/Cargo.toml"]
                .map(|name| (root.join(name), digest.clone()))
                .into(),
            by_default: [root.join("crate/Cargo.toml")].into(),
            packages: packages.iter().map(|name| root.join(name)).collect(),
            borrowed: is_borrowed.then(|| read.clone()).into_iter().collect(),
            ..Default::default()
        };
        let extras =
            compiled::extra_compiled_stamps(&compiled, &root, snap.inputs(), (&own, &own)).unwrap();
        let found = (extras.named.contains(&read), extras.strays.contains(&read));
        assert_eq!(found, expected, "{packages:?} {is_borrowed}");
    }
}
