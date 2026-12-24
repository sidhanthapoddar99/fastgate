//! Every way to write a file into the docs of package `a`, asked of three projects. A way is a
//! module of its own that reads a file of its own, so one project answers for many ways.

use super::followed::scanned;
use super::{append, doctest, doctested, fails_with, package, ran, write};
use crate::common::Sample;
use std::path::Path;

/// The name of a module of package `a`, its source, where `FILE` stands for the file it reads, and
/// what that file holds for the word that its example compares with `ok`. Each source lies in a file
/// of its own, because the scan passes over a source without any word that can name a file.
type Way = (&'static str, String, fn(&str) -> String);

fn file(name: &str) -> String {
    format!("docs/{name}")
}

fn text(word: &str) -> String {
    format!("{word}\n")
}

fn code(word: &str) -> String {
    format!("\"{word}\"\n")
}

/// A guide without an example, until its word is another than `ok`.
fn guide(word: &str) -> String {
    match word {
        "ok" => "Plain words.\n".into(),
        _ => format!("```\nassert_eq!(\"{word}\", \"ok\");\n```\n"),
    }
}

/// The scan is sure of a project with all of `ways`, shaped further by `shape`. Then the file of
/// each way changes on its own, and the run must fail with the word of that way. Git tracks the
/// files, because fastgate sees a read of an ignored one also where the scan does not name it.
#[track_caller]
fn each_way_counts(ways: &[Way], shape: impl FnOnce(&Path)) -> Sample {
    let sample = doctested(|dir| {
        let modules = ways.iter().map(|(name, ..)| format!("pub mod {name};\n"));
        package(dir, "a", &modules.collect::<String>(), "");
        for (name, source, holds) in ways {
            let source = source.replace("FILE", &file(name));
            write(dir, &format!("crates/a/src/{name}.rs"), &source);
            write(dir, &file(name), &holds("ok"));
        }
        shape(dir);
    });
    scanned(&sample);
    for (name, _, holds) in ways {
        let word = format!("bad {name}");
        sample.write(&file(name), &holds(&word));
        assert_eq!(fails_with(&sample, &format!("left: \"{word}\"")), 1);
        sample.write(&file(name), &holds("ok"));
    }
    sample
}

/// A doc block that compares what `read` gives with `ok`.
fn example(read: &str) -> String {
    format!(
        "/// ```\n/// let v: &str = {read};\n/// assert_eq!(v.trim(), \"ok\");\n/// ```\npub fn shared() {{}}\n"
    )
}

#[test]
fn a_file_an_example_reads_counts_however_the_example_is_written() {
    let ways: [Way; 5] = [
        (
            "comment_before_the_path",
            example("include_str! /* source */ (\"../../../FILE\")"),
            text,
        ),
        (
            "comment_before_the_mark",
            example("include_str /* source */ !(\"../../../FILE\")"),
            text,
        ),
        (
            "macro_over_two_lines",
            example("include\n/// !(\"../../../FILE\")"),
            code,
        ),
        (
            "escaped_macro_in_a_string",
            "#[doc = \"```\\nassert_eq!(\\x69nclude_str!(\\\"../../../FILE\\\").trim(), \\\"ok\\\");\\n```\"]\n\
             pub fn shared() {}\n"
                .into(),
            text,
        ),
        (
            // The marker belongs to the comment, so the indented line is a code block.
            "indented_after_an_html_comment",
            "/// <!--\n/// - note -->\n///\n///     \
             assert_eq!(include_str!(\"../../../FILE\").trim(), \"ok\");\npub fn shared() {}\n"
                .into(),
            text,
        ),
    ];
    each_way_counts(&ways, |_| {});
}

#[test]
fn a_file_the_docs_are_made_of_counts_however_its_attribute_is_written() {
    // Only rustdoc expands these, so no build of the library names the files.
    let past_a_comment = |name: &str| {
        format!(
            "#![cfg_attr(\n    doctest,\n    // the guide\n    {name} = include_str!(\"../../../FILE\")\n)]\n"
        )
    };
    let ways: [Way; 5] = [
        ("comment_in_the_attribute", past_a_comment("doc"), guide),
        ("raw_identifier", past_a_comment("r#doc"), guide),
        (
            "name_from_a_macro",
            "#[cfg(doctest)]\nmacro_rules! guided { ($name:ident) => {\n    \
             #[$name = include_str!(\"../../../FILE\")] pub fn guided() {}\n}; }\n\
             #[cfg(doctest)]\nguided!(doc);\n"
                .into(),
            guide,
        ),
        (
            "path_from_the_package",
            "#![cfg_attr(doctest, doc = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../FILE\")))]\n"
                .into(),
            guide,
        ),
        (
            "comment_in_an_included_guide",
            "#![cfg_attr(doctest, doc = include_str!(\"../../../docs/guide.md\"))]\n".into(),
            text,
        ),
    ];
    let sample = each_way_counts(&ways, |dir| {
        let read =
            "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/comment_in_an_included_guide\")";
        let guide =
            format!("```\nassert_eq!(include_str! /* source */ ({read}).trim(), \"ok\");\n```\n");
        write(dir, "docs/guide.md", &guide);
    });
    // An edit elsewhere in the boundary reruns the target too.
    sample.write("extra.txt", "an input\n");
    ran(&sample);
}

/// The scan names every file here that Git ignores, so the watch on a run finds none of them.
#[test]
fn a_file_that_git_ignores_counts_by_content_where_a_doc_text_names_it() {
    let ways: [Way; 4] = [
        (
            "ignored_guide",
            "#![cfg_attr(doctest, doc = include_str!(\"../../../FILE\"))]\n".into(),
            guide,
        ),
        (
            "ignored_in_a_fence",
            doctest("../../../FILE").replacen("```", "```rust", 1),
            text,
        ),
        (
            "ignored_past_a_comment",
            example("include /* source */ !(\"../../../FILE\")"),
            code,
        ),
        (
            "ignored_past_a_line",
            example("include // source\n/// !(\"../../../FILE\")"),
            code,
        ),
    ];
    // fastgate itself would drop this one as a log.
    let log = "crates/a/guide.log";
    let sample = each_way_counts(&ways, |dir| {
        append(dir, ".gitignore", &format!("/docs/ignored_*\n/{log}\n"));
        write(dir, log, &guide("ok"));
        let logged = "#![cfg_attr(doctest, doc = include_str!(\"../guide.log\"))]\n";
        append(dir, "crates/a/src/ignored_guide.rs", logged);
    });
    sample.write(log, &guide("bad log"));
    fails_with(&sample, "left: \"bad log\"");
}

#[test]
fn a_file_counts_wherever_the_module_that_reads_it_lies() {
    let ways: &[Way] = &[
        (
            "outside_the_sources",
            "#[cfg(doctest)]\n#[path = \"../../../shared/extra.rs\"]\npub mod extra;\n".into(),
            guide,
        ),
        #[cfg(unix)]
        ("linked", doctest("../../../FILE"), text),
        (
            "not_a_rust_file",
            "#[path = \"extra.inc\"]\npub mod extra;\n".into(),
            text,
        ),
        (
            "included",
            "include!(\"../../../shared/generated.rs\");\n".into(),
            text,
        ),
    ];
    each_way_counts(ways, |dir| {
        let guided = "#[doc = include_str!(\"../docs/outside_the_sources\")]\npub fn guided() {}\n";
        write(dir, "shared/extra.rs", guided);
        write(
            dir,
            "crates/a/src/extra.inc",
            &doctest("../../../docs/not_a_rust_file"),
        );
        write(dir, "shared/generated.rs", &doctest("../docs/included"));
        // rustdoc names the file by the link, so its path climbs from the link's folder.
        #[cfg(unix)]
        {
            let link = "crates/a/src/linked.rs";
            std::fs::rename(dir.join(link), dir.join("shared/linked.rs")).unwrap();
            super::link(dir, link, "../../../shared/linked.rs");
        }
    });
}
