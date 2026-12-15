use super::{Macro, Named, mentions, named, names_a_file_macro};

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
    let found = found.map(|(kind, path)| (kind, path.to_owned()));
    assert_eq!(read(source).files, found);
    assert_eq!(read(source).unsure, None);
}

#[test]
fn a_path_is_read_with_its_escapes_and_past_a_comment() {
    let source = "include_str! /* data */ (\"d\\x61ta.txt\");\ninclude_bytes!(\"a\\u{62}.bin\");";
    let files = read(source).files;
    let paths: Vec<&str> = files.iter().map(|(_, path)| path.as_str()).collect();
    assert_eq!(paths, ["data.txt", "ab.bin"]);
}

#[test]
fn a_path_no_plain_string_gives_is_none() {
    let source = "include_str!(concat!(\"a\", \"b\"));\ninclude!(env!(\"OUT\"));\n\
                  include_bytes!(b\"x\");\nlet include = 1;\nmacro_rules! m { ($p:expr) => { include_str!($p) }; }";
    assert_eq!(read(source), Named::default());
}

#[test]
fn a_module_path_counts_only_in_an_attribute() {
    let source = "#[path = \"../shared/a.rs\"]\nmod a;\n#[cfg_attr(unix, path = r\"unix.rs\")]\nmod b;\n\
                  #![doc = \"x\"]\nfn f() { let path = \"/elsewhere.rs\"; g(path = \"x\"); }";
    assert_eq!(read(source).modules, ["../shared/a.rs", "unix.rs"]);
}

#[test]
fn a_file_macro_in_doc_text_or_under_another_name_makes_the_source_unsure() {
    for source in [
        "/// ```\n/// let x = include_str!(\"../x.txt\");\n/// ```\npub fn f() {}",
        "/** include_bytes!(\"x\") */ pub fn f() {}",
        "#![doc = \"```\\ninclude!(\\\"x\\\");\\n```\"]",
        "#[doc = concat!(\"use std::include_str as load;\")] pub fn f() {}",
        "use std::include_str as load;\n#[doc = load!(\"../x.md\")] pub fn f() {}",
        "#[doc = \"\\x69nclude_str!(\\\"x\\\")\"] pub fn f() {}",
        "/// let v: &str = include\n/// !(\"x\");\npub fn f() {}",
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
