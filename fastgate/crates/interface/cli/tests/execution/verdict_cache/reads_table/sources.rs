//! A Rust target counts its boundary alongside build inputs and explicit reads.
//! Doctest macros with unknown paths prevent storing a pass.

use super::{READS_DATA, TABLE, fails_with, kept, package, project_with, ran, run};
use crate::common::Sample;
use std::fs;
use std::path::Path;

mod paths;
use paths::{observed, scan_warnings, uncertain_guide};

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn append(dir: &Path, path: &str, text: &str) {
    let old = fs::read_to_string(dir.join(path)).unwrap();
    fs::write(dir.join(path), format!("{old}{text}")).unwrap();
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

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_inside_an_ignored_folder_of_a_package_prevents_reuse() {
    let sample = project_with(Some(TABLE), |dir| {
        append(dir, ".gitignore", "/crates/a/gen/\n");
        fs::create_dir_all(dir.join("crates/a/gen")).unwrap();
        link(dir, "crates/a/gen/linked_docs", "../../../docs");
        let read = "assert!(std::path::Path::new(&format!(\"{root}/crates/a/gen/linked_docs/notes.md\")).exists());";
        package(dir, "a", "", &format!("{READS_DATA}\n    {read}"));
    });
    ran(&sample);
    ran(&sample);
}

/// Package `a`'s docs are made of `docs/guide.md`, with no example, past `form`, the attribute's
/// name. Edits inside the boundary rerun the target, and adding a failing example to
/// the guide must fail even though the default filter ignores Markdown.
fn a_guide_counts_by_content(form: &str) {
    let sample = doctested(|dir| {
        write(dir, "docs/guide.md", "Plain words.\n");
        // Only rustdoc expands it, so no build of the library names the guide.
        let top = format!(
            "#![cfg_attr(\n    doctest,\n    // the guide\n    {form} = include_str!(\"../../../docs/guide.md\")\n)]"
        );
        package(dir, "a", &top, "");
    });
    counts_boundary_input(&sample);
    sample.write("docs/guide.md", "```\nassert!(false);\n```\n");
    let (exit, report, _) = run(&sample);
    assert_eq!(exit, 1, "the guide's doctest runs: {report}");
}

#[test]
fn docs_named_past_a_comment_in_their_attribute_count_by_content() {
    a_guide_counts_by_content("doc");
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

/// A tracked file stays covered even if the scanner cannot resolve its use.
fn fails_once_the_example_breaks(sample: &Sample) {
    fails_once_changed(sample, EXAMPLE, "left: \"bad\"");
}

/// The example that `doctest` reads after an edit that breaks it.
const EXAMPLE: (&str, &str) = ("docs/example.txt", "bad\n");

#[test]
fn a_file_macro_past_a_comment_in_a_doc_block_reuses_until_the_input_changes() {
    for block in [
        "/// ```\n/// assert_eq!(include_str! /* source */ (\"../../../docs/example.txt\").trim(), \"ok\");\n/// ```\npub fn shared() {}",
        "/// ```\n/// assert_eq!(include_str /* source */ !(\"../../../docs/example.txt\").trim(), \"ok\");\n/// ```\npub fn shared() {}",
    ] {
        let sample = doctested(|dir| package(dir, "a", block, ""));
        fails_once_the_example_breaks(&sample);
    }
}

#[test]
fn a_file_macro_past_a_comment_in_an_included_guide_reuses_until_the_input_changes() {
    let sample = doctested(|dir| {
        let read = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/example.txt\")";
        let guide =
            format!("```\nassert_eq!(include_str! /* source */ ({read}).trim(), \"ok\");\n```\n");
        write(dir, "docs/guide.md", &guide);
        let top = "#![cfg_attr(doctest, doc = include_str!(\"../../../docs/guide.md\"))]";
        package(dir, "a", top, "");
    });
    fails_once_the_example_breaks(&sample);
}

/// The doctest passes, reuses that pass, then fails after an ordinary edit.
fn a_doctest_reads_the_examples(block: &str) {
    let sample = doctested(|dir| {
        write(dir, "docs/example.rs", "\"ok\"\n");
        package(dir, "a", block, "");
    });
    ran(&sample);
    kept(&sample);
    sample.write("docs/example.txt", "bad\n");
    sample.write("docs/example.rs", "\"bad\"\n");
    fails_with(&sample, "left: \"bad\"");
}

#[test]
fn a_renamed_file_macro_in_a_doctest_warns_and_still_counts_tracked_edits() {
    let read = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/example.txt\")";
    let block = format!(
        "/// ```\n/// use std::include_str as fixture;\n/// assert_eq!(fixture!({read}).trim(), \"ok\");\n/// ```\npub fn shared() {{}}"
    );
    let sample = doctested(|dir| package(dir, "a", &block, ""));
    observed(&sample, EXAMPLE.0, true);
    sample.write(EXAMPLE.0, EXAMPLE.1);
    fails_with(&sample, "left: \"bad\"");
}

#[test]
fn a_file_macro_split_over_two_lines_of_a_doc_comment_reuses_until_the_input_changes() {
    a_doctest_reads_the_examples(
        "/// ```\n/// let v: &str = include\n/// !(\"../../../docs/example.rs\");\n/// assert_eq!(v.trim(), \"ok\");\n/// ```\npub fn shared() {}",
    );
}

#[test]
fn an_escaped_file_macro_in_a_doc_string_still_counts_tracked_edits() {
    a_doctest_reads_the_examples(
        "#[doc = \"```\\nassert_eq!(\\x69nclude_str!(\\\"../../../docs/example.txt\\\").trim(), \\\"ok\\\");\\n```\"]\npub fn shared() {}",
    );
}

#[test]
fn docs_named_by_a_raw_identifier_count_by_content() {
    a_guide_counts_by_content("r#doc");
}

/// After the doctests passed and kept their pass, `path` changes to `text`, and the run must fail
/// for `because`.
fn fails_once_changed(sample: &Sample, (path, text): (&str, &str), because: &str) {
    ran(sample);
    kept(sample);
    sample.write(path, text);
    fails_with(sample, because);
}

/// The guide's example before and after the edit that breaks it, and what the failure says.
const GUIDE: &str = "```\nassert!(true);\n```\n";
const BROKEN_GUIDE: (&str, &str) = ("docs/guide.md", "```\nassert!(false);\n```\n");
const FALSE: &str = "assertion failed: false";

#[test]
fn a_source_included_under_another_name_is_observed() {
    // Only rustdoc builds the crate with `doctest` set, and it records no file it reads.
    let sample = doctested(|dir| {
        write(dir, "docs/items.rs", "pub fn from_docs() {}\n");
        let top = "#[cfg(doctest)]\nuse std::include as load_items;\n\
                   #[cfg(doctest)]\nload_items!(\"../../../docs/items.rs\");";
        package(dir, "a", top, "");
    });
    let broken = ("docs/items.rs", "compile_error!(\"changed\");\n");
    observed(&sample, broken.0, true);
    sample.write(broken.0, broken.1);
    fails_with(&sample, "error: changed");
}

#[test]
fn a_doc_attribute_whose_name_a_macro_gives_counts_by_content() {
    let sample = doctested(|dir| {
        write(dir, "docs/guide.md", "Plain words.\n");
        let top = "#[cfg(doctest)]\nmacro_rules! guided { ($name:ident) => {\n    \
                   #[$name = include_str!(\"../../../docs/guide.md\")] pub fn guided() {}\n}; }\n\
                   #[cfg(doctest)]\nguided!(doc);";
        package(dir, "a", top, "");
    });
    fails_once_changed(&sample, BROKEN_GUIDE, FALSE);
}

#[test]
fn an_example_after_an_html_comment_reuses_until_the_input_changes() {
    // The marker belongs to the comment, so the indented line is a code block.
    let block = "/// <!--\n/// - note -->\n///\n///     \
                 assert_eq!(include_str!(\"../../../docs/example.txt\").trim(), \"ok\");\n\
                 pub fn shared() {}";
    let sample = doctested(|dir| package(dir, "a", block, ""));
    fails_once_changed(&sample, EXAMPLE, "left: \"bad\"");
}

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
fn a_doctested_module_outside_the_source_folder_has_its_read_observed() {
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/docs/guide.md\n");
        write(dir, "docs/guide.md", GUIDE);
        let top = "#[cfg(doctest)]\n#[path = \"../../../shared/extra.rs\"]\npub mod extra;";
        package(dir, "a", top, "");
        let guided = "#[doc = include_str!(\"../docs/guide.md\")]\npub fn guided() {}\n";
        write(dir, "shared/extra.rs", guided);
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

fn observed_example(sample: &Sample) {
    observed(sample, EXAMPLE.0, false);
    sample.write(EXAMPLE.0, EXAMPLE.1);
    fails_with(sample, "left: \"bad\"");
}

#[cfg(unix)]
#[test]
fn a_linked_source_file_has_its_read_observed() {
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
    observed_example(&sample);
}

#[test]
fn a_module_whose_path_is_not_a_rust_file_has_its_read_observed() {
    let sample = doctested(|dir| {
        package(dir, "a", "#[path = \"extra.inc\"]\npub mod extra;", "");
        write(
            dir,
            "crates/a/src/extra.inc",
            &doctest("../../../docs/example.txt"),
        );
    });
    observed_example(&sample);
}

#[test]
fn an_included_source_outside_the_sources_has_its_read_observed() {
    let sample = doctested(|dir| {
        package(dir, "a", "include!(\"../../../shared/generated.rs\");", "");
        write(dir, "shared/generated.rs", &doctest("../docs/example.txt"));
    });
    observed_example(&sample);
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
fn the_check_reads_path_packages_outside_the_workspace_and_says_doctests_narrow_nothing() {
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
    assert_eq!(causes.len(), 2, "{causes:?}");
    assert!(causes[0].contains("`m` has a build script"), "{causes:?}");
    assert!(causes[1].contains("runs doctests"), "{causes:?}");
    sample.write(".fastgate/reads.toml", &format!("{TABLE}\"m\" = []\n"));
    let (causes, _) = checked(&sample);
    assert_eq!(causes.len(), 1, "{causes:?}");
}
