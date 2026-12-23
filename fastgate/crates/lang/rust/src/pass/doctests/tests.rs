use super::scan;
use crate::metadata::graph::{Package, Target};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A checkout with package `a` in `crates/a`, whose `src/lib.rs` is `lib`, and `docs/x.txt`.
pub(super) fn checkout(lib: &str) -> (tempfile::TempDir, PathBuf) {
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

pub(super) fn reach_of(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    reach_within(root, root)
}

/// What the scan of `root` finds, in a checkout whose top is `checkout`.
fn reach_within(root: &Path, checkout: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let package = package(root, "crates/a/src/lib.rs");
    let result = scan(&[(&package, root.join("crates/a"))], checkout);
    match result.warning {
        Some(why) => Err(why),
        None => Ok(result.files),
    }
}

/// The scan of `root` is unsure, and says so of `path`.
#[track_caller]
fn unsure_of(root: &Path, path: &str) {
    let why = reach_of(root).expect_err("the scan is unsure");
    assert!(
        why.contains(&root.join(path).display().to_string()),
        "{why}"
    );
}

#[test]
fn the_files_a_library_names_are_found_in_every_source_and_inside_its_package_too() {
    let lib = "#![cfg_attr(doctest, doc = include_str!(\"../../../docs/x.txt\"))]\npub mod deep;\n";
    let (_dir, root) = checkout(lib);
    let deep = "#[cfg(doctest)]\ninclude!(\"items.rs\");\n\
                const OWN: &str = include_str!(\"../guide.log\");\nconst GONE: &str = include_str!(\"gone.txt\");\n\
                const DATA: &[u8] = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/y.bin\"));\n\
                include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n";
    fs::write(root.join("crates/a/src/deep.rs"), deep).expect("deep");
    fs::write(root.join("crates/a/src/items.rs"), "").expect("items");
    fs::write(root.join("crates/a/guide.log"), "words").expect("guide");
    fs::write(root.join("docs/y.bin"), "include!").expect("y");
    let found = [
        "docs/x.txt",
        "docs/y.bin",
        "crates/a/src/items.rs",
        "crates/a/guide.log",
    ];
    let found = BTreeSet::from(found.map(|path| root.join(path)));
    assert_eq!(reach_of(&root), Ok(found));
}

#[test]
fn a_path_a_macro_makes_makes_it_unsure() {
    let lib =
        "#![cfg_attr(doctest, doc = include_str!(concat!(\"../\", env!(\"CARGO_PKG_NAME\"))))]\n";
    let (_dir, root) = checkout(lib);
    unsure_of(&root, "crates/a/src/lib.rs");
}

#[test]
fn a_file_macro_called_through_a_macro_s_argument_makes_it_unsure() {
    // The call shows a file that counts, and rustdoc reads the one the body names.
    let body = "#[cfg(doctest)]\nmacro_rules! guide {\n    ($read:ident ! ($unused:literal)) => {\n        \
                #[doc = $read!(\"../../../docs/actual.md\")]\n        pub struct Guide;\n    };\n}\n";
    let call = "#[cfg(doctest)]\nguide!(include_str!(\"../../../docs/x.txt\"));\n";
    let (_dir, root) = checkout(&format!("{body}{call}"));
    unsure_of(&root, "crates/a/src/lib.rs");
    // The macro in a source of its own, which names no file macro.
    let lib = format!("#[macro_use]\nmod guide;\n{call}");
    fs::write(root.join("crates/a/src/lib.rs"), lib).expect("lib");
    fs::write(root.join("crates/a/src/guide.rs"), body).expect("guide");
    unsure_of(&root, "crates/a/src/guide.rs");
}

#[cfg(unix)]
#[test]
fn a_source_with_a_credential_name_is_unsure_before_it_is_read() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, root) = checkout("pub fn f() {}\n");
    let path = root.join("crates/a/src/.env.rs");
    fs::write(&path, "").expect("source");
    // A read would fail, so only a check before it says what the file is.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("mode");
    let why = reach_of(&root).expect_err("unsure");
    assert!(why.contains("is a credential file"), "{why}");
}

#[test]
fn a_folder_the_scan_skips_makes_it_unsure() {
    for (folder, marker) in [
        ("crates/a/src/target", "CACHEDIR.TAG"),
        ("crates/a/src/nested", "Cargo.toml"),
        ("crates/a/src/.git", "HEAD"),
    ] {
        let (_dir, root) = checkout("pub fn f() {}\n");
        fs::create_dir_all(root.join(folder)).expect("folder");
        fs::write(root.join(folder).join(marker), "").expect("marker");
        unsure_of(&root, folder);
    }
}

#[test]
fn code_the_scan_cannot_read_makes_it_unsure() {
    for lib in [
        "#[path = \"../../../shared/extra.rs\"]\nmod extra;\n",
        "#[cfg_attr(doctest, path = \"extra.txt\")]\nmod extra;\n",
        "include!(\"../../../docs/y.rs\");\n",
        "include!(\"gen.in\");\n",
    ] {
        let (_dir, root) = checkout(lib);
        unsure_of(&root, "crates/a/src/lib.rs");
    }
    let (_dir, root) = checkout("#[path = \"inner/x.rs\"]\nmod x;\n");
    fs::create_dir_all(root.join("crates/a/src/inner")).expect("inner");
    fs::write(root.join("crates/a/src/inner/x.rs"), "pub fn f() {}\n").expect("x");
    let module = root.join("crates/a/src/inner/x.rs");
    assert_eq!(reach_of(&root), Ok(BTreeSet::from([module])));
}

#[test]
fn a_file_macro_in_a_guide_also_counts_its_input() {
    let (_dir, root) =
        checkout("/// ```\n/// include_str!(\"../../../docs/x.txt\");\n/// ```\npub fn f() {}\n");
    assert_eq!(
        reach_of(&root),
        Ok(BTreeSet::from([root.join("docs/x.txt")]))
    );
    // A library may also bring in the example as Markdown.
    let (_dir, root) = checkout("#![doc = include_str!(\"../../../docs/guide.md\")]\n");
    fs::write(
        root.join("docs/guide.md"),
        "```\ninclude_bytes!(\"x.txt\");\n```\n",
    )
    .expect("guide");
    assert_eq!(
        reach_of(&root),
        Ok(BTreeSet::from([
            root.join("docs/guide.md"),
            root.join("docs/x.txt")
        ]))
    );
}

#[test]
fn text_that_does_not_lex_makes_it_unsure() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    fs::write(
        root.join("crates/a/src/open.rs"),
        "include_str!(\"../../../docs/x.txt",
    )
    .expect("open");
    unsure_of(&root, "crates/a/src/open.rs");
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
    assert_eq!(
        scan(&local, &root).files,
        BTreeSet::from([root.join("docs/x.txt")])
    );
    let mut a = a;
    a.targets[0].doctest = false;
    let local = [(&a, root.join("crates/a")), (&d, root.join("crates/d"))];
    assert!(scan(&local, &root).files.is_empty());
}

#[cfg(unix)]
#[test]
fn a_file_reached_through_a_link_counts_where_it_lies() {
    let (_dir, root) = checkout("const X: &str = include_str!(\"../../../linked/x.txt\");\n");
    std::os::unix::fs::symlink("docs", root.join("linked")).expect("link");
    assert_eq!(
        reach_of(&root),
        Ok(BTreeSet::from([root.join("docs/x.txt")]))
    );
}

#[test]
fn included_document_distinguishes_wrapped_prose_from_a_split_macro_call() {
    let (_dir, root) = checkout("#![doc=include_str!(\"../../../docs/x.txt\")]");
    let path = root.join("docs/x.txt");
    for text in [
        "Examples include\n`let x = 3;` and more.",
        "Examples include\nplain words.",
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(reach_of(&root), Ok(BTreeSet::from([path.clone()])));
    }
    for call in [
        "include\n!(\"missing\")",
        "include\n# !(\"missing\")",
        "include\n/* gap */!(\"missing\")",
        "include\nas read",
    ] {
        fs::write(&path, format!("```rust\n{call}\n```")).unwrap();
        if call == "include\nas read" {
            unsure_of(&root, "docs/x.txt");
        } else {
            assert!(reach_of(&root).unwrap().contains(&path));
        }
    }
}

#[test]
fn an_example_file_macro_adds_its_input_to_the_verdict() {
    let (_dir, root) = checkout(
        "/// ```rust\n/// let s = include_str!(\"../../../docs/x.txt\");\n/// ```\npub fn f() {}",
    );
    assert_eq!(
        reach_of(&root),
        Ok(BTreeSet::from([root.join("docs/x.txt")]))
    );
}

mod follow;
