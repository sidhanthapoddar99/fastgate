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

fn reach_of(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let package = package(root, "crates/a/src/lib.rs");
    scan(&[(&package, root.join("crates/a"))])
}

/// A doc example that reads `path`.
fn read(path: &str) -> String {
    format!("/// ```\n/// include_str!(\"{path}\");\n/// ```\npub fn f() {{}}\n")
}

/// Docs made of the file at `path`.
fn guide(path: &str) -> String {
    format!("#![doc = include_str!(\"{path}\")]\n")
}

#[test]
fn a_doc_example_cannot_be_listed() {
    let (_dir, root) = checkout(&read("lib.rs"));
    let why = reach_of(&root).expect_err("an example");
    assert!(why.contains("doc example"), "{why}");
}

#[test]
fn docs_with_no_example_count_the_files_outside_the_package_that_make_them() {
    let (_dir, root) = checkout(&format!(
        "{}/// Plain words.\npub fn f() {{}}\n",
        guide("../../../docs/x.txt")
    ));
    assert_eq!(reach_of(&root), Ok([root.join("docs/x.txt")].into()));
    let (_dir, root) = checkout("/// Plain words.\npub fn f() {}\n");
    assert_eq!(reach_of(&root), Ok(BTreeSet::new()));
}

#[test]
fn a_read_nobody_can_name_cannot_be_listed() {
    let cases = [
        // No plain path.
        "/// ```\n/// include_str!(concat!(\"../\", \"x\"));\n/// ```\npub fn f() {}\n".to_owned(),
        // A file that is not there.
        read("../../../docs/none.txt"),
        // Docs whose own blocks name a file.
        "#![doc = include_str!(\"../../../docs/x.txt\")]\n".to_owned(),
        // A module above the package's folder, and one that is not among its sources.
        "#[path = \"../../../docs/m.rs\"]\nmod m;\n".to_owned(),
        "#[path = \"none.rs\"]\nmod m;\n".to_owned(),
    ];
    for lib in cases {
        let (_dir, root) = checkout(&lib);
        if lib.starts_with("#![doc") {
            let docs = "```\ninclude_bytes!(\"y\");\n```\n";
            fs::write(root.join("docs/x.txt"), docs).expect("x");
        }
        assert!(reach_of(&root).is_err(), "{lib}");
    }
}

#[test]
fn a_module_placed_at_one_of_the_package_s_own_sources_is_read_with_them() {
    // The module's docs are made of a file outside the package, which counts.
    let (_dir, root) = checkout("#[path = \"inner/m.rs\"]\nmod m;\n");
    fs::create_dir_all(root.join("crates/a/src/inner")).expect("inner");
    let docs = guide("../../../../docs/x.txt");
    fs::write(root.join("crates/a/src/inner/m.rs"), docs).expect("m");
    assert_eq!(reach_of(&root), Ok([root.join("docs/x.txt")].into()));
}

#[cfg(unix)]
#[test]
fn a_link_among_the_sources_or_on_the_way_to_a_read_cannot_be_listed() {
    let (_dir, root) = checkout(&guide("../../../linked/x.txt"));
    std::os::unix::fs::symlink(root.join("docs"), root.join("linked")).expect("link");
    assert!(reach_of(&root).is_err());
    let (_dir, root) = checkout("pub mod extra;\n");
    fs::write(root.join("docs/extra.rs"), "pub fn f() {}\n").expect("extra");
    let link = root.join("crates/a/src/extra.rs");
    std::os::unix::fs::symlink(root.join("docs/extra.rs"), link).expect("link");
    assert!(reach_of(&root).is_err());
}

#[test]
fn a_library_whose_source_lies_outside_its_package_cannot_be_listed() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    fs::create_dir_all(root.join("shared")).expect("shared");
    fs::write(root.join("shared/lib.rs"), "pub fn f() {}\n").expect("lib");
    let package = package(&root, "shared/lib.rs");
    assert!(scan(&[(&package, root.join("crates/a"))]).is_err());
}

#[test]
fn build_folders_and_other_packages_are_not_read() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    let bad = "/// ```\n/// include_str!(concat!(\"x\"));\n/// ```\npub fn f() {}\n";
    for folder in ["crates/a/src/target", "crates/a/src/nested/src"] {
        fs::create_dir_all(root.join(folder)).expect("folder");
        fs::write(root.join(folder).join("gen.rs"), bad).expect("source");
    }
    fs::write(root.join("crates/a/src/target/CACHEDIR.TAG"), "").expect("tag");
    fs::write(root.join("crates/a/src/nested/Cargo.toml"), "").expect("manifest");
    assert_eq!(reach_of(&root), Ok(BTreeSet::new()));
}

#[cfg(unix)]
#[test]
fn a_library_reached_through_a_link_cannot_be_listed() {
    // rustc places `mod extra;` beside the link, a folder the link's target does not show.
    let (_dir, root) = checkout("pub mod extra;\n");
    let folder = root.join("crates/a");
    fs::create_dir_all(folder.join("other")).expect("other");
    fs::rename(folder.join("src/lib.rs"), folder.join("other/lib.rs")).expect("moved");
    std::os::unix::fs::symlink("../other/lib.rs", folder.join("src/lib.rs")).expect("link");
    fs::write(folder.join("src/extra.rs"), read("../../../docs/x.txt")).expect("extra");
    assert!(reach_of(&root).is_err());
}

#[test]
fn a_library_whose_own_doctests_do_not_run_is_read_too() {
    // Its exported macros can make docs in a library whose doctests run.
    let (_dir, root) = checkout("pub fn f() {}\n");
    fs::create_dir_all(root.join("crates/d/src")).expect("d");
    let made =
        "#[macro_export]\nmacro_rules! doc_fn { ($d:expr) => { #[doc = $d] pub fn made() {} }; }\n";
    fs::write(root.join("crates/d/src/lib.rs"), made).expect("d lib");
    let a = package(&root, "crates/a/src/lib.rs");
    let mut d = package(&root, "crates/d/src/lib.rs");
    d.name = "d".into();
    d.targets[0].doctest = false;
    let local = [(&a, root.join("crates/a")), (&d, root.join("crates/d"))];
    assert!(scan(&local).is_err());
    // Nothing runs doctests, so nothing is read.
    let mut a = a;
    a.targets[0].doctest = false;
    let local = [(&a, root.join("crates/a")), (&d, root.join("crates/d"))];
    assert_eq!(scan(&local), Ok(BTreeSet::new()));
}

#[test]
fn a_module_that_may_lie_in_a_skipped_folder_cannot_be_listed() {
    for (marker, module) in [
        ("CACHEDIR.TAG", "#[cfg(doctest)]\npub mod extra;\n"),
        ("Cargo.toml", "#[cfg(doctest)]\npub mod extra;\n"),
        (
            "CACHEDIR.TAG",
            "macro_rules! m { ($n:ident) => { mod $n; } }\n",
        ),
    ] {
        let (_dir, root) = checkout(module);
        fs::create_dir_all(root.join("crates/a/src/extra")).expect("extra");
        fs::write(root.join("crates/a/src/extra").join(marker), "").expect("marker");
        fs::write(
            root.join("crates/a/src/extra/mod.rs"),
            read("../../../../docs/x.txt"),
        )
        .expect("module");
        let found = reach_of(&root);
        assert!(
            found
                .as_ref()
                .is_err_and(|why| why.contains("leaves out") || why.contains("macro")),
            "{marker}: {module}: {found:?}"
        );
    }
}

#[test]
fn a_library_whose_source_is_no_rust_file_cannot_be_listed() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    fs::write(
        root.join("crates/a/src/lib.in"),
        read("../../../docs/x.txt"),
    )
    .expect("lib");
    let package = package(&root, "crates/a/src/lib.in");
    assert!(scan(&[(&package, root.join("crates/a"))]).is_err());
}
