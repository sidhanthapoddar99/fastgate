use super::{included, mentions};

fn paths(source: &str) -> Vec<String> {
    included(source).expect("lexes")
}

#[test]
fn every_plain_path_a_file_macro_names_is_found_wherever_it_stands() {
    let source = r#"
#![cfg_attr(doctest, doc = include_str!("../../docs/guide.md"))]
#[cfg(doctest)]
include!("../../docs/items.rs");
const DATA: &[u8] = core::include_bytes!["data.bin"];
/// Words, and `include_str!("not code")` inside them.
pub fn f() -> &'static str { r#include_str!{r"raw.txt"} }
"#;
    let found = [
        "../../docs/guide.md",
        "../../docs/items.rs",
        "data.bin",
        "raw.txt",
    ];
    assert_eq!(paths(source), found);
}

#[test]
fn a_path_is_read_with_its_escapes_and_past_a_comment() {
    let source = "include_str! /* data */ (\"d\\x61ta.txt\");\ninclude_bytes!(\"a\\u{62}.bin\");";
    assert_eq!(paths(source), ["data.txt", "ab.bin"]);
}

#[test]
fn a_path_no_plain_string_gives_is_none() {
    let source = "include_str!(concat!(\"a\", \"b\"));\ninclude!(env!(\"OUT\"));\n\
                  include_bytes!(b\"x\");\nlet include = 1;\nmacro_rules! m { ($p:expr) => { include_str!($p) }; }";
    assert!(paths(source).is_empty());
}

#[test]
fn text_that_does_not_lex_gives_no_list() {
    assert_eq!(included("include_str!(\"open"), None);
    assert!(mentions("include_str!") && !mentions("pub fn f() {}"));
}
