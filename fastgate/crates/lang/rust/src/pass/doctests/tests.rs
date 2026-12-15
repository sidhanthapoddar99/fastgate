use super::scan;
use crate::metadata::graph::{Package, Target};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A checkout with package `a` in `crates/a`, whose `src/lib.rs` is `lib`, and `docs/x.txt`.
fn checkout(lib: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("folder");
    let root = fastgate_base::path::canonical(dir.path()).expect("canonical");
    let folder = root.join("crates/a");
    fs::create_dir_all(folder.join("src")).expect("src");
    fs::create_dir_all(root.join("docs")).expect("docs");
    fs::write(folder.join("Cargo.toml"), "[package]\nname = 'a'\n").expect("manifest");
    fs::write(folder.join("src/lib.rs"), lib).expect("lib");
    fs::write(root.join("docs/x.txt"), "x").expect("x");
    (dir, root)
}

/// Package `a` of `root`, whose library at `source` runs its doctests.
fn package(root: &Path, source: &str) -> Package {
    let target = Target {
        src_path: root.join(source),
        name: "a".into(),
        kind: vec!["lib".into()],
        required_features: Vec::new(),
        doctest: true,
    };
    Package {
        id: "a".into(),
        name: "a".into(),
        version: "0.1.0".into(),
        manifest_path: root.join("crates/a/Cargo.toml"),
        source: None,
        dependencies: Vec::new(),
        targets: vec![target],
    }
}

fn reach_of(root: &Path) -> BTreeSet<PathBuf> {
    let package = package(root, "crates/a/src/lib.rs");
    scan(&[(&package, root.join("crates/a"))])
}

#[test]
fn the_files_a_library_names_outside_its_package_are_found_in_every_source() {
    let lib = "#![cfg_attr(doctest, doc = include_str!(\"../../../docs/x.txt\"))]\npub mod deep;\n";
    let (_dir, root) = checkout(lib);
    let deep = "#[cfg(doctest)]\ninclude!(\"../../../docs/y.rs\");\n\
                const OWN: &str = include_str!(\"lib.rs\");\nconst GONE: &str = include_str!(\"gone.txt\");\n";
    fs::write(root.join("crates/a/src/deep.rs"), deep).expect("deep");
    fs::write(root.join("docs/y.rs"), "").expect("y");
    let found = BTreeSet::from([root.join("docs/x.txt"), root.join("docs/y.rs")]);
    assert_eq!(reach_of(&root), found);
}

#[test]
fn build_folders_other_packages_and_unlexable_sources_add_nothing() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    let names = "const X: &str = include_str!(\"../../../../docs/x.txt\");\n";
    for folder in ["crates/a/src/target", "crates/a/src/nested/src"] {
        fs::create_dir_all(root.join(folder)).expect("folder");
        fs::write(root.join(folder).join("gen.rs"), names).expect("source");
    }
    fs::write(root.join("crates/a/src/target/CACHEDIR.TAG"), "").expect("tag");
    fs::write(root.join("crates/a/src/nested/Cargo.toml"), "").expect("manifest");
    fs::write(
        root.join("crates/a/src/open.rs"),
        "include_str!(\"../../../docs/x.txt",
    )
    .expect("open");
    assert_eq!(reach_of(&root), BTreeSet::new());
}

#[test]
fn every_library_is_read_while_any_runs_doctests() {
    // A library's exported macros can bring a file into the docs of one whose doctests run.
    let (_dir, root) = checkout("pub fn f() {}\n");
    fs::create_dir_all(root.join("crates/d/src")).expect("d");
    let made = "#[macro_export]\nmacro_rules! guide { () => { include_str!(\"../../../docs/x.txt\") }; }\n";
    fs::write(root.join("crates/d/src/lib.rs"), made).expect("d lib");
    let a = package(&root, "crates/a/src/lib.rs");
    let mut d = package(&root, "crates/d/src/lib.rs");
    d.name = "d".into();
    d.manifest_path = root.join("crates/d/Cargo.toml");
    d.targets[0].doctest = false;
    let local = [(&a, root.join("crates/a")), (&d, root.join("crates/d"))];
    assert_eq!(scan(&local), BTreeSet::from([root.join("docs/x.txt")]));
    let mut a = a;
    a.targets[0].doctest = false;
    let local = [(&a, root.join("crates/a")), (&d, root.join("crates/d"))];
    assert_eq!(scan(&local), BTreeSet::new());
}

#[cfg(unix)]
#[test]
fn a_file_reached_through_a_link_counts_where_it_lies() {
    let (_dir, root) = checkout("const X: &str = include_str!(\"../../../linked/x.txt\");\n");
    std::os::unix::fs::symlink("docs", root.join("linked")).expect("link");
    assert_eq!(reach_of(&root), BTreeSet::from([root.join("docs/x.txt")]));
}
