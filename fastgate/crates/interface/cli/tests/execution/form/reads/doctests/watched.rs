//! An ignored file that an example takes in and that neither the scan nor `reads` names. The watch on
//! the run sees it, and its content joins the pass.

use super::{BROKEN_GUIDE, FALSE, GUIDE, Project, doctested, fails_with, kept, ran, warning};

#[test]
fn a_guide_whose_name_a_macro_makes_warns_and_counts_once_it_was_read() {
    let tops = [
        "#![cfg_attr(doctest, doc = include_str!(concat!(\"../../../docs/\", env!(\"CARGO_PKG_NAME\"), \".md\")))]",
        "#[cfg(doctest)]\nmacro_rules! guided { ($name:literal) => {\n    \
         #[doc = include_str!(concat!(\"../../../docs/\", $name))] pub fn guided() {}\n}; }\n\
         #[cfg(doctest)]\nguided!(\"a.md\");",
    ];
    for top in tops {
        let project = doctested(|project| {
            project.append(".gitignore", "/docs/a.md\n");
            project.write("docs/a.md", GUIDE);
            project.package("a", top, "");
        });
        counts_once_read(&project, "docs/a.md", true);
    }
}

#[test]
fn a_guide_behind_a_file_macro_that_is_an_argument_counts_once_it_was_read() {
    // The call shows the tracked decoy, and rustdoc reads the ignored guide that the body names.
    let project = doctested(|project| {
        project.append(".gitignore", "/docs/actual.md\n");
        project.write("docs/decoy.md", "decoy\n");
        project.write("docs/actual.md", GUIDE);
        let top = "#[cfg(doctest)]\nmacro_rules! guide {\n    ($read:ident ! ($unused:literal)) => {\n        \
                   #[doc = $read!(\"../../../docs/actual.md\")]\n        pub struct Guide;\n    };\n}\n\
                   #[cfg(doctest)]\nguide!(include_str!(\"../../../docs/decoy.md\"));";
        project.package("a", top, "");
    });
    counts_once_read(&project, "docs/actual.md", true);
}

#[test]
fn a_guide_of_a_module_in_a_folder_marked_as_a_build_counts_once_it_was_read() {
    let project = doctested(|project| {
        project.append(".gitignore", "/docs/guide.md\n");
        project.write("docs/guide.md", GUIDE);
        project.package("a", "#[cfg(doctest)]\npub mod extra;", "");
        let guided = "#[doc = include_str!(\"../../../../docs/guide.md\")]\npub fn guided() {}\n";
        project.write("crates/a/src/extra/mod.rs", guided);
        let tag = "Signature: 8a477f597d28d172789f06886806bc55\n";
        project.write("crates/a/src/extra/CACHEDIR.TAG", tag);
    });
    counts_once_read(&project, "docs/guide.md", false);
}

/// The run names the ignored file `path` that it saw, and warns of the scan when `unsure`. Its pass
/// counts the file, so the edit that breaks the guide fails.
#[track_caller]
fn counts_once_read(project: &Project, path: &str, unsure: bool) {
    let report = ran(project);
    if unsure {
        warning(&report, "crates/a/src/lib.rs");
    }
    let mut found = report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter();
    let seen = found.any(|it| {
        it["code"] == "FG2048"
            && it["cause"]
                .as_str()
                .is_some_and(|cause| cause.contains(path))
    });
    assert!(seen, "{report:#}");
    kept(project);
    project.write(path, BROKEN_GUIDE);
    fails_with(project, FALSE);
}
