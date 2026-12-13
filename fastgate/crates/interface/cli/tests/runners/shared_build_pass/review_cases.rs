//! The four review cases that broke the separate-lister design:
//! - ignored `Cargo.lock` beside `manifest = 'rust/Cargo.toml'`
//! - Cargo workspace manifest above the fastgate root (`manifest = '../Cargo.toml'`)
//! - `[cache] exclude = ['vendor']` with `include-ignored = ['vendor/gen/**']`
//! - `include-ignored = ['target/gen/**']`

use super::{Checkout, DECLARED, check_edit_is_not_stored, two_targets};
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, commit, git, write};
use std::fs;

#[test]
fn ignored_lockfile_beside_subfolder_manifest_warns_and_stores_no_false_pass() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let rust = root.join("rust");
    write(
        &rust,
        "Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['leaf', 'leaf2']\nexclude = ['vendor']\n",
    );
    for (v, ret) in [(0, 3), (1, 4)] {
        let dir = rust.join(format!("vendor/dep-1.0.{v}"));
        let manifest = format!("[package]\nname = 'dep'\nversion = '1.0.{v}'\nedition = '2021'\n");
        write(&dir, "Cargo.toml", &manifest);
        let library = format!("pub fn v() -> i32 {{ {ret} }}\n");
        write(&dir, "src/lib.rs", &library);
        let checksum = "{\"files\":{},\"package\":null}\n";
        write(&dir, ".cargo-checksum.json", checksum);
    }
    write(
        root,
        ".cargo/config.toml",
        "[source.crates-io]\nreplace-with = 'v'\n[source.v]\ndirectory = 'rust/vendor'\n",
    );

    let dep = "[dependencies]\ndep = '1'\n";
    let leaf_rs = r#"#[test]
fn witness() {
    assert_eq!(dep::v(), 3);
    let rust_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let once = rust_dir.join("target/.fastgate-did-lock-swap");
    if !once.exists() {
        let l1 = std::fs::read(rust_dir.join("target/lock-1.0.1")).unwrap();
        std::fs::write(rust_dir.join("Cargo.lock"), l1).unwrap();
        std::fs::write(&once, "1").unwrap();
    }
}
"#;
    let leaf2_rs = "#[test]\nfn witness() { assert_eq!(dep::v(), 3); }\n";
    write_crate(&rust, "leaf", dep, leaf_rs);
    write_crate(&rust, "leaf2", dep, leaf2_rs);

    // Generate Cargo.lock for dep 1.0.1 first, stash it under gitignored target/, then generate for 1.0.0.
    fs::create_dir_all(rust.join("target")).expect("rust target");
    generate_lockfile(&rust);
    fs::copy(rust.join("Cargo.lock"), rust.join("target/lock-1.0.1")).expect("save l1");

    let stash = rust.join("target/dep-1.0.1-stash");
    fs::rename(rust.join("vendor/dep-1.0.1"), &stash).expect("hide 1.0.1");
    fs::remove_file(rust.join("Cargo.lock")).expect("rm lock");
    generate_lockfile(&rust);
    fs::rename(&stash, rust.join("vendor/dep-1.0.1")).expect("restore 1.0.1");

    let config = two_targets(&format!("manifest = 'rust/Cargo.toml'\n{DECLARED}"));
    write(root, "fastgate.toml", &config);
    write(root, ".gitignore", "Cargo.lock\ntarget\n");
    commit(root, "ignored lockfile fixture");

    let names = ["leaf", "leaf2"];
    let root = root.to_owned();
    let checkout = Checkout::at(sample, root);
    checkout.assert_not_stored(&names, &checkout.run(&names));
}

#[test]
fn workspace_manifest_above_fastgate_root_warns_and_stores_no_false_pass() {
    let sample = Sample::new();
    let repo = sample.dir.path().to_owned();
    let app = repo.join("app");
    fs::write(
        repo.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['app/leaf', 'app/leaf2']\n",
    )
    .expect("outer workspace");
    let leaf_rs = r#"#[test]
fn witness() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let once = repo.join("target/.fastgate-did-outer-manifest");
    if !once.exists() {
        let mut text = std::fs::read_to_string(repo.join("Cargo.toml")).unwrap();
        text.push_str("\n[profile.dev]\noverflow-checks = false\n");
        std::fs::write(repo.join("Cargo.toml"), text).unwrap();
        let _ = std::fs::create_dir_all(once.parent().unwrap());
        std::fs::write(&once, "1").unwrap();
    }
}
"#;
    let leaf2_rs = r#"#[test]
fn witness() {
    let x = std::hint::black_box(255u8);
    assert!(std::panic::catch_unwind(|| x + 1).is_err());
}
"#;
    write_crate(&app, "leaf", "", leaf_rs);
    write_crate(&app, "leaf2", "", leaf2_rs);

    let names = ["leaf", "leaf2"];
    let config = |manifest: &str| two_targets(&format!("manifest = '{manifest}'\n{DECLARED}"));
    write(&app, "fastgate.toml", &config("../Cargo.toml"));
    write(&repo, ".gitignore", "/target\n");
    generate_lockfile(&repo);
    commit(&repo, "outer workspace fixture");

    let checkout = Checkout::at(sample, app.clone());
    checkout.assert_not_stored(&names, &checkout.run(&names));

    // Member manifest variant: both targets point at `leaf2/Cargo.toml` while Cargo reads
    // `[profile.dev]` from the parent workspace manifest `../Cargo.toml`.
    git(&repo, &["checkout", "--", "Cargo.toml"]);
    fs::remove_file(repo.join("target/.fastgate-did-outer-manifest")).expect("clear marker");
    write(&app, "fastgate.toml", &config("leaf2/Cargo.toml"));
    commit(&repo, "member manifest variant");

    let checkout = Checkout::at(checkout.sample, app);
    checkout.assert_not_stored(&names, &checkout.run(&names));
}

#[test]
fn cache_exclude_parent_of_include_ignored_warns_and_stores_no_false_pass() {
    let reads = "reads = ['vendor/gen/**']\n";
    check_edit_is_not_stored(
        &format!(
            "[cache]\ninclude-ignored = ['vendor/gen/**']\nexclude = ['vendor']\n{}",
            two_targets(&format!("{DECLARED}{reads}"))
        ),
        |root| {
            write(root, ".gitignore", "/target\n/vendor/gen\n");
            write(root, "vendor/keep", "k\n");
            write(root, "vendor/gen/v.in", "3\n");
            write(
                root,
                "mathlib/src/lib.rs",
                "pub fn value() -> i32 { include!(\"../../vendor/gen/v.in\") }\n",
            );
        },
        r#"std::fs::write(root.join("vendor/gen/v.in"), "4\n").unwrap();"#,
    );
}

#[test]
fn include_ignored_inside_target_dir_warns_and_stores_no_false_pass() {
    let reads = "reads = ['target/gen/**']\n";
    check_edit_is_not_stored(
        &format!(
            "[cache]\ninclude-ignored = ['target/gen/**']\n{}",
            two_targets(&format!("{DECLARED}{reads}"))
        ),
        |root| {
            write(root, "target/gen/v.in", "3\n");
            write(
                root,
                "mathlib/src/lib.rs",
                "pub fn value() -> i32 { include!(\"../../target/gen/v.in\") }\n",
            );
        },
        r#"std::fs::write(root.join("target/gen/v.in"), "4\n").unwrap();"#,
    );
}
