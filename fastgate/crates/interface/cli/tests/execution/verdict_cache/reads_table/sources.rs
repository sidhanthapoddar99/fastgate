//! A Rust target counts its boundary alongside build inputs and explicit reads.
//! Doctest macros with unknown paths prevent storing a pass.

use super::{
    READS_DATA, TABLE, fails_with, kept, names_every_read, package, project_with, ran, run,
};
use crate::common::Sample;
use std::fs;
use std::path::Path;

mod followed;
mod forms;
mod paths;
use paths::{scan_warnings, uncertain_guide};

fn write(dir: &Path, path: &str, text: &str) {
    crate::common::write(dir, path, text);
}

fn append(dir: &Path, path: &str, text: &str) {
    let old = crate::common::project_text(dir.join(path)).unwrap();
    write(dir, path, &format!("{old}{text}"));
}

#[cfg(unix)]
fn link(dir: &Path, path: &str, to: &str) {
    std::os::unix::fs::symlink(to, dir.join(path)).unwrap();
}

/// Even a table that omits this boundary file cannot remove it from the key.
fn counts_boundary_input(sample: &Sample) {
    ran(sample);
    kept(sample);
    sample.write("extra.txt", "an input\n");
    ran(sample);
}

/// A project whose target runs the doctests too, as a target without `lib` does, shaped by `shape`.
fn doctested(shape: impl FnOnce(&Path)) -> Sample {
    project_with(Some(TABLE), |dir| {
        crate::common::write_project(
            dir.join("fastgate.toml"),
            "[target.rust]\nrunner = 'rust'\nbudget = '30s'\n",
        )
        .unwrap();
        write(dir, "docs/example.txt", "ok\n");
        shape(dir);
    })
}

/// A doc block that reads `path` from the file it is written in.
fn doctest(path: &str) -> String {
    format!(
        "/// ```\n/// assert_eq!(include_str!(\"{path}\").trim(), \"ok\");\n/// ```\npub fn shared() {{}}\n"
    )
}

/// Package `a` asks only whether `notes.md` is there, through a link in a folder of the package
/// that Git ignores, named `name`. The files Git lists behind the link count, a doc included, and
/// so does where the link leads.
#[cfg(unix)]
#[test]
fn a_link_to_a_folder_inside_an_ignored_folder_of_a_package_counts_what_it_leads_to() {
    for name in ["linked_docs", ".cache"] {
        let at = format!("crates/a/gen/{name}");
        let sample = project_with(Some(TABLE), |dir| {
            append(dir, ".gitignore", "/crates/a/gen/\n");
            write(dir, "seeds/notes.md", "seed\n");
            fs::create_dir_all(dir.join("crates/a/gen")).unwrap();
            link(dir, &at, "../../../docs");
            let read = format!(
                "assert!(std::path::Path::new(&format!(\"{{root}}/{at}/notes.md\")).exists());"
            );
            package(dir, "a", "", &format!("{READS_DATA}\n    {read}"));
        });
        let dir = sample.dir.path();
        ran(&sample);
        kept(&sample);
        sample.write("docs/notes.md", "other notes\n");
        ran(&sample);
        kept(&sample);
        fs::remove_file(dir.join(&at)).unwrap();
        link(dir, &at, "../../../seeds");
        ran(&sample);
        kept(&sample);
        sample.write("seeds/notes.md", "another seed\n");
        ran(&sample);
        fs::remove_file(dir.join("seeds/notes.md")).unwrap();
        let (exit, report, counts) = run(&sample);
        assert_eq!(counts[0], 1, "the doc is gone: {report}");
        assert_ne!(exit, 0, "{report}");
    }
}

#[cfg(unix)]
#[test]
fn a_library_reached_through_a_link_reuses_until_the_input_changes() {
    // rustc places `mod extra;` beside the link, where the link's target shows no source.
    let sample = doctested(|dir| {
        package(dir, "a", "pub mod extra;", "");
        fs::create_dir_all(dir.join("crates/a/other")).unwrap();
        fs::rename(
            dir.join("crates/a/src/lib.rs"),
            dir.join("crates/a/other/lib.rs"),
        )
        .unwrap();
        link(dir, "crates/a/src/lib.rs", "../other/lib.rs");
        write(
            dir,
            "crates/a/src/extra.rs",
            &doctest("../../../docs/example.txt"),
        );
    });
    fails_once_changed(&sample, EXAMPLE, "left: \"bad\"");
}

#[test]
fn a_doc_macro_from_a_library_whose_own_doctests_do_not_run_keeps_boundary_inputs() {
    let sample = doctested(|dir| {
        let made = "#[macro_export]\nmacro_rules! doc_fn { ($d:expr) => { #[doc = $d] pub fn made() {} }; }";
        package(dir, "d", made, "");
        append(dir, "crates/d/Cargo.toml", "\n[lib]\ndoctest = false\n");
        package(dir, "a", "d::doc_fn!(\"```\\nassert!(true);\\n```\");", "");
        append(
            dir,
            "crates/a/Cargo.toml",
            "\n[dependencies]\nd = { path = '../d' }\n",
        );
        write(
            dir,
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['crates/a', 'crates/b', 'crates/d']\n",
        );
        write(
            dir,
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\ndependencies = ['d']\n\n\
             [[package]]\nname = 'b'\nversion = '0.1.0'\n\n[[package]]\nname = 'd'\nversion = '0.1.0'\n",
        );
    });
    counts_boundary_input(&sample);
}

/// The example that `doctest` reads after an edit that breaks it.
const EXAMPLE: (&str, &str) = ("docs/example.txt", "bad\n");

/// After the doctests passed and kept their pass, `path` changes to `text`, and the run must fail
/// for `because`.
fn fails_once_changed(sample: &Sample, (path, text): (&str, &str), because: &str) {
    names_every_read(&ran(sample));
    kept(sample);
    sample.write(path, text);
    fails_with(sample, because);
}

/// The guide's example before and after the edit that breaks it, and what the failure says.
const GUIDE: &str = "```\nassert!(true);\n```\n";
const BROKEN_GUIDE: (&str, &str) = ("docs/guide.md", "```\nassert!(false);\n```\n");
const FALSE: &str = "assertion failed: false";

#[test]
fn a_guide_that_git_ignores_counts_by_content_where_the_table_narrows_nothing() {
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/docs/guide.md\n");
        write(dir, "docs/guide.md", GUIDE);
        let top = "#![cfg_attr(doctest, doc = include_str!(\"../../../docs/guide.md\"))]";
        package(dir, "a", top, "");
    });
    fails_once_changed(&sample, BROKEN_GUIDE, FALSE);
}

#[test]
fn a_doctested_module_in_a_folder_marked_as_a_build_has_its_read_observed() {
    // The module names an ignored guide from a folder Cargo marks as a build.
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/docs/guide.md\n");
        write(dir, "docs/guide.md", GUIDE);
        package(dir, "a", "#[cfg(doctest)]\npub mod extra;", "");
        let guided = "#[doc = include_str!(\"../../../../docs/guide.md\")]\npub fn guided() {}\n";
        write(dir, "crates/a/src/extra/mod.rs", guided);
        let tag = "Signature: 8a477f597d28d172789f06886806bc55\n";
        write(dir, "crates/a/src/extra/CACHEDIR.TAG", tag);
    });
    uncertain_guide(&sample, BROKEN_GUIDE.0, false);
}

#[test]
fn an_ignored_file_in_a_rust_fence_is_keyed_by_content() {
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/docs/example.txt\n");
        let block = doctest("../../../docs/example.txt").replacen("```", "```rust", 1);
        package(dir, "a", &block, "");
    });
    let first = ran(&sample);
    names_every_read(&first);
    assert!(scan_warnings(&first).is_empty(), "{first}");
    kept(&sample);
    sample.write(EXAMPLE.0, EXAMPLE.1);
    fails_with(&sample, "left: \"bad\"");
}

#[test]
fn a_guide_that_git_ignores_counts_by_content_without_a_table() {
    let sample = project_with(None, |dir| {
        crate::common::write_project(
            dir.join("fastgate.toml"),
            "[target.rust]\nrunner = 'rust'\nbudget = '30s'\n",
        )
        .unwrap();
        append(dir, ".gitignore", "/docs/guide.md\n");
        write(dir, "docs/guide.md", GUIDE);
        let top = "#![cfg_attr(doctest, doc = include_str!(\"../../../docs/guide.md\"))]";
        package(dir, "a", top, "");
    });
    fails_once_changed(&sample, BROKEN_GUIDE, FALSE);
}

/// Gives package `a` the path package `m` outside the workspace, whose build script reads
/// `docs/version.txt` and does not tell Cargo.
fn with_path_package(dir: &Path) {
    write(dir, "docs/version.txt", "1\n");
    write(
        dir,
        "ext/m/Cargo.toml",
        "[package]\nname = 'm'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(
        dir,
        "ext/m/build.rs",
        "fn main() {\n    let version = std::fs::read_to_string(\"../../docs/version.txt\").unwrap();\n    \
         println!(\"cargo:rustc-env=VERSION={}\", version.trim());\n    \
         println!(\"cargo:rerun-if-changed=build.rs\");\n}\n",
    );
    write(
        dir,
        "ext/m/src/lib.rs",
        "pub const VERSION: &str = env!(\"VERSION\");\n",
    );
    package(dir, "a", "", "assert_eq!(m::VERSION, \"1\");");
    append(
        dir,
        "crates/a/Cargo.toml",
        "\n[dependencies]\nm = { path = '../../ext/m' }\n",
    );
    write(
        dir,
        "Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['crates/a', 'crates/b']\nexclude = ['ext']\n",
    );
    write(
        dir,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\ndependencies = ['m']\n\n\
         [[package]]\nname = 'b'\nversion = '0.1.0'\n\n[[package]]\nname = 'm'\nversion = '0.1.0'\n",
    );
}

#[test]
fn a_path_package_outside_the_workspace_keeps_boundary_inputs_with_or_without_a_promise() {
    let sample = project_with(Some(TABLE), with_path_package);
    ran(&sample);
    kept(&sample);
    sample.write("docs/version.txt", "2\n");
    ran(&sample);
    // The table entry does not remove a path the boundary explicitly includes.
    sample.write(".fastgate/reads.toml", &format!("{TABLE}\"m\" = []\n"));
    ran(&sample);
    sample.write("docs/version.txt", "3\n");
    ran(&sample);
}

#[test]
fn a_doctest_outside_its_package_reuses_until_the_input_changes() {
    let sample = doctested(|dir| {
        package(dir, "a", &doctest("../docs/example.txt"), "");
        let source = fs::read_to_string(dir.join("crates/a/src/lib.rs")).unwrap();
        fs::remove_file(dir.join("crates/a/src/lib.rs")).unwrap();
        write(dir, "shared/lib.rs", &source);
        append(
            dir,
            "crates/a/Cargo.toml",
            "\n[lib]\npath = '../../shared/lib.rs'\n",
        );
    });
    fails_once_changed(&sample, EXAMPLE, "left: \"bad\"");
}

#[test]
fn a_doc_attribute_that_is_no_plain_string_keeps_boundary_inputs() {
    let tops = [
        "#![cfg_attr(doc, doc = core::include_str!(\"../../../docs/example.txt\"))]",
        "macro_rules! documented { ($d:expr) => { #[doc = $d] pub fn made() {} }; }\ndocumented!(\"words\");",
    ];
    for top in tops {
        let sample = doctested(|dir| package(dir, "a", top, ""));
        counts_boundary_input(&sample);
    }
}

/// The causes of the reads table's findings that `fastgate check` gives, and its exit code.
fn checked(sample: &Sample) -> (Vec<String>, i32) {
    let out = sample.kept_command().args(["check", "--json"]).output();
    let (found, exit) = crate::common::document(&out.expect("the binary runs"));
    let found = found["diagnostics"].as_array().expect("diagnostics").iter();
    let found = found.filter(|it| it["code"] == "FG4016");
    let causes = found.map(|it| it["cause"].as_str().expect("a cause").to_owned());
    (causes.collect(), exit)
}

#[test]
fn the_check_asks_what_a_build_script_outside_the_workspace_reads() {
    let sample = doctested(|dir| {
        with_path_package(dir);
        let read = "/// ```\n/// include_str!(concat!(\"x\"));\n/// ```\npub fn f() {}";
        package(dir, "a", read, "assert_eq!(m::VERSION, \"1\");");
        append(
            dir,
            "crates/a/Cargo.toml",
            "\n[dependencies]\nm = { path = '../../ext/m' }\n",
        );
    });
    let (causes, exit) = checked(&sample);
    assert_eq!(exit, 0, "{causes:?}");
    assert_eq!(causes.len(), 1, "{causes:?}");
    // The table only adds files to a pass, so the warning asks for the ones fastgate cannot see.
    for said in ["`m` has a build script", "the target's boundary leaves out"] {
        assert!(causes[0].contains(said), "{causes:?}");
    }
    assert!(!causes[0].contains("narrow"), "{causes:?}");
    sample.write(".fastgate/reads.toml", &format!("{TABLE}\"m\" = []\n"));
    let (causes, _) = checked(&sample);
    assert!(causes.is_empty(), "{causes:?}");
}
