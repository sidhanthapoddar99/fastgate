//! Documentation tests: only rustdoc builds them, with no record of the files that it takes in. So
//! fastgate looks for those files itself, and what it finds counts.

use super::{Project, breaks_a, fails_with, kept, names_every_read, project_with, ran, whole};
use serde_json::Value;

mod followed;
mod forms;
mod unnamed;
#[cfg(target_os = "linux")]
mod watched;

/// A group that runs the documentation tests too.
const EVERY_KIND: &str = "reads: [data/**]";

/// A project whose group runs the documentation tests too, shaped by `shape`.
fn doctested(shape: impl FnOnce(&Project)) -> Project {
    project_with(&whole(EVERY_KIND), |project| {
        project.write("docs/example.txt", "ok\n");
        shape(project);
    })
}

/// A doc block that reads `path` from the file that it is written in.
fn doctest(path: &str) -> String {
    format!(
        "/// ```\n/// assert_eq!(include_str!(\"{path}\").trim(), \"ok\");\n/// ```\npub fn shared() {{}}\n"
    )
}

/// The example that [`doctest`] reads after an edit that breaks it.
const EXAMPLE: (&str, &str) = ("docs/example.txt", "bad\n");

/// The guide's example before and after the edit that breaks it, and what the failure says.
const GUIDE: &str = "```\nassert!(true);\n```\n";
const BROKEN_GUIDE: &str = "```\nassert!(false);\n```\n";
const FALSE: &str = "assertion failed: false";

/// After a green run whose pass is kept, `path` changes to `text`, and the run must fail for
/// `because`.
#[track_caller]
fn fails_once_changed(project: &Project, (path, text): (&str, &str), because: &str) {
    names_every_read(&ran(project));
    kept(project);
    project.write(path, text);
    fails_with(project, because);
}

/// A new file of the boundary counts, whatever else the scan found.
#[track_caller]
fn counts_the_boundary(project: &Project) {
    ran(project);
    kept(project);
    project.write("extra.txt", "an input\n");
    ran(project);
}

/// The warnings that name a file whose reads the scan could not tell.
fn scan_warnings(report: &Value) -> Vec<&Value> {
    let found = report["diagnostics"].as_array().expect("diagnostics");
    found.iter().filter(|it| it["code"] == "FG4022").collect()
}

/// Checks that the report of a first run warns exactly once, with a line of `file`.
#[track_caller]
fn warning(first: &Value, file: &str) -> String {
    let warnings = scan_warnings(first);
    assert_eq!(warnings.len(), 1, "{first:#}");
    assert_eq!(warnings[0]["severity"], "warning", "{first:#}");
    let cause = warnings[0]["cause"].as_str().expect("a cause");
    let located = cause.split('`').skip(1).step_by(2).any(|span| {
        let Some((path, line)) = span.rsplit_once(':') else {
            return false;
        };
        path.ends_with(file) && line.parse::<usize>().is_ok_and(|n| n > 0)
    });
    assert!(located, "{cause}");
    cause.to_owned()
}

/// The first run warns once at `file` and stores a pass, which the next run reuses without a warning.
#[track_caller]
fn warned(project: &Project, file: &str) -> String {
    let cause = warning(&ran(project), file);
    let (exit, report, packages) = super::run(project);
    assert_eq!((exit, packages.len()), (0, 0), "{report:#}");
    crate::common::assert_reused(&report, &[super::UNIT]);
    assert!(scan_warnings(&report).is_empty(), "{report:#}");
    cause
}

/// rustdoc runs an example in the folder of its package, and nothing names the file that it opens
/// there.
#[test]
fn an_example_can_open_a_document_that_fastignore_takes_back() {
    let project = doctested(|project| {
        project.write(".fastignore", "!docs/example.txt\n");
        let doc = "/// ```\n/// assert_eq!(std::fs::read_to_string(concat!(\"../../docs/\", \
                   \"example.txt\")).unwrap().trim(), \"ok\");\n/// ```\npub fn f() {}";
        project.package("a", doc, "");
    });
    ran(&project);
    kept(&project);
    project.write("docs/notes.md", "other notes\n");
    kept(&project);
    project.write("docs/example.txt", "bad\n");
    breaks_a(&project);
}

#[test]
fn an_example_in_a_library_behind_a_link_counts_what_it_reads() {
    // rustc places `mod extra;` beside the link, where the file behind the link shows no source.
    let project = doctested(|project| {
        project.package("a", "pub mod extra;", "");
        let source = project.root().join("crates/a/src/lib.rs");
        let text = std::fs::read_to_string(source).expect("a file");
        project.write("crates/a/other/lib.rs", &text);
        project.link("crates/a/src/lib.rs", "../other/lib.rs");
        let read = doctest("../../../docs/example.txt");
        project.write("crates/a/src/extra.rs", &read);
    });
    fails_once_changed(&project, EXAMPLE, "left: \"bad\"");
}

#[test]
fn an_example_in_a_library_outside_its_package_counts_what_it_reads() {
    let project = doctested(|project| {
        project.package("a", &doctest("../docs/example.txt"), "");
        let source = project.root().join("crates/a/src/lib.rs");
        let text = std::fs::read_to_string(source).expect("a file");
        project.remove("crates/a/src/lib.rs");
        project.write("shared/lib.rs", &text);
        project.append(
            "crates/a/Cargo.toml",
            "\n[lib]\npath = '../../shared/lib.rs'\n",
        );
    });
    fails_once_changed(&project, EXAMPLE, "left: \"bad\"");
}

#[test]
fn a_doc_macro_of_a_library_without_examples_of_its_own_leaves_the_boundary_counted() {
    let project = doctested(|project| {
        let made = "#[macro_export]\nmacro_rules! doc_fn { ($d:expr) => { #[doc = $d] pub fn made() {} }; }";
        project.write(
            "crates/d/Cargo.toml",
            "[package]\nname = 'd'\nversion = '0.1.0'\nedition = '2024'\n\n[lib]\ndoctest = false\n",
        );
        project.write("crates/d/src/lib.rs", made);
        project.package("a", "d::doc_fn!(\"```\\nassert!(true);\\n```\");", "");
        let on_d = "\n[dependencies]\nd = { path = '../d' }\n";
        project.append("crates/a/Cargo.toml", on_d);
        project.write(
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['crates/a', 'crates/b', 'crates/d']\n",
        );
        project.write(
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\ndependencies = ['d']\n\n\
             [[package]]\nname = 'b'\nversion = '0.1.0'\n\n[[package]]\nname = 'd'\nversion = '0.1.0'\n",
        );
    });
    counts_the_boundary(&project);
}

#[test]
fn a_doc_attribute_that_is_no_plain_text_leaves_the_boundary_counted() {
    let tops = [
        "#![cfg_attr(doc, doc = core::include_str!(\"../../../docs/example.txt\"))]",
        "macro_rules! documented { ($d:expr) => { #[doc = $d] pub fn made() {} }; }\ndocumented!(\"words\");",
    ];
    for top in tops {
        counts_the_boundary(&doctested(|project| project.package("a", top, "")));
    }
}

#[test]
fn a_partial_fixture_path_counts_new_matches_and_keeps_other_edits() {
    let project = doctested(|project| {
        let top = r#"#[cfg(doctest)]
macro_rules! fixture { ($name:literal) => {
    #[doc = include_str!(concat!("../../../docs/", $name, ".md"))]
    pub fn guided() {}
}; }
#[cfg(doctest)]
fixture!("nested/guide");"#;
        project.write("docs/nested/guide.md", GUIDE);
        project.package("a", top, "");
    });
    let report = ran(&project);
    assert!(scan_warnings(&report).is_empty(), "{report:#}");
    project.write("docs/example.txt", "other text");
    kept(&project);
    project.write("docs/another.md", "new match");
    ran(&project);
    kept(&project);
    project.write("docs/nested/guide.md", BROKEN_GUIDE);
    fails_with(&project, FALSE);
}
