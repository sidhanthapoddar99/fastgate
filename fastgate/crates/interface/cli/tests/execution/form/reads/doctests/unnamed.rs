//! Files of the documentation that a name made by a macro hides from the scan. The run says so once
//! for each checkout, and `reads` can name such a file.

use super::super::{CODE, whole};
use super::{
    BROKEN_GUIDE, FALSE, GUIDE, Project, doctested, fails_once_changed, fails_with, kept, ran,
    scan_warnings, warned,
};

/// Gives the group a read of the ignored guide at `path`.
fn reads_guide(project: &Project, path: &str) {
    project.append(".gitignore", &format!("/{path}\n"));
    project.write(path, GUIDE);
    project.write(CODE, &whole(&format!("reads: [data/**, {path}]")));
}

#[test]
fn a_guide_that_the_scan_and_reads_both_name_counts_by_content() {
    let project = doctested(|project| {
        reads_guide(project, "docs/guide.md");
        let path = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/guide.md\")";
        let top = format!("#![cfg_attr(doctest, doc = include_str!({path}))]");
        project.package("a", &top, "");
    });
    fails_once_changed(&project, ("docs/guide.md", BROKEN_GUIDE), FALSE);
}

#[test]
fn reads_counts_an_ignored_guide_whose_name_a_macro_makes() {
    let project = doctested(|project| {
        reads_guide(project, "docs/a.md");
        let top = "#![cfg_attr(doctest, doc = include_str!(concat!(\"../../../docs/\", \
                   env!(\"CARGO_PKG_NAME\"), \".md\")))]";
        project.package("a", top, "");
    });
    warned(&project, "crates/a/src/lib.rs");
    project.write("docs/a.md", BROKEN_GUIDE);
    fails_with(&project, FALSE);
}

/// Package `a`'s build script writes `gen.rs` in `OUT_DIR`, which its library brings in at `path`.
fn built(path: &str) -> Project {
    doctested(|project| {
        let script = "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
                      std::fs::write(format!(\"{out}/gen.rs\"), \"pub fn made() {}\\n\").unwrap();\n    \
                      println!(\"cargo:rerun-if-changed=build.rs\");\n}\n";
        project.write("crates/a/build.rs", script);
        let top = format!("include!(concat!(env!(\"OUT_DIR\"), \"{path}\"));");
        project.package("a", &top, "");
    })
}

#[test]
fn a_file_that_the_build_script_writes_below_out_dir_keeps_the_pass() {
    let project = built("/gen.rs");
    ran(&project);
    kept(&project);
}

#[test]
fn a_file_above_out_dir_warns_and_stores_a_pass() {
    // This one leads back to the same file, but a path that climbs out of `OUT_DIR` can lead to any
    // file.
    let project = built("/../out/gen.rs");
    warned(&project, "crates/a/src/lib.rs");
}

#[test]
fn indented_code_in_an_included_text_gives_no_warning_and_keeps_the_pass() {
    let project = doctested(|project| {
        // The quote is harmless in a Python comment. As indented Markdown it starts a Rust string
        // with no closing quote in the possible example.
        let text = "if True:\n\n    # include a single \" in this comment\n    print(42)\n";
        project.write("docs/sample.py", text);
        let top = "const PYTHON: &str = include_str!(\"../../../docs/sample.py\");";
        project.package("a", top, "assert!(PYTHON.contains(\"include\"));");
    });
    let first = ran(&project);
    assert!(scan_warnings(&first).is_empty(), "{first:#}");
    kept(&project);
    project.write("docs/notes.md", "another tracked edit\n");
    kept(&project);
    project.write("data/input.txt", "ok\n\n");
    let next = ran(&project);
    assert!(scan_warnings(&next).is_empty(), "{next:#}");
    kept(&project);
}
