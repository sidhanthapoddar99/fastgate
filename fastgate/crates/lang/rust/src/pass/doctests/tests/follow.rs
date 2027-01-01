//! The scan follows links, `#[path]` and `include!` as rustc does, and each relative path begins
//! in the folder of the file as rustc names it.

use super::{checkout, package, reach_of, unsure_of};
use crate::pass::doctests::scan;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// A doc block that reads `path` from the file it is written in.
fn doctest(path: &str) -> String {
    format!("/// ```\n/// include_str!(\"{path}\");\n/// ```\npub fn f() {{}}\n")
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    fs::write(path, text).expect("file");
}

#[cfg(unix)]
fn link(root: &Path, path: &str, to: &str) {
    std::os::unix::fs::symlink(to, root.join(path)).expect("link");
}

fn found<const N: usize>(
    root: &Path,
    paths: [&str; N],
) -> Result<BTreeSet<std::path::PathBuf>, String> {
    Ok(BTreeSet::from(paths.map(|path| root.join(path))))
}

#[cfg(unix)]
#[test]
fn a_linked_source_file_reads_from_the_link_s_folder() {
    let (_dir, root) = checkout("pub mod extra;\n");
    // From `shared/` the same path leads out of the checkout.
    write(&root, "shared/extra.rs", &doctest("../../../docs/x.txt"));
    link(&root, "crates/a/src/extra.rs", "../../../shared/extra.rs");
    assert_eq!(reach_of(&root), found(&root, ["docs/x.txt"]));
}

#[cfg(unix)]
#[test]
fn a_linked_folder_of_sources_is_scanned_from_where_it_leads() {
    let (_dir, root) = checkout("pub mod linked;\n");
    write(&root, "shared/inner.rs", &doctest("../docs/x.txt"));
    link(&root, "crates/a/src/linked", "../../../shared");
    assert_eq!(reach_of(&root), found(&root, ["docs/x.txt"]));
}

#[cfg(unix)]
#[test]
fn links_that_loop_are_walked_once_and_end() {
    let (_dir, root) = checkout(&doctest("../../../docs/x.txt"));
    link(&root, "crates/a/src/here", ".");
    write(&root, "crates/a/src/inner/mod.rs", "");
    link(&root, "crates/a/src/inner/up", "..");
    assert_eq!(reach_of(&root), found(&root, ["docs/x.txt"]));
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_checkout_is_unsure() {
    let (_dir, root) = checkout("pub fn f() {}\n");
    write(&root, "shared/inner.rs", "");
    link(&root, "crates/a/src/linked", "../../../shared");
    let why = super::reach_within(&root, &root.join("crates")).expect_err("unsure");
    assert!(
        why.contains("crates/a/src/linked:1` leads outside the checkout"),
        "{why}"
    );
}

#[test]
fn a_module_with_a_path_is_read_from_its_own_folder() {
    for (path, module, example) in [
        // No Rust file, so only the attribute names it.
        (
            "inner/extra.inc",
            "crates/a/src/inner/extra.inc",
            "../../../../docs/x.txt",
        ),
        (
            "../../../shared/extra.rs",
            "shared/extra.rs",
            "../docs/x.txt",
        ),
    ] {
        let (_dir, root) = checkout(&format!("#[path = \"{path}\"]\npub mod extra;\n"));
        write(&root, module, &doctest(example));
        assert_eq!(reach_of(&root), found(&root, [module, "docs/x.txt"]));
    }
}

#[test]
fn an_included_source_outside_the_sources_is_read_with_what_it_includes() {
    let (_dir, root) = checkout("include!(\"../../../shared/one.rs\");\n");
    write(&root, "shared/one.rs", "include!(\"deeper/two.rs\");\n");
    write(&root, "shared/deeper/two.rs", &doctest("../../docs/x.txt"));
    let reach = found(
        &root,
        ["shared/one.rs", "shared/deeper/two.rs", "docs/x.txt"],
    );
    assert_eq!(reach_of(&root), reach);
}

#[test]
fn sources_that_include_each_other_are_read_once() {
    let (_dir, root) = checkout("include!(\"../../../shared/one.rs\");\n");
    write(&root, "shared/one.rs", "include!(\"two.rs\");\n");
    write(
        &root,
        "shared/two.rs",
        &format!("include!(\"one.rs\");\n{}", doctest("../docs/x.txt")),
    );
    let reach = found(&root, ["shared/one.rs", "shared/two.rs", "docs/x.txt"]);
    assert_eq!(reach_of(&root), reach);
}

#[test]
fn code_outside_the_checkout_counts_and_is_unsure() {
    let (_dir, root) = checkout("include!(\"../../../shared/one.rs\");\n");
    write(&root, "shared/one.rs", &doctest("../docs/x.txt"));
    let lib = package(&root, "crates/a/src/lib.rs");
    let scan = scan(&[(&lib, root.join("crates/a"))], &root.join("crates"));
    assert_eq!(scan.files, BTreeSet::from([root.join("shared/one.rs")]));
    let why = scan.warning.expect("unsure");
    assert!(
        why.contains("shared/one.rs:1` lies outside the checkout"),
        "{why}"
    );
}

#[test]
fn a_doc_macro_the_scan_cannot_name_marks_the_scan_unnamed_at_its_line() {
    let renamed = "pub fn g() {}\n/// ```\n/// use std::include_str as fixture;\n/// fixture!(\"x\");\n/// ```\npub fn f() {}\n";
    let (_dir, root) = checkout(renamed);
    // A source read before it warns of another doubt.
    write(&root, "crates/a/src/a.rs", "include!(\"gone.rs\");\n");
    let lib = package(&root, "crates/a/src/lib.rs");
    let found = scan(&[(&lib, root.join("crates/a"))], &root);
    assert!(found.unnamed);
    let why = found.warning.expect("unsure");
    assert!(why.contains("crates/a/src/lib.rs:3`"), "{why}");
    // An example the scan cannot parse is only unsure.
    let (_dir, root) = checkout("/// ```\n/// print('include\n/// ```\npub fn f() {}\n");
    unsure_of(&root, "crates/a/src/lib.rs");
    let lib = package(&root, "crates/a/src/lib.rs");
    assert!(!scan(&[(&lib, root.join("crates/a"))], &root).unnamed);
}

#[test]
fn a_script_brought_in_as_a_string_is_no_broken_example() {
    let (_dir, root) =
        checkout("pub const PAGE: &str = include_str!(\"../../../docs/page.js\");\n");
    // After a blank line, Markdown takes the indented lines for an example.
    let script = "class Page {\n    constructor() {\n        const now = 1;\n\n        \
                  this.path = location.pathname;\n    }\n}\n";
    write(&root, "docs/page.js", script);
    assert_eq!(reach_of(&root), found(&root, ["docs/page.js"]));
    // One that names a file macro can hide a read.
    let guide = script.replace("this.path = ", "include_str!('");
    write(&root, "docs/page.js", &guide);
    unsure_of(&root, "docs/page.js");
}

#[cfg(unix)]
#[test]
fn a_linked_folder_and_the_folder_it_leads_to_are_walked_once() {
    let (_dir, root) = checkout("pub mod inner;\npub mod linked;\n");
    write(
        &root,
        "crates/a/src/inner/deep/x.rs",
        &doctest("../../../../../docs/x.txt"),
    );
    link(&root, "crates/a/src/linked", "inner");
    let mut scanner = crate::pass::doctests::Scanner::new(&root);
    let src = root.join("crates/a/src");
    let sources = scanner.library(&src);
    scanner.read(vec![(&root.join("crates/a"), sources)]);
    let folders = ["", "inner", "inner/deep"].map(|folder| src.join(folder));
    let folders = BTreeSet::from(folders.map(|it| it.components().collect()));
    assert_eq!(scanner.folders, folders);
    let read = [("lib.rs", ""), ("inner/deep/x.rs", "inner/deep")];
    let read = read.map(|(file, base)| (src.join(file), src.join(base).components().collect()));
    assert_eq!(scanner.sources, BTreeSet::from(read));
    assert_eq!(
        scanner.scan.files,
        BTreeSet::from([root.join("docs/x.txt")])
    );
    assert_eq!(scanner.scan.warning, None);
}

#[cfg(unix)]
#[test]
fn a_plain_folder_below_a_linked_one_reads_from_where_it_really_lies() {
    let (_dir, root) = checkout("pub mod linked;\n");
    write(&root, "shared/deep/inner.rs", &doctest("../../docs/x.txt"));
    // Resolved by name, the same path would lead here.
    write(&root, "crates/a/src/docs/x.txt", "decoy");
    link(&root, "crates/a/src/linked", "../../../shared");
    assert_eq!(reach_of(&root), found(&root, ["docs/x.txt"]));
}
