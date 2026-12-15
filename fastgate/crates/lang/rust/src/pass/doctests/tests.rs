use super::scan;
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

fn reach_of(root: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let folder = root.join("crates/a");
    let reach = scan([("a", folder.as_path())]);
    (
        reach.files.into_iter().collect(),
        reach.unknown.into_iter().collect(),
    )
}

#[test]
fn a_doctest_that_reads_outside_its_package_counts_that_file() {
    let (_dir, root) =
        checkout("/// ```\n/// include_str!(\"../../../docs/x.txt\");\n/// ```\npub fn f() {}\n");
    assert_eq!(reach_of(&root), (vec![root.join("docs/x.txt")], vec![]));
}

#[test]
fn a_doctest_that_reads_inside_its_package_adds_nothing() {
    let (_dir, root) = checkout("/// ```\n/// include_str!(\"lib.rs\");\n/// ```\npub fn f() {}\n");
    assert_eq!(reach_of(&root), (vec![], vec![]));
}

#[test]
fn a_read_nobody_can_name_needs_the_package_s_promise() {
    let cases = [
        // No plain path.
        "/// ```\n/// include_str!(concat!(\"../\", \"x\"));\n/// ```\npub fn f() {}\n",
        // A file that is not there.
        "/// ```\n/// include_str!(\"../../../docs/none.txt\");\n/// ```\npub fn f() {}\n",
        // Docs whose own blocks name a file.
        "#![doc = include_str!(\"../../../docs/x.txt\")]\n",
        // A module above the package's folder.
        "#[path = \"../../../docs/m.rs\"]\nmod m;\n",
    ];
    for lib in cases {
        let (_dir, root) = checkout(lib);
        if lib.starts_with("#![doc") {
            fs::write(
                root.join("docs/x.txt"),
                "```\ninclude_bytes!(\"y\");\n```\n",
            )
            .expect("x");
        }
        assert_eq!(reach_of(&root).1, ["a"], "{lib}");
    }
}

#[cfg(unix)]
#[test]
fn a_read_through_a_link_needs_the_package_s_promise() {
    let (_dir, root) =
        checkout("/// ```\n/// include_str!(\"../../../linked/x.txt\");\n/// ```\npub fn f() {}\n");
    std::os::unix::fs::symlink(root.join("docs"), root.join("linked")).expect("link");
    assert_eq!(reach_of(&root), (vec![], vec!["a".to_owned()]));
}

#[test]
fn build_folders_and_other_packages_are_not_read() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    let bad = "/// ```\n/// include_str!(concat!(\"x\"));\n/// ```\npub fn f() {}\n";
    for folder in ["crates/a/target", "crates/a/nested/src"] {
        fs::create_dir_all(root.join(folder)).expect("folder");
        fs::write(root.join(folder).join("gen.rs"), bad).expect("source");
    }
    fs::write(root.join("crates/a/target/CACHEDIR.TAG"), "").expect("tag");
    fs::write(root.join("crates/a/nested/Cargo.toml"), "").expect("manifest");
    assert_eq!(reach_of(&root), (vec![], vec![]));
}
