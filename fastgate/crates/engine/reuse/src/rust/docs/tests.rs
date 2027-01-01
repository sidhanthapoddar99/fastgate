use super::text::document;
use super::{Base, MADE, Macro, Named, THROUGH, mentions, named, names_a_file_macro};

fn read(source: &str) -> Named {
    named(source).expect("lexes")
}

#[test]
fn every_plain_path_a_file_macro_names_is_found_wherever_it_stands() {
    let source = r#"
#![cfg_attr(doctest, doc = include_str!("../../docs/guide.md"))]
#[cfg(doctest)]
include!("../../docs/items.rs");
const DATA: &[u8] = core::include_bytes!["data.bin"];
pub fn f() -> &'static str { r#include_str!{r"raw.txt"} }
"#;
    let found = [
        (Macro::Text, "../../docs/guide.md"),
        (Macro::Code, "../../docs/items.rs"),
        (Macro::Bytes, "data.bin"),
        (Macro::Text, "raw.txt"),
    ];
    let found = found.map(|(kind, path)| (kind, Base::Source, path.to_owned()));
    assert_eq!(read(source).files, found);
    assert_eq!(read(source).unsure, None);
}

#[test]
fn a_path_is_read_with_its_escapes_and_past_a_comment() {
    let source = "include_str! /* data */ (\"d\\x61ta.txt\");\ninclude_bytes!(\"a\\u{62}.bin\");";
    let files = read(source).files;
    let paths: Vec<&str> = files.iter().map(|(_, _, path)| path.as_str()).collect();
    assert_eq!(paths, ["data.txt", "ab.bin"]);
}

#[test]
fn a_guide_is_found_however_its_attribute_is_written() {
    for source in [
        "#![cfg_attr(\n    doctest,\n    // the guide\n    doc = include_str!(\"x.md\")\n)]",
        "#[r#doc = include_str!(\"x.md\")] pub fn f() {}",
        "macro_rules! m { ($name:ident) => { #[$name = include_str!(\"x.md\")] pub fn f() {} }; }",
    ] {
        let found = read(source);
        let guide = (Macro::Text, Base::Source, "x.md".to_owned());
        assert_eq!(found.files, [guide], "{source}");
        assert_eq!(found.unsure, None, "{source}");
    }
}

#[test]
fn a_path_from_the_package_s_folder_counts_and_a_fixed_one_below_out_dir_needs_nothing() {
    let source = "include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/guide.md\"));\n\
                  include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n\
                  include!(concat!(env!(\"OUT_DIR\"), \"/\", \"more/gen.rs\",));\nlet include = 1;";
    let found = (Macro::Text, Base::Package, "../../docs/guide.md".to_owned());
    assert_eq!(read(source).files, [found]);
    assert_eq!(read(source).unsure, None);
}

#[test]
fn any_other_path_a_macro_makes_or_a_string_that_does_not_decode_makes_the_source_unsure() {
    for source in [
        "include_str!(concat!(\"a\", \"b\"));",
        "include!(env!(\"OUT\"));",
        "include_bytes!(b\"x\");",
        "include_str!(\"\\q.txt\");",
        "macro_rules! m { ($p:expr) => { include_str!($p) }; }",
        "include!(concat!(env!(\"OUT_DIR\"), \"/../gen.rs\"));",
        "include!(concat!(env!(\"OUT_DIR\"), \"gen.rs\"));",
        "include!(concat!(env!(\"OUT_DIR\"), \"/\"));",
        "include!(concat!(env!(\"HOME\"), \"/gen.rs\"));",
        "include!(concat!(env!(\"OUT_DIR\"), \"/gen\", env!(\"X\")));",
        "include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"src/gen.rs\"));",
    ] {
        assert_eq!(read(source).unsure, Some(MADE), "{source}");
        assert_eq!(read(source).files, [], "{source}");
    }
    assert_eq!(read("fn include() {}\nlet include = 1;"), Named::default());
}

#[test]
fn a_fixture_with_a_folder_and_an_ending_is_bounded() {
    let source = r#"macro_rules! fixture { ($name:literal) => {
        include_str!(concat!("../../../fixtures/", $name, ".json"))
    }; }"#;
    assert_eq!(read(source).unnamed, None);
    for path in [
        r#"concat!("name-", $name, ".json")"#,
        r#"concat!("fixtures/", read!(), ".json")"#,
        r#"concat!("fixtures/", $name, "/../file")"#,
    ] {
        let file = format!("include_str!({path})");
        assert!(read(&file).unnamed.is_some(), "{file}");
    }
}

#[test]
fn a_module_path_counts_only_in_an_attribute() {
    let source = "#[path = \"../shared/a.rs\"]\nmod a;\n#[cfg_attr(unix, path = r\"unix.rs\")]\nmod b;\n\
                  #![doc = \"x\"]\nfn f() { let path = \"/elsewhere.rs\"; g(path = \"x\"); }";
    assert_eq!(read(source).modules, ["../shared/a.rs", "unix.rs"]);
}

#[test]
fn a_macro_called_through_a_macro_s_argument_makes_the_source_unsure_wherever_it_stands() {
    // `$read` can be `include_str`, reading a path the scan never sees, while the call shows another.
    for source in [
        "macro_rules! m { ($read:ident) => { #[doc = $read!(\"x.md\")] pub fn f() {} }; }",
        "macro_rules! m { ($get:ident) => { const A: &str = $get!(\"X\"); }; }",
    ] {
        assert!(mentions(source), "{source}");
        assert_eq!(read(source).unsure, Some(THROUGH), "{source}");
    }
    assert_eq!(
        read("macro_rules! m { ($x:expr) => { $crate::f($x) }; }").unsure,
        None
    );
}

#[test]
fn rustdoc_literals_and_comments_add_the_files_the_examples_read() {
    for (source, kind, path) in [
        (
            "/// ```\n/// let x = include_str!(\"../x.txt\");\n/// ```\npub fn f() {}",
            Macro::Text,
            "../x.txt",
        ),
        (
            "/** ```rust\n * include_bytes!(\"x\")\n * ``` */ pub fn f() {}",
            Macro::Bytes,
            "x",
        ),
        (
            "#![doc = \"```\\ninclude!(\\\"x\\\");\\n```\"]",
            Macro::Code,
            "x",
        ),
        (
            "#[doc = \"```rust\\n\\x69nclude_str!(\\\"x\\\")\\n```\"] pub fn f() {}",
            Macro::Text,
            "x",
        ),
        (
            "/// ```\n/// let v: &str = include\n/// !(\"x\");\n/// ```\npub fn f() {}",
            Macro::Code,
            "x",
        ),
        (
            "/// ```\n/// include_str! /* source */ (\"x\");\n/// ```\npub fn f() {}",
            Macro::Text,
            "x",
        ),
        (
            "/// ```\n/// include_str /* source */ !(\"x\");\n/// ```\npub fn f() {}",
            Macro::Text,
            "x",
        ),
        (
            "/// <!--\n/// - note -->\n///\n///     include_str!(\"x\");\npub fn f() {}",
            Macro::Text,
            "x",
        ),
        (
            "#[doc = concat!(\"```rust\\ninclude_\", \"bytes!(\\\"x\\\")\\n```\")]",
            Macro::Bytes,
            "x",
        ),
    ] {
        let found = read(source);
        assert_eq!(found.files, [(kind, Base::Source, path.into())], "{source}");
        assert_eq!(found.unsure, None, "{source}");
        assert_eq!(found.line, None);
    }
}

#[test]
fn a_bare_doc_macro_leaves_the_scan_to_its_definition() {
    for call in ["guide!()", "crate::guide!()"] {
        let attr = format!("#[doc = {call}]");
        assert_eq!(read(&attr), Named::default(), "{attr}");
        assert!(!mentions(&attr), "{attr}");

        let source = format!(
            r#"macro_rules! guide {{ () => {{ include_str!("guide.md") }} }}
{attr} pub struct Guide;"#
        );
        let found = read(&source);
        assert_eq!(found.unnamed, None, "{source}");
        assert_eq!(
            found.files,
            [(Macro::Text, Base::Source, "guide.md".into())]
        );

        let joined = format!(r#"#[doc = concat!("See ", {call})]"#);
        assert!(
            mentions(&joined) && read(&joined).unnamed.is_some(),
            "{joined}"
        );
    }
}

#[test]
fn built_in_doc_macros_leave_only_the_files_they_read() {
    let source = r#"macro_rules! needs { ($($name:ident),*) => {$(
        #[doc = concat!("Needs the `", stringify!($name), "` permission.", line!(), env!("TAG"))]
        pub struct $name;
    )*}; }"#;
    assert_eq!(read(source), Named::default());
    let guide = read(r#"#[doc = concat!("See ", include_str!("guide.md"))]"#);
    assert_eq!(
        guide.files,
        [(Macro::Text, Base::Source, "guide.md".into())]
    );
    for custom in [
        r#"#[doc = concat!("See ", guide!())]"#,
        r#"#[doc = concat!("See ", other::stringify!($name))]"#,
        r#"#[doc = concat!("See ", include_str!(env!("FILE")))]"#,
    ] {
        assert!(
            mentions(custom) && read(custom).unnamed.is_some(),
            "{custom}"
        );
    }
}

#[test]
fn a_doctest_built_from_fragments_is_scanned_once_as_a_complete_document() {
    let known = r#"#[doc = concat!("```rust\ninclude_str!(", "\"guide\");\n```")]"#;
    let adjacent = r#"/// ```rust
#[doc = concat!("include_", "str!(\"guide\");")]
/// ```"#;
    for source in [known, adjacent] {
        let found = read(source);
        assert_eq!(found.files, [(Macro::Text, Base::Source, "guide".into())]);
        assert_eq!(found.unsure, None);
    }
}

#[test]
fn file_macro_aliases_still_make_the_source_unsure() {
    for source in [
        "#[doc = concat!(\"use std::include_str as load;\")] pub fn f() {}",
        "use std::include_str as load;\n#[doc = load!(\"../x.md\")] pub fn f() {}",
    ] {
        assert!(mentions(source), "{source}");
        assert!(read(source).unsure.is_some(), "{source}");
    }
    let plain = "// include_str!(\"x\") in a plain comment\n/// The results include all rows.\npub fn f() {}";
    assert_eq!(read(plain).unsure, None);
}

#[test]
fn a_file_macro_is_named_as_a_word() {
    for text in [
        "include_str!",
        "include !(",
        "include_bytes",
        "r#include!",
        "std::include as x",
        "= include\n",
        "include /* source */ !(",
        "include // source",
    ] {
        assert!(names_a_file_macro(text), "{text}");
    }
    for text in [
        "includes",
        "included!",
        "include the rows",
        "my_include!",
        "include_strings",
        "include ask",
    ] {
        assert!(!names_a_file_macro(text), "{text}");
    }
}

#[test]
fn text_that_does_not_lex_gives_nothing() {
    assert_eq!(named("include_str!(\"open"), None);
}

#[test]
fn indented_data_in_a_string_is_not_a_broken_example() {
    let data = r##"r#"
                cargo-features = ["path-bases"]

                [dependencies]
                bar = { base = '^^not-valid^^', path = 'bar' }
            "#"##;
    for source in [
        format!("#[test] fn newlines() {{ let source = {data}; }}"),
        format!("fn ordinary() {{ let doc = {data}; }}"),
        format!("const DATA: &str = {data};"),
        format!("mod samples {{ fn f() {{ check!({data}); }} }}"),
    ] {
        assert_eq!(read(&source), Named::default(), "{source}");
    }
}

#[test]
fn a_macro_can_document_a_read_after_three_minus_signs() {
    let source = r##"macro_rules! example {
    ($text:literal) => { #[doc = $text] pub fn demo() {} };
}
example!(r#"```rust
---1i32;
assert!(!include_str!("data").is_empty());
```"#);"##;
    let found = read(source);
    assert_eq!(found.files, [(Macro::Text, Base::Source, "data".into())]);
    assert_eq!(found.unsure, None);
}

#[test]
fn a_broken_document_or_a_possible_read_still_warns() {
    let bad = r##"r#"    path = 'broken'"#"##;
    for source in [
        "///     path = 'broken'\npub fn f() {}".to_owned(),
        format!("#[doc = {bad}] pub fn f() {{}}"),
        format!("#[cfg_attr(doctest, doc = {bad})] pub fn f() {{}}"),
        format!("#[r#doc /* guide */ = {bad}] pub fn f() {{}}"),
        r#"example!("    include_str!(\"open");"#.to_owned(),
    ] {
        assert!(read(&source).unsure.is_some(), "{source}");
    }
    assert!(
        read(r#"example!("    include!(unknown)");"#)
            .unnamed
            .is_some()
    );
}

#[test]
fn ordinary_include_text_is_not_a_doctest_dependency() {
    for source in [
        "/// The results include\n/// the rows.\npub fn rows() {}",
        "/// We include as part of the library a guide.\npub fn rows() {}",
        "fn text() { match self { A => \"empty-include\", B => \"src.include\", } }",
        "fn fmt() { match self { A => write!(f, \"include\"), } }",
        r###"/// ```rust
/// let source = r#"fn example() {
///     let value = include_str!("plain-text");
///     let other = include_bytes!("more");
/// }"#;
/// ```
pub fn demo() {}"###,
    ] {
        assert_eq!(read(source).unsure, None, "{source}");
    }
}

#[test]
fn a_real_include_beside_prose_or_inside_a_hidden_line_names_the_file() {
    for source in [
        "/// ```rust\n/// let data = include\n/// # !(\"data\");\n/// ```\npub fn f() {}",
        "/// ```rust\n/// let s = \"text\"; include!(\"data\");\n/// ```\npub fn f() {}",
        "/// ```rust\n/// let s = r#\"text\"#;\n/// # include_str!(\"data\");\n/// ```",
    ] {
        let found = read(source);
        assert_eq!(found.unsure, None, "{source}");
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.files[0].2, "data", "{source}");
    }
}

#[test]
fn an_unknown_file_or_alias_is_unsure_in_doc_text() {
    for source in [
        "/// ```\n/// # use std::include as name;\n/// name!(\"guide\");\n/// ```",
        "#[doc = concat!(\"include\", \"!(path)\")] fn f() {}",
        "guide!(\"```rust\\ninclude!(path)\\n```\");",
        r##"#[doc = concat!("incl", "ude_str!(data)")] fn f() {}"##,
        r##"#[cfg_attr(doctest, doc = concat!("incl", env!("MACRO")))] fn f() {}"##,
        "/// ```\n/// include // next\n/// !(env!(\"FILE\"));\n/// ```",
    ] {
        assert!(mentions(source), "{source}");
        assert!(read(source).unsure.is_some(), "{source}");
    }
}

#[test]
fn only_markdown_examples_that_rustdoc_can_compile_can_open_a_file() {
    let silent = |markdown: &str| document(markdown) == Named::default();
    for markdown in [
        "A module can include\n`from . import b`. See also `include_str!(\"example\")`.",
        "Text with include_str!(\"not a call\") in a sentence.",
        "```text\ninclude_str!(\"example\");\n```",
        "```python\ninclude_str!(\"example\");\n```",
        "~~~rust,ignore\ninclude_str!(\"example\");\n~~~",
    ] {
        assert!(silent(markdown), "{markdown}");
    }
    for markdown in [
        "```rust\ninclude_str!(\"example\");\n```",
        "```no_run\n# include_str!(\"example\");\n```",
        "~~~rust,should_panic\ninclude_bytes!(\"example\");\n~~~",
        "Example\n\n    include_str!(\"example\");",
        "> ```\n> include!(\"example\");\n> ```",
    ] {
        assert!(!silent(markdown), "{markdown}");
    }
}

#[test]
fn building_an_include_path_does_not_assemble_the_document_itself() {
    let source = r#"#![cfg_attr(doctest, doc = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/guide.md")))]"#;
    let found = read(source);
    assert_eq!(found.unsure, None);
    assert_eq!(
        found.files,
        [(Macro::Text, Base::Package, "guide.md".into())]
    );
}

#[test]
fn a_rust_identifier_alone_is_not_a_file_macro_call() {
    for source in [
        r#"fn print() { write!(f, "\tinclude = "); }"#,
        "/// ```rust\n/// let include = 1;\n/// ```\nfn f() {}",
        "///     fn include() {}\n///     include();\nfn f() {}",
    ] {
        assert_eq!(read(source).unsure, None, "{source}");
    }
}

#[test]
fn a_document_keeps_all_known_files_and_the_first_uncertainty_line() {
    let markdown = "Intro\n\n```rust\n# include_str!(\"guide.txt\");\ninclude!(env!(\"UNKNOWN\"));\n```\n\n\
                    ~~~no_run\ninclude_bytes! /* image */ (concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/img\"));\nuse std::include as other;\n~~~";
    let found = document(markdown);
    assert_eq!(
        found.files,
        [
            (Macro::Text, Base::Source, "guide.txt".into()),
            (Macro::Bytes, Base::Package, "img".into()),
        ]
    );
    assert_eq!(found.unsure, Some(MADE));
    assert_eq!(found.line, Some(5));
}

#[test]
fn a_source_maps_the_first_uncertainty_back_to_its_own_line() {
    let source = "fn first() {}\n\n/// ```rust\n/// include_str!(\"guide\");\n/// include!(env!(\"X\"));\n/// ```\nfn second() {}\ninclude!(path);";
    let found = read(source);
    assert_eq!(found.line, Some(5));
    assert_eq!(found.files, [(Macro::Text, Base::Source, "guide".into())]);
    assert_eq!(read("\n\ninclude!(path);\ninclude!(other);").line, Some(3));
}

#[test]
fn unlexable_rust_examples_mentioning_include_are_unsure_even_without_a_call() {
    for markdown in [
        "    # examples include other languages\n    print('unterminated",
        "    # examples include other languages\n    print(\"unterminated",
        "    include_str!(\"unterminated",
    ] {
        assert!(document(markdown).unsure.is_some(), "{markdown}");
    }
}

#[test]
fn only_a_file_macro_that_may_read_an_unnamed_file_marks_the_read_unnamed() {
    let renamed = "/// ```\n/// use std::include_str as fixture;\n/// fixture!(\"x\");\n/// ```\npub fn f() {}";
    let through =
        "macro_rules! m { ($read:ident) => { #[doc = $read!(\"x.md\")] pub fn f() {} }; }";
    let made = "fn a() {}\ninclude!(env!(\"X\"));";
    for (source, line) in [(renamed, 2), (through, 1), (made, 2)] {
        let found = read(source);
        assert_eq!(
            found.unnamed.map(|(_, at)| at),
            Some(Some(line)),
            "{source}"
        );
    }
    // An example that does not parse is only unsure.
    let found = document("    # examples include other languages\n    print('unterminated");
    assert!(found.unsure.is_some());
    assert_eq!(found.unnamed, None);
}
