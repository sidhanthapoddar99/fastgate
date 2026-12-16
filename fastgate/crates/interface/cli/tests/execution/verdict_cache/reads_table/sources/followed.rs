//! The doctest scan follows links, `#[path]` and `include!` as rustc does, so the files it names
//! count without a warning. Where it cannot name the file a doc macro reads, the target counts
//! every file Git lists in its boundary.

#[cfg(unix)]
use super::link;
use super::paths::{scan_warnings, warned};
use super::{
    BROKEN_GUIDE, EXAMPLE, FALSE, GUIDE, append, doctest, doctested, fails_with, kept, package,
    ran, write,
};
use crate::common::Sample;

#[test]
fn a_renamed_file_macro_in_a_doctest_warns_and_still_counts_tracked_edits() {
    let read = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/example.txt\")";
    let block = format!(
        "/// ```\n/// use std::include_str as fixture;\n/// assert_eq!(fixture!({read}).trim(), \"ok\");\n/// ```\npub fn shared() {{}}"
    );
    let sample = doctested(|dir| package(dir, "a", &block, ""));
    counts_every_listed_file(&sample, EXAMPLE, "left: \"bad\"");
}

#[test]
fn a_source_included_under_another_name_counts_every_listed_file() {
    // Only rustdoc builds the crate with `doctest` set, and it records no file it reads.
    let sample = doctested(|dir| {
        write(dir, "docs/items.rs", "pub fn from_docs() {}\n");
        let top = "#[cfg(doctest)]\nuse std::include as load_items;\n\
                   #[cfg(doctest)]\nload_items!(\"../../../docs/items.rs\");";
        package(dir, "a", top, "");
    });
    let broken = ("docs/items.rs", "compile_error!(\"changed\");\n");
    counts_every_listed_file(&sample, broken, "error: changed");
}

/// Where the scan cannot name the file a doc macro reads, it says so at the macro's source, the
/// target stores a pass and reuses it, and an edit to any file Git lists in its boundary, docs
/// too, runs it again: an unrelated doc's edit reruns and passes, and the edit of `path` fails
/// for `because`.
fn counts_every_listed_file(sample: &Sample, (path, text): (&str, &str), because: &str) {
    let cause = warned(sample, "crates/a/src/lib.rs");
    assert!(
        cause.contains("counts every file Git lists in its boundary"),
        "{cause}"
    );
    sample.write("docs/notes.md", "an unrelated tracked edit\n");
    ran(sample);
    kept(sample);
    sample.write(path, text);
    fails_with(sample, because);
}

#[test]
fn a_target_whose_scan_is_sure_leaves_other_docs_out() {
    let sample = doctested(|dir| package(dir, "a", &doctest("../../../docs/example.txt"), ""));
    scanned(&sample);
    sample.write("docs/notes.md", "another tracked edit\n");
    kept(&sample);
    sample.write(EXAMPLE.0, EXAMPLE.1);
    fails_with(&sample, "left: \"bad\"");
}

#[test]
fn a_doctested_module_outside_the_source_folder_is_scanned() {
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/docs/guide.md\n");
        write(dir, "docs/guide.md", GUIDE);
        let top = "#[cfg(doctest)]\n#[path = \"../../../shared/extra.rs\"]\npub mod extra;";
        package(dir, "a", top, "");
        let guided = "#[doc = include_str!(\"../docs/guide.md\")]\npub fn guided() {}\n";
        write(dir, "shared/extra.rs", guided);
    });
    scanned(&sample);
    sample.write(BROKEN_GUIDE.0, BROKEN_GUIDE.1);
    fails_with(&sample, FALSE);
}

/// The scan is sure: the first run stores a pass with no warning from the scan, and the next one
/// reuses it.
#[track_caller]
fn scanned(sample: &Sample) {
    let first = ran(sample);
    assert!(scan_warnings(&first).is_empty(), "{first}");
    kept(sample);
}

/// The scan names the example the doctest reads, so an edit to it fails the run.
fn scanned_example(sample: &Sample) {
    scanned(sample);
    sample.write(EXAMPLE.0, EXAMPLE.1);
    fails_with(sample, "left: \"bad\"");
}

#[cfg(unix)]
#[test]
fn a_linked_source_file_is_scanned_from_the_link_s_folder() {
    let sample = doctested(|dir| {
        package(dir, "a", "pub mod extra;", "");
        // rustdoc names the file by the link, so the path climbs from the link's folder.
        write(
            dir,
            "shared/extra.rs",
            &doctest("../../../docs/example.txt"),
        );
        link(dir, "crates/a/src/extra.rs", "../../../shared/extra.rs");
    });
    scanned_example(&sample);
}

#[test]
fn a_module_whose_path_is_not_a_rust_file_is_scanned() {
    let sample = doctested(|dir| {
        package(dir, "a", "#[path = \"extra.inc\"]\npub mod extra;", "");
        write(
            dir,
            "crates/a/src/extra.inc",
            &doctest("../../../docs/example.txt"),
        );
    });
    scanned_example(&sample);
}

#[test]
fn an_included_source_outside_the_sources_is_scanned() {
    let sample = doctested(|dir| {
        package(dir, "a", "include!(\"../../../shared/generated.rs\");", "");
        write(dir, "shared/generated.rs", &doctest("../docs/example.txt"));
    });
    scanned_example(&sample);
}
