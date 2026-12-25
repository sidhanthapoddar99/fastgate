//! A file that the scan of the documentation tests names counts without a warning, and no other
//! document does. Where the scan cannot name what a doc macro reads, every file that Git lists in the
//! boundary counts.

use super::{
    EXAMPLE, Project, doctest, doctested, fails_with, kept, names_every_read, ran, scan_warnings,
    warned,
};

#[test]
fn a_renamed_file_macro_in_an_example_warns_and_every_listed_file_counts() {
    let read = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/example.txt\")";
    let block = format!(
        "/// ```\n/// use std::include_str as fixture;\n/// assert_eq!(fixture!({read}).trim(), \"ok\");\n/// ```\npub fn shared() {{}}"
    );
    let project = doctested(|project| project.package("a", &block, ""));
    counts_every_listed_file(&project, EXAMPLE, "left: \"bad\"");
}

#[test]
fn a_source_that_a_renamed_macro_includes_counts_with_every_listed_file() {
    // Only rustdoc builds the crate with `doctest` set, and it records no file that it reads.
    let project = doctested(|project| {
        project.write("docs/items.rs", "pub fn from_docs() {}\n");
        let top = "#[cfg(doctest)]\nuse std::include as load_items;\n\
                   #[cfg(doctest)]\nload_items!(\"../../../docs/items.rs\");";
        project.package("a", top, "");
    });
    let broken = ("docs/items.rs", "compile_error!(\"changed\");\n");
    counts_every_listed_file(&project, broken, "error: changed");
}

/// The scan says at the macro's source that it cannot name the file, the run stores a pass, and an
/// edit to any file that Git lists in the boundary runs the tests again, documents too: an edit of an
/// unrelated one passes, and the edit of `path` fails for `because`.
#[track_caller]
fn counts_every_listed_file(project: &Project, (path, text): (&str, &str), because: &str) {
    let cause = warned(project, "crates/a/src/lib.rs");
    assert!(
        cause.contains("counts every file Git lists in its boundary"),
        "{cause}"
    );
    project.write("docs/notes.md", "an unrelated tracked edit\n");
    ran(project);
    kept(project);
    project.write(path, text);
    fails_with(project, because);
}

#[test]
fn a_scan_that_is_sure_leaves_other_documents_out() {
    let read = doctest("../../../docs/example.txt");
    let project = doctested(|project| project.package("a", &read, ""));
    scanned(&project);
    project.write("docs/notes.md", "another tracked edit\n");
    kept(&project);
    project.write(EXAMPLE.0, EXAMPLE.1);
    fails_with(&project, "left: \"bad\"");
}

/// The scan is sure: the first run stores a pass without a warning of the scan, and names every file
/// that was read. The next one reuses it.
#[track_caller]
pub(super) fn scanned(project: &Project) {
    let first = ran(project);
    names_every_read(&first);
    assert!(scan_warnings(&first).is_empty(), "{first:#}");
    kept(project);
}
